//! Project registration and the analyzer-version stamp.

use rusqlite::{params, Connection, OptionalExtension};

use super::ids::hash_id;
use super::sql::now_ts;
use crate::error::Result;

/// Register or update a project by its canonical root path. Returns its id.
pub fn upsert_project(
    conn: &Connection,
    name: &str,
    root_path: &str,
    config_hash: &str,
) -> Result<String> {
    let id = hash_id("prj", root_path);
    let ts = now_ts();
    conn.execute(
        "INSERT INTO projects(id, name, root_path, config_hash, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(root_path) DO UPDATE SET
             name = excluded.name,
             config_hash = excluded.config_hash,
             updated_at = excluded.updated_at",
        params![id, name, root_path, config_hash, ts],
    )?;
    let id = conn.query_row(
        "SELECT id FROM projects WHERE root_path = ?1",
        params![root_path],
        |row| row.get(0),
    )?;
    Ok(id)
}

/// Look up a project id by its canonical root path. `None` when no project is
/// registered for that path; a database error is returned, not swallowed.
pub fn find_project(conn: &Connection, root_path: &str) -> Result<Option<String>> {
    let id = conn
        .query_row(
            "SELECT id FROM projects WHERE root_path = ?1",
            params![root_path],
            |row| row.get(0),
        )
        .optional()?;
    Ok(id)
}

/// The `codekurve` binary version that last fully indexed this project, or
/// `None` for a never-indexed project or one migrated from a schema before
/// `analyzer_version` existed. `commands::index` and `watch::reconcile` read
/// it to decide whether a version bump (new extraction logic, same source
/// files) needs a forced full reindex. File content alone cannot signal that.
pub fn analyzer_version(conn: &Connection, project_id: &str) -> Result<Option<String>> {
    let version = conn.query_row(
        "SELECT analyzer_version FROM projects WHERE id = ?1",
        params![project_id],
        |row| row.get(0),
    )?;
    Ok(version)
}

/// Stamps the current build's version onto a project after it has been fully
/// (re)indexed. See [`analyzer_version`].
pub fn set_analyzer_version(conn: &Connection, project_id: &str, version: &str) -> Result<()> {
    conn.execute(
        "UPDATE projects SET analyzer_version = ?1 WHERE id = ?2",
        params![version, project_id],
    )?;
    Ok(())
}
