//! Relationship and trace queries: `references`, `callers`, `callees`,
//! `implementations`, `unresolved`, `trace` and `impact`, plus the MCP row shapes.

use codekurve_core::{Confidence, RelationshipKind};
use codekurve_store::repo::{
    self, PageRequest, StoredRelationship, StoredSymbol, StoredUnresolved,
};
use codekurve_store::traverse;

use super::envelope::prune_nulls;
use super::page::{page_of, Page};
use super::session::Session;
use crate::commands::{self, CommandError, QueryArgs};

/// Which of the four flat relationship queries [`relationships`] runs
/// — one call site behind `references`/`callers`/`callees`/
/// `implementations` instead of four near-identical command bodies.
#[derive(Debug, Clone, Copy)]
pub enum RelKind {
    /// References to the target symbol.
    References,
    /// Symbols that call the target.
    Callers,
    /// Symbols the target calls.
    Callees,
    /// Symbols that implement the target.
    Implementations,
}
/// Shared body of `references`/`callers`/`callees`/`implementations`:
/// resolve the subject symbol, run the single indexed SELECT, then
/// page it in SQL. Extracted from `commands::relationship_command`.
pub fn relationships(
    s: &Session,
    kind: RelKind,
    args: &QueryArgs,
) -> Result<Page<StoredRelationship>, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let symbol_id = commands::resolve_symbol(conn, project_id, args.symbol_id, args.symbol_name)?;
    let min_confidence = commands::parse_confidence(args.min_confidence)?;
    let query_fn = match kind {
        RelKind::References => repo::references,
        RelKind::Callers => repo::callers,
        RelKind::Callees => repo::callees,
        RelKind::Implementations => repo::implementations,
    };

    let window = PageRequest {
        limit: args.limit,
        offset: args.offset.unwrap_or(0),
    };
    let paged = query_fn(conn, project_id, &symbol_id, min_confidence, window)
        .map_err(|e| CommandError::from(e.to_string()))?;
    Ok(page_of(paged, window.offset))
}

/// The symbol a query's `symbol_id`/`symbol_name` names, as the relationship
/// tools' `anchor` (`symbol_id`, `qualified_name`). Used when a result has no
/// rows to take the anchor from, so the caller still sees what was resolved.
pub fn subject_anchor(s: &Session, args: &QueryArgs) -> Result<serde_json::Value, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let id = commands::resolve_symbol(conn, project_id, args.symbol_id, args.symbol_name)?;
    let symbol = repo::find_symbol_by_id(conn, project_id, &id)
        .map_err(|e| CommandError::from(e.to_string()))?;
    Ok(serde_json::json!({
        "symbol_id": id,
        "qualified_name": symbol.map(|sym| sym.qualified_name),
    }))
}

/// Extracted from `commands::trace`: bounded forward BFS from the
/// resolved source symbol to `to`, also resolved through
/// [`commands::resolve_symbol`] (an ambiguous target exits 6 exactly like an
/// ambiguous source).
pub fn trace(
    s: &Session,
    args: &QueryArgs,
    to: &str,
) -> Result<traverse::BfsOutcome, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let from = commands::resolve_symbol(conn, project_id, args.symbol_id, args.symbol_name)?;
    let target = commands::resolve_symbol(conn, project_id, None, Some(to))?;
    let min_confidence = commands::parse_confidence(args.min_confidence)?;

    let adjacency =
        traverse::LazyAdjacency::new(conn, false).map_err(|e| CommandError::from(e.to_string()))?;
    let caps = commands::bfs_caps(args.depth);
    traverse::bfs(adjacency, &from, Some(&target), &caps, None, min_confidence)
        .map_err(|e| CommandError::from(e.to_string()))
}

