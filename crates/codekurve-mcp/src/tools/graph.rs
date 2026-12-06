//! Relationship and path tools: the flat edge lookups, unresolved references,
//! bounded forward paths and reverse impact traversal.

use codekurve::commands::{self, QueryArgs};
use codekurve::query::{self, RelKind, Session};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

use super::inputs::{AnalyzeImpactInput, FindUnresolvedInput, RelationshipInput, TracePathInput};
use super::response::{bounded_limit, envelope, internal, reply, without_path};

/// Shared body of `find_references`, `find_callers`, `find_callees` and
/// `find_implementations`. Each one differs only in its [`RelKind`].
pub(super) fn relationships(
    session: &Session,
    input: RelationshipInput,
    kind: RelKind,
) -> Result<CallToolResult, McpError> {
    let args = QueryArgs {
        root: session.root(),
        symbol_id: input.symbol_id.as_deref(),
        symbol_name: input.symbol_name.as_deref(),
        min_confidence: input.min_confidence.as_deref(),
        depth: None,
        limit: Some(bounded_limit(session, input.limit)),
        offset: input.offset.map(|o| o as usize),
        json: false,
    };
    let page = query::relationships(session, kind, &args).map_err(internal)?;
    let warnings = session.warnings();
    let anchor_is_target = query::relationship_anchor_is_target(kind);
    let anchor = page
        .rows
        .first()
        .map(|r| query::relationship_anchor(r, anchor_is_target));
    let rows: Vec<Value> = page
        .rows
        .iter()
        .map(|r| query::prune_nulls(query::relationship_row_compact(r, anchor_is_target)))
        .collect();
    let data = json!({ "anchor": anchor, "rows": rows });
    Ok(reply(envelope(
        session,
        warnings,
        data,
        page.truncated,
        Some(page.total),
    )))
}

/// `codekurve_find_unresolved`: explains a missing relationship by listing
/// the references the analyzer could not resolve.
pub(super) fn unresolved(
    session: &Session,
    input: FindUnresolvedInput,
) -> Result<CallToolResult, McpError> {
    let filter = query::UnresolvedFilter {
        target_text: input.target_text.as_deref(),
        symbol_id: input.symbol_id.as_deref(),
        symbol_name: input.symbol_name.as_deref(),
        // Same bound the relationship tools apply: a real project holds
        // hundreds of unresolved rows, so this is never unbounded.
        limit: Some(bounded_limit(session, input.limit)),
        offset: input.offset.map(|o| o as usize),
    };
    let page = query::unresolved(session, &filter).map_err(internal)?;
    let warnings = session.warnings();
    let rows: Vec<Value> = page
        .rows
        .iter()
        .map(|r| without_path(query::unresolved_row(r)))
        .collect();
    Ok(reply(envelope(
        session,
        warnings,
        Value::Array(rows),
        page.truncated,
        Some(page.total),
    )))
}

/// `codekurve_trace_path`: a bounded forward path from one symbol to another.
pub(super) fn trace_path(
    session: &Session,
    input: TracePathInput,
) -> Result<CallToolResult, McpError> {
    let args = QueryArgs {
        root: session.root(),
        symbol_id: input.symbol_id.as_deref(),
        symbol_name: input.symbol_name.as_deref(),
        min_confidence: input.min_confidence.as_deref(),
        depth: input.depth,
        limit: None,
        offset: None,
        json: false,
    };
    let outcome = query::trace(session, &args, &input.to).map_err(internal)?;
    // Only the nodes ON the path: the search frontier (up to 500 nodes) is
    // not an answer to "how does A reach B".
    let rows = query::path_rows(session, &outcome).map_err(internal)?;
    let warnings = session.warnings();
    let truncated_reason = outcome
        .truncated_reason
        .map(commands::truncation_reason_str);

    let data = json!({
        "path_found": outcome.path.is_some(),
        "path": rows,
        "reached_count": outcome.reached.len(),
    });
    let mut response = envelope(session, warnings, data, outcome.truncated, None);
    if let Some(reason) = truncated_reason {
        response["truncated_reason"] = json!(reason);
    }
    Ok(reply(response))
}

/// `codekurve_analyze_impact`: a bounded reverse traversal, i.e. everything
/// that potentially depends on the symbol.
pub(super) fn impact(
    session: &Session,
    input: AnalyzeImpactInput,
) -> Result<CallToolResult, McpError> {
    let args = QueryArgs {
        root: session.root(),
        symbol_id: input.symbol_id.as_deref(),
        symbol_name: input.symbol_name.as_deref(),
        min_confidence: input.min_confidence.as_deref(),
        depth: input.depth,
        limit: None,
        offset: None,
        json: false,
    };
    let outcome = query::impact(session, &args).map_err(internal)?;
    let rows = query::bfs_rows(session, &outcome).map_err(internal)?;
    let warnings = session.warnings();
    let total = rows.len();
    // Without `limit`/`offset` the window is the whole reached set, so the
    // output is unchanged. A window that leaves reached rows out is reported
    // as truncated.
    let offset = input.offset.unwrap_or(0) as usize;
    let limit = input.limit.map_or(usize::MAX, |limit| limit as usize);
    let window_cut = offset.saturating_add(limit) < total;
    let rows: Vec<Value> = rows.into_iter().skip(offset).take(limit).collect();
    let truncated_reason = outcome
        .truncated_reason
        .map(commands::truncation_reason_str);

    let mut response = envelope(
        session,
        warnings,
        json!({ "reached": rows }),
        outcome.truncated || window_cut,
        Some(total),
    );
    if let Some(reason) = truncated_reason {
        response["truncated_reason"] = json!(reason);
    }
    Ok(reply(response))
}
