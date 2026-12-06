//! Project-wide by-name lookup for call, construction, reference, heritage and
//! framework edges, with the confidence rules that bound how many candidates
//! may be emitted.

use codekurve_core::{Confidence, Provenance, RelationshipKind, SymbolKind};

use super::dispatch::{Output, Scope};
use super::edges::{bind_each, global, push_edge, unresolved_ref};
use super::table::ProjectSymbol;
use crate::ir::ExtractedRelationship;
use crate::languages::{
    analyzer_for, kind_matches, match_receiver, member_namespace, same_resolution_domain,
    ReceiverMatch,
};

/// A by-name hit with more candidates than this is noise, not information. On
/// a real C# API, `x.Name` fanned out to 450 same-named properties and made
/// 90% of the index. Past the cap no edges are emitted, and the reference is
/// kept as unresolved ("ambiguous: N candidates") so it stays discoverable.
pub const MAX_AMBIGUOUS_CANDIDATES: usize = 8;

/// Resolves a call, construction, inheritance, reference or read by name.
pub(super) fn resolve_by_name(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    text: &str,
    out: &mut Output<'_>,
) {
    let candidates = same_domain_candidates(scope, rel.kind, text);
    let (matches, guessed) = match match_receiver(candidates, rel.receiver.as_ref(), |c| {
        c.qualified_name.as_str()
    }) {
        ReceiverMatch::Unknown(all) => (all, false),
        ReceiverMatch::OnReceiver(on_type) => (in_scope(scope, on_type), false),
        ReceiverMatch::Elsewhere(all) => (all, true),
    };
    match matches.as_slice() {
        [] => out.record_unresolved(unresolved_ref(rel, text, "no matching symbol in project")),
        many if many.len() > MAX_AMBIGUOUS_CANDIDATES => {
            let mut reference =
                unresolved_ref(rel, text, &format!("ambiguous: {} candidates", many.len()));
            reference.candidate_count = many.len();
            out.record_unresolved(reference);
        }
        // The receiver's type declares no such method, so a same-named one
        // elsewhere is a guess even when it is the only candidate.
        many if guessed => {
            let reason = rel
                .receiver
                .as_ref()
                .map(|r| format!("receiver type {} declares no {text}", r.type_name()));
            for candidate in many {
                push_edge(
                    out,
                    rel,
                    global(&candidate.file, &candidate.qualified_name),
                    rel.kind,
                    reason.clone(),
                    Provenance::Heuristic,
                    Confidence::Low,
                );
                out.report.resolved += 1;
            }
        }
        many => bind_each(out, many, |out, candidate, provenance, confidence| {
            push_edge(
                out,
                rel,
                global(&candidate.file, &candidate.qualified_name),
                rel.kind,
                None,
                provenance,
                confidence,
            );
        }),
    }
}

/// Of several same-named types' members, those whose namespace the file can
/// see: its `using` directives, or its own namespace and the ones enclosing
/// it. All of them when none, or only one, is in scope.
fn in_scope<'a>(scope: Scope<'_>, candidates: Vec<&'a ProjectSymbol>) -> Vec<&'a ProjectSymbol> {
    if candidates.len() < 2 {
        return candidates;
    }
    let visible: Vec<&'a ProjectSymbol> = candidates
        .iter()
        .copied()
        .filter(|c| {
            let namespace = member_namespace(&c.qualified_name);
            scope.namespaces.iter().any(|n| n == namespace)
        })
        .collect();
    if visible.is_empty() {
        candidates
    } else {
        visible
    }
}

/// Resolves one of the five framework kinds (`Injects`, `RegisteredAs`,
/// `HandlesRoute`, `Triggers`, `PersistsTo`). These share the by-name search,
/// but their confidence comes from `push_framework_edge`, which enforces the
/// provenance floor.
pub(super) fn resolve_framework_edge(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    text: &str,
    out: &mut Output<'_>,
) {
    let matches = same_domain_candidates(scope, rel.kind, text);
    match matches.as_slice() {
        [] => out.record_unresolved(unresolved_ref(rel, text, "no matching symbol in project")),
        [only] => {
            // An `Injects` edge to a single interface stops at `Medium`: an
            // interface names a contract, not the implementation that runs,
            // and only a `RegisteredAs` edge says which implementation that is.
            // Every other kind keeps the single-candidate `High`.
            let resolution_confidence =
                if rel.kind == RelationshipKind::Injects && only.kind == SymbolKind::Interface {
                    Confidence::Medium
                } else {
                    Confidence::High
                };
            push_framework_edge(out, rel, only, resolution_confidence);
            out.report.resolved += 1;
        }
        many => {
            for candidate in many {
                push_framework_edge(out, rel, candidate, Confidence::Low);
                out.report.resolved += 1;
            }
        }
    }
}

/// Binds a framework edge to `candidate`. The provenance stays as the
/// recognition pass set it, and the confidence is capped at the weaker of the
/// recognition-time ceiling and this resolution's own confidence. A
/// heuristic guess therefore never becomes indistinguishable from a parsed
/// fact, and a clean match never raises the ceiling.
fn push_framework_edge(
    out: &mut Output<'_>,
    rel: &ExtractedRelationship,
    candidate: &ProjectSymbol,
    resolution_confidence: Confidence,
) {
    push_edge(
        out,
        rel,
        global(&candidate.file, &candidate.qualified_name),
        rel.kind,
        rel.reason.clone(),
        rel.provenance,
        min_confidence(rel.confidence, resolution_confidence),
    );
}

/// Candidates named `text` in the source file's resolution domain whose kind
/// the relationship kind accepts.
fn same_domain_candidates<'a>(
    scope: Scope<'a>,
    kind: RelationshipKind,
    text: &str,
) -> Vec<&'a ProjectSymbol> {
    let analyzer = analyzer_for(scope.language);
    scope.table.named(text, |symbol| {
        same_resolution_domain(scope.language, symbol.language)
            && kind_matches(analyzer, kind, symbol.kind)
    })
}

/// Rank where a larger number is weaker: `Exact > High > Medium > Low >
/// Unresolved`.
fn confidence_rank(c: Confidence) -> u8 {
    match c {
        Confidence::Exact => 0,
        Confidence::High => 1,
        Confidence::Medium => 2,
        Confidence::Low => 3,
        Confidence::Unresolved => 4,
    }
}

/// The weaker of two confidences.
fn min_confidence(a: Confidence, b: Confidence) -> Confidence {
    if confidence_rank(a) >= confidence_rank(b) {
        a
    } else {
        b
    }
}
