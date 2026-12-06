//! The `Session`: a project resolved once per command or MCP connection,
//! either indexed or degraded to `NotIndexed` when no index run exists yet.

use std::path::{Path, PathBuf};

use codekurve_core::Config;
use codekurve_store::{db, repo, Connection};

use crate::commands::{self, CommandError};

/// A project resolved once per session: `Indexed`
/// for the common case, `NotIndexed` when the project root/config are valid
/// but no completed index run exists yet — status/doctor/overview answer
/// degraded from this variant (MCP never auto-indexes, never hard-fails the
/// connection); the six graph-query commands plus `search`/`get_symbol`
/// still require `Indexed` (see [`Session::indexed`]) and fail exactly like
/// today's `require_indexed_project` did.
#[derive(Debug)]
pub enum Session {
    /// Project with an index run on record.
    Indexed {
        /// Project root directory.
        root: PathBuf,
        /// Parsed project configuration.
        config: Config,
        /// Open connection to the index database.
        conn: Connection,
        /// Project id in the index database.
        project_id: String,
    },
    /// Project config is valid but no index run has completed.
    NotIndexed {
        /// Project root directory.
        root: PathBuf,
        /// Parsed project configuration.
        config: Config,
        /// Why the index is unavailable.
        reason: String,
    },
}

impl Session {
    /// Fatal (`Err`, code 4) only when the project root/config can't be
    /// resolved. Callers that need [`Session::indexed`], but opening the session itself no
    /// longer fails just because the DB/project row is missing.
    pub fn open(root: &Path) -> Result<Self, CommandError> {
        let (root, config) = commands::load_project_config(root)?;
        match commands::open_project_index(&root, &config) {
            Ok((conn, project_id)) => Ok(Session::Indexed {
                root,
                config,
                conn,
                project_id,
            }),
            Err(e) => Ok(Session::NotIndexed {
                root,
                config,
                reason: e.message,
            }),
        }
    }

    /// Make the session's connection refuse writes — for servers that never
    /// reindex. A `NotIndexed` session has no connection and stays as is.
    pub fn set_read_only(&mut self) -> Result<(), CommandError> {
        if let Session::Indexed { conn, .. } = self {
            db::set_read_only(conn).map_err(|e| CommandError::from(e.to_string()))?;
        }
        Ok(())
    }

    /// Project root directory.
    pub fn root(&self) -> &Path {
        match self {
            Session::Indexed { root, .. } | Session::NotIndexed { root, .. } => root,
        }
    }

    /// Parsed project configuration.
    pub fn config(&self) -> &Config {
        match self {
            Session::Indexed { config, .. } | Session::NotIndexed { config, .. } => config,
        }
    }

    /// The connection/project id pair every graph-query/search/get_symbol
    /// function needs. `NotIndexed` becomes the same code-4 `CommandError`
    /// `require_indexed_project` used to produce, with the exact same
    /// message — CLI behavior for these commands is unchanged.
    pub(crate) fn indexed(&self) -> Result<(&Connection, &str), CommandError> {
        match self {
            Session::Indexed {
                conn, project_id, ..
            } => Ok((conn, project_id)),
            Session::NotIndexed { reason, .. } => Err(CommandError {
                code: 4,
                message: reason.clone(),
            }),
        }
    }

    /// Single stale-source: one wording feeds both
    /// `commands::warn_if_stale` (CLI stderr, via [`pending_warning`]) and
    /// every MCP response's `warnings`. Empty for a freshly indexed,
    /// non-stale project; one entry for a stale index; one entry (the
    /// degraded reason) for `NotIndexed`.
    pub fn warnings(&self) -> Vec<String> {
        match self {
            Session::Indexed {
                conn, project_id, ..
            } => pending_warning(conn, project_id),
            Session::NotIndexed { reason, .. } => vec![reason.clone()],
        }
    }
}

/// The stale-index wording, computed once and reused by both
/// [`Session::warnings`] (Indexed case) and `commands::warn_if_stale`
/// directly — `search`/`symbol` don't build a full `Session`, so they call
/// this the same way `Session::warnings` does internally, instead of a
/// second copy of the pending-files check.
pub(crate) fn pending_warning(conn: &Connection, project_id: &str) -> Vec<String> {
    match repo::pending_files(conn, project_id) {
        Ok(pending) if pending > 0 => vec![format!(
            "index is stale ({pending} pending file(s)); run `codekurve index`"
        )],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_open_missing_config_is_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let err = Session::open(tmp.path()).unwrap_err();
        assert_eq!(err.code, 4);
    }

    /// Config present (`init` ran) but no `codekurve index` yet —
    /// `Session::open` succeeds, degraded (`NotIndexed`), not `Err`.
    #[test]
    fn session_open_missing_db_is_not_indexed() {
        let tmp = tempfile::tempdir().unwrap();
        codekurve_core::project::init(tmp.path()).unwrap();

        let session = Session::open(tmp.path()).unwrap();
        assert!(matches!(session, Session::NotIndexed { .. }));
        // The six graph-query commands still fail fatally (code 4) off this
        // degraded session — same behavior `require_indexed_project` gave.
        assert_eq!(session.indexed().unwrap_err().code, 4);
    }

    /// `Session::warnings` (the `Indexed` arm) and
    /// `commands::warn_if_stale`'s direct call both go through
    /// [`pending_warning`] — same connection, same project id, same vec.
    #[test]
    fn warnings_wording_identical_regardless_of_caller() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(
            tmp.path().join("src/a.ts"),
            "export function f(): void {}\n",
        )
        .unwrap();
        codekurve_core::project::init(tmp.path()).unwrap();

        let mut setup = commands::setup_index(tmp.path()).unwrap();
        let changes = crate::incremental::detect(
            &setup.conn,
            &setup.project_id,
            &setup.root,
            &setup.options,
            None,
            false,
        )
        .unwrap();
        let ctx = crate::incremental::IndexContext {
            root: &setup.root,
            project_id: &setup.project_id,
            aliases: &setup.aliases,
            options: &setup.options,
            full_reindex_threshold_pct: setup.config.index.watch.full_reindex_threshold_pct,
        };
        crate::incremental::apply_batch(&mut setup.conn, &ctx, &changes).unwrap();
        setup
            .conn
            .execute(
                "UPDATE index_state SET pending_files = 2 WHERE project_id = ?1",
                [&setup.project_id],
            )
            .unwrap();

        let session = Session::open(tmp.path()).unwrap();
        let via_session = session.warnings();
        let (conn, project_id) = session.indexed().unwrap();
        let via_free_fn = pending_warning(conn, project_id);
        assert_eq!(via_session, via_free_fn);
        assert_eq!(
            via_session,
            vec!["index is stale (2 pending file(s)); run `codekurve index`".to_string()]
        );
    }
    #[test]
    fn read_only_session_still_reads_but_refuses_writes() {
        let tmp = tempfile::tempdir().unwrap();
        codekurve_core::project::init(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("a.ts"), "export const a = 1;\n").unwrap();
        commands::index(tmp.path()).unwrap();

        let mut session = Session::open(tmp.path()).unwrap();
        session.set_read_only().unwrap();

        let (conn, project_id) = session.indexed().unwrap();
        assert!(repo::pending_files(conn, project_id).is_ok());
        let err = conn
            .execute("UPDATE index_state SET pending_files = 9", [])
            .unwrap_err();
        assert!(err.to_string().contains("readonly"), "{err}");
    }
}
