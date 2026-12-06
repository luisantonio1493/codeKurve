//! Bounded graph traversal over `relationships` edges: `bfs` is a
//! hand-rolled breadth-first search, with no graph crate, that asks a
//! [`Neighbors`] source for each visited node's edges. Production uses
//! [`LazyAdjacency`] (one indexed lookup per visited node, so cost follows
//! the caps, not the project size). [`load_adjacency`] builds the same graph
//! eagerly and serves as the reference the lazy source is tested against.
//! `trace` (a target is given) finds the shortest path within a
//! depth/node/edge/time budget. `impact` (no target) explores everything
//! reachable within the same budget. Every cap that fires sets `truncated`
//! and a reason, so a result is never silently incomplete.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use codekurve_core::{Confidence, RelationshipKind};
use rusqlite::{params, Connection};

use crate::error::Result;
use crate::repo::confidence_rank;

/// One edge out of (or, under `load_adjacency(reverse = true)`, into) a node.
/// It is a display-model string tuple, matching `StoredRelationship`, rather
/// than the `RelationshipKind`, `Confidence` and `Provenance` enums re-parsed
/// from storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub neighbor_symbol_id: String,
    pub kind: String,
    pub confidence: String,
    pub provenance: String,
}

/// Where [`bfs`] gets a node's outgoing edges (incoming, for a reverse walk).
/// Edges must come back in `relationships` row order: that order decides
/// which of several equal-length paths BFS reports.
pub trait Neighbors {
    fn neighbors(&mut self, node: &str) -> Result<Vec<Edge>>;
}

impl Neighbors for &HashMap<String, Vec<Edge>> {
    fn neighbors(&mut self, node: &str) -> Result<Vec<Edge>> {
        Ok(self.get(node).cloned().unwrap_or_default())
    }
}

/// Fetches edges on demand, one prepared-statement lookup per visited node.
/// A bounded BFS visits at most `max_nodes` nodes, so this costs the same on
/// a 100-file project as on a 100k-file one, where [`load_adjacency`] reads
/// every relationship in the project first (~50 ms per call on 10k files).
///
/// No `project_id` filter: symbol ids hash their file id, which hashes the
/// project id, so an id never matches another project's rows. Leaving it out
/// also leaves `(source_symbol_id, kind)`/`(target_symbol_id, kind)` as the
/// only usable index, even on a database without planner statistics.
pub struct LazyAdjacency<'conn> {
    stmt: rusqlite::Statement<'conn>,
}

impl<'conn> LazyAdjacency<'conn> {
    /// `reverse = false` walks source -> target (`trace`); `true` walks
    /// target -> source (`impact`). Same edge set as [`load_adjacency`].
    pub fn new(conn: &'conn Connection, reverse: bool) -> Result<Self> {
        let sql = if reverse {
            "SELECT source_symbol_id, kind, confidence, provenance
             FROM relationships WHERE target_symbol_id = ?1 ORDER BY rowid"
        } else {
            "SELECT target_symbol_id, kind, confidence, provenance
             FROM relationships
             WHERE source_symbol_id = ?1 AND target_symbol_id IS NOT NULL
             ORDER BY rowid"
        };
        Ok(Self {
            stmt: conn.prepare(sql)?,
        })
    }
}

