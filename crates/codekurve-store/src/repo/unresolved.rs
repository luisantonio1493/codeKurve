//! Reads back `unresolved_references`: the references the analyzer recorded
//! but deliberately refused to turn into an edge.

use rusqlite::types::Value;
use rusqlite::{Connection, Row};

use super::model::{PageRequest, Paged};
use super::sql::fetch_page;
use crate::error::Result;

/// One `unresolved_references` row for display. It joins the source symbol's
/// qualified name and the source file's path the same way
/// `StoredRelationship` does.
///
/// `source_symbol_id` and `source_qualified_name` are optional because the
/// column is nullable: file-level references have no owning symbol. The table
/// stores no `start_line`, `start_column` or `provenance`, so references that
/// agree on every stored field are indistinguishable and come back as one row
/// with their `occurrences` count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredUnresolved {
    pub source_symbol_id: Option<String>,
    pub source_qualified_name: Option<String>,
    pub source_relative_path: String,
    pub relationship_kind: String,
    pub target_text: String,
    /// Why resolution stopped, for example "zero candidates" or "base list
    /// entry not found in project".
    pub reason: String,
    pub confidence: String,
    pub candidate_count: u32,
    /// How many stored references this row stands for (at least 1).
    pub occurrences: u32,
}

/// Every reference the analyzer refused to resolve, optionally narrowed by
/// target text or source symbol.
///
/// `target_text` matches by equality, not `LIKE`. `idx_unresolved_project_target`
/// is `(project_id, target_text)`, so equality is a bounded index seek. A
/// substring predicate would scan a table that holds hundreds of rows on a
/// real project. `source_symbol_id` has no index, so it narrows the same
/// SELECT as an extra filter. Identical references are grouped, and `total`
/// counts the groups.
pub fn unresolved(
    conn: &Connection,
    project_id: &str,
    target_text: Option<&str>,
    source_symbol_id: Option<&str>,
    page: PageRequest,
) -> Result<Paged<StoredUnresolved>> {
    let mut filters = String::new();
    let mut binds = vec![Value::from(project_id.to_string())];
    if let Some(target_text) = target_text {
        filters.push_str(" AND u.target_text = ?");
        binds.push(Value::from(target_text.to_string()));
    }
    if let Some(source_symbol_id) = source_symbol_id {
        filters.push_str(" AND u.source_symbol_id = ?");
        binds.push(Value::from(source_symbol_id.to_string()));
    }
    let joins = "FROM unresolved_references u
         JOIN files f ON f.id = u.source_file_id
         LEFT JOIN symbols src ON src.id = u.source_symbol_id";
    let group = "GROUP BY u.source_symbol_id, u.source_file_id, u.relationship_kind,
                  u.target_text, u.reason, u.confidence, u.candidate_count";
    let rows_sql = format!(
        "SELECT u.source_symbol_id, src.qualified_name, f.relative_path, u.relationship_kind,
                u.target_text, u.reason, u.confidence, u.candidate_count, COUNT(*)
         {joins}
         WHERE u.project_id = ?{filters}
         {group}
         ORDER BY f.relative_path, u.target_text, MIN(u.rowid) LIMIT ? OFFSET ?"
    );
    let count_sql =
        format!("SELECT COUNT(*) FROM (SELECT 1 {joins} WHERE u.project_id = ?{filters} {group})");
    fetch_page(conn, &count_sql, &rows_sql, binds, page, map_unresolved)
}

/// One unresolved target name with how often, and from how many files, it
/// was referenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedTarget {
    pub target_text: String,
    pub reason: String,
    pub references: u32,
    pub files: u32,
}

/// Unresolved references grouped by `(target_text, reason)`, most referenced
/// first: one row per missing name instead of one per reference, so a page
/// shows the whole picture and [`unresolved`] drills into one target.
pub fn unresolved_targets(
    conn: &Connection,
    project_id: &str,
    page: PageRequest,
) -> Result<Paged<UnresolvedTarget>> {
    let group = "FROM unresolved_references u WHERE u.project_id = ?
         GROUP BY u.target_text, u.reason";
    let rows_sql = format!(
        "SELECT u.target_text, u.reason, COUNT(*), COUNT(DISTINCT u.source_file_id) {group}
         ORDER BY COUNT(*) DESC, u.target_text LIMIT ? OFFSET ?"
    );
    let count_sql = format!("SELECT COUNT(*) FROM (SELECT 1 {group})");
    let binds = vec![Value::from(project_id.to_string())];
    fetch_page(conn, &count_sql, &rows_sql, binds, page, |row| {
        Ok(UnresolvedTarget {
            target_text: row.get(0)?,
            reason: row.get(1)?,
            references: row.get::<_, i64>(2)? as u32,
            files: row.get::<_, i64>(3)? as u32,
        })
    })
}

