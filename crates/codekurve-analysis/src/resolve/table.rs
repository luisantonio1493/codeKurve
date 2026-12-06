use std::collections::HashMap;

use codekurve_core::{LanguageId, RelationshipKind, SymbolKind};

use super::baseline::ProjectBaseline;
use crate::ir::{EdgeTarget, ExtractedSymbol, FileAnalysis};

/// A project symbol as seen from resolution: enough to build an
/// `EdgeTarget::Global` and to apply a kind-compatibility check.
#[derive(Debug, Clone)]
pub(super) struct ProjectSymbol {
    pub(super) file: String,
    pub(super) qualified_name: String,
    pub(super) kind: SymbolKind,
    pub(super) language: LanguageId,
}

impl ProjectSymbol {
    fn of(file: &FileAnalysis, sym: &ExtractedSymbol) -> Self {
        Self {
            file: file.file.clone(),
            qualified_name: sym.qualified_name.clone(),
            kind: sym.kind,
            language: file.language,
        }
    }
}

/// Whole-project symbol index built from every file's `FileAnalysis`.
pub struct SymbolTable {
    /// Bare name to every symbol sharing it, for by-name lookup.
    pub(super) by_name: HashMap<String, Vec<ProjectSymbol>>,
    /// File to exported name to symbol, for import and re-export lookup.
    pub(super) exports: HashMap<String, HashMap<String, ProjectSymbol>>,
}

impl SymbolTable {
    /// Builds the table from a full parse, with no baseline.
    pub fn build(files: &[FileAnalysis]) -> Self {
        Self::build_with(files, &ProjectBaseline::EMPTY)
    }

    /// Seeds the table from `baseline` before folding in the freshly parsed
    /// `files`, so a batch that re-parsed only its affected set still resolves
    /// against every already-indexed symbol.
    pub(super) fn build_with(files: &[FileAnalysis], baseline: &ProjectBaseline) -> Self {
        let mut table = Self {
            by_name: HashMap::new(),
            exports: HashMap::new(),
        };

        for entry in &baseline.symbols {
            let symbol = ProjectSymbol {
                file: entry.file.clone(),
                qualified_name: entry.qualified_name.clone(),
                kind: entry.kind,
                language: entry.language,
            };
            if entry.exported {
                table
                    .exports
                    .entry(entry.file.clone())
                    .or_default()
                    .insert(entry.name.clone(), symbol.clone());
            }
            table
                .by_name
                .entry(entry.name.clone())
                .or_default()
                .push(symbol);
        }

        for file in files {
            for sym in &file.symbols {
                table
                    .by_name
                    .entry(sym.name.clone())
                    .or_default()
                    .push(ProjectSymbol::of(file, sym));
            }
        }

        // Explicit `Exports` edges name their exported symbol.
        for file in files {
            let by_local_key: HashMap<&str, &ExtractedSymbol> = file
                .symbols
                .iter()
                .map(|s| (s.local_key.as_str(), s))
                .collect();
            for rel in &file.relationships {
                if rel.kind != RelationshipKind::Exports {
                    continue;
                }
                let EdgeTarget::Local(key) = &rel.target else {
                    continue;
                };
                let Some(sym) = by_local_key.get(key.as_str()) else {
                    continue;
                };
                table
                    .exports
                    .entry(file.file.clone())
                    .or_default()
                    .insert(sym.name.clone(), ProjectSymbol::of(file, sym));
            }
        }

        // A direct declaration export (`export class Foo {}`) leaves no
        // `Exports` edge, yet it is the most common export style. Register each
        // top-level class, function and interface under its own name as well,
        // unless an explicit edge already claimed that name. `is_exported` is
        // not tracked yet, so this may over-include a non-exported declaration;
        // it never produces a false identity match.
        for file in files {
            for sym in &file.symbols {
                if sym.parent.is_none()
                    && matches!(
                        sym.kind,
                        SymbolKind::Class | SymbolKind::Function | SymbolKind::Interface
                    )
                {
                    table
                        .exports
                        .entry(file.file.clone())
                        .or_default()
                        .entry(sym.name.clone())
                        .or_insert_with(|| ProjectSymbol::of(file, sym));
                }
            }
        }

        table
    }

    /// Symbols named `name` that satisfy `keep`, in index order.
    pub(super) fn named(
        &self,
        name: &str,
        keep: impl Fn(&ProjectSymbol) -> bool,
    ) -> Vec<&ProjectSymbol> {
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .filter(|symbol| keep(symbol))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::analyze;
    use codekurve_core::LanguageId;

    fn analyzed(path: &str, source: &str) -> FileAnalysis {
        analyze(source, LanguageId::TypeScript, path).unwrap()
    }

    /// `SymbolTable::build`'s direct-declaration-export fallback: a plain
    /// `export function x() {}` (no `Exports` edge from extract.rs) is
    /// still importable by name, and registered in `by_name` too (project-
    /// wide by-name lookup, PR4a-2).
    #[test]
    fn symbol_table_registers_direct_declaration_exports() {
        let files = vec![analyzed("src/utils.ts", "export function helper() {}\n")];
        let table = SymbolTable::build(&files);

        let export = table
            .exports
            .get("src/utils.ts")
            .and_then(|m| m.get("helper"))
            .unwrap();
        assert_eq!(export.file, "src/utils.ts");
        assert_eq!(export.qualified_name, "src/utils.ts::helper");
        assert_eq!(export.kind, SymbolKind::Function);

        let by_name = table.by_name.get("helper").unwrap();
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].qualified_name, "src/utils.ts::helper");
    }
}