impl Neighbors for LazyAdjacency<'_> {
    fn neighbors(&mut self, node: &str) -> Result<Vec<Edge>> {
        let rows = self.stmt.query_map(params![node], |row| {
            Ok(Edge {
                neighbor_symbol_id: row.get(0)?,
                kind: row.get(1)?,
                confidence: row.get(2)?,
                provenance: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

/// The reverse walk `impact` takes. A type is mostly used through its members
/// (`_service.Run()` is a call to `Run`, not an edge to the type), so when the
/// walk starts at a type, its members are reached over the type's `contains`
/// edges and their dependents follow. Incoming `contains` edges are dropped:
/// a method's class does not depend on the method. Only the start type
/// expands; a type reached later (a subclass) does not pull in its members.
pub struct ImpactAdjacency<'conn> {
    reverse: LazyAdjacency<'conn>,
    start_type: Option<String>,
    members: rusqlite::Statement<'conn>,
}

impl<'conn> ImpactAdjacency<'conn> {
    /// `start_type` is the start symbol's id when it is a type.
    pub fn new(conn: &'conn Connection, start_type: Option<&str>) -> Result<Self> {
        Ok(Self {
            reverse: LazyAdjacency::new(conn, true)?,
            start_type: start_type.map(str::to_string),
            members: conn.prepare(
                "SELECT target_symbol_id, kind, confidence, provenance
                 FROM relationships
                 WHERE source_symbol_id = ?1 AND kind = 'contains'
                   AND target_symbol_id IS NOT NULL
                 ORDER BY rowid",
            )?,
        })
    }
}

impl Neighbors for ImpactAdjacency<'_> {
    fn neighbors(&mut self, node: &str) -> Result<Vec<Edge>> {
        let contains = RelationshipKind::Contains.as_str();
        let mut edges = self.reverse.neighbors(node)?;
        edges.retain(|edge| edge.kind != contains);
        if self.start_type.as_deref() == Some(node) {
            let members = self.members.query_map(params![node], |row| {
                Ok(Edge {
                    neighbor_symbol_id: row.get(0)?,
                    kind: row.get(1)?,
                    confidence: row.get(2)?,
                    provenance: row.get(3)?,
                })
            })?;
            for member in members {
                edges.push(member?);
            }
        }
        Ok(edges)
    }
}

/// Load every in-project relationship edge as an adjacency list. Edges with
/// no `target_symbol_id` (external/unresolved targets) are dead ends — not
/// traversable — and excluded. `reverse = false` keys by source (walk
/// forward, for `trace`); `reverse = true` keys by target (walk backward,
/// for `impact`).
pub fn load_adjacency(
    conn: &Connection,
    project_id: &str,
    reverse: bool,
) -> Result<HashMap<String, Vec<Edge>>> {
    let mut stmt = conn.prepare(
        "SELECT source_symbol_id, target_symbol_id, kind, confidence, provenance
         FROM relationships
         WHERE project_id = ?1 AND target_symbol_id IS NOT NULL
         ORDER BY rowid",
    )?;
    let rows = stmt.query_map(params![project_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;

    let mut adjacency: HashMap<String, Vec<Edge>> = HashMap::new();
    for row in rows {
        let (source, target, kind, confidence, provenance) = row?;
        let (node, neighbor) = if reverse {
            (target, source)
        } else {
            (source, target)
        };
        adjacency.entry(node).or_default().push(Edge {
            neighbor_symbol_id: neighbor,
            kind,
            confidence,
            provenance,
        });
    }
    Ok(adjacency)
}

/// Why a bounded BFS stopped before exhausting the reachable graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruncationReason {
    MaxDepth,
    MaxNodes,
    MaxEdges,
    MaxDuration,
}

/// One node discovered during BFS: the edge (and predecessor) that first
/// reached it. `via`/`predecessor` are `None` only for the start node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached {
    pub symbol_id: String,
    pub depth: u32,
    pub via: Option<Edge>,
    pub predecessor: Option<String>,
}

/// Caps a single BFS run must respect.
#[derive(Debug, Clone, Copy)]
pub struct BfsCaps {
    pub max_depth: u32,
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_duration: Duration,
}

/// Outcome of one BFS run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BfsOutcome {
    /// Every node reached, in BFS (shortest-hop) order; always includes
    /// `start` at depth 0.
    pub reached: Vec<Reached>,
    /// For `trace` (`target` supplied): the edge sequence from `start` to
    /// `target`, in order, if found within the caps. Always `None` for
    /// `impact` (`target: None` — there is no single target to path to).
    pub path: Option<Vec<Edge>>,
    pub truncated: bool,
    pub truncated_reason: Option<TruncationReason>,
}

/// Bounded BFS over `adjacency` (see [`Neighbors`]). `target` requests a
/// shortest path (`trace`, which returns early once found). `None` explores
/// everything reachable up to the caps (`impact`). `allowed_kinds` and
/// `min_confidence`, when given, filter which edges may be followed at all.
pub fn bfs(
    mut adjacency: impl Neighbors,
    start: &str,
    target: Option<&str>,
    caps: &BfsCaps,
    allowed_kinds: Option<&[RelationshipKind]>,
    min_confidence: Option<Confidence>,
) -> Result<BfsOutcome> {
    let started_at = Instant::now();
    let mut visited: HashSet<String> = HashSet::new();
    // Each queued node carries its depth, so no separate depth map is needed.
    let mut queue: VecDeque<(String, u32)> = VecDeque::new();
    let mut reached: Vec<Reached> = Vec::new();
    let mut predecessor: HashMap<String, (String, Edge)> = HashMap::new();
    let mut edges_examined: usize = 0;
    let mut depth_capped = false;
    let mut truncated_reason: Option<TruncationReason> = None;

    visited.insert(start.to_string());
    queue.push_back((start.to_string(), 0));
    reached.push(Reached {
        symbol_id: start.to_string(),
        depth: 0,
        via: None,
        predecessor: None,
    });

    if target == Some(start) {
        return Ok(BfsOutcome {
            reached,
            path: Some(Vec::new()),
            truncated: false,
            truncated_reason: None,
        });
    }

    'bfs: while let Some((node, depth)) = queue.pop_front() {
        let edges = adjacency.neighbors(&node)?;
        if depth >= caps.max_depth {
            if !edges.is_empty() {
                depth_capped = true;
            }
            continue;
        }
        for edge in &edges {
            if started_at.elapsed() > caps.max_duration {
                truncated_reason = Some(TruncationReason::MaxDuration);
                break 'bfs;
            }
            if let Some(kinds) = allowed_kinds {
                if !kinds.iter().any(|k| k.as_str() == edge.kind) {
                    continue;
                }
            }
            if let Some(min) = min_confidence {
                if confidence_rank(&edge.confidence) < confidence_rank(min.as_str()) {
                    continue;
                }
            }

            edges_examined += 1;
            if edges_examined > caps.max_edges {
                truncated_reason = Some(TruncationReason::MaxEdges);
                break 'bfs;
            }
            if visited.contains(&edge.neighbor_symbol_id) {
                continue;
            }
            if reached.len() >= caps.max_nodes {
                truncated_reason = Some(TruncationReason::MaxNodes);
                break 'bfs;
            }

            visited.insert(edge.neighbor_symbol_id.clone());
            let next_depth = depth + 1;
            predecessor.insert(
                edge.neighbor_symbol_id.clone(),
                (node.clone(), edge.clone()),
            );
            reached.push(Reached {
                symbol_id: edge.neighbor_symbol_id.clone(),
                depth: next_depth,
                via: Some(edge.clone()),
                predecessor: Some(node.clone()),
            });

            if Some(edge.neighbor_symbol_id.as_str()) == target {
                let path = reconstruct_path(&predecessor, start, &edge.neighbor_symbol_id);
                return Ok(BfsOutcome {
                    reached,
                    path: Some(path),
                    truncated: false,
                    truncated_reason: None,
                });
            }

            queue.push_back((edge.neighbor_symbol_id.clone(), next_depth));
        }
    }

    if truncated_reason.is_none() && depth_capped {
        truncated_reason = Some(TruncationReason::MaxDepth);
    }

    Ok(BfsOutcome {
        reached,
        path: None,
        truncated: truncated_reason.is_some(),
        truncated_reason,
    })
}

/// Walk `predecessor` back from `target` to `start`, collecting edges in
/// traversal order.
fn reconstruct_path(
    predecessor: &HashMap<String, (String, Edge)>,
    start: &str,
    target: &str,
) -> Vec<Edge> {
    let mut path = Vec::new();
    let mut current = target.to_string();
    while current != start {
        let Some((prev, edge)) = predecessor.get(&current) else {
            break;
        };
        path.push(edge.clone());
        current = prev.clone();
    }
    path.reverse();
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, repo};
    use codekurve_core::{LanguageId, SourceSpan, Symbol, SymbolKind};

    fn edge(neighbor: &str, kind: RelationshipKind, confidence: Confidence) -> Edge {
        Edge {
            neighbor_symbol_id: neighbor.to_string(),
            kind: kind.as_str().to_string(),
            confidence: confidence.as_str().to_string(),
            provenance: "extracted".to_string(),
        }
    }

    fn caps(max_depth: u32) -> BfsCaps {
        BfsCaps {
            max_depth,
            max_nodes: 1000,
            max_edges: 1000,
            max_duration: Duration::from_secs(5),
        }
    }

    /// A -> B via 2 `calls` edges; depth=5 finds it, `truncated:false`.
    #[test]
    fn path_found_within_depth() {
        let mut adjacency: HashMap<String, Vec<Edge>> = HashMap::new();
        adjacency.insert(
            "a".into(),
            vec![edge("mid", RelationshipKind::Calls, Confidence::Exact)],
        );
        adjacency.insert(
            "mid".into(),
            vec![edge("b", RelationshipKind::Calls, Confidence::Exact)],
        );

        let outcome = bfs(&adjacency, "a", Some("b"), &caps(5), None, None).unwrap();
        let path = outcome.path.expect("path should be found within depth 5");
        assert_eq!(path.len(), 2);
        assert!(!outcome.truncated);
        assert_eq!(outcome.truncated_reason, None);
    }

    /// Shortest path is 6 hops; depth=3 gives no path, `truncated:true reason:max_depth`.
    #[test]
    fn depth_limit_exceeded() {
        let mut adjacency: HashMap<String, Vec<Edge>> = HashMap::new();
        let chain = ["a", "n1", "n2", "n3", "n4", "n5", "b"];
        for pair in chain.windows(2) {
            adjacency.insert(
                pair[0].to_string(),
                vec![edge(pair[1], RelationshipKind::Calls, Confidence::Exact)],
            );
        }

        let outcome = bfs(&adjacency, "a", Some("b"), &caps(3), None, None).unwrap();
        assert!(outcome.path.is_none());
        assert!(outcome.truncated);
        assert_eq!(outcome.truncated_reason, Some(TruncationReason::MaxDepth));
    }

    /// Reverse graph exceeds max-nodes: `truncated:true` with partial results,
    /// never silently incomplete.
    #[test]
    fn reverse_impact_truncation() {
        let mut adjacency: HashMap<String, Vec<Edge>> = HashMap::new();
        // Reverse-keyed adjacency: "root" is depended on by dep1/dep2/dep3.
        adjacency.insert(
            "root".into(),
            vec![
                edge("dep1", RelationshipKind::Calls, Confidence::Exact),
                edge("dep2", RelationshipKind::Calls, Confidence::Exact),
                edge("dep3", RelationshipKind::Calls, Confidence::Exact),
            ],
        );

        let tight_caps = BfsCaps {
            max_depth: 10,
            max_nodes: 2,
            max_edges: 100,
            max_duration: Duration::from_secs(5),
        };
        let outcome = bfs(&adjacency, "root", None, &tight_caps, None, None).unwrap();
        assert!(outcome.truncated);
        assert_eq!(outcome.truncated_reason, Some(TruncationReason::MaxNodes));
        assert!(!outcome.reached.is_empty());
        assert!(outcome.reached.len() <= 2);
    }

    /// `min_confidence` filters which edges BFS may follow at all: a Low
    /// edge is skipped, so a path only reachable through it is never found.
    #[test]
    fn min_confidence_filters_edges() {
        let mut adjacency: HashMap<String, Vec<Edge>> = HashMap::new();
        adjacency.insert(
            "a".into(),
            vec![edge("b", RelationshipKind::Calls, Confidence::Low)],
        );

        let outcome = bfs(
            &adjacency,
            "a",
            Some("b"),
            &caps(5),
            None,
            Some(Confidence::High),
        )
        .unwrap();
        assert!(outcome.path.is_none());
        // No cap fired — the target is just unreachable under the filter,
        // not truncated.
        assert!(!outcome.truncated);
    }

    fn symbol(name: &str, kind: SymbolKind) -> Symbol {
        Symbol {
            name: name.to_string(),
            qualified_name: format!("src/graph.ts::{name}"),
            kind,
            language: LanguageId::TypeScript,
            span: SourceSpan {
                start_byte: 0,
                end_byte: 1,
                start_line: 1,
                start_column: 0,
                end_line: 1,
                end_column: 1,
            },
            parent: None,
            signature_fingerprint: String::new(),
            visibility: codekurve_core::Visibility::Default,
            is_partial: false,
            is_record: false,
            partial_ordinal: None,
            roles: Vec::new(),
        }
    }

    /// `load_adjacency` round-trips real `relationships` rows into the
    /// forward/reverse-keyed shape `bfs` expects.
    #[test]
    fn load_adjacency_builds_forward_and_reverse_maps() {
        let mut conn = db::open_in_memory().unwrap();
        let project = repo::upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![repo::FileInput {
            relative_path: "src/graph.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 10,
            symbols: vec![
                symbol("A", SymbolKind::Function),
                symbol("B", SymbolKind::Function),
            ],
        }];
        repo::reindex(&mut conn, &project, &files, &[], &[]).unwrap();

        let a_id: String = conn
            .query_row("SELECT id FROM symbols WHERE name = 'A'", [], |r| r.get(0))
            .unwrap();
        let b_id: String = conn
            .query_row("SELECT id FROM symbols WHERE name = 'B'", [], |r| r.get(0))
            .unwrap();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();

        let relationships = vec![repo::RelationshipInput {
            source_symbol_id: a_id.clone(),
            target_symbol_id: Some(b_id.clone()),
            target_external: None,
            kind: RelationshipKind::Calls,
            provenance: codekurve_core::Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_id,
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        }];
        repo::reindex(&mut conn, &project, &files, &relationships, &[]).unwrap();

        let forward = load_adjacency(&conn, &project, false).unwrap();
        assert_eq!(forward[&a_id][0].neighbor_symbol_id, b_id);

        let reverse = load_adjacency(&conn, &project, true).unwrap();
        assert_eq!(reverse[&b_id][0].neighbor_symbol_id, a_id);
    }

    /// `LazyAdjacency` must be a drop-in for `load_adjacency`: identical
    /// `BfsOutcome`s (reached order, paths, truncation) in both directions,
    /// across generous and tight caps, kind-mixed nodes, confidence filters
    /// and dangling external targets.
    #[test]
    fn lazy_adjacency_matches_eager_adjacency() {
        const N: usize = 60;
        let mut conn = db::open_in_memory().unwrap();
        let project = repo::upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![repo::FileInput {
            relative_path: "src/graph.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 10,
            symbols: (0..N)
                .map(|n| symbol(&format!("s{n}"), SymbolKind::Function))
                .collect(),
        }];
        repo::reindex(&mut conn, &project, &files, &[], &[]).unwrap();
        let ids: Vec<String> = (0..N)
            .map(|n| {
                conn.query_row(
                    "SELECT id FROM symbols WHERE name = ?1",
                    params![format!("s{n}")],
                    |r| r.get(0),
                )
                .unwrap()
            })
            .collect();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();

        let kinds = [
            RelationshipKind::Calls,
            RelationshipKind::References,
            RelationshipKind::Implements,
        ];
        let confidences = [Confidence::Exact, Confidence::High, Confidence::Low];
        let mut relationships = Vec::new();
        for n in 0..N {
            for (step, salt) in [(7, 3), (13, 5), (29, 11)] {
                let pick = (n * step + salt) % 3;
                relationships.push(repo::RelationshipInput {
                    source_symbol_id: ids[n].clone(),
                    // Every 9th edge points outside the project: not walkable.
                    target_symbol_id: (n % 9 != 0).then(|| ids[(n * step + salt) % N].clone()),
                    target_external: (n % 9 == 0).then(|| "External".to_string()),
                    kind: kinds[pick],
                    provenance: codekurve_core::Provenance::Extracted,
                    confidence: confidences[(pick + n) % 3],
                    source_file_id: file_id.clone(),
                    start_line: Some(n as u32),
                    start_column: Some(step as u32),
                    reason: None,
                });
            }
        }
        repo::reindex(&mut conn, &project, &files, &relationships, &[]).unwrap();

        let cap_sets = [
            caps(10),
            caps(2),
            BfsCaps {
                max_depth: 10,
                max_nodes: 5,
                max_edges: 1000,
                max_duration: Duration::from_secs(5),
            },
            BfsCaps {
                max_depth: 10,
                max_nodes: 1000,
                max_edges: 7,
                max_duration: Duration::from_secs(5),
            },
        ];
        let mut compared = 0;
        for reverse in [false, true] {
            let eager = load_adjacency(&conn, &project, reverse).unwrap();
            for start in [0, 1, 17, 42] {
                for target in [None, Some(ids[(start + 31) % N].as_str())] {
                    for cap in &cap_sets {
                        for min in [None, Some(Confidence::High)] {
                            let expected =
                                bfs(&eager, &ids[start], target, cap, None, min).unwrap();
                            let lazy = LazyAdjacency::new(&conn, reverse).unwrap();
                            let actual = bfs(lazy, &ids[start], target, cap, None, min).unwrap();
                            assert_eq!(actual, expected, "reverse={reverse} start={start}");
                            compared += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(compared, 2 * 4 * 2 * 4 * 2);
    }

    /// A single node's edges come straight from the database through
    /// `LazyAdjacency`, with no full-graph load in between.
    #[test]
    fn lazy_adjacency_answers_a_single_node() {
        let mut conn = db::open_in_memory().unwrap();
        let project = repo::upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let names = ["A", "B", "X", "Y"];
        let files = vec![repo::FileInput {
            relative_path: "src/graph.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 10,
            symbols: names
                .iter()
                .map(|n| symbol(n, SymbolKind::Function))
                .collect(),
        }];
        repo::reindex(&mut conn, &project, &files, &[], &[]).unwrap();
        let ids: HashMap<&str, String> = names
            .iter()
            .map(|n| {
                let id: String = conn
                    .query_row("SELECT id FROM symbols WHERE name = ?1", [n], |r| r.get(0))
                    .unwrap();
                (*n, id)
            })
            .collect();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let rel = |from: &str, to: &str| repo::RelationshipInput {
            source_symbol_id: ids[from].clone(),
            target_symbol_id: Some(ids[to].clone()),
            target_external: None,
            kind: RelationshipKind::Calls,
            provenance: codekurve_core::Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_id.clone(),
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        };
        // A -> B and X -> Y: asking about X must return only X's edge.
        let relationships = vec![rel("A", "B"), rel("X", "Y")];
        repo::reindex(&mut conn, &project, &files, &relationships, &[]).unwrap();

        let mut lazy = LazyAdjacency::new(&conn, false).unwrap();
        let edges = lazy.neighbors(&ids["X"]).unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].neighbor_symbol_id, ids["Y"]);
    }
}
