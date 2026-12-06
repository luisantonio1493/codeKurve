//! Import and export declarations, and their module specifiers.

use codekurve_core::RelationshipKind;
use tree_sitter::Node;

use crate::extract::{find_child, span_of};
use crate::ir::ExtractedRelationship;
use crate::languages::{push_unresolved_edge, PendingRel};

/// Emits one `Imports` edge per imported binding (default/named/namespace)
/// in an `import_statement`. Module resolution
/// is deferred: the target always carries the raw module
/// specifier text. `reason` carries the imported name (`"default"` for a
/// default import, `"*"` for a namespace import) so a later pass can look it
/// up in the target module's exports without re-parsing source.
pub(super) fn collect_imports(
    node: Node,
    source: &[u8],
    relative_path: &str,
    out: &mut Vec<ExtractedRelationship>,
) {
    let Some(specifier) = module_specifier(node, source) else {
        return;
    };
    let Some(clause) = find_child(node, "import_clause") else {
        return;
    };
    let source_key = relative_path.to_string();

    let mut cursor = clause.walk();
    for part in clause.named_children(&mut cursor) {
        match part.kind() {
            "identifier" => push_unresolved_edge(
                out,
                &source_key,
                RelationshipKind::Imports,
                &specifier,
                span_of(part),
                Some("default".to_string()),
            ),
            "namespace_import" => push_unresolved_edge(
                out,
                &source_key,
                RelationshipKind::Imports,
                &specifier,
                span_of(part),
                Some("*".to_string()),
            ),
            "named_imports" => {
                let mut ic = part.walk();
                for spec in part.named_children(&mut ic) {
                    let Some(name_node) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let Ok(name) = name_node.utf8_text(source) else {
                        continue;
                    };
                    push_unresolved_edge(
                        out,
                        &source_key,
                        RelationshipKind::Imports,
                        &specifier,
                        span_of(spec),
                        Some(name.to_string()),
                    );
                }
            }
            _ => {}
        }
    }
}

/// Emits `Exports` edges from an `export_statement`. Re-exports (a `from`
/// clause, or `export * from`) target `EdgeTarget::Unresolved`
/// since the source module isn't known until whole-project resolution.
/// Local named/default exports defer through `pending` so they resolve
/// against this file's own symbol list, same as heritage edges. Direct
/// declaration exports (`export class Foo {}`) are intentionally not covered
/// — `is_exported` wiring is not done yet (see `push_named`); their symbols
/// still extract normally via the shared recursion
/// below.
pub(super) fn collect_exports(
    node: Node,
    source: &[u8],
    relative_path: &str,
    out: &mut Vec<ExtractedRelationship>,
    pending: &mut Vec<PendingRel>,
) {
    let source_key = relative_path.to_string();
    let specifier = module_specifier(node, source);

    if let Some(clause) = find_child(node, "export_clause") {
        let mut cursor = clause.walk();
        for spec in clause.named_children(&mut cursor) {
            if spec.kind() != "export_specifier" {
                continue;
            }
            let Some(name_node) = spec.child_by_field_name("name") else {
                continue;
            };
            let Ok(name) = name_node.utf8_text(source) else {
                continue;
            };
            match &specifier {
                Some(module) => push_unresolved_edge(
                    out,
                    &source_key,
                    RelationshipKind::Exports,
                    module,
                    span_of(spec),
                    Some(name.to_string()),
                ),
                None => pending.push(PendingRel {
                    receiver_type: None,
                    source_key: source_key.clone(),
                    kind: RelationshipKind::Exports,
                    target_name: name.to_string(),
                    span: span_of(spec),
                }),
            }
        }
        return;
    }

    if let Some(module) = &specifier {
        // `export * from './mod'` (and `export * as ns from './mod'` — the
        // `ns` alias is dropped, this is extraction not resolution).
        push_unresolved_edge(
            out,
            &source_key,
            RelationshipKind::Exports,
            module,
            span_of(node),
            None,
        );
        return;
    }

    if is_default_export(node, source) {
        match export_default_name(node, source) {
            Some(name) => pending.push(PendingRel {
                receiver_type: None,
                source_key,
                kind: RelationshipKind::Exports,
                target_name: name,
                span: span_of(node),
            }),
            None => push_unresolved_edge(
                out,
                &source_key,
                RelationshipKind::Exports,
                "default",
                span_of(node),
                Some("anonymous default export".to_string()),
            ),
        }
    }
}

/// The module specifier text from an `import_statement`/`export_statement`'s
/// `source` string field, with surrounding quotes stripped.
pub(super) fn module_specifier(node: Node, source: &[u8]) -> Option<String> {
    let string_node = node.child_by_field_name("source")?;
    let text = string_node.utf8_text(source).ok()?;
    Some(text.trim_matches(['\'', '"', '`']).to_string())
}

/// Whether an `export_statement` node is an `export default ...` (no
/// dedicated field distinguishes it in this grammar — the `default` keyword
/// is an anonymous token).
pub(super) fn is_default_export(node: Node, source: &[u8]) -> bool {
    node.utf8_text(source)
        .map(|t| t.trim_start().starts_with("export default"))
        .unwrap_or(false)
}

/// The exported name for `export default X`, when determinable: a named
/// class/function declaration's own name, or a bare identifier value
/// (`export default someIdentifier;`). `None` for anonymous
/// declarations/expressions (`export default class {}`, `export default 42`).
pub(super) fn export_default_name(node: Node, source: &[u8]) -> Option<String> {
    if let Some(decl) = node.child_by_field_name("declaration") {
        return decl
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .map(str::to_string);
    }
    let value = node.child_by_field_name("value")?;
    if value.kind() == "identifier" {
        return value.utf8_text(source).ok().map(str::to_string);
    }
    None
}