/// Extracted from `commands::impact`: bounded reverse BFS —
/// everything that potentially depends on the resolved symbol, never
/// guaranteed, truncated rather than silently incomplete.
/// Edge kinds whose source depends on its target, so a change to the target
/// can reach the source. Structural edges (`defines`, `exports`) are left
/// out: a method's enclosing class or file does not change when the method
/// body does, and following them fans out to every user of the class.
/// `contains` is followed only downward from a start type to its members,
/// the one place [`traverse::ImpactAdjacency`] yields it.
const IMPACT_KINDS: &[RelationshipKind] = &[
    RelationshipKind::Imports,
    RelationshipKind::Contains,
    RelationshipKind::References,
    RelationshipKind::Calls,
    RelationshipKind::Constructs,
    RelationshipKind::Inherits,
    RelationshipKind::Implements,
    RelationshipKind::Overrides,
    RelationshipKind::UsesType,
    RelationshipKind::Reads,
    RelationshipKind::Writes,
    RelationshipKind::Decorates,
    RelationshipKind::Injects,
    RelationshipKind::RegisteredAs,
    RelationshipKind::HandlesRoute,
    RelationshipKind::Triggers,
    RelationshipKind::PersistsTo,
];

/// Symbol kinds whose members carry the type's behaviour, so impact on the
/// type also starts from them.
const TYPE_KINDS: &[&str] = &["class", "interface", "struct", "enum"];

/// The confidence floor `impact` applies when the caller gives none.
const IMPACT_DEFAULT_CONFIDENCE: Confidence = Confidence::Medium;

pub fn impact(s: &Session, args: &QueryArgs) -> Result<traverse::BfsOutcome, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let symbol_id = commands::resolve_symbol(conn, project_id, args.symbol_id, args.symbol_name)?;
    // A `low` edge is a by-name guess among several candidates; followed by
    // default, one guess fans out to every endpoint calling a same-named
    // method elsewhere. Asking for `low` explicitly still follows them.
    let min_confidence =
        commands::parse_confidence(args.min_confidence)?.or(Some(IMPACT_DEFAULT_CONFIDENCE));

    let start_is_type = repo::find_symbol_by_id(conn, project_id, &symbol_id)
        .map_err(|e| CommandError::from(e.to_string()))?
        .is_some_and(|sym| TYPE_KINDS.contains(&sym.kind.as_str()));
    let adjacency =
        traverse::ImpactAdjacency::new(conn, start_is_type.then_some(symbol_id.as_str()))
            .map_err(|e| CommandError::from(e.to_string()))?;
    let caps = commands::bfs_caps(args.depth);
    traverse::bfs(
        adjacency,
        &symbol_id,
        None,
        &caps,
        Some(IMPACT_KINDS),
        min_confidence,
    )
    .map_err(|e| CommandError::from(e.to_string()))
}

/// One row (path, line range, confidence, provenance) for a
/// [`traverse::Reached`] node — `trace_path`/`analyze_impact`'s shared row
/// shape (MCP-only; the CLI's `trace_json`/`reached_json` stay unchanged).
/// `sym` is the node's own symbol row, looked up for all nodes at once by
/// [`reached_rows`] (`Reached` only carries the id).
/// `routes` lists the HTTP routes the node handles, so an impact answer names
/// the endpoints a change reaches without a second query.
fn reached_row(
    r: &traverse::Reached,
    sym: Option<&StoredSymbol>,
    routes: Option<&Vec<String>>,
) -> serde_json::Value {
    prune_nulls(serde_json::json!({
        "symbol_id": r.symbol_id,
        "qualified_name": sym.map(|sym| sym.qualified_name.clone()),
        "depth": r.depth,
        "start_line": sym.map(|sym| sym.span.start_line),
        "end_line": sym.map(|sym| sym.span.end_line),
        "confidence": r.via.as_ref().map(|e| e.confidence.clone()),
        "provenance": r.via.as_ref().map(|e| e.provenance.clone()),
        "via_kind": r.via.as_ref().map(|e| e.kind.clone()),
        "predecessor": r.predecessor,
        "routes": routes,
    }))
}

/// Rows for `nodes`, in order, from one batched symbol lookup (not one query
/// per node).
fn reached_rows(
    s: &Session,
    nodes: &[&traverse::Reached],
) -> Result<Vec<serde_json::Value>, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let ids: Vec<&str> = nodes.iter().map(|r| r.symbol_id.as_str()).collect();
    let symbols = repo::find_symbols_by_ids(conn, project_id, &ids)
        .map_err(|e| CommandError::from(e.to_string()))?;
    let routes = repo::routes_by_handler(conn, project_id, &ids)
        .map_err(|e| CommandError::from(e.to_string()))?;
    Ok(nodes
        .iter()
        .map(|r| reached_row(r, symbols.get(&r.symbol_id), routes.get(&r.symbol_id)))
        .collect())
}

