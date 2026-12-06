//! Whole-project resolution: turns the by-name and module-specifier
//! `EdgeTarget::Unresolved` edges that `extract::analyze` leaves behind into
//! `EdgeTarget::Global`/`External` edges, or into `UnresolvedReference` rows
//! when they have no candidate. Nothing is dropped silently.
//!
//! Pure library code with no filesystem I/O: it only looks at the
//! `FileAnalysis.file` paths already produced by discovery and
//! `extract::analyze`.

mod baseline;
mod by_name;
mod dispatch;
mod edges;
mod heritage;
mod imports;
mod module;
mod table;

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use codekurve_core::{LanguageId, RelationshipKind, SymbolKind};

use crate::ir::{EdgeTarget, FileAnalysis};

pub use baseline::{BaselineSymbol, ProjectBaseline};
pub use by_name::MAX_AMBIGUOUS_CANDIDATES;
pub use module::TsconfigAliases;
pub use table::SymbolTable;

use dispatch::{resolve_one, Output, Scope};

/// Counts of how many edges resolution produced, for `codekurve index`'s
/// summary output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionReport {
    pub resolved: usize,
    pub unresolved: usize,
}

/// Resolves every `EdgeTarget::Unresolved` edge left by `extract::analyze`
/// against the whole-project [`SymbolTable`], in place. Zero-candidate edges
/// move to `FileAnalysis.unresolved`. Multi-candidate edges become one
/// Low-confidence edge per candidate, never a silent pick.
///
/// A full reindex has already parsed every file, so there is no baseline to
/// seed [`resolve_with`] from.
pub fn resolve(files: &mut [FileAnalysis], aliases: &TsconfigAliases) -> ResolutionReport {
    resolve_with(files, aliases, &ProjectBaseline::EMPTY)
}

/// Same as [`resolve`], but seeds the whole-project symbol table from
/// `baseline` first. An incremental batch's affected files can then resolve
/// cross-file edges, by name and by module specifier, against already-indexed
/// files without re-parsing them.
pub fn resolve_with(
    files: &mut [FileAnalysis],
    aliases: &TsconfigAliases,
    baseline: &ProjectBaseline,
) -> ResolutionReport {
    let table = SymbolTable::build_with(files, baseline);
    let mut known_files: HashSet<String> = files.iter().map(|f| f.file.clone()).collect();
    known_files.extend(baseline.files.iter().cloned());
    let mut report = ResolutionReport::default();

    for file in files.iter_mut() {
        let namespaces = visible_namespaces(file);
        let FileAnalysis {
            file: importer,
            language,
            relationships,
            unresolved,
            ..
        } = file;
        let scope = Scope {
            importer: importer.as_str(),
            language: *language,
            table: &table,
            known_files: &known_files,
            aliases,
            namespaces: &namespaces,
        };
        let old_relationships = std::mem::take(relationships);
        let mut new_relationships = Vec::with_capacity(old_relationships.len());
        let mut out = Output {
            edges: &mut new_relationships,
            unresolved,
            report: &mut report,
        };
        for rel in old_relationships {
            resolve_one(scope, rel, &mut out);
        }
        *relationships = new_relationships;
    }
    report
}

/// The C# namespaces `file` can use unqualified: every `using` target, and
/// each namespace it declares with the namespaces enclosing it (`A.B.C` sees
/// `A.B` and `A`). Empty for other languages.
fn visible_namespaces(file: &FileAnalysis) -> Vec<String> {
    if file.language != LanguageId::CSharp {
        return Vec::new();
    }
    let mut namespaces: Vec<String> = file
        .relationships
        .iter()
        .filter(|rel| rel.kind == RelationshipKind::Imports)
        .filter_map(|rel| match &rel.target {
            EdgeTarget::Unresolved(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    for symbol in &file.symbols {
        if symbol.kind != SymbolKind::Namespace {
            continue;
        }
        let mut name = symbol
            .qualified_name
            .rsplit("::")
            .next()
            .unwrap_or(&symbol.qualified_name);
        loop {
            namespaces.push(name.to_string());
            match name.rsplit_once('.') {
                Some((parent, _)) => name = parent,
                None => break,
            }
        }
    }
    namespaces.sort_unstable();
    namespaces.dedup();
    namespaces
}
