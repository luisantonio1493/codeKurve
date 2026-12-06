//! Relationship queries: who references, calls, implements or routes to a
//! symbol, with pagination and a minimum-confidence filter applied in SQL.

use std::collections::HashMap;

use codekurve_core::{Confidence, RelationshipKind};
use rusqlite::types::Value;
use rusqlite::{Connection, Row};

use super::model::{PageRequest, Paged, StoredRelationship};
use super::sql::{escape_like, fetch_page, placeholders, ID_CHUNK};
use crate::error::Result;

/// Columns every relationship listing returns, in the order [`map_relationship`]
/// reads them.
const RELATIONSHIP_COLUMNS: &str =
    "r.source_symbol_id, src.qualified_name, r.target_symbol_id, tgt.qualified_name,
     r.target_external, r.kind, r.provenance, r.confidence, r.start_line, r.start_column,
     src_file.relative_path, r.reason";

/// Joins shared by every relationship listing. The target side is a LEFT JOIN
/// because `target_external` edges have no target symbol.
const RELATIONSHIP_JOINS: &str = "FROM relationships r
     JOIN symbols src ON src.id = r.source_symbol_id
     JOIN files src_file ON src_file.id = src.file_id
     LEFT JOIN symbols tgt ON tgt.id = r.target_symbol_id";

/// All relationships that target `symbol_id`, of any kind: "who references
/// this symbol".
pub fn references(
    conn: &Connection,
    project_id: &str,
    symbol_id: &str,
    min_confidence: Option<Confidence>,
    page: PageRequest,
) -> Result<Paged<StoredRelationship>> {
    query_relationships(
        conn,
        "target_symbol_id",
        project_id,
        symbol_id,
        &[],
        min_confidence,
        page,
    )
}

/// Call sites that call `symbol_id` (`kind = calls`, target = the callee).
pub fn callers(
    conn: &Connection,
    project_id: &str,
    symbol_id: &str,
    min_confidence: Option<Confidence>,
    page: PageRequest,
) -> Result<Paged<StoredRelationship>> {
    query_relationships(
        conn,
        "target_symbol_id",
        project_id,
        symbol_id,
        &[RelationshipKind::Calls],
        min_confidence,
        page,
    )
}

/// Calls made by `symbol_id` (`kind = calls`, source = the caller).
pub fn callees(
    conn: &Connection,
    project_id: &str,
    symbol_id: &str,
    min_confidence: Option<Confidence>,
    page: PageRequest,
) -> Result<Paged<StoredRelationship>> {
    query_relationships(
        conn,
        "source_symbol_id",
        project_id,
        symbol_id,
        &[RelationshipKind::Calls],
        min_confidence,
        page,
    )
}

/// Symbols that `implements` or `inherits`/`extends` `symbol_id`.
pub fn implementations(
    conn: &Connection,
    project_id: &str,
    symbol_id: &str,
    min_confidence: Option<Confidence>,
    page: PageRequest,
) -> Result<Paged<StoredRelationship>> {
    query_relationships(
        conn,
        "target_symbol_id",
        project_id,
        symbol_id,
        &[RelationshipKind::Implements, RelationshipKind::Inherits],
        min_confidence,
        page,
    )
}

/// Framework route bindings, optionally narrowed by a verb or path substring.
/// Slashes are ignored in both the query and the stored route text, and `%`,
/// `_` and `\` match literally.
pub fn routes(
    conn: &Connection,
    project_id: &str,
    route_query: Option<&str>,
    page: PageRequest,
) -> Result<Paged<StoredRelationship>> {
    let query = route_query.unwrap_or("").trim_matches('/').to_lowercase();
    let pattern = format!("%{}%", escape_like(&query.replace('/', "")));
    let rows_sql = format!(
        "SELECT {RELATIONSHIP_COLUMNS} {RELATIONSHIP_JOINS}
         WHERE r.project_id = ? AND r.kind = 'handlesroute'
           AND LOWER(REPLACE(COALESCE(r.target_external, ''), '/', '')) LIKE ? ESCAPE '\\'
         ORDER BY r.target_external, src.qualified_name, r.rowid"
    );
    // A project declares a few hundred routes at most, so every match is read
    // and ranked here, then the page is cut.
    let mut all = conn
        .prepare_cached(&rows_sql)?
        .query_map(rusqlite::params![project_id, pattern], map_relationship)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !query.is_empty() {
        all.sort_by_key(|row| route_rank(row.target_external.as_deref().unwrap_or(""), &query));
    }
    let total = all.len();
    let rows = all
        .into_iter()
        .skip(page.offset)
        .take(page.limit.unwrap_or(usize::MAX))
        .collect();
    Ok(Paged { rows, total })
}

