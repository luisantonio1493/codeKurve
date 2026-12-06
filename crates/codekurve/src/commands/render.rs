//! Output formatting for query results: text lines and the JSON envelope.

use codekurve_store::repo;
use codekurve_store::traverse;
use codekurve_store::Connection;

use crate::query;

pub(super) fn relationship_json(r: &repo::StoredRelationship) -> serde_json::Value {
    serde_json::json!({
        "source_symbol_id": r.source_symbol_id,
        "source_qualified_name": r.source_qualified_name,
        "target_symbol_id": r.target_symbol_id,
        "target_qualified_name": r.target_qualified_name,
        "target_external": r.target_external,
        "kind": r.kind,
        "provenance": r.provenance,
        "confidence": r.confidence,
        "start_line": r.start_line,
        "start_column": r.start_column,
        "reason": r.reason,
    })
}

pub(super) fn print_relationships(rows: &[repo::StoredRelationship]) {
    if rows.is_empty() {
        println!("no results");
        return;
    }
    for r in rows {
        let target = r
            .target_qualified_name
            .as_deref()
            .or(r.target_external.as_deref())
            .unwrap_or("?");
        println!(
            "{} -> {}  [{}, {}, {}]  {}:{}",
            r.source_qualified_name,
            target,
            r.kind,
            r.confidence,
            r.provenance,
            r.start_line.unwrap_or(0),
            r.start_column.unwrap_or(0)
        );
    }
}

/// [`print_relationships`]'s shape, adapted: `unresolved_references` stores
/// no line/column, so the source file's path takes that slot, and the
/// `reason` — the whole reason this command exists, and usually a full
/// sentence — gets its own indented line rather than being run off the right
/// edge of the terminal.
pub(super) fn print_unresolved(rows: &[repo::StoredUnresolved]) {
    if rows.is_empty() {
        println!("no results");
        return;
    }
    for u in rows {
        let source = u
            .source_qualified_name
            .as_deref()
            .unwrap_or(&u.source_relative_path);
        println!(
            "{} -> {}  [{}, {}]  {}",
            source, u.target_text, u.relationship_kind, u.confidence, u.source_relative_path
        );
        println!("    reason: {}", u.reason);
    }
}

fn edge_json(e: &traverse::Edge) -> serde_json::Value {
    serde_json::json!({
        "neighbor_symbol_id": e.neighbor_symbol_id,
        "kind": e.kind,
        "confidence": e.confidence,
        "provenance": e.provenance,
    })
}

fn reached_json(r: &traverse::Reached) -> serde_json::Value {
    serde_json::json!({
        "symbol_id": r.symbol_id,
        "depth": r.depth,
        "via": r.via.as_ref().map(edge_json),
        "predecessor": r.predecessor,
    })
}

pub(super) fn trace_json(outcome: &traverse::BfsOutcome) -> serde_json::Value {
    serde_json::json!({
        "path": outcome.path.as_ref().map(|p| p.iter().map(edge_json).collect::<Vec<_>>()),
        "reached": outcome.reached.iter().map(reached_json).collect::<Vec<_>>(),
        "truncated_reason": outcome.truncated_reason.map(truncation_reason_str),
    })
}

/// Stable wire name for a traversal truncation reason, used in output.
pub fn truncation_reason_str(r: traverse::TruncationReason) -> &'static str {
    match r {
        traverse::TruncationReason::MaxDepth => "max_depth",
        traverse::TruncationReason::MaxNodes => "max_nodes",
        traverse::TruncationReason::MaxEdges => "max_edges",
        traverse::TruncationReason::MaxDuration => "max_duration",
    }
}

/// A reached/traversed node's display label: `qualified_name path:line`,
/// falling back to the bare id if the symbol row is somehow gone (e.g. a
/// stale index) rather than failing the whole command over one lookup miss.
fn describe_symbol(conn: &Connection, project_id: &str, symbol_id: &str) -> String {
    match repo::find_symbol_by_id(conn, project_id, symbol_id) {
        Ok(Some(sym)) => format!(
            "{} ({}:{})",
            sym.qualified_name, sym.relative_path, sym.span.start_line
        ),
        _ => symbol_id.to_string(),
    }
}

pub(super) fn print_trace_result(
    conn: &Connection,
    project_id: &str,
    outcome: &traverse::BfsOutcome,
    target: &str,
) {
    match &outcome.path {
        Some(path) => {
            println!("path to {target} found ({} hop(s)):", path.len());
            for edge in path {
                println!(
                    "  -> {} [{}, {}]",
                    describe_symbol(conn, project_id, &edge.neighbor_symbol_id),
                    edge.kind,
                    edge.confidence
                );
            }
        }
        None => println!("no path to {target} found within the given caps"),
    }
    print_truncation(outcome);
}

pub(super) fn print_impact_result(
    conn: &Connection,
    project_id: &str,
    outcome: &traverse::BfsOutcome,
) {
    println!("{} node(s) reached", outcome.reached.len());
    for r in &outcome.reached {
        println!(
            "  {} (depth {})",
            describe_symbol(conn, project_id, &r.symbol_id),
            r.depth
        );
    }
    print_truncation(outcome);
}

fn print_truncation(outcome: &traverse::BfsOutcome) {
    if outcome.truncated {
        println!(
            "truncated: {}",
            outcome
                .truncated_reason
                .map(truncation_reason_str)
                .unwrap_or("unknown")
        );
    }
}

/// JSON envelope: `schema_version`, `project`, `result`, `warnings`,
/// `truncated` — every field, every command, every time. Delegates to
/// [`query::envelope`] with `total: None`, so CLI `--json` output stays
/// byte-identical (the `total` key is only ever emitted when `Some`).
pub(super) fn print_envelope(
    project: &str,
    result: serde_json::Value,
    warnings: Vec<String>,
    truncated: bool,
) {
    println!(
        "{}",
        query::envelope(project, result, warnings, truncated, None)
    );
}
