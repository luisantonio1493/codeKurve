//! Builders for the edges and unresolved rows that resolution emits.

use codekurve_core::{Confidence, Provenance, RelationshipKind};

use super::dispatch::Output;
use super::table::ProjectSymbol;
use crate::ir::{EdgeTarget, ExtractedRelationship, UnresolvedReference};

/// Pushes a copy of `rel` that points at `target`. The source, span and
/// everything the caller passes here come from the resolution outcome.
pub(super) fn push_edge(
    out: &mut Output<'_>,
    rel: &ExtractedRelationship,
    target: EdgeTarget,
    kind: RelationshipKind,
    reason: Option<String>,
    provenance: Provenance,
    confidence: Confidence,
) {
    out.edges.push(ExtractedRelationship {
        receiver_type: None,
        source_local_key: rel.source_local_key.clone(),
        target,
        kind,
        span: rel.span,
        provenance,
        confidence,
        reason,
    });
}

/// The `Global` target of a project symbol in `file`.
pub(super) fn global(file: &str, qualified_name: &str) -> EdgeTarget {
    EdgeTarget::Global {
        file: file.to_string(),
        qualified_name: qualified_name.to_string(),
    }
}

/// Binds `rel` to `candidates`, which must be non-empty. A sole candidate
/// becomes one `Resolved`/`High` edge. Several candidates each become a
/// `Heuristic`/`Low` edge, never a silent pick. `emit` pushes the edge for one
/// candidate at the given provenance and confidence.
pub(super) fn bind_each(
    out: &mut Output<'_>,
    candidates: &[&ProjectSymbol],
    mut emit: impl FnMut(&mut Output<'_>, &ProjectSymbol, Provenance, Confidence),
) {
    let (provenance, confidence) = match candidates {
        [_] => (Provenance::Resolved, Confidence::High),
        _ => (Provenance::Heuristic, Confidence::Low),
    };
    for candidate in candidates {
        emit(out, candidate, provenance, confidence);
        out.report.resolved += 1;
    }
}

/// Pushes an `External` edge for a package outside the project.
pub(super) fn push_external(out: &mut Output<'_>, rel: &ExtractedRelationship, package: String) {
    push_edge(
        out,
        rel,
        EdgeTarget::External(package),
        rel.kind,
        rel.reason.clone(),
        Provenance::Resolved,
        Confidence::Exact,
    );
}

/// The unresolved row for `rel`, naming the target text as written.
pub(super) fn unresolved_ref(
    rel: &ExtractedRelationship,
    target_text: &str,
    reason: &str,
) -> UnresolvedReference {
    UnresolvedReference {
        source_local_key: rel.source_local_key.clone(),
        relationship_kind: rel.kind,
        target_text: target_text.to_string(),
        context: rel.reason.clone(),
        candidate_count: 0,
        reason: reason.to_string(),
        confidence: Confidence::Unresolved,
    }
}
