//! `codekurve export <output.html>` — one self-contained HTML file picturing
//! a symbol's **bidirectional** neighbourhood (what it reaches, and what
//! reaches it), so the picture explains the symbol's place in the system
//! rather than only its blast radius.
//!
//! This is a generated artifact, not a web UI: no server, no daemon, no
//! network, nothing running. The file opens over `file://` and renders
//! identically with the network cable unplugged. See
//! `docs/adr/0013-html-subgraph-export.md`.
//!
//! Split follows `query.rs`'s print/return convention one step further:
//! [`build`] does the database work, [`render`] is a pure
//! `(nodes, edges, focus) -> String` function, and [`run`] is the only part
//! that touches the filesystem or stdout.

mod render;
mod template;

pub use render::render;

use std::collections::HashMap;
use std::path::Path;

use codekurve_store::traverse::{self, BfsOutcome};

use crate::commands::{self, CommandError, QueryArgs};
use crate::query::{self, Session};

/// Hops from the focus symbol when `--depth` is not given. Two is enough to
/// show "who calls me / what do I use, and one step past that" while staying
/// legible on two rings.
const DEFAULT_DEPTH: u32 = 2;

/// One node in the exported picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Stable symbol id.
    pub id: String,
    /// The readable tail of the qualified name — see [`local_name`].
    pub label: String,
    /// Fully qualified name of the symbol.
    pub qualified_name: String,
    /// `path:line`, shown as secondary text under the label.
    pub location: String,
    /// Hops from the focus symbol, in either direction; drives the ring.
    pub depth: u32,
}

/// One edge, in real relationship direction (`from` is the relationship's
/// source even when it was discovered by the reverse walk).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphEdge {
    /// Id of the source node.
    pub from: String,
    /// Id of the target node.
    pub to: String,
    /// Relationship kind, such as `calls` or `imports`.
    pub kind: String,
    /// Confidence level of the edge.
    pub confidence: String,
    /// How the edge was found: `extracted`, `resolved` or `heuristic`.
    pub provenance: String,
}

/// Everything [`render`] needs. Deliberately owns no `Connection`: the whole
/// point of this shape is that the HTML can be generated — and tested —
/// without a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    /// Nodes in the exported picture, including the focus symbol.
    pub nodes: Vec<Node>,
    /// Edges between the nodes.
    pub edges: Vec<GraphEdge>,
    /// Symbol id of the centre node.
    pub focus: String,
    /// `Some(reason)` when a BFS cap fired: the picture is incomplete and
    /// says so in the HTML itself, not only on stderr.
    pub truncated: Option<String>,
}

// ---------------------------------------------------------------------------
// Command
// ---------------------------------------------------------------------------

/// `codekurve export <output.html> --symbol-name <name>|--symbol-id <id>
/// [--depth N] [--root <path>] [--yes]`.
pub fn run(args: &QueryArgs, output: &Path, yes: bool) -> Result<(), CommandError> {
    // Checked before any work: an export that clobbers a file the user meant
    // to keep is worse than one that refuses.
    if output.exists() && !yes {
        return Err(CommandError::from(format!(
            "refusing to overwrite existing file {}; pass --yes to replace it",
            output.display()
        )));
    }

    let session = Session::open(args.root)?;
    if let Session::Indexed {
        conn, project_id, ..
    } = &session
    {
        for w in query::pending_warning(conn, project_id) {
            eprintln!("warning: {w}");
        }
    }

    let graph = build(&session, args)?;
    std::fs::write(output, render(&graph))
        .map_err(|e| CommandError::from(format!("could not write {}: {e}", output.display())))?;

    println!(
        "wrote {} ({} node(s), {} edge(s))",
        output.display(),
        graph.nodes.len(),
        graph.edges.len()
    );
    if let Some(reason) = &graph.truncated {
        eprintln!("warning: neighbourhood truncated ({reason}); the export says so too");
    }
    Ok(())
}

