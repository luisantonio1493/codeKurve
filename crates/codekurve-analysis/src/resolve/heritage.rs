//! Resolution of the edges whose target is a type declaration: C# base-list
//! entries, property and field declared types, and `using` directives.

use codekurve_core::{LanguageId, RelationshipKind, SymbolKind};

use super::dispatch::{Output, Scope};
use super::edges::{bind_each, global, push_edge, push_external, unresolved_ref};
use super::table::ProjectSymbol;
use crate::ir::ExtractedRelationship;
use crate::languages::same_resolution_domain;

/// Resolves a C# base-list entry. The base list cannot say whether the target
/// is a class or an interface, so the kind comes from the resolved candidate.
pub(super) fn resolve_base_entry(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    text: &str,
    out: &mut Output<'_>,
) {
    let matches = type_candidates(scope, text);
    if matches.is_empty() {
        out.record_unresolved(unresolved_ref(
            rel,
            text,
            "base list entry not found in project; class vs interface undeterminable",
        ));
        return;
    }
    bind_each(out, &matches, |out, candidate, provenance, confidence| {
        let kind = if candidate.kind == SymbolKind::Interface {
            RelationshipKind::Implements
        } else {
            RelationshipKind::Inherits
        };
        push_edge(
            out,
            rel,
            global(&candidate.file, &candidate.qualified_name),
            kind,
            None,
            provenance,
            confidence,
        );
    });
}

/// Resolves a property or field's declared type. The edge stays `UsesType`,
/// and its reason survives resolution, so a nav-property is never confused
/// with a base-list entry.
pub(super) fn resolve_property_type(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    text: &str,
    out: &mut Output<'_>,
) {
    let matches = type_candidates(scope, text);
    if matches.is_empty() {
        out.record_unresolved(unresolved_ref(
            rel,
            text,
            "declared type not found in project",
        ));
        return;
    }
    bind_each(out, &matches, |out, candidate, provenance, confidence| {
        push_edge(
            out,
            rel,
            global(&candidate.file, &candidate.qualified_name),
            RelationshipKind::UsesType,
            rel.reason.clone(),
            provenance,
            confidence,
        );
    });
}

/// Resolves a C# `using` directive against the namespaces of the project. A
/// directive that names no project namespace is an external reference.
pub(super) fn resolve_using(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    text: &str,
    out: &mut Output<'_>,
) {
    let matches = scope.table.named(text, |symbol| {
        symbol.language == LanguageId::CSharp && symbol.kind == SymbolKind::Namespace
    });
    if matches.is_empty() {
        push_external(out, rel, text.to_string());
        out.report.resolved += 1;
        return;
    }
    bind_each(out, &matches, |out, candidate, provenance, confidence| {
        push_edge(
            out,
            rel,
            global(&candidate.file, &candidate.qualified_name),
            rel.kind,
            rel.reason.clone(),
            provenance,
            confidence,
        );
    });
}

/// Candidates a type reference can bind to: same resolution domain, and a
/// class, struct or interface.
fn type_candidates<'a>(scope: Scope<'a>, text: &str) -> Vec<&'a ProjectSymbol> {
    scope.table.named(text, |symbol| {
        same_resolution_domain(scope.language, symbol.language)
            && matches!(
                symbol.kind,
                SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface
            )
    })
}
