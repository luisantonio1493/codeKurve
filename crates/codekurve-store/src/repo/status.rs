//! Freshness metadata (`index_state`) and index counts for `status`, `doctor`
//! and the per-call stale warning.

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::sql::exec;
use crate::error::Result;

/// Publishes a batch's pending count before its data writes. An interrupted
/// run then honestly reports staleness until
/// [`mark_verified`] commits.
pub fn set_pending_files(tx: &Transaction, project_id: &str, ts: &str, count: i64) -> Result<()> {
    exec(
        tx,
        "INSERT INTO index_state(project_id, pending_files, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(project_id) DO UPDATE SET
             pending_files = excluded.pending_files,
             updated_at = excluded.updated_at",
        params![project_id, count, ts],
    )?;
    Ok(())
}

/// Clears the pending count and stamps `last_verified_at`. Call it inside the same transaction as the batch's data writes, never in a
/// separate one, so freshness metadata and data cannot disagree.
pub fn mark_verified(tx: &Transaction, project_id: &str, ts: &str) -> Result<()> {
    exec(
        tx,
        "INSERT INTO index_state(project_id, pending_files, last_verified_at, updated_at)
         VALUES (?1, 0, ?2, ?2)
         ON CONFLICT(project_id) DO UPDATE SET
             pending_files = 0,
             last_verified_at = excluded.last_verified_at,
             updated_at = excluded.updated_at",
        params![project_id, ts],
    )?;
    Ok(())
}

/// Count of tracked files. Cheap compared with a full row read, so it can size
/// the oversized-batch fallback threshold.
pub fn count_files(conn: &Connection, project_id: &str) -> Result<usize> {
    count_where(
        conn,
        "SELECT COUNT(*) FROM files WHERE project_id = ?1",
        project_id,
    )
}

/// Counts plus stored freshness metadata, read without a filesystem walk.
/// `last_verified_at` and `pending_files` default to "never verified" and `0`
/// when `index_state` has no row yet.
pub struct IndexStatus {
    pub files: usize,
    pub symbols: usize,
    pub relationships: usize,
    /// Relationships whose `confidence = 'unresolved'`. This is a different
    /// count from the `unresolved_references` table, which holds references
    /// that never became a `relationships` row at all.
    pub relationships_unresolved: usize,
    pub pending_files: i64,
    pub last_verified_at: Option<String>,
}

/// Just the stored pending-file count (`0` when `index_state` has no row).
/// Every MCP tool call reads it for its stale warning, so it must stay a
/// single-row lookup. [`index_status`]'s full-table counts cost tens of
/// milliseconds per call on a 10k-file project.
pub fn pending_files(conn: &Connection, project_id: &str) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT pending_files FROM index_state WHERE project_id = ?1",
            params![project_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// Full status snapshot for `project_id`. See [`IndexStatus`].
pub fn index_status(conn: &Connection, project_id: &str) -> Result<IndexStatus> {
    let (pending_files, last_verified_at) = conn
        .query_row(
            "SELECT pending_files, last_verified_at FROM index_state WHERE project_id = ?1",
            params![project_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?
        .unwrap_or((0, None));
    Ok(IndexStatus {
        files: count_files(conn, project_id)?,
        symbols: count_where(conn, "SELECT COUNT(*) FROM symbols WHERE project_id = ?1", project_id)?,
        relationships: count_where(
            conn,
            "SELECT COUNT(*) FROM relationships WHERE project_id = ?1",
            project_id,
        )?,
        relationships_unresolved: count_where(
            conn,
            "SELECT COUNT(*) FROM relationships WHERE project_id = ?1 AND confidence = 'unresolved'",
            project_id,
        )?,
        pending_files,
        last_verified_at,
    })
}

/// Per-language file counts for `project_overview`. `files.language` is
/// nullable (parse failures and unrecognized extensions), so those files are
/// grouped under `"unknown"` rather than dropped.
pub fn language_breakdown(conn: &Connection, project_id: &str) -> Result<Vec<(String, usize)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT COALESCE(language, 'unknown') AS lang, COUNT(*)
         FROM files
         WHERE project_id = ?1
         GROUP BY lang
         ORDER BY COUNT(*) DESC, lang",
    )?;
    let rows = stmt.query_map(params![project_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Runs a `SELECT COUNT(*) ... WHERE project_id = ?1`-shaped query.
fn count_where(conn: &Connection, sql: &str, project_id: &str) -> Result<usize> {
    let count: i64 = conn.query_row(sql, params![project_id], |row| row.get(0))?;
    Ok(count as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;

    #[test]
    fn pending_files_matches_index_status() {
        let conn = seed();
        let pid = project_id(&conn);
        conn.execute(
            "UPDATE index_state SET pending_files = 3 WHERE project_id = ?1",
            params![pid],
        )
        .unwrap();

        assert_eq!(pending_files(&conn, &pid).unwrap(), 3);
        assert_eq!(
            pending_files(&conn, &pid).unwrap(),
            index_status(&conn, &pid).unwrap().pending_files
        );
        assert_eq!(pending_files(&conn, "unknown-project").unwrap(), 0);
    }

    #[test]
    fn pending_files_reads_index_state_and_defaults_to_zero() {
        let conn = db::open_in_memory().unwrap();
        let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        assert_eq!(pending_files(&conn, &pid).unwrap(), 0);

        let mut conn = conn;
        let tx = conn.transaction().unwrap();
        set_pending_files(&tx, &pid, &now_ts(), 3).unwrap();
        tx.commit().unwrap();
        assert_eq!(pending_files(&conn, &pid).unwrap(), 3);
        assert_eq!(index_status(&conn, &pid).unwrap().pending_files, 3);
    }
}