/// Every reached node as a row (see [`reached_row`]), for `trace_path`/
/// `analyze_impact`'s MCP result.
pub fn bfs_rows(
    s: &Session,
    outcome: &traverse::BfsOutcome,
) -> Result<Vec<serde_json::Value>, CommandError> {
    let nodes: Vec<&traverse::Reached> = outcome.reached.iter().collect();
    reached_rows(s, &nodes)
}

/// `trace_path`'s answer: only the nodes on the found path, start first, in
/// order — not every node the search visited on the way.
pub fn path_rows(
    s: &Session,
    outcome: &traverse::BfsOutcome,
) -> Result<Vec<serde_json::Value>, CommandError> {
    let Some(path) = &outcome.path else {
        return Ok(Vec::new());
    };
    let by_id: std::collections::HashMap<&str, &traverse::Reached> = outcome
        .reached
        .iter()
        .map(|r| (r.symbol_id.as_str(), r))
        .collect();
    let mut ids: Vec<&str> = Vec::with_capacity(path.len() + 1);
    if let Some(start) = outcome.reached.first() {
        ids.push(start.symbol_id.as_str());
    }
    ids.extend(path.iter().map(|edge| edge.neighbor_symbol_id.as_str()));
    let nodes: Vec<&traverse::Reached> =
        ids.iter().filter_map(|id| by_id.get(id).copied()).collect();
    reached_rows(s, &nodes)
}

/// One row (path, line range, confidence, provenance) for a
/// [`StoredRelationship`] — `find_references`/`find_callers`/`find_callees`/
/// `find_implementations`'s MCP result shape (the CLI's `relationship_json`
/// stays unchanged, no `path`).
pub fn relationship_row(r: &StoredRelationship) -> serde_json::Value {
    serde_json::json!({
        "source_symbol_id": r.source_symbol_id,
        "source_qualified_name": r.source_qualified_name,
        "target_symbol_id": r.target_symbol_id,
        "target_qualified_name": r.target_qualified_name,
        "target_external": r.target_external,
        "kind": r.kind,
        "path": r.source_relative_path,
        "start_line": r.start_line,
        "start_column": r.start_column,
        "confidence": r.confidence,
        "provenance": r.provenance,
        "reason": r.reason,
    })
}

/// `references`/`callers`/`implementations` are all "what points at symbol
/// X" — `target_*` is the fixed X, identical on every row. `callees` is "what
/// X points at" — `source_*` is the fixed X instead. `routes`/`entry_points`
/// have no such single anchor (different rows name different handlers), so
/// they stay on plain `relationship_row` — never call this for them.
pub fn relationship_anchor_is_target(kind: RelKind) -> bool {
    !matches!(kind, RelKind::Callees)
}

/// One resolved-symbol identity — `target_*`'s three fields for an
/// anchor-is-target query, `source_*`'s two (no `external`: the anchor is
/// always a project symbol, never `target_external`'s "outside the index"
/// case) for an anchor-is-source one.
pub fn relationship_anchor(r: &StoredRelationship, anchor_is_target: bool) -> serde_json::Value {
    if anchor_is_target {
        serde_json::json!({
            "symbol_id": r.target_symbol_id,
            "qualified_name": r.target_qualified_name,
            "external": r.target_external,
        })
    } else {
        serde_json::json!({
            "symbol_id": r.source_symbol_id,
            "qualified_name": r.source_qualified_name,
        })
    }
}

