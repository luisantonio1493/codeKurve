//! Depth-first walk over the syntax tree, emitting symbols and same-file edges.

use codekurve_core::{Confidence, Provenance, RelationshipKind, SymbolKind};
use tree_sitter::Node;

use crate::extract::{find_child, span_of};
use crate::ir::{EdgeTarget, ExtractedRelationship};
use crate::languages::PendingRel;

use super::*;

pub(super) fn collect(node: Node, parent: Option<&str>, scope: Option<&str>, ctx: &mut CollectCtx) {
    let (source, language, relative_path) = (ctx.source, ctx.language, ctx.relative_path);
    match node.kind() {
        "class_declaration" | "abstract_class_declaration" => {
            let name = push_named(
                node,
                source,
                language,
                relative_path,
                SymbolKind::Class,
                parent,
                &mut ctx.out,
            );
            if let Some(class_name) = &name {
                collect_heritage(node, source, relative_path, class_name, &mut ctx.pending);
                // Class-level decorators (`@Component`, `@Injectable`, ...)
                // are a `decorator` field on `class_declaration` itself, not
                // a child of `class_body`.
                let class_key = qualified_name(relative_path, None, class_name);
                let mut dcursor = node.walk();
                for decorator in node.children_by_field_name("decorator", &mut dcursor) {
                    push_decorator_edge(&mut ctx.out_rels, &class_key, decorator, source, None);
                }
            }
            // Descend with the class name as the new parent so members get a
            // `Class.member` qualified name; this replaces the generic
            // recursion below for this subtree.
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect(child, name.as_deref(), scope, ctx);
            }
            return;
        }
        // Member decorators split into two grammar shapes ('s
        // node-types.json check, verified against an actual parse — the
        // per-type `fields` listing alone is misleading here): a
        // `public_field_definition` (property) carries its own `decorator`
        // field directly, but a `method_definition`'s decorator is *not* a
        // field of the method — it surfaces as a `decorator` field on
        // `class_body` itself, immediately preceding the method it
        // annotates. Both are handled here so the shared recursion below
        // still runs unmodified for every child.
        "class_body" => {
            let mut cursor = node.walk();
            let children: Vec<Node> = node.named_children(&mut cursor).collect();
            let mut pending_decorators: Vec<Node> = Vec::new();
            for child in children {
                if child.kind() == "decorator" {
                    pending_decorators.push(child);
                    continue;
                }
                if let Some(member_name) = member_name_text(child, source) {
                    let member_key = qualified_name(relative_path, parent, &member_name);
                    match child.kind() {
                        "method_definition" => {
                            for decorator in &pending_decorators {
                                push_decorator_edge(
                                    &mut ctx.out_rels,
                                    &member_key,
                                    *decorator,
                                    source,
                                    None,
                                );
                            }
                        }
                        "public_field_definition" => {
                            let mut pcursor = child.walk();
                            for decorator in child.children_by_field_name("decorator", &mut pcursor)
                            {
                                push_decorator_edge(
                                    &mut ctx.out_rels,
                                    &member_key,
                                    decorator,
                                    source,
                                    None,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                pending_decorators.clear();
                collect(child, parent, scope, ctx);
            }
            return;
        }
        // A raw `decorator` node reached outside the anchor points above
        // (e.g. a `required_parameter`'s `decorator` field, visited via the
        // shared recursion below) is never walked generically — its inner
        // `call_expression` would otherwise be picked up by the
        // `call_expression` arm and misread as an ordinary call.
        "decorator" => return,
        "interface_declaration" => {
            // Falls through to the shared recursion below (no early
            // `return`) — interface members (`property_signature`/
            // `method_signature`) aren't extracted as symbols,
            // only the interface itself, so it can be a resolution target
            // for `implements` clauses.
            push_named(
                node,
                source,
                language,
                relative_path,
                SymbolKind::Interface,
                parent,
                &mut ctx.out,
            );
        }
        "method_definition" if parent.is_some() => {
            let Some(class_name) = parent else { return };
            let kind = method_kind(node, source);
            let Some(method_name) = push_named(
                node,
                source,
                language,
                relative_path,
                kind,
                parent,
                &mut ctx.out,
            ) else {
                return;
            };
            let class_key = qualified_name(relative_path, None, class_name);
            let method_key = qualified_name(relative_path, Some(class_name), &method_name);
            ctx.out_rels.push(ExtractedRelationship {
                receiver_type: None,
                source_local_key: class_key,
                target: EdgeTarget::Local(method_key.clone()),
                kind: RelationshipKind::Contains,
                span: span_of(node),
                provenance: Provenance::Extracted,
                confidence: Confidence::Exact,
                reason: None,
            });
            // Constructor-parameter decorators (`@Inject(TOKEN)`) — TS has no
            // parameter symbols, so the source is the constructor itself
            //; `reason = "param:<index>"` is what lets a later pass
            // match the decorator back to its parameter position. Only
            // constructors get this treatment — an ordinary
            // method's parameter decorators are not extracted.
            if kind == SymbolKind::Constructor {
                collect_constructor_param_decorators(node, &method_key, source, &mut ctx.out_rels);
            }
            // A method body can contain its own nested functions/classes;
            // recurse into it without the enclosing class as parent, but with
            // this method as the call/construct attribution scope.
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect(child, None, Some(method_key.as_str()), ctx);
            }
            return;
        }
        "function_declaration" | "generator_function_declaration" if is_top_level(node) => {
            let Some(name) = push_named(
                node,
                source,
                language,
                relative_path,
                SymbolKind::Function,
                None,
                &mut ctx.out,
            ) else {
                return;
            };
            let key = qualified_name(relative_path, None, &name);
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect(child, parent, Some(key.as_str()), ctx);
            }
            return;
        }
        "import_statement" => {
            collect_imports(node, source, relative_path, &mut ctx.out_rels);
        }
        "export_statement" => {
            collect_exports(
                node,
                source,
                relative_path,
                &mut ctx.out_rels,
                &mut ctx.pending,
            );
            // `export class Foo {}` moves the class's own decorator(s) onto
            // `export_statement`'s `decorator` field rather than
            // `class_declaration`'s (— verified against an actual
            // parse, not just node-types.json's per-type field listing).
            // Falls through to the shared recursion below, which still
            // visits `declaration` normally for symbol/heritage extraction.
            if let Some(decl) = node.child_by_field_name("declaration") {
                if matches!(
                    decl.kind(),
                    "class_declaration" | "abstract_class_declaration"
                ) {
                    if let Some(class_name) = member_name_text(decl, source) {
                        let class_key = qualified_name(relative_path, None, &class_name);
                        let mut dcursor = node.walk();
                        for decorator in node.children_by_field_name("decorator", &mut dcursor) {
                            push_decorator_edge(
                                &mut ctx.out_rels,
                                &class_key,
                                decorator,
                                source,
                                None,
                            );
                        }
                    }
                }
            }
        }
        "call_expression" => {
            if let (Some(source_key), Some(target_name)) = (scope, callee_name(node, source)) {
                ctx.pending.push(PendingRel {
                    receiver_type: None,
                    source_key: source_key.to_string(),
                    kind: RelationshipKind::Calls,
                    target_name,
                    span: span_of(node),
                });
            }
        }
        "new_expression" => {
            if let (Some(source_key), Some(target_name)) = (scope, constructor_name(node, source)) {
                ctx.pending.push(PendingRel {
                    receiver_type: None,
                    source_key: source_key.to_string(),
                    kind: RelationshipKind::Constructs,
                    target_name,
                    span: span_of(node),
                });
            }
        }
        // A type annotation (`: Foo`) on a variable/parameter/return type
        // that names a real declared type — not a primitive, union, or
        // other compound form (kept intentionally narrow). Falls through to
        // the shared recursion below; nothing further needs custom handling
        // inside a `type_annotation` node.
        "type_annotation" => {
            if let Some(target_name) = referenced_type_name(node, source) {
                ctx.pending.push(PendingRel {
                    receiver_type: None,
                    source_key: reference_scope(parent, scope, relative_path),
                    kind: RelationshipKind::References,
                    target_name,
                    span: span_of(node),
                });
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect(child, parent, scope, ctx);
    }
}

/// Resolves `Inherits`/`Implements` (extends/implements clauses) once the
/// class's own key is known; targets aren't known as symbols yet (forward
/// declarations, other files), so this is deferred to `resolve_pending`.
pub(super) fn collect_heritage(
    node: Node,
    source: &[u8],
    relative_path: &str,
    class_name: &str,
    pending: &mut Vec<PendingRel>,
) {
    let Some(heritage) = find_child(node, "class_heritage") else {
        return;
    };
    let class_key = qualified_name(relative_path, None, class_name);

    if let Some(extends) = find_child(heritage, "extends_clause") {
        if let Some(value) = extends.child_by_field_name("value") {
            if let Ok(target_name) = value.utf8_text(source) {
                pending.push(PendingRel {
                    receiver_type: None,
                    source_key: class_key.clone(),
                    kind: RelationshipKind::Inherits,
                    target_name: target_name.to_string(),
                    span: span_of(extends),
                });
            }
        }
    }

    if let Some(implements) = find_child(heritage, "implements_clause") {
        let mut cursor = implements.walk();
        for ty in implements.named_children(&mut cursor) {
            if let Some(target_name) = type_name(ty, source) {
                pending.push(PendingRel {
                    receiver_type: None,
                    source_key: class_key.clone(),
                    kind: RelationshipKind::Implements,
                    target_name,
                    span: span_of(ty),
                });
            }
        }
    }
}
