//! Member declarations inside a type body: methods, properties, and fields.

use codekurve_core::{LanguageId, SymbolKind};
use tree_sitter::Node;

use super::*;
use crate::extract::{find_child, span_of};
use crate::ir::ExtractedSymbol;

/// `constructor_declaration`/`method_declaration`/`property_declaration` →
/// `Constructor`/`Method`/`Property`. No symbol lives inside a body, but
/// walks it (with this member's own key as `scope`) for `Calls`/
/// `Constructs` attribution.
pub(super) fn handle_member(node: Node, container_key: Option<&str>, ctx: &mut CsCtx) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let Ok(name) = name_node.utf8_text(ctx.source) else {
        return;
    };
    let kind = match node.kind() {
        "constructor_declaration" => SymbolKind::Constructor,
        "method_declaration" => SymbolKind::Method,
        "property_declaration" => SymbolKind::Property,
        _ => return,
    };
    // `partial` only applies to methods (partial classes' own `is_partial`
    // is handled in `handle_type_decl`); constructors/properties can't carry
    // it.
    let is_partial =
        node.kind() == "method_declaration" && has_modifier(node, ctx.source, "partial");
    let visibility = visibility_of(node, ctx.source);
    let qualified = cs_qualified_name(
        ctx.relative_path,
        &ctx.namespace_stack,
        &ctx.type_stack,
        name,
    );
    let partial_ordinal = is_partial.then(|| next_partial_ordinal(ctx, &qualified));
    let signature_fingerprint = cs_fingerprint(node, ctx.source);
    let local_key = local_key_for(&qualified, partial_ordinal, &signature_fingerprint);
    let parent = ctx.type_stack.last().cloned();

    if let Some(container) = container_key {
        push_contains(&mut ctx.out_rels, container, &local_key, span_of(node));
    }
    ctx.out.push(ExtractedSymbol {
        local_key: local_key.clone(),
        name: name.to_string(),
        qualified_name: qualified,
        kind,
        language: LanguageId::CSharp,
        span: span_of(node),
        parent,
        is_exported: false,
        signature_fingerprint,
        visibility,
        is_partial,
        is_record: false,
        partial_ordinal,
        roles: Vec::new(),
    });
    if kind == SymbolKind::Property {
        if let Some(type_node) = node.child_by_field_name("type") {
            emit_property_type_edge(type_node, &local_key, ctx);
        }
    }
    collect_attributes(node, &local_key, ctx);
    collect_member_body(node, &local_key, ctx);
}

/// Walks a method, constructor or property's executable body. Method and
/// constructor bodies are walked with `scope = method key`, and accessor bodies
/// with `scope = property key`. Properties can
/// carry an `accessors` accessor-list (`get`/`set`/`init`) and/or a direct
/// `value` (expression-bodied `=> ...`); methods/constructors carry a single
/// `body` (block or arrow expression).
pub(super) fn collect_member_body(node: Node, scope: &str, ctx: &mut CsCtx) {
    ctx.receiver_types = super::receivers::member_env(node, ctx.source);
    if let Some(body) = node.child_by_field_name("body") {
        walk_expressions(body, scope, ctx);
    }
    if let Some(value) = node.child_by_field_name("value") {
        walk_expressions(value, scope, ctx);
    }
    if let Some(accessors) = node.child_by_field_name("accessors") {
        let mut cursor = accessors.walk();
        for accessor in accessors.named_children(&mut cursor) {
            if let Some(body) = accessor.child_by_field_name("body") {
                walk_expressions(body, scope, ctx);
            }
        }
    }
    ctx.receiver_types.clear();
}

/// `field_declaration` has no `name` field of its own — one `Field` symbol per `variable_declarator` inside its
/// `variable_declaration`, all sharing the declaration's visibility.
pub(super) fn handle_field_decl(node: Node, container_key: Option<&str>, ctx: &mut CsCtx) {
    let visibility = visibility_of(node, ctx.source);
    let Some(var_decl) = find_child(node, "variable_declaration") else {
        return;
    };
    let type_node = var_decl.child_by_field_name("type");
    let mut cursor = var_decl.walk();
    for declarator in var_decl.named_children(&mut cursor) {
        if declarator.kind() != "variable_declarator" {
            continue;
        }
        let Some(name_node) = declarator.child_by_field_name("name") else {
            continue;
        };
        let Ok(name) = name_node.utf8_text(ctx.source) else {
            continue;
        };
        let qualified = cs_qualified_name(
            ctx.relative_path,
            &ctx.namespace_stack,
            &ctx.type_stack,
            name,
        );
        let local_key = qualified.clone();
        let parent = ctx.type_stack.last().cloned();

        if let Some(container) = container_key {
            push_contains(
                &mut ctx.out_rels,
                container,
                &local_key,
                span_of(declarator),
            );
        }
        ctx.out.push(ExtractedSymbol {
            local_key: local_key.clone(),
            name: name.to_string(),
            qualified_name: qualified,
            kind: SymbolKind::Field,
            language: LanguageId::CSharp,
            span: span_of(declarator),
            parent,
            is_exported: false,
            signature_fingerprint: String::new(),
            visibility,
            is_partial: false,
            is_record: false,
            partial_ordinal: None,
            roles: Vec::new(),
        });
        if let Some(type_node) = type_node {
            emit_property_type_edge(type_node, &local_key, ctx);
        }
        // The single `attribute_list` on `field_declaration` (not on the
        // declarator) applies to each declared name.
        // (not on the declarator) applies to each declared name.
        collect_attributes(node, &local_key, ctx);
    }
}
