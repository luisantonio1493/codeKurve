use codekurve_core::{Confidence, Provenance, RelationshipKind, SourceSpan};
use tree_sitter::Node;

use crate::ir::{EdgeTarget, ExtractedRelationship, FileAnalysis, UnresolvedReference};

pub(super) fn qualified_name(relative_path: &str, name: &str) -> String {
    format!("{relative_path}::{name}")
}

/// The literal decorator name text — mirrors `languages/typescript.rs`'s
/// private `decorator_name`/`decorator_expr_name` ('s grammar
/// shapes), duplicated here rather than shared because that function is
/// framework-blind on purpose (no framework name may live under
/// `languages/`) and this one only ever asks about the closed Angular list.
pub(super) fn decorator_name(node: Node, source: &[u8]) -> Option<String> {
    let inner = node.named_child(0)?;
    decorator_expr_name(inner, source)
}

pub(super) fn decorator_expr_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(source).ok().map(str::to_string),
        "call_expression" => decorator_expr_name(node.child_by_field_name("function")?, source),
        "member_expression" => node
            .child_by_field_name("property")
            .and_then(|p| p.utf8_text(source).ok())
            .map(str::to_string),
        "parenthesized_expression" => decorator_expr_name(node.named_child(0)?, source),
        _ => node.utf8_text(source).ok().map(str::to_string),
    }
}

pub(super) fn push_heuristic_edge(
    analysis: &mut FileAnalysis,
    source_key: &str,
    kind: RelationshipKind,
    target_name: &str,
    span: SourceSpan,
    confidence: Confidence,
    reason: Option<String>,
) {
    analysis.relationships.push(ExtractedRelationship {
        receiver_type: None,
        source_local_key: source_key.to_string(),
        target: EdgeTarget::Unresolved(target_name.to_string()),
        kind,
        span,
        provenance: Provenance::Heuristic,
        confidence,
        reason,
    });
}

pub(super) fn push_unresolved(
    analysis: &mut FileAnalysis,
    source_key: &str,
    kind: RelationshipKind,
    target_text: &str,
    reason: &str,
) {
    analysis.unresolved.push(UnresolvedReference {
        source_local_key: source_key.to_string(),
        relationship_kind: kind,
        target_text: target_text.to_string(),
        context: None,
        candidate_count: 0,
        reason: reason.to_string(),
        confidence: Confidence::Unresolved,
    });
}
