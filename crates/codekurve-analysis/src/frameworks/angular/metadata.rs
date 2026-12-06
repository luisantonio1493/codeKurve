use std::collections::HashSet;

use codekurve_core::{Confidence, RelationshipKind};
use tree_sitter::Node;

use crate::frameworks::object_literal_entries;
use crate::ir::FileAnalysis;

use super::helpers::*;

pub(super) fn decorator_metadata_object(decorator: Node) -> Option<Node> {
    let inner = decorator.named_child(0)?;
    if inner.kind() != "call_expression" {
        return None;
    }
    let args = inner.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let found = args
        .named_children(&mut cursor)
        .find(|c| c.kind() == "object");
    found
}

pub(super) fn process_metadata(
    metadata: Node,
    class_key: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    let interceptor_spans = http_interceptor_spans(metadata, source);
    for meta in object_literal_entries(metadata, source) {
        match meta.key.as_str() {
            "providers" => {
                for entry in &meta.entries {
                    let reason = if interceptor_spans
                        .contains(&(entry.span.start_byte, entry.span.end_byte))
                    {
                        "key:providers:HTTP_INTERCEPTORS"
                    } else {
                        "key:providers"
                    };
                    push_heuristic_edge(
                        analysis,
                        class_key,
                        RelationshipKind::RegisteredAs,
                        &entry.name,
                        entry.span,
                        Confidence::High,
                        Some(reason.to_string()),
                    );
                }
            }
            "imports" => {
                for entry in &meta.entries {
                    push_heuristic_edge(
                        analysis,
                        class_key,
                        RelationshipKind::RegisteredAs,
                        &entry.name,
                        entry.span,
                        Confidence::High,
                        Some("key:imports".to_string()),
                    );
                }
            }
            _ => {}
        }
    }
}

/// Spans (by byte range) of every `providers` array element shaped
/// `{ provide: HTTP_INTERCEPTORS, ... }` — a targeted raw-node check, not a
/// second array-literal walker: `object_literal_entries` already resolved
/// the entry's *name* (the `useClass` value); this only tags *which*
/// resolved entries came from that one specific token so their `reason` can
/// say so.
pub(super) fn http_interceptor_spans(metadata: Node, source: &[u8]) -> HashSet<(usize, usize)> {
    let mut spans = HashSet::new();
    let mut cursor = metadata.walk();
    for pair in metadata
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "pair")
    {
        let Some(key_node) = pair.child_by_field_name("key") else {
            continue;
        };
        if key_node.utf8_text(source) != Ok("providers") {
            continue;
        }
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        if value.kind() != "array" {
            continue;
        }
        let mut vcursor = value.walk();
        for element in value.named_children(&mut vcursor) {
            if element.kind() != "object" {
                continue;
            }
            let mut ecursor = element.walk();
            let is_interceptor = element
                .named_children(&mut ecursor)
                .filter(|c| c.kind() == "pair")
                .any(|p| {
                    let (Some(k), Some(v)) =
                        (p.child_by_field_name("key"), p.child_by_field_name("value"))
                    else {
                        return false;
                    };
                    k.utf8_text(source) == Ok("provide")
                        && v.utf8_text(source)
                            .map(|t| t.trim() == "HTTP_INTERCEPTORS")
                            .unwrap_or(false)
                });
            if is_interceptor {
                spans.insert((element.start_byte(), element.end_byte()));
            }
        }
    }
    spans
}
