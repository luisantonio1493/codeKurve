//! The shared change-detection and apply engine behind `index`, `watch` and MCP
//! reindex. [`detect`] classifies files against the stored snapshot and
//! [`apply_batch`] writes the result. A full sweep passes no filter; a watch
//! batch passes its paths. Both go through the same code.

mod analyze;
mod apply;
mod dependents;
mod detect;
mod report;

use std::path::Path;
use std::sync::Arc;

use codekurve_analysis::discovery::{DiscoveredFile, DiscoveryOptions};
use codekurve_analysis::resolve::TsconfigAliases;

pub use analyze::StableRead;
#[cfg(test)]
pub(crate) use analyze::READ_LOG;
pub use apply::apply_batch;
pub(crate) use apply::refresh_planner_stats;
pub use detect::{detect, detect_with_outside_root, DetectError};
pub use report::{warn_outside_root, warn_unverified};

/// One file's classification against the stored snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum FileChange {
    /// Present on disk and not stored.
    Created(DiscoveredFile),
    /// Content changed. Carries the bytes `detect` already read and hashed, so
    /// `apply_batch` analyzes that same read instead of reading the file again.
    Modified(DiscoveredFile, Arc<StableRead>),
    /// Stored, and no longer on disk.
    Deleted {
        /// Root-relative path of the removed file.
        relative_path: String,
    },
    /// The mtime moved but the bytes did not. Nothing needs re-indexing, only
    /// the stored mtime to refresh, so the fast path applies next time.
    Touched {
        /// Root-relative path of the file.
        relative_path: String,
        /// The new modification time, in nanoseconds since the Unix epoch.
        modified_ns: i64,
    },
    /// A stored file the engine could not inspect (unreadable directory or
    /// file). Its rows are kept, but the index cannot be called verified.
    Unverified {
        /// Root-relative path of the file.
        relative_path: String,
    },
}

/// Everything `apply_batch` needs beyond `changes` itself.
pub struct IndexContext<'a> {
    /// Canonical project root.
    pub root: &'a Path,
    /// Stored project identifier.
    pub project_id: &'a str,
    /// Resolved `tsconfig` path aliases.
    pub aliases: &'a TsconfigAliases,
    /// Discovery settings, including the file-count cap.
    pub options: &'a DiscoveryOptions,
    /// Changed-file share above which a batch falls back to a full reindex.
    /// Read from `[index.watch]`, so `index` and `watch` share one source of truth.
    pub full_reindex_threshold_pct: u32,
}

/// Summary of one `apply_batch` call, for the summary line `index` and `watch` print.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BatchOutcome {
    /// Files written to the index by this batch.
    pub files_changed: usize,
    /// Files removed from the index by this batch.
    pub files_deleted: usize,
    /// Whether the batch took the full-reindex path.
    pub fell_back_to_full_reindex: bool,
    /// Indexed files that could not be read or walked this time. Their rows
    /// were kept and the index is left marked stale until they can be read.
    pub unverified: usize,
}

#[cfg(test)]
mod test_support;