/// Bidirectional neighbourhood: the existing bounded BFS (`traverse::bfs` over `LazyAdjacency`)
/// run once forward and once over the reverse-keyed edges, then merged.
/// No new traversal — the caps, the truncation reasons and the
/// `min_confidence` filter are exactly the ones `trace`/`impact` already
/// respect.
fn build(session: &Session, args: &QueryArgs) -> Result<Graph, CommandError> {
    let (conn, project_id) = session.indexed()?;
    let focus = commands::resolve_symbol(conn, project_id, args.symbol_id, args.symbol_name)?;
    let min_confidence = commands::parse_confidence(args.min_confidence)?;
    let caps = commands::bfs_caps(Some(args.depth.unwrap_or(DEFAULT_DEPTH)));

    let mut outcomes = Vec::new();
    for reverse in [false, true] {
        let adjacency = traverse::LazyAdjacency::new(conn, reverse)
            .map_err(|e| CommandError::from(e.to_string()))?;
        outcomes.push(
            traverse::bfs(adjacency, &focus, None, &caps, None, min_confidence)
                .map_err(|e| CommandError::from(e.to_string()))?,
        );
    }
    merge(session, &focus, &outcomes[0], &outcomes[1])
}

/// Fold the forward and reverse walks into one node/edge set.
///
/// Each walk is a BFS *tree*: `Reached::via` records only the edge that first
/// reached a node, so a node reachable two ways contributes one edge per
/// direction, not all of them. That is what keeps the picture readable, and
/// it is the same set `trace`/`impact` already report.
fn merge(
    session: &Session,
    focus: &str,
    forward: &BfsOutcome,
    reverse: &BfsOutcome,
) -> Result<Graph, CommandError> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen_edges: HashMap<(String, String, String), ()> = HashMap::new();

    for (outcome, is_reverse) in [(forward, false), (reverse, true)] {
        for r in &outcome.reached {
            match seen.get(&r.symbol_id) {
                // A node found by both walks keeps the shorter hop count —
                // the ring should show the closest way to the focus.
                Some(&i) => nodes[i].depth = nodes[i].depth.min(r.depth),
                None => {
                    seen.insert(r.symbol_id.clone(), nodes.len());
                    nodes.push(describe(session, &r.symbol_id, r.depth));
                }
            }
            let (Some(via), Some(pred)) = (&r.via, &r.predecessor) else {
                continue;
            };
            // The reverse walk keys adjacency by target, so a hop from
            // `pred` to `r.symbol_id` is really the edge `r.symbol_id ->
            // pred`. Store every edge in real relationship direction.
            let (from, to) = if is_reverse {
                (r.symbol_id.clone(), pred.clone())
            } else {
                (pred.clone(), r.symbol_id.clone())
            };
            let key = (from.clone(), to.clone(), via.kind.clone());
            if seen_edges.insert(key, ()).is_none() {
                edges.push(GraphEdge {
                    from,
                    to,
                    kind: via.kind.clone(),
                    confidence: via.confidence.clone(),
                    provenance: via.provenance.clone(),
                });
            }
        }
    }

    let truncated = [forward, reverse]
        .iter()
        .find_map(|o| o.truncated_reason)
        .map(|r| truncation_reason(r).to_string());

    Ok(Graph {
        nodes,
        edges,
        focus: focus.to_string(),
        truncated,
    })
}

/// A node's display fields, falling back to the bare id when the row is gone
/// from a stale index — one lookup miss must not fail the whole export.
fn describe(session: &Session, id: &str, depth: u32) -> Node {
    match query::get_symbol(session, id, 0) {
        Ok(d) => Node {
            id: id.to_string(),
            label: local_name(&d.symbol.qualified_name),
            qualified_name: d.symbol.qualified_name.clone(),
            location: format!("{}:{}", d.symbol.relative_path, d.symbol.span.start_line),
            depth,
        },
        Err(_) => Node {
            id: id.to_string(),
            label: id.to_string(),
            qualified_name: id.to_string(),
            location: String::new(),
            depth,
        },
    }
}

/// The readable tail of a qualified name
/// (`Source/Models/TodoItem.cs::MinimalApi.Models.TodoItem` ->
/// `MinimalApi.Models.TodoItem`), the treatment `codekurve-tui`'s explorer
/// settled on: CodeKurve qualified names embed the file path, so printing the
/// whole one next to the `path:line` secondary text repeats the path twice
/// and overflows the label.
pub(super) fn local_name(qualified: &str) -> String {
    qualified
        .rsplit("::")
        .next()
        .unwrap_or(qualified)
        .to_string()
}

fn truncation_reason(r: traverse::TruncationReason) -> &'static str {
    match r {
        traverse::TruncationReason::MaxDepth => "max_depth",
        traverse::TruncationReason::MaxNodes => "max_nodes",
        traverse::TruncationReason::MaxEdges => "max_edges",
        traverse::TruncationReason::MaxDuration => "max_duration",
    }
}