/// Reads one row shaped by the SELECT in [`unresolved`].
fn map_unresolved(row: &Row) -> rusqlite::Result<StoredUnresolved> {
    Ok(StoredUnresolved {
        source_symbol_id: row.get(0)?,
        source_qualified_name: row.get(1)?,
        source_relative_path: row.get(2)?,
        relationship_kind: row.get(3)?,
        target_text: row.get(4)?,
        reason: row.get(5)?,
        confidence: row.get(6)?,
        candidate_count: row.get::<_, i64>(7)? as u32,
        occurrences: row.get::<_, i64>(8)? as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::repo::test_support::*;

    #[test]
    fn unresolved_pages_are_cut_in_sql_with_the_filtered_total() {
        let (conn, pid) = seed_unresolved();
        let page = |target: Option<&str>, limit: Option<usize>, offset: usize| {
            let p = unresolved(&conn, &pid, target, None, PageRequest { limit, offset }).unwrap();
            (
                p.rows
                    .into_iter()
                    .map(|r| r.target_text)
                    .collect::<Vec<_>>(),
                p.total,
            )
        };
        assert_eq!(
            page(None, Some(2), 1),
            (
                vec![
                    "ILogger".to_string(),
                    "IOpenApiDocumentTransformer".to_string()
                ],
                3
            )
        );
        assert_eq!(page(None, Some(2), 3), (vec![], 3));
        assert_eq!(
            page(Some("ILogger"), Some(2), 0),
            (vec!["ILogger".to_string()], 1)
        );
    }

    /// The whole point of the query: an exact `target_text` filter returns
    /// the row *with the reason the analyzer recorded*, which is otherwise
    /// only ever surfaced as `index_status`'s bare count.
    #[test]
    fn unresolved_filters_by_target_text() {
        let (conn, pid) = seed_unresolved();

        let rows = unresolved(
            &conn,
            &pid,
            Some("IOpenApiDocumentTransformer"),
            None,
            PageRequest::ALL,
        )
        .unwrap()
        .rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target_text, "IOpenApiDocumentTransformer");
        assert_eq!(
            rows[0].reason,
            "base list entry not found in project; class vs interface undeterminable"
        );
        assert_eq!(rows[0].relationship_kind, "usestype");
        assert_eq!(rows[0].confidence, "unresolved");
        assert_eq!(rows[0].source_relative_path, "src/member.ts");
        assert_eq!(
            rows[0].source_qualified_name.as_deref(),
            Some("src/member.ts::MemberService"),
            "the source symbol's qualified name is joined in, not just its id"
        );

        // Exact match, never substring — a prefix must not match.
        assert!(
            unresolved(&conn, &pid, Some("IOpenApi"), None, PageRequest::ALL)
                .unwrap()
                .rows
                .is_empty()
        );
    }

    /// `source_symbol_id` narrows to the rows one symbol owns; the
    /// file-level row (null `source_symbol_id`) is excluded by it, but still
    /// listed — with a `None` qualified name — when no filter is given.
    #[test]
    fn unresolved_filters_by_source_symbol() {
        let (conn, pid) = seed_unresolved();
        let owner: String = conn
            .query_row(
                "SELECT id FROM symbols WHERE name = 'MemberService'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        let mut targets: Vec<String> =
            unresolved(&conn, &pid, None, Some(&owner), PageRequest::ALL)
                .unwrap()
                .rows
                .into_iter()
                .map(|u| u.target_text)
                .collect();
        targets.sort();
        assert_eq!(targets, vec!["ILogger", "IOpenApiDocumentTransformer"]);

        let all = unresolved(&conn, &pid, None, None, PageRequest::ALL)
            .unwrap()
            .rows;
        assert_eq!(all.len(), 3);
        let file_level = all
            .iter()
            .find(|u| u.target_text == "ExternalThing")
            .unwrap();
        assert!(file_level.source_symbol_id.is_none());
        assert!(file_level.source_qualified_name.is_none());
        assert_eq!(file_level.source_relative_path, "src/member.ts");

        // Both filters compose in the same SELECT.
        let both = unresolved(&conn, &pid, Some("ILogger"), Some(&owner), PageRequest::ALL)
            .unwrap()
            .rows;
        assert_eq!(both.len(), 1);
        assert!(unresolved(
            &conn,
            &pid,
            Some("ExternalThing"),
            Some(&owner),
            PageRequest::ALL
        )
        .unwrap()
        .rows
        .is_empty());
    }

    /// A project with nothing unresolved is an empty result, never an error —
    /// same contract the relationship queries give.
    #[test]
    fn unresolved_empty_project_returns_no_rows() {
        let conn = seed();
        let pid = project_id(&conn);
        assert!(unresolved(&conn, &pid, None, None, PageRequest::ALL)
            .unwrap()
            .rows
            .is_empty());
        assert!(
            unresolved(&conn, &pid, Some("Anything"), None, PageRequest::ALL)
                .unwrap()
                .rows
                .is_empty()
        );
    }
}
