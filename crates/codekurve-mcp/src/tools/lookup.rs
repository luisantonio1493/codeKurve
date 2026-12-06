//! Symbol and route lookup: search, one symbol with its live source, and
//! HTTP route bindings.

use codekurve::query::{self, SearchInput, Session, SourceSlice, SymbolDetail};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

use super::inputs::{FindRoutesInput, GetSymbolInput, SearchSymbolsInput};
use super::response::{bounded_limit, compact_row, envelope, internal, page_envelope, reply};

/// Upper bound on one route page: a route row can carry a long framework
/// path, so one response stays bounded and callers page with `offset`.
const MAX_ROUTE_PAGE_SIZE: usize = 50;

/// `codekurve_search_symbols`.
pub(super) fn search(
    session: &Session,
    input: SearchSymbolsInput,
) -> Result<CallToolResult, McpError> {
    let search_input = SearchInput {
        query: &input.query,
        limit: input.limit,
    };
    let page = query::search(session, &search_input).map_err(internal)?;
    let warnings = session.warnings();
    let rows: Vec<Value> = page
        .rows
        .iter()
        .map(|sym| {
            json!({
                "id": sym.id,
                "qualified_name": sym.qualified_name,
                "kind": sym.kind,
                "language": sym.language,
                "start_line": sym.span.start_line,
                "end_line": sym.span.end_line,
            })
        })
        .collect();
    Ok(reply(page_envelope(
        session,
        warnings,
        Value::Array(rows),
        &page,
    )))
}

/// `codekurve_find_routes`.
pub(super) fn routes(
    session: &Session,
    input: FindRoutesInput,
) -> Result<CallToolResult, McpError> {
    let limit = bounded_limit(session, input.limit).min(MAX_ROUTE_PAGE_SIZE);
    let page = query::routes(
        session,
        input.query.as_deref(),
        limit,
        input.offset.map(|offset| offset as usize),
    )
    .map_err(internal)?;
    let warnings = session.warnings();
    let rows: Vec<Value> = page
        .rows
        .iter()
        // Every route row is a `handlesroute` edge.
        .map(|r| query::drop_keys(compact_row(query::relationship_row(r)), &["kind"]))
        .collect();
    Ok(reply(page_envelope(
        session,
        warnings,
        Value::Array(rows),
        &page,
    )))
}

/// `codekurve_get_symbol`: the indexed span plus, unless `include_source` is
/// off, the source read from disk now.
pub(super) fn get_symbol(
    session: &Session,
    input: GetSymbolInput,
) -> Result<CallToolResult, McpError> {
    let ctx_lines = input.ctx_lines.unwrap_or(0);
    let include_source = input.include_source.unwrap_or(true);
    let detail = query::get_symbol(session, &input.id, ctx_lines).map_err(internal)?;
    let warnings = session.warnings();
    let sym = &detail.symbol;

    let (source, stale, reason, source_truncated) = match include_source
        .then(|| read_source(session, &detail, ctx_lines, !warnings.is_empty()))
    {
        Some(slice) => (slice.source, slice.stale, slice.reason, slice.truncated),
        None => (None, false, None, false),
    };

    let mut row = query::prune_nulls(json!({
        "id": sym.id,
        "qualified_name": sym.qualified_name,
        "kind": sym.kind,
        "language": sym.language,
        "start_line": sym.span.start_line,
        "end_line": sym.span.end_line,
        "source": source,
        // Distinct from the project-level stale warning: this flags drift for
        // *this* symbol's own span and file.
        "stale": stale,
        "stale_reason": reason,
    }));
    if source_truncated {
        row["source_truncated"] = Value::Bool(true);
    }
    Ok(reply(envelope(session, warnings, row, false, Some(1))))
}

/// Reads the symbol's current source from disk. `index_pending` (any warning
/// on an indexed session) is the stale bit `source_slice` needs; passing it in
/// avoids a second index-status query.
fn read_source(
    session: &Session,
    detail: &SymbolDetail,
    ctx_lines: u32,
    index_pending: bool,
) -> SourceSlice {
    let sym = &detail.symbol;
    let indexed_hash = query::indexed_file_hash(session, &sym.relative_path);
    let limits = query::SliceLimits {
        max_file_bytes: session.config().index.max_file_size_bytes,
        max_snippet_bytes: session.config().queries.max_snippet_bytes as usize,
    };
    query::source_slice(
        session.root(),
        &sym.relative_path,
        &sym.span,
        ctx_lines,
        index_pending,
        &limits,
        indexed_hash.as_deref(),
    )
}