/// The routes each of `symbol_ids` handles (`"POST api/Register"`), keyed by
/// handler id, each list sorted. Handlers with no route are absent.
pub fn routes_by_handler(
    conn: &Connection,
    project_id: &str,
    symbol_ids: &[&str],
) -> Result<HashMap<String, Vec<String>>> {
    let mut unique: Vec<&str> = symbol_ids.to_vec();
    unique.sort_unstable();
    unique.dedup();
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in unique.chunks(ID_CHUNK) {
        let sql = format!(
            "SELECT source_symbol_id, target_external FROM relationships
             WHERE project_id = ? AND kind = 'handlesroute'
               AND target_external IS NOT NULL AND source_symbol_id IN ({})
             ORDER BY source_symbol_id, target_external",
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let binds = std::iter::once(project_id).chain(chunk.iter().copied());
        let rows = stmt.query_map(rusqlite::params_from_iter(binds), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (handler, route) = row?;
            let routes = found.entry(handler).or_default();
            if routes.last() != Some(&route) {
                routes.push(route);
            }
        }
    }
    Ok(found)
}

/// How well `route` (`"POST api/Register"`) matches `query` (lowercase, no
/// outer slashes); lower ranks first. The stable sort keeps the SQL order
/// within a rank.
fn route_rank(route: &str, query: &str) -> u8 {
    let route = route.to_lowercase();
    let path = route
        .split_once(' ')
        .map_or(route.as_str(), |(_, path)| path)
        .trim_matches('/');
    let segment = |s: &str| s == query;
    if route == query || path == query || path.rsplit('/').next().is_some_and(segment) {
        0
    } else if path.split('/').any(segment) {
        1
    } else if path.split('/').any(|s| s.starts_with(query)) {
        2
    } else {
        3
    }
}

/// Relative confidence ordering for `--min-confidence` filtering. Higher is
/// stricter, matching the declaration order of `Confidence`: Exact > High >
/// Medium > Low > Unresolved. It works on raw strings because stored rows read
/// `confidence` back as text. `pub(crate)` because `traverse.rs` reuses it to
/// filter BFS edges.
pub(crate) fn confidence_rank(s: &str) -> u8 {
    match s {
        "exact" => 4,
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0, // "unresolved" or unrecognized
    }
}

/// `AND r.confidence IN (...)` keeping every rank at or above `min`. This is
/// the SQL form of `confidence_rank(row) >= confidence_rank(min)`. It is empty
/// when `min` ranks 0, so every row passes, unrecognized values included.
fn confidence_filter(min: Option<Confidence>) -> String {
    let threshold = min.map_or(0, |m| confidence_rank(m.as_str()));
    if threshold == 0 {
        return String::new();
    }
    let kept: Vec<String> = ["exact", "high", "medium", "low"]
        .into_iter()
        .filter(|name| confidence_rank(name) >= threshold)
        .map(|name| format!("'{name}'"))
        .collect();
    format!(" AND r.confidence IN ({})", kept.join(","))
}

/// Shared query behind `references`, `callers`, `callees` and
/// `implementations`. It is one indexed SELECT. `column = ?` plus an optional
/// `kind IN (...)` hits `idx_relationships_source_kind` or
/// `idx_relationships_target_kind`. `min_confidence` and the page window are
/// applied in SQL. The ordering ends in `rowid`, so pages never overlap or skip
/// rows on ties.
fn query_relationships(
    conn: &Connection,
    column: &'static str,
    project_id: &str,
    symbol_id: &str,
    kinds: &[RelationshipKind],
    min_confidence: Option<Confidence>,
    page: PageRequest,
) -> Result<Paged<StoredRelationship>> {
    let kind_filter = if kinds.is_empty() {
        String::new()
    } else {
        format!(" AND r.kind IN ({})", placeholders(kinds.len()))
    };
    let filter = format!(
        "WHERE r.project_id = ? AND r.{column} = ?{kind_filter}{}",
        confidence_filter(min_confidence)
    );
    let rows_sql = format!(
        "SELECT {RELATIONSHIP_COLUMNS} {RELATIONSHIP_JOINS} {filter}
         ORDER BY r.start_line, r.rowid LIMIT ? OFFSET ?"
    );
    let count_sql = format!("SELECT COUNT(*) {RELATIONSHIP_JOINS} {filter}");

    let mut binds = vec![
        Value::from(project_id.to_string()),
        Value::from(symbol_id.to_string()),
    ];
    binds.extend(kinds.iter().map(|k| Value::from(k.as_str().to_string())));
    fetch_page(conn, &count_sql, &rows_sql, binds, page, map_relationship)
}

/// Reads one row shaped by [`RELATIONSHIP_COLUMNS`].
fn map_relationship(row: &Row) -> rusqlite::Result<StoredRelationship> {
    Ok(StoredRelationship {
        source_symbol_id: row.get(0)?,
        source_qualified_name: row.get(1)?,
        target_symbol_id: row.get(2)?,
        target_qualified_name: row.get(3)?,
        target_external: row.get(4)?,
        kind: row.get(5)?,
        provenance: row.get(6)?,
        confidence: row.get(7)?,
        start_line: row.get::<_, Option<i64>>(8)?.map(|v| v as u32),
        start_column: row.get::<_, Option<i64>>(9)?.map(|v| v as u32),
        source_relative_path: row.get(10)?,
        reason: row.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;
    use codekurve_core::{Confidence, Provenance, RelationshipKind};

    #[test]
    fn route_query_treats_like_wildcards_literally() {
        let (mut conn, pid, _interface, class, _function, _controller) = seed_graph();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let route = |path: &str| RelationshipInput {
            source_symbol_id: class.clone(),
            target_symbol_id: None,
            target_external: Some(path.to_string()),
            kind: RelationshipKind::HandlesRoute,
            provenance: Provenance::Extracted,
            confidence: Confidence::High,
            source_file_id: file_id.clone(),
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        };
        let relationships = vec![route("GET /a_b"), route("GET /axb"), route("GET /100%")];
        reindex(&mut conn, &pid, &graph_files(), &relationships, &[]).unwrap();

        let hits = |q: &str| {
            routes(&conn, &pid, Some(q), PageRequest::ALL)
                .unwrap()
                .total
        };
        assert_eq!(hits("a_b"), 1, "`_` must not match any character");
        assert_eq!(hits("%"), 1, "`%` must only match a literal percent sign");
        assert_eq!(hits("a"), 2);
    }

    /// (one Exact, one Low-confidence) both come back via `callers`, with
    /// confidence/provenance intact — and via `references`/`callees` from
    /// the other side of the same edges.
    #[test]
    fn callers_of_a_symbol() {
        let (mut conn, pid, interface, class, function, controller) = seed_graph();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();

        let relationships = vec![
            RelationshipInput {
                source_symbol_id: class.clone(),
                target_symbol_id: Some(interface.clone()),
                target_external: None,
                kind: RelationshipKind::Implements,
                provenance: Provenance::Extracted,
                confidence: Confidence::High,
                source_file_id: file_id.clone(),
                start_line: Some(1),
                start_column: Some(0),
                reason: None,
            },
            RelationshipInput {
                source_symbol_id: controller.clone(),
                target_symbol_id: Some(function.clone()),
                target_external: None,
                kind: RelationshipKind::Calls,
                provenance: Provenance::Extracted,
                confidence: Confidence::Exact,
                source_file_id: file_id.clone(),
                start_line: Some(5),
                start_column: Some(2),
                reason: None,
            },
            RelationshipInput {
                source_symbol_id: class.clone(),
                target_symbol_id: Some(function.clone()),
                target_external: None,
                kind: RelationshipKind::Calls,
                provenance: Provenance::Heuristic,
                confidence: Confidence::Low,
                source_file_id: file_id,
                start_line: Some(9),
                start_column: Some(2),
                reason: Some("ambiguous receiver".to_string()),
            },
        ];
        reindex(&mut conn, &pid, &graph_files(), &relationships, &[]).unwrap();

        let calls_to_function = callers(&conn, &pid, &function, None, PageRequest::ALL)
            .unwrap()
            .rows;
        assert_eq!(calls_to_function.len(), 2);
        assert!(calls_to_function.iter().all(|r| r.kind == "calls"));
        assert!(calls_to_function.iter().any(|r| r.confidence == "exact"));
        assert!(calls_to_function.iter().any(|r| r.confidence == "low"));

        let calls_from_controller = callees(&conn, &pid, &controller, None, PageRequest::ALL)
            .unwrap()
            .rows;
        assert_eq!(calls_from_controller.len(), 1);
        assert_eq!(calls_from_controller[0].confidence, "exact");

        let implementers = implementations(&conn, &pid, &interface, None, PageRequest::ALL)
            .unwrap()
            .rows;
        assert_eq!(implementers.len(), 1);
        assert_eq!(implementers[0].kind, "implements");
        assert_eq!(implementers[0].source_symbol_id, class);

        // `references` is kind-agnostic: the one edge targeting the
        // interface (Implements) comes back even though it's not a call.
        let refs_to_interface = references(&conn, &pid, &interface, None, PageRequest::ALL)
            .unwrap()
            .rows;
        assert_eq!(refs_to_interface.len(), 1);
        assert_eq!(refs_to_interface[0].kind, "implements");
    }

    /// only Exact/High callers, dropping the Low-confidence one.
    #[test]
    fn min_confidence_filter() {
        let (mut conn, pid, _interface, class, function, controller) = seed_graph();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let relationships = vec![
            RelationshipInput {
                source_symbol_id: controller,
                target_symbol_id: Some(function.clone()),
                target_external: None,
                kind: RelationshipKind::Calls,
                provenance: Provenance::Extracted,
                confidence: Confidence::Exact,
                source_file_id: file_id.clone(),
                start_line: Some(5),
                start_column: Some(2),
                reason: None,
            },
            RelationshipInput {
                source_symbol_id: class,
                target_symbol_id: Some(function.clone()),
                target_external: None,
                kind: RelationshipKind::Calls,
                provenance: Provenance::Heuristic,
                confidence: Confidence::Low,
                source_file_id: file_id,
                start_line: Some(9),
                start_column: Some(2),
                reason: Some("ambiguous receiver".to_string()),
            },
        ];
        reindex(&mut conn, &pid, &graph_files(), &relationships, &[]).unwrap();

        let filtered = callers(
            &conn,
            &pid,
            &function,
            Some(Confidence::High),
            PageRequest::ALL,
        )
        .unwrap()
        .rows;
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].confidence, "exact");
    }

    /// or names) are chunked, so they never exceed SQLite's bound-variable
    /// limit, and still find the real entries among the bogus ones.
    #[test]
    fn long_in_lists_are_chunked() {
        let (conn, pid) = seed_unresolved();
        let bogus =
            |prefix: &str| -> Vec<String> { (0..40_000).map(|i| format!("{prefix}{i}")).collect() };

        let mut paths = bogus("missing/");
        paths.push("src/member.ts".to_string());
        assert!(!symbol_ids_for_files(&conn, &pid, &paths)
            .unwrap()
            .is_empty());

        assert!(
            dependents_by_target_symbol(&conn, &pid, &bogus("sym-"), &[])
                .unwrap()
                .is_empty()
        );

        let mut texts = bogus("Nope");
        texts.push("ILogger".to_string());
        assert_eq!(
            dependents_by_unresolved_target(&conn, &pid, &texts).unwrap(),
            vec!["src/member.ts".to_string()]
        );
    }

    /// counts the filtered rows (not the page, not the unfiltered set).
    #[test]
    fn relationship_pages_are_cut_in_sql_and_total_counts_filtered_rows() {
        let (mut conn, pid, interface, class, function, controller) = seed_graph();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let call = |source: &str, confidence: Confidence, line: u32| RelationshipInput {
            source_symbol_id: source.to_string(),
            target_symbol_id: Some(function.clone()),
            target_external: None,
            kind: RelationshipKind::Calls,
            provenance: Provenance::Extracted,
            confidence,
            source_file_id: file_id.clone(),
            start_line: Some(line),
            start_column: Some(0),
            reason: None,
        };
        let relationships = vec![
            call(&controller, Confidence::Exact, 5),
            call(&interface, Confidence::High, 7),
            call(&class, Confidence::Low, 9),
        ];
        reindex(&mut conn, &pid, &graph_files(), &relationships, &[]).unwrap();

        let page = |min: Option<Confidence>, limit: Option<usize>, offset: usize| {
            let p = callers(&conn, &pid, &function, min, PageRequest { limit, offset }).unwrap();
            (
                p.rows.iter().map(|r| r.start_line).collect::<Vec<_>>(),
                p.total,
            )
        };
        assert_eq!(page(None, None, 0), (vec![Some(5), Some(7), Some(9)], 3));
        assert_eq!(page(None, Some(1), 1), (vec![Some(7)], 3));
        assert_eq!(page(Some(Confidence::High), Some(1), 0), (vec![Some(5)], 2));
        assert_eq!(page(Some(Confidence::High), Some(5), 1), (vec![Some(7)], 2));
        assert_eq!(page(Some(Confidence::High), Some(5), 9), (vec![], 2));
    }

    #[test]
    fn route_pages_are_cut_in_sql_with_the_filtered_total() {
        let (mut conn, pid, _interface, class, _function, _controller) = seed_graph();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let route = |path: &str| RelationshipInput {
            source_symbol_id: class.clone(),
            target_symbol_id: None,
            target_external: Some(path.to_string()),
            kind: RelationshipKind::HandlesRoute,
            provenance: Provenance::Extracted,
            confidence: Confidence::High,
            source_file_id: file_id.clone(),
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        };
        let relationships = vec![route("GET /a"), route("GET /b"), route("GET /c")];
        reindex(&mut conn, &pid, &graph_files(), &relationships, &[]).unwrap();

        let page = |query: Option<&str>, limit: Option<usize>, offset: usize| {
            let p = routes(&conn, &pid, query, PageRequest { limit, offset }).unwrap();
            (
                p.rows
                    .into_iter()
                    .filter_map(|r| r.target_external)
                    .collect::<Vec<_>>(),
                p.total,
            )
        };
        assert_eq!(
            page(None, Some(2), 1),
            (vec!["GET /b".to_string(), "GET /c".to_string()], 3)
        );
        assert_eq!(page(Some("b"), Some(2), 0), (vec!["GET /b".to_string()], 1));
        assert_eq!(page(None, Some(2), 3), (vec![], 3));
    }

    /// Without statistics SQLite takes `(project_id, kind)` for a by-target
    /// relationship lookup (every edge of that kind in the project); with
    /// them it seeks by target. The FTS search drives from the FTS hits with
    /// or without statistics. Both queries mirror `query_relationships` and
    /// `search`.
    #[test]
    fn planner_stats_make_lookups_use_selective_indexes() {
        let (conn, pid) = seed_call_chain();
        let callers_sql = format!(
            "SELECT r.source_symbol_id FROM relationships r
             WHERE r.project_id = '{pid}' AND r.target_symbol_id = 'x' AND r.kind IN ('calls')"
        );
        let search_sql = format!(
            "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE +s.project_id = '{pid}'
               AND s.id IN (SELECT symbol_id FROM symbols_fts WHERE symbols_fts MATCH '\"f7\"')
             ORDER BY s.name LIMIT 50"
        );
        let search_seeks_by_id = |conn: &Connection| {
            let plan = query_plan(conn, &search_sql);
            assert!(plan.contains("sqlite_autoindex_symbols_1 (id=?)"), "{plan}");
        };

        assert!(query_plan(&conn, &callers_sql).contains("idx_relationships_project_kind"));
        search_seeks_by_id(&conn);

        db::refresh_planner_stats(&conn).unwrap();

        let callers_plan = query_plan(&conn, &callers_sql);
        assert!(
            callers_plan.contains("idx_relationships_target_kind"),
            "{callers_plan}"
        );
        search_seeks_by_id(&conn);

        // Second call takes the `PRAGMA optimize` branch and keeps the plan.
        db::refresh_planner_stats(&conn).unwrap();
        assert!(query_plan(&conn, &callers_sql).contains("idx_relationships_target_kind"));
    }

    #[test]
    fn route_rank_puts_exact_and_segment_matches_first() {
        assert_eq!(route_rank("POST api/Register", "register"), 0);
        assert_eq!(route_rank("POST api/register", "api/register"), 0);
        assert_eq!(route_rank("GET api/Register/{id}", "register"), 1);
        assert_eq!(route_rank("POST api/RegisterMember", "register"), 2);
        assert_eq!(route_rank("POST api/MemberRegister", "register"), 3);
    }
}
