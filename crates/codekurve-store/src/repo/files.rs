//! File-level metadata for change detection: what storage believes about each
//! tracked file before the filesystem is walked.

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

/// Per-file metadata for change detection: the stored size, hash and mtime to
/// compare against the file on disk.
#[derive(Debug, Clone)]
pub struct StoredFileMeta {
    pub size_bytes: u64,
    pub content_hash: Option<String>,
    pub modified_ns: Option<i64>,
}

/// Every tracked file's change-detection metadata, keyed by relative path. This
/// is the single read of "what storage believes" before change detection walks
/// the filesystem.
pub fn file_snapshot(
    conn: &Connection,
    project_id: &str,
) -> Result<HashMap<String, StoredFileMeta>> {
    let mut stmt = conn.prepare_cached(
        "SELECT relative_path, size_bytes, content_hash, modified_ns
         FROM files WHERE project_id = ?1",
    )?;
    let rows = stmt.query_map(params![project_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            StoredFileMeta {
                size_bytes: row.get::<_, i64>(1)? as u64,
                content_hash: row.get(2)?,
                modified_ns: row.get(3)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

/// Refreshes the stored mtime of files whose bytes did not change, so the
/// size and mtime fast path applies to them again.
pub fn touch_files(conn: &Connection, project_id: &str, files: &[(&str, i64)]) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "UPDATE files SET modified_ns = ?1 WHERE project_id = ?2 AND relative_path = ?3",
    )?;
    for (path, modified_ns) in files {
        stmt.execute(params![modified_ns, project_id, path])?;
    }
    Ok(())
}

/// The `content_hash` a file had when it was last indexed. `None` when the
/// file is not indexed or no hash was stored. A reader of live source compares
/// it with [`super::content_hash`] of the current bytes. A mismatch means the
/// stored spans no longer describe the file, even when the file is still long
/// enough to slice.
pub fn indexed_content_hash(
    conn: &Connection,
    project_id: &str,
    relative_path: &str,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT content_hash FROM files WHERE project_id = ?1 AND relative_path = ?2",
            params![project_id, relative_path],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}
