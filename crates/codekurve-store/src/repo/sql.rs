//! Statement plumbing shared by the repository submodules: prepared execution,
//! chunked `IN (...)` lists, `LIKE` escaping and paged queries.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{Connection, Row};

use super::model::{PageRequest, Paged};
use crate::error::Result;

/// Ids per `IN (...)` list, well under SQLite's bound-variable limit.
pub(super) const ID_CHUNK: usize = 500;

/// `execute` through the connection's prepared-statement cache. Bulk writes
/// (one symbol, relationship or FTS row at a time) would otherwise re-parse
/// the same SQL for every row.
pub(super) fn exec(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<usize> {
    conn.prepare_cached(sql)?.execute(params)
}

/// `?,?,?` placeholder list for `n` bound values.
pub(super) fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// Current Unix time in seconds, as the text written to `created_at` and
/// `updated_at`.
pub fn now_ts() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Escapes `LIKE` metacharacters so user text matches literally. Pair with
/// `ESCAPE '\'`.
pub(super) fn escape_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Distinct first-column strings of `sql_before_list` + `IN (<chunk>)`, run
/// once per [`ID_CHUNK`] of the deduplicated `values`, with `project_id` bound
/// first. Results are merged across chunks and returned sorted.
pub(super) fn strings_in_chunks(
    conn: &Connection,
    project_id: &str,
    sql_before_list: &str,
    values: &[String],
) -> Result<Vec<String>> {
    let unique: BTreeSet<&str> = values.iter().map(String::as_str).collect();
    let unique: Vec<&str> = unique.into_iter().collect();
    let mut found = BTreeSet::new();
    for chunk in unique.chunks(ID_CHUNK) {
        let sql = format!("{sql_before_list} IN ({})", placeholders(chunk.len()));
        let mut stmt = conn.prepare_cached(&sql)?;
        let binds = std::iter::once(project_id).chain(chunk.iter().copied());
        let rows = stmt.query_map(rusqlite::params_from_iter(binds), |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            found.insert(row?);
        }
    }
    Ok(found.into_iter().collect())
}

/// Runs `rows_sql` (which must end in `LIMIT ? OFFSET ?`) for one page and
/// `count_sql` for the total. The count is skipped when the page already
/// proves it: the first page came back short of its limit.
pub(super) fn fetch_page<T>(
    conn: &Connection,
    count_sql: &str,
    rows_sql: &str,
    binds: Vec<Value>,
    page: PageRequest,
    map: fn(&Row) -> rusqlite::Result<T>,
) -> Result<Paged<T>> {
    let to_sql_int = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let mut page_binds = binds.clone();
    page_binds.push(Value::Integer(page.limit.map_or(-1, to_sql_int)));
    page_binds.push(Value::Integer(to_sql_int(page.offset)));

    let mut stmt = conn.prepare_cached(rows_sql)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(page_binds), map)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let complete = page.offset == 0 && page.limit.is_none_or(|limit| rows.len() < limit);
    let total = if complete {
        rows.len()
    } else {
        let mut stmt = conn.prepare_cached(count_sql)?;
        let count: i64 = stmt.query_row(rusqlite::params_from_iter(binds), |row| row.get(0))?;
        count as usize
    };
    Ok(Paged { rows, total })
}
