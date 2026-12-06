//! Routes one relationship to the resolver for its kind.

use std::collections::HashSet;

use codekurve_core::{LanguageId, RelationshipKind};

use super::by_name::{resolve_by_name, resolve_framework_edge};
use super::heritage::{resolve_base_entry, resolve_property_type, resolve_using};
use super::imports::{resolve_export, resolve_import};
use super::module::TsconfigAliases;
use super::table::SymbolTable;
use super::ResolutionReport;
use crate::ir::{EdgeTarget, ExtractedRelationship, UnresolvedReference};
use crate::languages::{BASE_LIST_REASON, PROPERTY_TYPE_REASON};

/// Read-only context shared by every relationship of one file.
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    /// Path of the file whose relationships are being resolved.
    pub(super) importer: &'a str,
    pub(super) language: LanguageId,
    pub(super) table: &'a SymbolTable,
    pub(super) known_files: &'a HashSet<String>,
    pub(super) aliases: &'a TsconfigAliases,
    /// C# namespaces the file can see without qualification: its `using`
    /// directives and its own namespaces with their enclosing ones.
    pub(super) namespaces: &'a [String],
}

/// Where one file's resolution writes: its rebuilt relationship list, its
/// unresolved rows, and the run's counters.
pub(super) struct Output<'a> {
    pub(super) edges: &'a mut Vec<ExtractedRelationship>,
    pub(super) unresolved: &'a mut Vec<UnresolvedReference>,
    pub(super) report: &'a mut ResolutionReport,
}

impl Output<'_> {
    /// Keeps `reference` as an unresolved row and counts it.
    pub(super) fn record_unresolved(&mut self, reference: UnresolvedReference) {
        self.unresolved.push(reference);
        self.report.unresolved += 1;
    }
}

/// Resolves one relationship. An edge that already has a resolved target
/// passes through unchanged.
pub(super) fn resolve_one(scope: Scope<'_>, rel: ExtractedRelationship, out: &mut Output<'_>) {
    let text = match &rel.target {
        EdgeTarget::Unresolved(text) => text.as_str(),
        _ => {
            out.edges.push(rel);
            return;
        }
    };

    match rel.kind {
        RelationshipKind::Imports if scope.language == LanguageId::CSharp => {
            resolve_using(scope, &rel, text, out);
        }
        RelationshipKind::Imports => resolve_import(scope, &rel, text, out),
        RelationshipKind::Exports => resolve_export(scope, &rel, text, out),
        RelationshipKind::UsesType if rel.reason.as_deref() == Some(BASE_LIST_REASON) => {
            resolve_base_entry(scope, &rel, text, out);
        }
        // A property or field's declared type is never an inheritance edge.
        // It keeps `UsesType` and `PROPERTY_TYPE_REASON` after resolution, so
        // it stays distinct from both a base-list entry and a call-site usage.
        RelationshipKind::UsesType if rel.reason.as_deref() == Some(PROPERTY_TYPE_REASON) => {
            resolve_property_type(scope, &rel, text, out);
        }
        RelationshipKind::Calls
        | RelationshipKind::Constructs
        | RelationshipKind::Inherits
        | RelationshipKind::Implements
        | RelationshipKind::References
        | RelationshipKind::Reads => resolve_by_name(scope, &rel, text, out),
        // The framework kinds arrive as `Unresolved(<name as written>)` from
        // `frameworks::recognize`. They bind by name, but never past the
        // provenance floor enforced by `resolve_framework_edge`.
        RelationshipKind::Injects
        | RelationshipKind::RegisteredAs
        | RelationshipKind::HandlesRoute
        | RelationshipKind::Triggers
        | RelationshipKind::PersistsTo => resolve_framework_edge(scope, &rel, text, out),
        // `Defines`, `Overrides`, `UsesType` (without a reason) and `Writes` are
        // never produced by extraction, so there is nothing to resolve.
        _ => out.edges.push(rel),
    }
}
