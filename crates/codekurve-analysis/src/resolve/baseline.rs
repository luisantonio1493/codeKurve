use codekurve_core::{LanguageId, SymbolKind};

/// One symbol read back from prior storage: everything [`SymbolTable`]
/// needs to seed its lookups without re-parsing the file it came from.
///
/// `exported` mirrors what a fresh parse records: a top-level
/// Class/Function/Interface is its own module's export even without an
/// `Exports` edge. The store derives the same signal from a persisted
/// `exports` relationship targeting the symbol.
///
/// [`SymbolTable`]: super::SymbolTable
#[derive(Debug, Clone)]
pub struct BaselineSymbol {
    pub name: String,
    pub file: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub language: LanguageId,
    pub exported: bool,
}

/// Prior-index snapshot fed into [`resolve_with`](super::resolve_with) for an
/// incremental batch: symbols and known file paths from files this batch is
/// not re-parsing. [`ProjectBaseline::EMPTY`] is what a full reindex uses,
/// since every file is freshly parsed there.
#[derive(Debug, Clone, Default)]
pub struct ProjectBaseline {
    pub(super) files: Vec<String>,
    pub(super) symbols: Vec<BaselineSymbol>,
}

impl ProjectBaseline {
    /// A baseline with no files and no symbols.
    pub const EMPTY: ProjectBaseline = ProjectBaseline {
        files: Vec::new(),
        symbols: Vec::new(),
    };

    /// Builds a baseline from stored file paths and symbols. The caller maps
    /// the store's rows into these, since `codekurve-store` does not depend on
    /// this crate.
    pub fn new(files: Vec<String>, symbols: Vec<BaselineSymbol>) -> Self {
        Self { files, symbols }
    }
}
