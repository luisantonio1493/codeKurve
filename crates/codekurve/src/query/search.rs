//! Symbol search, route listing and by-id symbol lookup.

use codekurve_store::repo::{self, PageRequest, StoredRelationship, StoredSymbol};

use super::page::{page_of, Page};
use super::session::Session;
use crate::commands::CommandError;

/// `search` filter: the free-text query plus an optional limit override.
/// `kinds`, `languages` and `path_prefix` are not supported yet.
pub struct SearchInput<'a> {
    /// Free-text query matched against symbol names.
    pub query: &'a str,
    /// Optional row cap; `None` keeps the default.
    pub limit: Option<u32>,
}

/// Extracted from `commands::search`: full-text search, `s.id` carried
/// through on every row (reuses `repo::StoredSymbol` rather than a
/// parallel `SymbolHit` type — the two would have identical fields) so an
/// MCP client can chain a hit straight into [`get_symbol`].
pub fn search(s: &Session, q: &SearchInput) -> Result<Page<StoredSymbol>, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let queries = &s.config().queries;
    let limit = q
        .limit
        .unwrap_or(queries.default_limit)
        .min(queries.max_limit);
    // Ask for one extra row: its presence is how a full page is told apart
    // from a page that merely hit the limit.
    let mut rows = repo::search(conn, project_id, q.query, limit.saturating_add(1))
        .map_err(|e| CommandError::from(e.to_string()))?;
    let truncated = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let total = rows.len();
    Ok(Page {
        rows,
        total,
        truncated,
        next_offset: None,
        offset: 0,
    })
}

/// Framework-recognized HTTP route bindings, bounded and paginated by the caller.
pub fn routes(
    s: &Session,
    route_query: Option<&str>,
    limit: usize,
    offset: Option<usize>,
) -> Result<Page<StoredRelationship>, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let window = PageRequest {
        limit: Some(limit),
        offset: offset.unwrap_or(0),
    };
    let paged = repo::routes(conn, project_id, route_query, window)
        .map_err(|e| CommandError::from(e.to_string()))?;
    Ok(page_of(paged, window.offset))
}

/// A single resolved symbol by id — the shape `get_symbol` needs to chain
/// off a `search` hit. `ctx_lines`-driven source snippet/staleness
/// Live reads go through `source_slice`; this function only resolves the row.
pub struct SymbolDetail {
    /// The resolved symbol row.
    pub symbol: StoredSymbol,
}

/// Extracted from `commands::symbol`'s resolution step, generalized to
/// resolve by `id` (unambiguous) instead of by name (which the CLI's
/// `symbol <name>` command still does directly, since it may report several
/// same-named hits) — needs [`repo::find_symbol_by_id`].
pub fn get_symbol(s: &Session, id: &str, _ctx_lines: u32) -> Result<SymbolDetail, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let symbol = repo::find_symbol_by_id(conn, project_id, id)
        .map_err(|e| CommandError::from(e.to_string()))?
        .ok_or_else(|| CommandError::from(format!("no symbol with id {id:?}")))?;
    Ok(SymbolDetail { symbol })
}
