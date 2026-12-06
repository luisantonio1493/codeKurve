use codekurve_core::{Confidence, RelationshipKind, SourceSpan, SymbolKind, Visibility};
use tree_sitter::Node;

use crate::ir::{ExtractedSymbol, FileAnalysis};

use super::helpers::*;
use crate::extract::span_of;
use crate::frameworks::object_literal_entries;

/// A `const`/`let`/`var` declarator assigned an array literal, whose name or
/// type annotation says "Routes". No `ExtractedSymbol` for
/// a top-level variable exists yet (the TS analyzer extracts none per its
/// current scope) — this is the one place `frameworks::recognize` appends a
/// new symbol rather than only tagging an existing one, because the source
/// of a route's `HandlesRoute` edge must be a real stored symbol.
pub(super) fn process_routes_declaration(
    node: Node,
    relative_path: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    let mut cursor = node.walk();
    for declarator in node.named_children(&mut cursor) {
        if declarator.kind() != "variable_declarator" {
            continue;
        }
        let Some(name_node) = declarator.child_by_field_name("name") else {
            continue;
        };
        let Ok(name) = name_node.utf8_text(source) else {
            continue;
        };

        let is_routes_typed = declarator
            .child_by_field_name("type")
            .and_then(|t| t.named_child(0))
            .and_then(|t| t.utf8_text(source).ok())
            == Some("Routes");
        let is_routes_named = name.to_lowercase().contains("routes");
        if !is_routes_typed && !is_routes_named {
            continue;
        }

        let Some(value) = declarator.child_by_field_name("value") else {
            continue;
        };
        if value.kind() != "array" {
            continue;
        }

        let var_key = ensure_variable_symbol(analysis, relative_path, name, span_of(declarator));
        let mut vcursor = value.walk();
        for element in value.named_children(&mut vcursor) {
            if element.kind() == "object" {
                process_route_object(element, &var_key, "", source, analysis);
            }
        }
    }
}

pub(super) fn ensure_variable_symbol(
    analysis: &mut FileAnalysis,
    relative_path: &str,
    name: &str,
    span: SourceSpan,
) -> String {
    let key = qualified_name(relative_path, name);
    if !analysis.symbols.iter().any(|s| s.local_key == key) {
        analysis.symbols.push(ExtractedSymbol {
            local_key: key.clone(),
            name: name.to_string(),
            qualified_name: key.clone(),
            kind: SymbolKind::Variable,
            language: analysis.language,
            span,
            parent: None,
            is_exported: false,
            signature_fingerprint: String::new(),
            visibility: Visibility::Default,
            is_partial: false,
            is_record: false,
            partial_ordinal: None,
            roles: vec![],
        });
    }
    key
}

pub(super) fn process_route_object(
    node: Node,
    source_key: &str,
    prefix: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    let keys = object_literal_entries(node, source);
    let path_segment = keys
        .iter()
        .find(|k| k.key == "path")
        .and_then(|k| k.entries.first())
        .map(|e| e.name.as_str())
        .unwrap_or("");
    let full_path = join_route_path(prefix, path_segment);

    if let Some(component) = keys
        .iter()
        .find(|k| k.key == "component")
        .and_then(|k| k.entries.first())
    {
        push_heuristic_edge(
            analysis,
            source_key,
            RelationshipKind::HandlesRoute,
            &component.name,
            component.span,
            Confidence::High,
            Some(format!("route:{full_path}")),
        );
    }

    if let Some(guards) = keys.iter().find(|k| k.key == "canActivate") {
        for guard in &guards.entries {
            push_heuristic_edge(
                analysis,
                source_key,
                RelationshipKind::RegisteredAs,
                &guard.name,
                guard.span,
                Confidence::High,
                Some("key:canActivate".to_string()),
            );
        }
    }

    // `loadComponent`/`loadChildren`/`children` all need the raw pair value
    // node (an arrow function, or a nested array of route objects) that
    // `object_literal_entries`'s generic name resolution deliberately
    // doesn't handle.
    let mut cursor = node.walk();
    for pair in node
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "pair")
    {
        let (Some(key_node), Some(value)) = (
            pair.child_by_field_name("key"),
            pair.child_by_field_name("value"),
        ) else {
            continue;
        };
        let Ok(key_text) = key_node.utf8_text(source) else {
            continue;
        };
        match key_text {
            "loadComponent" => match last_member_property(value, source) {
                Some(name) => push_heuristic_edge(
                    analysis,
                    source_key,
                    RelationshipKind::HandlesRoute,
                    &name,
                    span_of(value),
                    Confidence::Medium,
                    Some(format!("route:{full_path}")),
                ),
                None => push_unresolved(
                    analysis,
                    source_key,
                    RelationshipKind::HandlesRoute,
                    "loadComponent",
                    "loadComponent: no extractable member name",
                ),
            },
            // `loadChildren` only ever emits the documented
            // no-edge case ("no extractable member name ->
            // child routes aren't a single component, so a successful
            // extraction has no edge shape to emit; revisit if a real chain needs it.
            "loadChildren" => {
                if last_member_property(value, source).is_none() {
                    push_unresolved(
                        analysis,
                        source_key,
                        RelationshipKind::HandlesRoute,
                        "loadChildren",
                        "loadChildren: no extractable member name",
                    );
                }
            }
            "children" if value.kind() == "array" => {
                let mut ccursor = value.walk();
                for child_route in value
                    .named_children(&mut ccursor)
                    .filter(|c| c.kind() == "object")
                {
                    process_route_object(child_route, source_key, &full_path, source, analysis);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn join_route_path(prefix: &str, segment: &str) -> String {
    let trimmed = segment.trim_matches('/');
    if trimmed.is_empty() {
        format!("{prefix}/")
    } else {
        format!("{prefix}/{trimmed}")
    }
}

/// The last dotted segment of the first `member_expression` found in
/// `node`'s subtree — e.g. `() => import('./x').then(m => m.XComponent)`'s
/// `m.XComponent` -> `"XComponent"`.
pub(super) fn last_member_property(node: Node, source: &[u8]) -> Option<String> {
    // The rightmost `member_expression` by source position — e.g. in
    // `import('./x').then(m => m.XComponent)` two exist (`import(...).then`
    // and `m.XComponent`); the *last* one written is the evidence, not the
    // outermost or first one a preorder
    // walk would reach.
    let last = all_member_expressions(node)
        .into_iter()
        .max_by_key(|m| m.start_byte())?;
    last.child_by_field_name("property")
        .and_then(|p| p.utf8_text(source).ok())
        .map(str::to_string)
}

pub(super) fn all_member_expressions(node: Node) -> Vec<Node> {
    let mut found = Vec::new();
    if node.kind() == "member_expression" {
        found.push(node);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        found.extend(all_member_expressions(child));
    }
    found
}
