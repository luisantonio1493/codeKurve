//! Command implementations behind the `codekurve` CLI and the MCP server. The
//! binary is the composition root: it loads config, drives discovery and
//! extraction (`codekurve-analysis`), and persists and queries through
//! `codekurve-store`.

mod doctor;
mod graph;
mod indexing;
mod lookup;
mod mapping;
mod render;
mod search;
mod setup;
mod tsconfig;

pub use doctor::doctor;
pub use graph::QueryArgs;
pub use graph::{callees, callers, impact, implementations, references, trace, unresolved};
pub use indexing::{index, status};
pub use render::truncation_reason_str;
pub use search::{search, symbol};
pub use setup::warn_elevated_settings;

pub(crate) use graph::bfs_caps;
pub(crate) use lookup::{parse_confidence, resolve_symbol};
pub(crate) use mapping::{
    build_file_inputs, build_relationships, build_unresolved, project_baseline, FileMeta,
};
pub(crate) use setup::{
    analysis_fingerprint, analyzer_version_changed, load_project_config, open_project_index,
    setup_index, IndexSetup,
};

/// A CLI-facing failure carrying its exit code. Code 1 is a generic failure,
/// code 4 means no completed index run exists, and code 6 means a bare name
/// matched more than one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError {
    /// Process exit code for this failure.
    pub code: u8,
    /// Human-readable message, printed to stderr.
    pub message: String,
}

impl From<String> for CommandError {
    fn from(message: String) -> Self {
        Self { code: 1, message }
    }
}
