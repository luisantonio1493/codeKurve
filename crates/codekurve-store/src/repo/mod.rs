//! Repository layer: every SQL statement that reads or writes an indexed
//! project.
//!
//! Writes that touch the index run inside a caller-owned transaction, so a
//! batch's data and its `index_state` freshness metadata commit together.
//! Reads return the display models defined in [`model`] and its siblings.
//!
//! Submodules group the functions by responsibility. This module only
//! re-exports the public surface, so callers keep using
//! `codekurve_store::repo::*`.

mod dependents;
mod files;
mod ids;
mod incremental;
mod model;
mod project;
mod relationships;
mod resolution;
mod search;
mod sql;
mod status;
mod symbols;
#[cfg(test)]
mod test_support;
mod unresolved;
mod write;

pub use dependents::{
    dependents_by_namespace, dependents_by_target_name, dependents_by_target_symbol,
    dependents_by_unresolved_module, dependents_by_unresolved_target,
    namespace_declarations_for_files, symbol_names_for_files,
};
pub use files::{file_snapshot, indexed_content_hash, touch_files, StoredFileMeta};
pub use ids::{config_hash, content_hash, file_id, symbol_id, symbol_key};
pub use incremental::{apply_incremental, delete_file};
pub use model::{
    FileInput, IndexOutcome, PageRequest, Paged, RelationshipInput, StoredRelationship,
    StoredSymbol, SymbolCandidate, UnresolvedReferenceInput,
};
pub use project::{analyzer_version, find_project, set_analyzer_version, upsert_project};
pub(crate) use relationships::confidence_rank;
pub use relationships::{callees, callers, implementations, references, routes, routes_by_handler};
pub use resolution::{resolution_snapshot, BaselineSymbolRow, ResolutionSnapshot};
pub use search::search;
pub use sql::now_ts;
pub use status::{
    count_files, index_status, language_breakdown, mark_verified, pending_files, set_pending_files,
    IndexStatus,
};
pub use symbols::{
    find_by_name, find_candidates_by_name, find_symbol_by_id, find_symbols_by_ids,
    symbol_ids_by_qualified_names, symbol_ids_for_files,
};
pub use unresolved::{unresolved, unresolved_targets, StoredUnresolved, UnresolvedTarget};
pub use write::reindex;
