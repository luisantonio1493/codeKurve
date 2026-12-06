//! Resolution of module-specifier edges: imports, and exports that name a
//! module (`export { x } from './mod'`, `export * from './mod'`).

use codekurve_core::{Confidence, Provenance};

use super::dispatch::{Output, Scope};
use super::edges::{global, push_edge, push_external, unresolved_ref};
use super::module::{resolve_module, ModuleResolution};
use crate::extract::NO_SAME_FILE_MATCH_REASON;
use crate::ir::ExtractedRelationship;

/// Resolves an `Imports` edge against the module named by `specifier`.
pub(super) fn resolve_import(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    specifier: &str,
    out: &mut Output<'_>,
) {
    match resolve_module(scope.importer, specifier, scope.known_files, scope.aliases) {
        ModuleResolution::External(package) => {
            push_external(out, rel, package);
            out.report.resolved += 1;
        }
        ModuleResolution::Unresolved => out.record_unresolved(unresolved_ref(
            rel,
            specifier,
            "module not found in project",
        )),
        ModuleResolution::Project(target_file) => resolve_binding(
            scope,
            rel,
            &target_file,
            rel.reason.as_deref(),
            out,
        ),
    }
}

/// Resolves an `Exports` edge. An export with no same-file declaration can
/// never resolve elsewhere, since extraction already searched the file. A
/// re-export names its module and resolves like an import.
pub(super) fn resolve_export(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    text: &str,
    out: &mut Output<'_>,
) {
    if rel.reason.as_deref() == Some(NO_SAME_FILE_MATCH_REASON) {
        out.record_unresolved(unresolved_ref(rel, text, "not declared in this file"));
        return;
    }
    resolve_import(scope, rel, text, out);
}

/// Binds a named import (`Some(name)`), or a whole-module import or blanket
/// re-export (`Some("*")` or `None`), against a module already resolved to a
/// project file.
fn resolve_binding(
    scope: Scope<'_>,
    rel: &ExtractedRelationship,
    target_file: &str,
    binding: Option<&str>,
    out: &mut Output<'_>,
) {
    match binding {
        // The whole module is bound, not one symbol. No `Module` symbol kind
        // is emitted yet, so the target carries the wildcard name.
        Some("*") | None => {
            push_edge(
                out,
                rel,
                global(target_file, "*"),
                rel.kind,
                None,
                Provenance::Resolved,
                Confidence::High,
            );
            out.report.resolved += 1;
        }
        Some(name) => match scope.table.exports.get(target_file).and_then(|m| m.get(name)) {
            Some(sym) => {
                push_edge(
                    out,
                    rel,
                    global(&sym.file, &sym.qualified_name),
                    rel.kind,
                    None,
                    Provenance::Resolved,
                    Confidence::Exact,
                );
                out.report.resolved += 1;
            }
            // A `default` import also lands here. Extraction does not record
            // which local export is the module's `export default` target, so
            // no literal `default` key exists to match, and the edge stays
            // unresolved rather than guessed.
            None => out.record_unresolved(unresolved_ref(
                rel,
                name,
                "not exported by target module",
            )),
        },
    }
}
