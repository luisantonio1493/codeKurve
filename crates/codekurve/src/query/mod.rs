//! Data-returning query layer. Every function here returns structured data and
//! never prints. The command layer owns stdout, and the MCP server serializes
//! the results itself.

mod doctor;
mod envelope;
mod graph;
mod page;
mod reindex;
mod search;
mod session;
mod source;
mod status;

pub use doctor::{doctor, DoctorCheck, DoctorReport};
pub use envelope::{drop_keys, envelope, mcp_envelope, prune_nulls, prune_nulls_deep, tabulate};
pub use graph::{
    bfs_rows, impact, path_rows, relationship_anchor, relationship_anchor_is_target,
    relationship_row, relationship_row_compact, relationships, subject_anchor, trace, unresolved,
    unresolved_row, unresolved_targets, RelKind, UnresolvedFilter,
};
pub use page::Page;
pub use reindex::reindex;
pub use search::{get_symbol, routes, search, SearchInput, SymbolDetail};
pub use session::Session;
pub use source::{
    contained_path, indexed_file_hash, source_slice, SliceLimits, SourceSlice, MAX_CTX_LINES,
};
pub use status::{overview, status, OverviewData, StatusData};

pub(crate) use doctor::engine_checks;
pub(crate) use session::pending_warning;
