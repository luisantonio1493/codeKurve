//! Helpers the tool bodies share: the response envelope, error mapping and
//! the row bound for paged tools.

use codekurve::commands::CommandError;
use codekurve::query::{self, Session};
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;
use serde_json::Value;

/// The standard envelope around a tool's whole result.
pub(super) fn envelope(
    session: &Session,
    warnings: Vec<String>,
    data: Value,
    truncated: bool,
    total: Option<usize>,
) -> Value {
    paged_envelope(session, warnings, data, truncated, total, 0, None)
}

/// The envelope around one page of a result: `offset` is where the page
/// starts and `next_offset`, when present, where the next one does.
pub(super) fn paged_envelope(
    session: &Session,
    warnings: Vec<String>,
    data: Value,
    truncated: bool,
    total: Option<usize>,
    offset: usize,
    next_offset: Option<usize>,
) -> Value {
    let whole = offset == 0 && next_offset.is_none();
    let mut envelope = query::mcp_envelope(
        &session.config().project.name,
        data,
        warnings,
        truncated,
        total,
        whole,
    );
    if let Some(next) = next_offset {
        envelope["next_offset"] = Value::from(next);
    }
    envelope
}

/// The envelope for one page of a paged tool: `truncated`, `total` and, when
/// more rows remain, the `next_offset` that fetches them.
pub(super) fn page_envelope<T>(
    session: &Session,
    warnings: Vec<String>,
    data: Value,
    page: &query::Page<T>,
) -> Value {
    paged_envelope(
        session,
        warnings,
        data,
        page.truncated,
        Some(page.total),
        page.offset,
        page.next_offset,
    )
}

/// Wraps an envelope as the single text block every tool returns.
pub(super) fn reply(value: Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

/// Maps a query failure onto an MCP internal error carrying its message.
pub(super) fn internal(err: CommandError) -> McpError {
    McpError::internal_error(err.message, None)
}

/// Row limit for a paged tool: the caller's `limit`, defaulting to and capped
/// by the `[queries]` bounds.
pub(super) fn bounded_limit(session: &Session, requested: Option<u32>) -> usize {
    let queries = &session.config().queries;
    requested
        .map_or(queries.default_limit as usize, |limit| limit as usize)
        .min(queries.max_limit as usize)
}

/// A relationship-shaped row without its `null` fields, its raw `path`
/// (derivable from `qualified_name`) and a `reason` that only repeats the
/// route already in `target_external`.
pub(super) fn compact_row(row: Value) -> Value {
    let row = query::drop_keys(query::prune_nulls(row), &["path"]);
    let restates_route = matches!(
        (row.get("reason"), row.get("target_external")),
        (Some(Value::String(reason)), Some(Value::String(route)))
            if reason.strip_prefix("route:") == Some(route.as_str())
    );
    if restates_route {
        query::drop_keys(row, &["reason"])
    } else {
        row
    }
}
