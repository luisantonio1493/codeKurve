//! Symbol lookups by id, name and qualified name.

use std::collections::HashMap;

use codekurve_core::{FrameworkRole, SourceSpan};
use rusqlite::{params, Connection, OptionalExtension, Row};

use super::ids::file_id;
use super::model::{StoredSymbol, SymbolCandidate};
use super::sql::{placeholders, strings_in_chunks, ID_CHUNK};
use crate::error::Result;

/// Column list for a [`StoredSymbol`] row. Pair it with [`SYMBOL_FROM`] and
/// read it back with [`map_stored`].
pub(super) const SYMBOL_COLUMNS: &str = "s.id, s.name, s.qualified_name, s.kind, s.language,
     f.relative_path, s.start_byte, s.end_byte, s.start_line, s.start_column,
     s.end_line, s.end_column, s.visibility, s.is_partial, s.is_record, s.roles";

/// `FROM` clause matching [`SYMBOL_COLUMNS`].
pub(super) const SYMBOL_FROM: &str = "FROM symbols s JOIN files f ON f.id = s.file_id";

/// Every currently stored symbol id owned by one of `relative_paths`. These
/// are the "old" ids a changed or deleted file's symbols held before a batch,
/// needed as the `target_symbol_ids` input to `dependents_by_target_symbol`.
/// `file_id` is deterministic, so no path-to-id join is needed.
pub fn symbol_ids_for_files(
    conn: &Connection,
    project_id: &str,
    relative_paths: &[String],
) -> Result<Vec<String>> {
    if relative_paths.is_empty() {
        return Ok(Vec::new());
    }
    let file_ids: Vec<String> = relative_paths
        .iter()
        .map(|p| file_id(project_id, p))
        .collect();
    strings_in_chunks(
        conn,
        project_id,
        "SELECT id FROM symbols WHERE project_id = ? AND file_id",
        &file_ids,
    )
}

