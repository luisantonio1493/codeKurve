//! Symbol search: FTS5 for exact and prefix names, with a `LIKE` fallback for
//! partial PascalCase guesses.

use rusqlite::{params, Connection};

use super::model::StoredSymbol;
use super::symbols::{map_stored, SYMBOL_COLUMNS, SYMBOL_FROM};
use crate::error::Result;

/// Full-text search over symbol name, qualified name, kind and path.
///
/// The query is quoted as one phrase to neutralize FTS5 operators. The
/// trailing `*` makes its last token a prefix, so `RegisterMan` finds
/// `RegisterManager` without a table scan. The column filter keeps `kind` and
/// `relative_path` out of the match, so `class` does not match every class.
/// When FTS finds nothing, [`search_partial`] runs as a fallback.
pub fn search(
    conn: &Connection,
    project_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<StoredSymbol>> {
    let fts_query = format!(
        "{{name qualified_name}}: \"{}\"*",
        query.replace('"', "\"\"")
    );
    // `+s.project_id` keeps the planner from walking every project symbol by
    // `(project_id, name)` to satisfy the ORDER BY: the FTS hits are always
    // the smaller set, so the plan must start from them.
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {SYMBOL_COLUMNS} {SYMBOL_FROM}
         WHERE +s.project_id = ?2
           AND s.id IN (SELECT symbol_id FROM symbols_fts WHERE symbols_fts MATCH ?1)
         ORDER BY LOWER(s.name) = LOWER(?4) DESC,
                  SUBSTR(LOWER(s.name), 1, LENGTH(?4)) = LOWER(?4) DESC,
                  s.name, s.qualified_name, s.id
         LIMIT ?3"
    ))?;
    let rows = stmt.query_map(params![fts_query, project_id, limit, query], map_stored)?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    if !rows.is_empty() {
        return Ok(rows);
    }
    search_partial(conn, project_id, query, limit)
}

/// Fallback for a longer PascalCase name than the source uses
/// (`SubmitReferral` finds `Submit`). It runs only after an exact FTS miss.
fn search_partial(
    conn: &Connection,
    project_id: &str,
    query: &str,
    limit: u32,
) -> Result<Vec<StoredSymbol>> {
    let terms = partial_terms(query);
    let Some(first) = terms.first() else {
        return Ok(Vec::new());
    };
    let where_terms = std::iter::repeat_n(
        "(LOWER(s.name) LIKE ? OR LOWER(s.qualified_name) LIKE ?)",
        terms.len(),
    )
    .collect::<Vec<_>>()
    .join(" OR ");
    let sql = format!(
        "SELECT {SYMBOL_COLUMNS} {SYMBOL_FROM}
         WHERE s.project_id = ? AND ({where_terms})
         ORDER BY CASE WHEN LOWER(s.name) LIKE ? THEN 0 ELSE 1 END, s.name
         LIMIT ?"
    );
    let mut binds = vec![project_id.to_owned()];
    for term in &terms {
        let pattern = format!("%{term}%");
        binds.push(pattern.clone());
        binds.push(pattern);
    }
    binds.push(format!("{first}%"));
    binds.push(limit.to_string());
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), map_stored)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Splits a query into at most three lowercase words of three or more
/// characters, breaking on non-alphanumerics and on uppercase letters.
/// `SubmitReferral` becomes `submit` and `referral`.
fn partial_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if !ch.is_alphanumeric() {
            push_partial_term(&mut terms, &mut current);
        } else {
            if ch.is_uppercase() && !current.is_empty() {
                push_partial_term(&mut terms, &mut current);
            }
            current.extend(ch.to_lowercase());
        }
    }
    push_partial_term(&mut terms, &mut current);
    terms
        .into_iter()
        .filter(|term| term.len() >= 3)
        .take(3)
        .collect()
}

