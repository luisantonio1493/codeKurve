//! Input and display types shared across the repository submodules.

use codekurve_core::{Confidence, FrameworkRole, Provenance, RelationshipKind, SourceSpan, Symbol};

/// One discovered file plus the symbols extracted from it.
pub struct FileInput {
    pub relative_path: String,
    pub language: String,
    pub size_bytes: u64,
    /// BLAKE3 digest of the file's bytes at read time. The change-detection
    /// engine compares it to confirm a change the size and mtime fast path
    /// flagged.
    pub content_hash: String,
    /// Filesystem mtime, nanoseconds since epoch, at read time.
    pub modified_ns: i64,
    pub symbols: Vec<Symbol>,
}

/// One relationship edge to persist. Ids are already resolved by the caller:
/// `reindex` only stores rows and never looks up or infers a target.
pub struct RelationshipInput {
    pub source_symbol_id: String,
    pub target_symbol_id: Option<String>,
    pub target_external: Option<String>,
    pub kind: RelationshipKind,
    pub provenance: Provenance,
    pub confidence: Confidence,
    pub source_file_id: String,
    pub start_line: Option<u32>,
    pub start_column: Option<u32>,
    pub reason: Option<String>,
}

/// One unresolved reference to persist. These are zero-candidate or
/// insufficient-context targets that never become a `relationships` row: the
/// analyzer refuses to pick a target silently.
pub struct UnresolvedReferenceInput {
    pub source_symbol_id: Option<String>,
    pub source_file_id: String,
    pub relationship_kind: RelationshipKind,
    pub target_text: String,
    pub context_json: Option<String>,
    pub candidate_count: u32,
    pub reason: String,
    pub confidence: Confidence,
}

/// Counts returned by a reindex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexOutcome {
    pub files: usize,
    pub symbols: usize,
}

/// A symbol as read back from storage (display model). `id` lets a caller
/// chain a `search` or `find_by_name` hit straight into `find_symbol_by_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSymbol {
    pub id: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: String,
    pub language: String,
    pub relative_path: String,
    pub span: SourceSpan,
    /// `'default'` for every non-C# symbol and every row written before
    /// visibility was stored.
    pub visibility: String,
    pub is_partial: bool,
    pub is_record: bool,
    /// Parsed back from the comma-joined `symbols.roles` column. Empty for
    /// every row written before roles were stored.
    pub roles: Vec<FrameworkRole>,
}

/// A bare-name match for CLI ambiguity handling. A bare-name query that hits
/// more than one symbol must list every candidate's id and qualified name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolCandidate {
    pub id: String,
    pub qualified_name: String,
    pub kind: String,
    pub relative_path: String,
}

/// A relationship edge as read back from storage, with both endpoints'
/// qualified names already joined. This is the display model for
/// `references`, `callers`, `callees`, `implementations` and `routes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRelationship {
    pub source_symbol_id: String,
    pub source_qualified_name: String,
    pub target_symbol_id: Option<String>,
    pub target_qualified_name: Option<String>,
    pub target_external: Option<String>,
    pub kind: String,
    pub provenance: String,
    pub confidence: String,
    pub start_line: Option<u32>,
    pub start_column: Option<u32>,
    /// The source symbol's file. Every query row carries a `path`.
    pub source_relative_path: String,
    /// Why this edge was classified the way it was (for example a nav
    /// property's declared type versus a call-site usage). `None` for the
    /// common case of a plain call, construct or read.
    pub reason: Option<String>,
}

/// Window of a result list, pushed into SQL as `LIMIT`/`OFFSET` so rows
/// outside the page are never materialized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PageRequest {
    /// `None` returns every row after `offset`.
    pub limit: Option<usize>,
    pub offset: usize,
}

impl PageRequest {
    /// No windowing: every matching row.
    pub const ALL: PageRequest = PageRequest {
        limit: None,
        offset: 0,
    };
}

/// One page of rows plus the number of rows that match the query before
/// paging, after every filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paged<T> {
    pub rows: Vec<T>,
    pub total: usize,
}