/// Every stored symbol id for a set of `(relative_path, qualified_name)`
/// pairs. This resolves a batch's edges that target a baseline symbol: a file
/// outside the batch, not re-parsed, so it has no freshly computed id. One
/// query per pair, because the pair count is bounded by the batch's own edge
/// count, not by project size.
pub fn symbol_ids_by_qualified_names(
    conn: &Connection,
    project_id: &str,
    pairs: &[(String, String)],
) -> Result<HashMap<(String, String), String>> {
    let mut out = HashMap::new();
    if pairs.is_empty() {
        return Ok(out);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
         WHERE s.project_id = ?1 AND f.relative_path = ?2 AND s.qualified_name = ?3",
    )?;
    for (file, qualified_name) in pairs {
        let id = stmt
            .query_row(params![project_id, file, qualified_name], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        if let Some(id) = id {
            out.insert((file.clone(), qualified_name.clone()), id);
        }
    }
    Ok(out)
}

/// Every symbol named `name`, for CLI bare-name ambiguity handling. The graph
/// query commands need the `id` to turn `--symbol-name` into a concrete
/// `--symbol-id`, or to list the candidates when there is more than one.
pub fn find_candidates_by_name(
    conn: &Connection,
    project_id: &str,
    name: &str,
) -> Result<Vec<SymbolCandidate>> {
    let mut stmt = conn.prepare_cached(
        "SELECT s.id, s.qualified_name, s.kind, f.relative_path
         FROM symbols s
         JOIN files f ON f.id = s.file_id
         WHERE s.project_id = ?1 AND s.name = ?2
         ORDER BY s.qualified_name",
    )?;
    let rows = stmt.query_map(params![project_id, name], |row| {
        Ok(SymbolCandidate {
            id: row.get(0)?,
            qualified_name: row.get(1)?,
            kind: row.get(2)?,
            relative_path: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Exact-name lookup for the `symbol` command.
pub fn find_by_name(conn: &Connection, project_id: &str, name: &str) -> Result<Vec<StoredSymbol>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {SYMBOL_COLUMNS} {SYMBOL_FROM}
         WHERE s.project_id = ?1 AND s.name = ?2
         ORDER BY f.relative_path, s.start_byte"
    ))?;
    let rows = stmt.query_map(params![project_id, name], map_stored)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One symbol by its storage id. `None` when the id does not resolve, which
/// is not an error: the caller decides whether that is a hard failure. The
/// lookup is scoped to `project_id`, so an id from another project sharing the
/// same database file does not resolve.
pub fn find_symbol_by_id(
    conn: &Connection,
    project_id: &str,
    id: &str,
) -> Result<Option<StoredSymbol>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {SYMBOL_COLUMNS} {SYMBOL_FROM}
         WHERE s.id = ?1 AND s.project_id = ?2"
    ))?;
    Ok(stmt
        .query_row(params![id, project_id], map_stored)
        .optional()?)
}

/// Many symbols by storage id, in one chunked lookup per [`ID_CHUNK`] ids.
/// Duplicate ids collapse, and ids unknown to `project_id` are simply absent.
pub fn find_symbols_by_ids(
    conn: &Connection,
    project_id: &str,
    ids: &[&str],
) -> Result<HashMap<String, StoredSymbol>> {
    let mut unique: Vec<&str> = ids.to_vec();
    unique.sort_unstable();
    unique.dedup();

    let mut found = HashMap::with_capacity(unique.len().min(ID_CHUNK));
    for chunk in unique.chunks(ID_CHUNK) {
        let sql = format!(
            "SELECT {SYMBOL_COLUMNS} {SYMBOL_FROM}
             WHERE s.project_id = ? AND s.id IN ({})",
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let binds = std::iter::once(project_id).chain(chunk.iter().copied());
        let rows = stmt.query_map(rusqlite::params_from_iter(binds), map_stored)?;
        for row in rows {
            let symbol = row?;
            found.insert(symbol.id.clone(), symbol);
        }
    }
    Ok(found)
}

/// Reads one row shaped by [`SYMBOL_COLUMNS`].
pub(super) fn map_stored(row: &Row) -> rusqlite::Result<StoredSymbol> {
    Ok(StoredSymbol {
        id: row.get(0)?,
        name: row.get(1)?,
        qualified_name: row.get(2)?,
        kind: row.get(3)?,
        language: row.get(4)?,
        relative_path: row.get(5)?,
        span: SourceSpan {
            start_byte: row.get::<_, i64>(6)? as usize,
            end_byte: row.get::<_, i64>(7)? as usize,
            start_line: row.get::<_, i64>(8)? as usize,
            start_column: row.get::<_, i64>(9)? as usize,
            end_line: row.get::<_, i64>(10)? as usize,
            end_column: row.get::<_, i64>(11)? as usize,
        },
        visibility: row.get(12)?,
        is_partial: row.get(13)?,
        is_record: row.get(14)?,
        roles: parse_roles(&row.get::<_, String>(15)?),
    })
}

/// Reverse of the comma-joined `symbols.roles` column, where each token is
/// `FrameworkRole::as_str`. An empty string gives an empty `Vec`. An
/// unrecognized token is skipped rather than erroring. Every stored value was
/// written by `as_str`, so this is unreachable in practice.
fn parse_roles(s: &str) -> Vec<FrameworkRole> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',')
        .filter_map(|token| match token {
            "controller" => Some(FrameworkRole::Controller),
            "route" => Some(FrameworkRole::Route),
            "service" => Some(FrameworkRole::Service),
            "repository" => Some(FrameworkRole::Repository),
            "component" => Some(FrameworkRole::Component),
            "decorator" => Some(FrameworkRole::Decorator),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;
    use codekurve_core::{FrameworkRole, SymbolKind};

    #[test]
    fn find_symbol_by_id_is_scoped_to_the_project() {
        let conn = seed();
        let pid = project_id(&conn);
        let id = search(&conn, &pid, "MemberService", 50).unwrap()[0]
            .id
            .clone();

        assert!(find_symbol_by_id(&conn, &pid, &id).unwrap().is_some());
        assert!(find_symbol_by_id(&conn, "other-project", &id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn find_symbols_by_ids_batches_dedupes_and_scopes_to_the_project() {
        let conn = seed();
        let pid = project_id(&conn);
        let id = search(&conn, &pid, "MemberService", 50).unwrap()[0]
            .id
            .clone();

        // Past SQLite's bound-variable limit: only chunking keeps this working.
        let mut ids: Vec<&str> = (0..40_000).map(|_| "missing-id").collect();
        ids.push(&id);
        ids.push(&id);

        let found = find_symbols_by_ids(&conn, &pid, &ids).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[&id].name, "MemberService");
        assert!(find_symbols_by_ids(&conn, "other-project", &ids)
            .unwrap()
            .is_empty());
        assert!(find_symbols_by_ids(&conn, &pid, &[]).unwrap().is_empty());
    }

    #[test]
    fn find_by_name_exact() {
        let conn = seed();
        let pid = project_id(&conn);
        let hits = find_by_name(&conn, &pid, "findMember").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, "function");
    }

    /// `insert_file_and_symbols` → `parse_roles` for a symbol carrying 2+
    /// roles, written out of order with a duplicate.
    #[test]
    fn roles_round_trip_sorted_and_deduped() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let mut sym = symbol("WidgetService", SymbolKind::Class, 0);
        sym.roles = vec![
            FrameworkRole::Service,
            FrameworkRole::Component,
            FrameworkRole::Service,
        ];
        let files = vec![FileInput {
            relative_path: "src/widget.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![sym],
        }];
        reindex(&mut conn, &project, &files, &[], &[]).unwrap();

        let hits = find_by_name(&conn, &project, "WidgetService").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].roles,
            vec![FrameworkRole::Service, FrameworkRole::Component],
            "roles sorted (derive order) and deduped on write"
        );

        let roles_text: String = conn
            .query_row(
                "SELECT roles FROM symbols WHERE name = 'WidgetService'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(roles_text, "service,component");
    }

    /// (needed to resolve `--symbol-name` before a graph query), never just
    /// the first match.
    #[test]
    fn find_candidates_by_name_lists_every_match() {
        let (conn, pid, interface, ..) = seed_graph();
        let hits = find_candidates_by_name(&conn, &pid, "IMemberService").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, interface);
        assert_eq!(hits[0].qualified_name, "src/member.ts::IMemberService");
    }
}
