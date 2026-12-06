//! `references`, `callers`, `callees`, `implementations`, `unresolved`, `trace`
//! and `impact`: the graph-query commands.

use std::path::Path;
use std::time::Duration;

use codekurve_store::traverse;

use super::lookup::resolve_symbol;
use super::render::{
    print_envelope, print_impact_result, print_relationships, print_trace_result, print_unresolved,
    relationship_json, trace_json,
};
use super::setup::warn_if_stale;
use super::CommandError;
use crate::query;

const DEFAULT_MAX_DEPTH: u32 = 10;
const DEFAULT_MAX_NODES: usize = 500;
const DEFAULT_MAX_EDGES: usize = 2000;
const DEFAULT_MAX_DURATION: Duration = Duration::from_secs(5);

/// Shared parameters for the six graph-query commands: one query
/// subject via `symbol_id` (used verbatim) or `symbol_name` (bare or
/// qualified, resolved through [`resolve_symbol`]), plus
/// `min_confidence`/`depth`/`limit`/`offset`/`json`. `trace`'s second
/// (target) symbol isn't part of this shared shape — it's a positional CLI
/// argument, resolved the same way in [`trace`].
pub struct QueryArgs<'a> {
    /// Project root the graph query is resolved against.
    pub root: &'a Path,
    /// Exact symbol id to query, when given instead of a name.
    pub symbol_id: Option<&'a str>,
    /// Symbol name to query, resolved through the lookup rules.
    pub symbol_name: Option<&'a str>,
    /// Lowest confidence level a relationship must have to be returned.
    pub min_confidence: Option<&'a str>,
    /// Traversal depth for `trace` and `impact`; `None` uses the command default.
    pub depth: Option<u32>,
    /// Maximum number of rows to return; `None` uses the default cap.
    pub limit: Option<usize>,
    /// Number of rows to skip before the first returned row.
    pub offset: Option<usize>,
    /// Print the JSON envelope instead of the text listing.
    pub json: bool,
}

/// `codekurve references --symbol-id <id>|--symbol-name <name> --root <path>`
pub fn references(args: &QueryArgs) -> Result<(), CommandError> {
    relationship_command(args, query::RelKind::References)
}

/// `codekurve callers --symbol-id <id>|--symbol-name <name> --root <path>`
pub fn callers(args: &QueryArgs) -> Result<(), CommandError> {
    relationship_command(args, query::RelKind::Callers)
}

/// `codekurve callees --symbol-id <id>|--symbol-name <name> --root <path>`
pub fn callees(args: &QueryArgs) -> Result<(), CommandError> {
    relationship_command(args, query::RelKind::Callees)
}

/// `codekurve implementations --symbol-id <id>|--symbol-name <name> --root <path>`
pub fn implementations(args: &QueryArgs) -> Result<(), CommandError> {
    relationship_command(args, query::RelKind::Implementations)
}

/// Shared body of `references`/`callers`/`callees`/`implementations`: open a
/// session, run [`query::relationships`], then print either plain text or
/// the JSON envelope (`total: None`: CLI stdout stays byte-identical;
/// MCP passes `Some(page.total)`).
fn relationship_command(args: &QueryArgs, kind: query::RelKind) -> Result<(), CommandError> {
    let s = query::Session::open(args.root)?;
    if let query::Session::Indexed {
        conn, project_id, ..
    } = &s
    {
        warn_if_stale(conn, project_id);
    }
    let page = query::relationships(&s, kind, args)?;

    if args.json {
        let result = serde_json::Value::Array(page.rows.iter().map(relationship_json).collect());
        print_envelope(&s.config().project.name, result, Vec::new(), page.truncated);
    } else {
        print_relationships(&page.rows);
    }
    Ok(())
}

/// `codekurve unresolved [<target-text>] [--symbol-id <id>|--symbol-name
/// <name>] [--limit N] [--offset N] [--json] [--root <path>]` — the
/// references the analyzer recorded but deliberately refused to resolve into
/// edges, with the `reason` it recorded. Unlike the four relationship
/// commands this takes no required subject: with no filter it lists the whole
/// project (paginated — real projects run to hundreds of rows).
pub fn unresolved(args: &QueryArgs, target_text: Option<&str>) -> Result<(), CommandError> {
    let s = query::Session::open(args.root)?;
    if let query::Session::Indexed {
        conn, project_id, ..
    } = &s
    {
        warn_if_stale(conn, project_id);
    }
    let filter = query::UnresolvedFilter {
        target_text,
        symbol_id: args.symbol_id,
        symbol_name: args.symbol_name,
        limit: args.limit,
        offset: args.offset,
    };
    let page = query::unresolved(&s, &filter)?;

    if args.json {
        let result =
            serde_json::Value::Array(page.rows.iter().map(query::unresolved_row).collect());
        print_envelope(&s.config().project.name, result, Vec::new(), page.truncated);
    } else {
        print_unresolved(&page.rows);
    }
    Ok(())
}

/// `codekurve trace <to> --symbol-id <id>|--symbol-name <from> --root <path>`
/// — bounded forward BFS from the resolved source symbol to `to`,
/// also resolved through [`resolve_symbol`] (an ambiguous target exits 6
/// exactly like an ambiguous source). Re-resolves `to` for the text-mode
/// print only — [`query::trace`] already resolved it once internally; both
/// calls are deterministic reads against the same session, so this costs one
/// extra lookup rather than widening `query::trace`'s fixed return
/// type.
pub fn trace(args: &QueryArgs, to: &str) -> Result<(), CommandError> {
    let s = query::Session::open(args.root)?;
    if let query::Session::Indexed {
        conn, project_id, ..
    } = &s
    {
        warn_if_stale(conn, project_id);
    }
    let outcome = query::trace(&s, args, to)?;

    if args.json {
        let result = trace_json(&outcome);
        print_envelope(
            &s.config().project.name,
            result,
            Vec::new(),
            outcome.truncated,
        );
    } else {
        let (conn, project_id) = s.indexed()?;
        let target = resolve_symbol(conn, project_id, None, Some(to))?;
        print_trace_result(conn, project_id, &outcome, &target);
    }
    Ok(())
}

/// `codekurve impact --symbol-id <id>|--symbol-name <name> --root <path>` —
/// bounded reverse BFS: everything that potentially depends on the
/// resolved symbol, never guaranteed, truncated rather than silently
/// incomplete.
pub fn impact(args: &QueryArgs) -> Result<(), CommandError> {
    let s = query::Session::open(args.root)?;
    if let query::Session::Indexed {
        conn, project_id, ..
    } = &s
    {
        warn_if_stale(conn, project_id);
    }
    let outcome = query::impact(&s, args)?;

    if args.json {
        let result = trace_json(&outcome);
        print_envelope(
            &s.config().project.name,
            result,
            Vec::new(),
            outcome.truncated,
        );
    } else {
        let (conn, project_id) = s.indexed()?;
        print_impact_result(conn, project_id, &outcome);
    }
    Ok(())
}

pub(crate) fn bfs_caps(depth: Option<u32>) -> traverse::BfsCaps {
    traverse::BfsCaps {
        max_depth: depth.unwrap_or(DEFAULT_MAX_DEPTH),
        max_nodes: DEFAULT_MAX_NODES,
        max_edges: DEFAULT_MAX_EDGES,
        max_duration: DEFAULT_MAX_DURATION,
    }
}
