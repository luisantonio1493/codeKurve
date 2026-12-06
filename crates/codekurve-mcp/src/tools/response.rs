//! Helpers the tool bodies share: the response envelope, error mapping and
//! the row bound for paged tools.

use codekurve::commands::CommandError;
use codekurve::query::{self, Session};
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;
use serde_json::Value;

/// The standard `schema_version` 2 envelope around a tool's payload.
pub(super) fn envelope(
    session: &Session,
    warnings: Vec<String>,
    data: Value,
    truncated: bool,
    total: Option<usize>,
) -> Value {
    query::mcp_envelope(
        &session.config().project.name,
        data,
        warnings,
        truncated,
        total,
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
