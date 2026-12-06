//! `status` and `overview`: index counts and the per-language breakdown.

use codekurve_store::migrations;
use codekurve_store::repo::{self, StoredRelationship};

use super::search::routes;
use super::session::Session;
use crate::commands::CommandError;

/// `codekurve status`'s data, plus the degraded (`NotIndexed`) shape a
/// missing index reports instead of failing.
pub struct StatusData {
    /// Index schema version.
    pub schema_version: i64,
    /// Indexed file count.
    pub files: usize,
    /// Indexed symbol count.
    pub symbols: usize,
    /// Resolved relationship count.
    pub relationships: usize,
    /// Relationships that could not be resolved to a target.
    pub relationships_unresolved: usize,
    /// Files waiting to be re-indexed.
    pub pending_files: i64,
    /// Time of the last verified index run, when one exists.
    pub last_verified_at: Option<String>,
    /// True when the index is behind the source tree.
    pub stale: bool,
}

/// Backs the `codekurve_project_status` MCP tool. `commands::status` keeps its own
/// independent, fatal-on-missing preamble unchanged.
pub fn status(s: &Session) -> Result<StatusData, CommandError> {
    match s {
        Session::Indexed {
            conn, project_id, ..
        } => {
            let st = repo::index_status(conn, project_id)
                .map_err(|e| CommandError::from(e.to_string()))?;
            let schema_version =
                migrations::current_version(conn).map_err(|e| CommandError::from(e.to_string()))?;
            Ok(StatusData {
                schema_version,
                files: st.files,
                symbols: st.symbols,
                relationships: st.relationships,
                relationships_unresolved: st.relationships_unresolved,
                pending_files: st.pending_files,
                last_verified_at: st.last_verified_at,
                stale: st.pending_files > 0,
            })
        }
        Session::NotIndexed { .. } => Ok(StatusData {
            schema_version: 0,
            files: 0,
            symbols: 0,
            relationships: 0,
            relationships_unresolved: 0,
            pending_files: 0,
            last_verified_at: None,
            stale: true,
        }),
    }
}

/// `project_overview`'s data: counts
/// plus a per-language file breakdown, nothing else until an agent-usage
/// need appears.
pub struct OverviewData {
    /// Indexed file count.
    pub files: usize,
    /// Indexed symbol count.
    pub symbols: usize,
    /// Resolved relationship count.
    pub relationships: usize,
    /// Per-language counts.
    pub languages: Vec<(String, usize)>,
    /// Entry-point relationships listed for the overview.
    pub entry_points: Vec<StoredRelationship>,
}

/// Builds the `project_overview` data for an indexed project.
pub fn overview(s: &Session) -> Result<OverviewData, CommandError> {
    match s {
        Session::Indexed {
            conn, project_id, ..
        } => {
            let st = repo::index_status(conn, project_id)
                .map_err(|e| CommandError::from(e.to_string()))?;
            let languages = repo::language_breakdown(conn, project_id)
                .map_err(|e| CommandError::from(e.to_string()))?;
            let entry_points = routes(s, None, 20, None)?.rows;
            Ok(OverviewData {
                files: st.files,
                symbols: st.symbols,
                relationships: st.relationships,
                languages,
                entry_points,
            })
        }
        Session::NotIndexed { .. } => Ok(OverviewData {
            files: 0,
            symbols: 0,
            relationships: 0,
            languages: Vec::new(),
            entry_points: Vec::new(),
        }),
    }
}
