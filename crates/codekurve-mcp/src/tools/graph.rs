//! Relationship and path tools: the flat edge lookups, unresolved references,
//! bounded forward paths and reverse impact traversal.

use codekurve::commands::{self, QueryArgs};
use codekurve::query::{self, RelKind, Session};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

use super::inputs::{AnalyzeImpactInput, FindUnresolvedInput, RelationshipInput, TracePathInput};
use super::response::{
    bounded_limit, compact_row, envelope, internal, page_envelope, paged_envelope, reply,
};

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
    let anchor = match page.rows.first() {
        Some(row) => query::relationship_anchor(row, anchor_is_target),
        None => query::subject_anchor(session, &args).map_err(internal)?,
    };
    // Callers and callees are `calls` edges by definition; repeating the kind
    // on every row says nothing.
    let constant_kind: &[&str] = match kind {
        RelKind::Callers | RelKind::Callees => &["kind"],
        RelKind::References | RelKind::Implementations => &[],
    };
    let rows: Vec<Value> = page
        .rows
        .iter()
        .map(|r| {
            query::drop_keys(
                query::prune_nulls(query::relationship_row_compact(r, anchor_is_target)),
                constant_kind,
            )
        })
        .collect();
    let data = json!({ "anchor": anchor, "rows": rows });
    Ok(reply(page_envelope(session, warnings, data, &page)))
}

/// `codekurve_find_unresolved`: explains a missing relationship by listing
/// the references the analyzer could not resolve.
pub(super) fn unresolved(
    session: &Session,
    input: FindUnresolvedInput,
) -> Result<CallToolResult, McpError> {
    let unfiltered =
        input.target_text.is_none() && input.symbol_id.is_none() && input.symbol_name.is_none();
    if unfiltered {
        let page = query::unresolved_targets(
            session,
            Some(bounded_limit(session, input.limit)),
            input.offset.unwrap_or(0) as usize,
        )
        .map_err(internal)?;
        let rows: Vec<Value> = page
            .rows
            .iter()
            .map(|t| {
                json!({
                    "target_text": t.target_text,
                    "reason": t.reason,
                    "references": t.references,
                    "files": t.files,
                })
            })
            .collect();
        let warnings = session.warnings();
        let data = json!({ "by_target": rows });
        return Ok(reply(page_envelope(session, warnings, data, &page)));
    }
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
    // Every unresolved row has confidence `unresolved`, and a non-zero
    // `candidate_count` is already in its `reason` ("ambiguous: N
    // candidates"). A `target_text` filter fixes that field for every row, so
    // it is sent once.
    let redundant: &[&str] = if input.target_text.is_some() {
        &["confidence", "candidate_count", "target_text"]
    } else {
        &["confidence", "candidate_count"]
    };
    let rows: Vec<Value> = page
        .rows
        .iter()
        .map(|r| query::drop_keys(compact_row(query::unresolved_row(r)), redundant))
        .collect();
    let data = match &input.target_text {
        Some(target) => json!({ "target_text": target, "rows": rows }),
        None => Value::Array(rows),
    };
    Ok(reply(page_envelope(session, warnings, data, &page)))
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
    // Rows come nearest-first (BFS order), so the default page holds the
    // closest dependents; `total` and `offset` reach the rest.
    let offset = input.offset.unwrap_or(0) as usize;
    let limit = bounded_limit(session, input.limit);
    let end = offset.saturating_add(limit);
    let next_offset = (end < total).then_some(end);
    let rows: Vec<Value> = rows.into_iter().skip(offset).take(limit).collect();
    let truncated_reason = outcome
        .truncated_reason
        .map(commands::truncation_reason_str);

    // `truncated` reports a traversal cap only; more pages of the reached set
    // are signalled by `next_offset`.
    let mut response = paged_envelope(
        session,
        warnings,
        json!({ "reached": rows }),
        outcome.truncated,
        Some(total),
        offset,
        next_offset,
    );
    if let Some(reason) = truncated_reason {
        response["truncated_reason"] = json!(reason);
    }
    Ok(reply(response))
}