/// Moves `current` into `terms` unless it is empty or already present.
fn push_partial_term(terms: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() && !terms.contains(current) {
        terms.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;

    #[test]
    fn search_finds_symbol() {
        let conn = seed();
        let pid = project_id(&conn);
        let hits = search(&conn, &pid, "MemberService", 50).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "MemberService");
        assert_eq!(hits[0].kind, "class");
        assert_eq!(hits[0].relative_path, "src/member.ts");
    }

    /// a kind ("function", "class") no longer returns every symbol of it.
    #[test]
    fn search_does_not_match_the_kind_column() {
        let mut conn = db::open_in_memory().unwrap();
        let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        reindex(&mut conn, &pid, &[file_with("a.ts", &["walrus"])], &[], &[]).unwrap();

        assert!(search(&conn, &pid, "function", 50).unwrap().is_empty());
        assert_eq!(search(&conn, &pid, "walrus", 50).unwrap().len(), 1);
    }

    /// through their qualified name (here: `src/zed.ts::Apple`).
    #[test]
    fn search_ranks_exact_name_matches_first() {
        let mut conn = db::open_in_memory().unwrap();
        let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let mut zed_file = file_with("src/zed.ts", &["Apple"]);
        zed_file.symbols[0].qualified_name = "src/zed.ts::Apple".to_string();
        let mut other = file_with("src/other.ts", &["Zed"]);
        other.symbols[0].qualified_name = "src/other.ts::Zed".to_string();
        reindex(&mut conn, &pid, &[zed_file, other], &[], &[]).unwrap();

        let names: Vec<String> = search(&conn, &pid, "zed", 50)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["Zed", "Apple"]);
    }

    /// order, so a limited page is the same for a fresh and an incrementally
    /// built index.
    #[test]
    fn search_orders_equal_names_independently_of_index_order() {
        let save = |dir: &str| {
            let mut f = file_with(&format!("{dir}/save.ts"), &["Save"]);
            f.symbols[0].qualified_name = format!("{dir}/save.ts::Save");
            f
        };
        let names = |conn: &Connection, pid: &str| -> Vec<String> {
            search(conn, pid, "Save", 50)
                .unwrap()
                .into_iter()
                .map(|s| s.qualified_name)
                .collect()
        };

        let mut fresh = db::open_in_memory().unwrap();
        let pid = upsert_project(&fresh, "demo", "/tmp/demo", "hash").unwrap();
        reindex(&mut fresh, &pid, &[save("a"), save("b")], &[], &[]).unwrap();

        let mut grown = db::open_in_memory().unwrap();
        let pid2 = upsert_project(&grown, "demo", "/tmp/demo", "hash").unwrap();
        reindex(&mut grown, &pid2, &[save("b")], &[], &[]).unwrap();
        let tx = grown.transaction().unwrap();
        apply_incremental(&tx, &pid2, &now_ts(), &[save("a")], &[], &[], &[]).unwrap();
        tx.commit().unwrap();

        assert_eq!(
            names(&fresh, &pid),
            vec!["a/save.ts::Save", "b/save.ts::Save"]
        );
        assert_eq!(names(&grown, &pid2), names(&fresh, &pid));
    }

    /// the query ranks ahead of symbols that only match through their file path.
    #[test]
    fn search_ranks_own_name_prefix_before_path_matches() {
        let mut conn = db::open_in_memory().unwrap();
        let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let mut in_path = file_with("src/RegisterManager.ts", &["Apple"]);
        in_path.symbols[0].qualified_name = "src/RegisterManager.ts::Apple".to_string();
        let mut own = file_with("src/other.ts", &["RegisterManager"]);
        own.symbols[0].qualified_name = "src/other.ts::RegisterManager".to_string();
        reindex(&mut conn, &pid, &[in_path, own], &[], &[]).unwrap();

        let names: Vec<String> = search(&conn, &pid, "RegisterMan", 50)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["RegisterManager", "Apple"]);
    }

    #[test]
    fn search_matches_name_prefixes() {
        let mut conn = db::open_in_memory().unwrap();
        let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        reindex(
            &mut conn,
            &pid,
            &[file_with("a.ts", &["RegisterManager", "Other"])],
            &[],
            &[],
        )
        .unwrap();

        let hits = search(&conn, &pid, "RegisterMan", 50).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "RegisterManager");
    }
}
