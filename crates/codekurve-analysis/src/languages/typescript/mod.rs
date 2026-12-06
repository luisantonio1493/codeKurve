//! TypeScript and JavaScript extraction. `TypeScriptAnalyzer` serves both
//! languages; the grammar is picked from its `language` field. Cross-file
//! resolution lives in `resolve`. Every edge here either resolves to a
//! same-file symbol or carries `EdgeTarget::Unresolved(text)` for that later
//! pass to pick up.

mod ctx;
mod decorators;
mod exports;
mod names;
mod walk;

#[cfg(test)]
mod tests;

use ctx::*;
use decorators::*;
use exports::*;
use names::*;
use walk::*;

use codekurve_core::error::Result;
use codekurve_core::{LanguageId, RelationshipKind, SymbolKind};
use tree_sitter::Tree;

use crate::ir::FileAnalysis;
use crate::languages::{analyzer_for, resolve_pending, LanguageAnalyzer};

/// One-field struct so a single implementation serves both TypeScript and
/// JavaScript — `analyze` has no `language` parameter of its own, the
/// grammar is picked from `self.language`.
pub struct TypeScriptAnalyzer {
    language: LanguageId,
}

pub(crate) const TS: TypeScriptAnalyzer = TypeScriptAnalyzer {
    language: LanguageId::TypeScript,
};

pub(crate) const JS: TypeScriptAnalyzer = TypeScriptAnalyzer {
    language: LanguageId::JavaScript,
};

impl LanguageAnalyzer for TypeScriptAnalyzer {
    fn language(&self) -> LanguageId {
        self.language
    }

    fn analyze(&self, source: &str, tree: &Tree, relative_path: &str) -> Result<FileAnalysis> {
        analyze_tree(source, tree, self.language, relative_path)
    }

    /// Today's `extract::kind_matches` body, moved verbatim — that identity
    /// is the no-regression guarantee.
    fn kind_matches(&self, rel_kind: RelationshipKind, sym_kind: SymbolKind) -> bool {
        match rel_kind {
            RelationshipKind::Constructs => sym_kind == SymbolKind::Class,
            RelationshipKind::Calls => matches!(
                sym_kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
            ),
            RelationshipKind::Inherits | RelationshipKind::Implements => {
                matches!(sym_kind, SymbolKind::Class | SymbolKind::Interface)
            }
            RelationshipKind::References => {
                matches!(
                    sym_kind,
                    SymbolKind::Class | SymbolKind::Interface | SymbolKind::TypeAlias
                )
            }
            RelationshipKind::Exports => {
                matches!(
                    sym_kind,
                    SymbolKind::Class | SymbolKind::Function | SymbolKind::Interface
                )
            }
            // "TypeScript Kind Matching Extends to Decorates
            // Without TypeScript Regression": accepts `Decorates` the same
            // unconditional way `CSharpAnalyzer::kind_matches` does (its own
            // `_ => true` catch-all, csharp.rs) — every non-`Decorates`
            // answer above is untouched.
            _ => true,
        }
    }
}

/// Extracts symbols plus intra-file relationships from an already-parsed
/// `tree`.
/// `unresolved` stays empty here — it is populated once whole-project
/// resolution proves a target has zero candidates anywhere in the project.
pub(super) fn analyze_tree(
    source: &str,
    tree: &Tree,
    language: LanguageId,
    relative_path: &str,
) -> Result<FileAnalysis> {
    let mut ctx = CollectCtx {
        source: source.as_bytes(),
        language,
        relative_path,
        out: Vec::new(),
        out_rels: Vec::new(),
        pending: Vec::new(),
    };
    collect(tree.root_node(), None, None, &mut ctx);
    let mut relationships = ctx.out_rels;
    resolve_pending(
        &ctx.out,
        ctx.pending,
        &mut relationships,
        analyzer_for(language),
    );

    Ok(FileAnalysis {
        file: relative_path.to_string(),
        language,
        symbols: ctx.out,
        relationships,
        unresolved: Vec::new(),
        diagnostics: Vec::new(),
    })
}