/// [`relationship_row`] minus the fixed anchor side's fields — every row in
/// one `references`/`callers`/`callees`/`implementations` call shares that
/// identity (see [`relationship_anchor_is_target`]), so repeating it per row
/// is pure waste: on a 193-row real-world query this cut ~38% of the payload
/// with zero information lost (the caller already knows what it asked for).
pub fn relationship_row_compact(
    r: &StoredRelationship,
    anchor_is_target: bool,
) -> serde_json::Value {
    if anchor_is_target {
        serde_json::json!({
            "source_symbol_id": r.source_symbol_id,
            "source_qualified_name": r.source_qualified_name,
            "kind": r.kind,
            "start_line": r.start_line,
            "start_column": r.start_column,
            "confidence": r.confidence,
            "provenance": r.provenance,
            "reason": r.reason,
        })
    } else {
        serde_json::json!({
            "target_symbol_id": r.target_symbol_id,
            "target_qualified_name": r.target_qualified_name,
            "target_external": r.target_external,
            "kind": r.kind,
            "start_line": r.start_line,
            "start_column": r.start_column,
            "confidence": r.confidence,
            "provenance": r.provenance,
            "reason": r.reason,
        })
    }
}

/// [`unresolved`]'s filter. Every field is optional — no filter at all lists
/// the whole project's unresolved references, which is the common entry point
/// ("what did the analyzer give up on?"). Not `QueryArgs`: that shape
/// *requires* a subject symbol, and this query's whole point is that it works
/// without one.
pub struct UnresolvedFilter<'a> {
    /// Substring filter on the unresolved target text.
    pub target_text: Option<&'a str>,
    /// Restrict to unresolved references from this symbol id.
    pub symbol_id: Option<&'a str>,
    /// Restrict to unresolved references from this symbol name.
    pub symbol_name: Option<&'a str>,
    /// Maximum number of rows to return.
    pub limit: Option<usize>,
    /// Number of rows to skip before the first returned row.
    pub offset: Option<usize>,
}

/// The references the analyzer recorded but refused to turn into edges, with
/// the `reason` it recorded — same pagination/truncation semantics as
/// [`relationships`]. Answers "`find_implementations` came back empty, but
/// this class clearly implements something — what happened?".
pub fn unresolved(
    s: &Session,
    filter: &UnresolvedFilter,
) -> Result<Page<StoredUnresolved>, CommandError> {
    let (conn, project_id) = s.indexed()?;
    // Only resolve a subject symbol when one was actually named —
    // `resolve_symbol` errors on (None, None), which is a legitimate call
    // here (list everything), not a usage mistake.
    let symbol_id = match (filter.symbol_id, filter.symbol_name) {
        (None, None) => None,
        (id, name) => Some(commands::resolve_symbol(conn, project_id, id, name)?),
    };

    let window = PageRequest {
        limit: filter.limit,
        offset: filter.offset.unwrap_or(0),
    };
    let paged = repo::unresolved(
        conn,
        project_id,
        filter.target_text,
        symbol_id.as_deref(),
        window,
    )
    .map_err(|e| CommandError::from(e.to_string()))?;
    Ok(page_of(paged, window.offset))
}

/// Unresolved references grouped by target name, most referenced first. The
/// overview an agent reads before drilling into one target with
/// [`unresolved`].
pub fn unresolved_targets(
    s: &Session,
    limit: Option<usize>,
    offset: usize,
) -> Result<Page<repo::UnresolvedTarget>, CommandError> {
    let (conn, project_id) = s.indexed()?;
    let paged = repo::unresolved_targets(conn, project_id, PageRequest { limit, offset })
        .map_err(|e| CommandError::from(e.to_string()))?;
    Ok(page_of(paged, offset))
}

/// One row for a [`StoredUnresolved`] — shared by the CLI's `--json`
/// and the `codekurve_find_unresolved` MCP tool (unlike `relationship_json`,
/// there is no pre-existing golden CLI shape to preserve, so one shape
/// serves both). No `start_line`/`provenance`: `unresolved_references` stores
/// neither (see [`StoredUnresolved`]); `path` locates the row instead.
/// `occurrences` counts the references the row groups.
pub fn unresolved_row(u: &StoredUnresolved) -> serde_json::Value {
    serde_json::json!({
        "source_symbol_id": u.source_symbol_id,
        "source_qualified_name": u.source_qualified_name,
        "path": u.source_relative_path,
        "kind": u.relationship_kind,
        "target_text": u.target_text,
        "reason": u.reason,
        "confidence": u.confidence,
        "candidate_count": u.candidate_count,
        "occurrences": u.occurrences,
    })
}
