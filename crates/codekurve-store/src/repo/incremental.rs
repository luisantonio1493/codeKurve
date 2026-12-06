//! Incremental writes: removing a file, and applying one batch of changed,
//! deleted and re-analyzed files inside the caller's transaction.

use codekurve_core::{Confidence, RelationshipKind};
use rusqlite::{params, Transaction};

use super::ids::file_id;
use super::model::{FileInput, RelationshipInput, UnresolvedReferenceInput};
use super::sql::{exec, placeholders, ID_CHUNK};
use super::write::{
    delete_file_owned_relationships, delete_file_owned_rows, delete_symbols_of_files,
    insert_file_and_symbols, persist_relationships, persist_unresolved, persist_unresolved_rows,
    Conflict,
};
use crate::error::Result;

// Test-only count of the DELETE statements `park_inbound_edges` runs.
#[cfg(test)]
thread_local! {
    static PARK_DELETE_STATEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// An edge from one file into a symbol of another, read before that symbol is
/// deleted. The target's name is gone once the symbol is removed.
struct InboundEdge {
    rel_id: String,
    source_symbol_id: String,
    source_file_id: String,
    kind: String,
    target_symbol_id: String,
    target_name: String,
}

/// Every relationship from another file into the symbols of `file_ids`.
fn collect_inbound_edges(
    tx: &Transaction,
    project_id: &str,
    file_ids: &[String],
) -> Result<Vec<InboundEdge>> {
    let mut edges = Vec::new();
    for file_id in file_ids {
        let mut stmt = tx.prepare_cached(
            "SELECT r.id, r.source_symbol_id, r.source_file_id, r.kind, r.target_symbol_id, s.name
             FROM relationships r
             JOIN symbols s ON s.id = r.target_symbol_id
             WHERE r.project_id = ?1 AND s.file_id = ?2 AND r.source_file_id != ?2",
        )?;
        let rows = stmt.query_map(params![project_id, file_id], |row| {
            Ok(InboundEdge {
                rel_id: row.get(0)?,
                source_symbol_id: row.get(1)?,
                source_file_id: row.get(2)?,
                kind: row.get(3)?,
                target_symbol_id: row.get(4)?,
                target_name: row.get(5)?,
            })
        })?;
        for row in rows {
            edges.push(row?);
        }
    }
    Ok(edges)
}

/// Replaces each edge with an `unresolved_references` row whose target text is
/// the target symbol's bare name. The rows are persisted in one call, because
/// ids are `stable_id`s keyed by (file, symbol, kind, target name). Edges from
/// one outside file into same-named symbols of different files share a key and
/// rely on the ordinal that only one call's `seen` map can hand out. An
/// identical reference may already be parked from an earlier pass, and that row
/// is kept.
fn park_inbound_edges(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    edges: &[InboundEdge],
    reason: &str,
) -> Result<()> {
    // One DELETE per ID_CHUNK edges. The parked rows are the same set, so only
    // the statement count changes.
    for chunk in edges.chunks(ID_CHUNK) {
        #[cfg(test)]
        PARK_DELETE_STATEMENTS.with(|c| c.set(c.get() + 1));
        exec(
            tx,
            &format!(
                "DELETE FROM relationships WHERE id IN ({})",
                placeholders(chunk.len())
            ),
            rusqlite::params_from_iter(chunk.iter().map(|edge| edge.rel_id.as_str())),
        )?;
    }
    let unresolved: Vec<UnresolvedReferenceInput> = edges
        .iter()
        .map(|edge| UnresolvedReferenceInput {
            source_symbol_id: Some(edge.source_symbol_id.clone()),
            source_file_id: edge.source_file_id.clone(),
            relationship_kind: parse_relationship_kind(&edge.kind),
            target_text: edge.target_name.clone(),
            context_json: None,
            candidate_count: 0,
            reason: reason.to_string(),
            confidence: Confidence::Unresolved,
        })
        .collect();
    persist_unresolved_rows(tx, project_id, ts, &unresolved, Conflict::Ignore)
}

/// Removes a tracked file entirely: its own symbols, its own outbound edges
/// and its `files` row. Every inbound edge, meaning a relationship from another
/// file that targets one of this file's symbols, becomes an
/// `unresolved_references` row rather than being dropped silently. The target
/// text is the target symbol's bare `name`, matching how by-name resolution
/// looks targets up.
pub fn delete_file(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    relative_path: &str,
) -> Result<()> {
    let file_id = file_id(project_id, relative_path);
    let inbound = collect_inbound_edges(tx, project_id, std::slice::from_ref(&file_id))?;
    park_inbound_edges(
        tx,
        project_id,
        ts,
        &inbound,
        "target symbol's file was deleted",
    )?;

    delete_file_owned_rows(tx, project_id, &file_id)?;
    exec(tx, "DELETE FROM files WHERE id = ?1", params![file_id])?;
    Ok(())
}

/// Applies one incremental batch's data changes in the caller's transaction.
/// Each `deleted` path goes through [`delete_file`]. Each `files[i]` has its
/// stale rows replaced by its fresh ones. `relationships` and `unresolved` cover
/// every file in `files` together, in one call each. This keeps `stable_id`'s
/// per-call ordinal, and therefore every row's id, identical to a full
/// `reindex` over the same rows.
///
/// This function does not write `index_state`. The caller stamps the pending
/// count and `last_verified_at` in the same transaction via `mark_verified`
/// before committing, so freshness metadata and data cannot disagree.
pub fn apply_incremental(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    files: &[FileInput],
    relationships: &[RelationshipInput],
    unresolved: &[UnresolvedReferenceInput],
    deleted: &[String],
) -> Result<usize> {
    for path in deleted {
        delete_file(tx, project_id, ts, path)?;
    }
    // Two full passes over `files`, not one interleaved pass. Every batch
    // file's own edges must be gone before any batch file's symbols are
    // deleted. See `delete_file_owned_relationships`.
    for file in files {
        delete_file_owned_relationships(tx, project_id, &file_id(project_id, &file.relative_path))?;
    }
    // An edge that still points into a batch file's symbols comes from a file
    // outside the batch, such as a dependent of a dependent, or one that could
    // not be re-read. The batch's symbols are deleted and re-inserted, almost
    // always with the same ids, so those edges stay valid. Remember them, let the
    // foreign-key check wait for the commit, then park as unresolved only the
    // edges whose target symbol is really gone.
    let batch_file_ids: Vec<String> = files
        .iter()
        .map(|file| file_id(project_id, &file.relative_path))
        .collect();
    let inbound = collect_inbound_edges(tx, project_id, &batch_file_ids)?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
    delete_symbols_of_files(tx, &batch_file_ids)?;

    let mut count = 0;
    for file in files {
        count += insert_file_and_symbols(tx, project_id, ts, file)?;
    }
    let mut gone = Vec::new();
    for edge in inbound {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM symbols WHERE id = ?1)",
            params![edge.target_symbol_id],
            |row| row.get(0),
        )?;
        if !exists {
            gone.push(edge);
        }
    }
    park_inbound_edges(
        tx,
        project_id,
        ts,
        &gone,
        "target symbol was removed; this file was not re-analyzed",
    )?;
    persist_relationships(tx, project_id, ts, relationships)?;
    persist_unresolved(tx, project_id, ts, unresolved)?;
    Ok(count)
}

/// Reverse of `RelationshipKind::as_str`, used to rebuild an unresolved row
/// from a `relationships.kind` text column. Every stored value was written by
/// `as_str`, so the fallback is unreachable in practice. It stays total rather
/// than panicking on a read path.
fn parse_relationship_kind(s: &str) -> RelationshipKind {
    match s {
        "defines" => RelationshipKind::Defines,
        "contains" => RelationshipKind::Contains,
        "imports" => RelationshipKind::Imports,
        "exports" => RelationshipKind::Exports,
        "references" => RelationshipKind::References,
        "calls" => RelationshipKind::Calls,
        "constructs" => RelationshipKind::Constructs,
        "inherits" => RelationshipKind::Inherits,
        "implements" => RelationshipKind::Implements,
        "overrides" => RelationshipKind::Overrides,
        "usestype" => RelationshipKind::UsesType,
        "reads" => RelationshipKind::Reads,
        _ => RelationshipKind::Writes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;
    use codekurve_core::{Confidence, Provenance, RelationshipKind, SymbolKind};

    /// exactly one parked unresolved row per edge (target text, reason, kind,
    /// confidence) and no relationship pointing at the deleted file.
    #[test]
    fn delete_file_parks_each_inbound_edge_with_its_reason() {
        let (mut conn, pid) = parked_edges_fixture();
        let tx = conn.transaction().unwrap();
        delete_file(&tx, &pid, &now_ts(), "t.ts").unwrap();
        tx.commit().unwrap();

        assert_eq!(count(&conn, "relationships"), 0);
        let mut stmt = conn
            .prepare(
                "SELECT target_text, reason, relationship_kind, confidence, candidate_count
                 FROM unresolved_references ORDER BY target_text",
            )
            .unwrap();
        let rows: Vec<(String, String, String, String, i64)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        let parked = "target symbol's file was deleted";
        let row = |target: &str| {
            (
                target.to_string(),
                parked.to_string(),
                "reads".to_string(),
                "unresolved".to_string(),
                0,
            )
        };
        assert_eq!(rows, vec![row("Alpha"), row("Beta"), row("Gamma")]);
    }

    /// not one statement per edge.
    #[test]
    fn parking_inbound_edges_deletes_them_in_one_statement() {
        let (mut conn, pid) = parked_edges_fixture();
        PARK_DELETE_STATEMENTS.with(|c| c.set(0));
        let tx = conn.transaction().unwrap();
        delete_file(&tx, &pid, &now_ts(), "t.ts").unwrap();
        tx.commit().unwrap();

        assert_eq!(PARK_DELETE_STATEMENTS.with(|c| c.get()), 1);
    }

    /// A batch file's symbols are deleted and re-inserted with the same ids;
    /// an outside file's edge into one that survives must stay an edge (it
    /// used to be demoted to unresolved, so an incremental index drifted from
    /// a clean rebuild: 1,509 edges lost on the real C# project).
    #[test]
    fn inbound_edges_into_surviving_symbols_of_batch_files_are_kept() {
        let (mut conn, pid, _run, _x) = inbound_fixture();
        let tx = conn.transaction().unwrap();
        let batch = [named_file("a", "Name"), named_file("b", "Name")];
        apply_incremental(&tx, &pid, &now_ts(), &batch, &[], &[], &[]).unwrap();
        tx.commit().unwrap();

        assert_eq!(count(&conn, "relationships"), 2);
        assert_eq!(count(&conn, "unresolved_references"), 0);
        let dangling: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM relationships r
                 WHERE NOT EXISTS (SELECT 1 FROM symbols s WHERE s.id = r.target_symbol_id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dangling, 0);
    }

    /// Edges into symbols the batch removed are parked as unresolved. Two
    /// edges from one outside file into same-named symbols of two batch files
    /// share an unresolved-id key; their ids must not collide.
    #[test]
    fn inbound_edges_into_removed_same_named_symbols_do_not_collide() {
        let (mut conn, pid, _run, _x) = inbound_fixture();
        let tx = conn.transaction().unwrap();
        let batch = [named_file("a", "Other"), named_file("b", "Other")];
        apply_incremental(&tx, &pid, &now_ts(), &batch, &[], &[], &[]).unwrap();
        tx.commit().unwrap();

        assert_eq!(count(&conn, "relationships"), 0);
        assert_eq!(count(&conn, "unresolved_references"), 2);
    }

    #[test]
    fn inbound_edge_matching_an_existing_unresolved_row_does_not_collide() {
        let (mut conn, pid, run, file_x) = inbound_fixture();
        // The same logical reference is already parked as unresolved.
        let tx = conn.transaction().unwrap();
        persist_unresolved(
            &tx,
            &pid,
            "ts0",
            &[UnresolvedReferenceInput {
                source_symbol_id: Some(run),
                source_file_id: file_x,
                relationship_kind: RelationshipKind::Reads,
                target_text: "Name".to_string(),
                context_json: None,
                candidate_count: 9,
                reason: "ambiguous: 9 candidates".to_string(),
                confidence: Confidence::Unresolved,
            }],
        )
        .unwrap();
        tx.commit().unwrap();

        // `a` loses `Name`: x's edge into it is parked next to the old row.
        let tx = conn.transaction().unwrap();
        apply_incremental(
            &tx,
            &pid,
            &now_ts(),
            &[named_file("a", "Other")],
            &[],
            &[],
            &[],
        )
        .unwrap();
        tx.commit().unwrap();

        // `x` still reads b.Name.
        assert_eq!(count(&conn, "relationships"), 1);
        assert!(count(&conn, "unresolved_references") >= 1);
    }

    /// exactly the batch files' rows and leaves every other file's search
    /// entries alone.
    #[test]
    fn apply_incremental_replaces_fts_rows_for_the_whole_batch_only() {
        let file = |path: &str, name: &str| FileInput {
            relative_path: path.to_string(),
            language: "typescript".to_string(),
            content_hash: format!("hash-{name}"),
            modified_ns: 0,
            size_bytes: 10,
            symbols: vec![symbol(name, SymbolKind::Function, 0)],
        };
        let mut conn = db::open_in_memory().unwrap();
        let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let before = [
            file("a.ts", "quokka"),
            file("b.ts", "emu"),
            file("c.ts", "tapir"),
        ];
        reindex(&mut conn, &pid, &before, &[], &[]).unwrap();

        let tx = conn.transaction().unwrap();
        let batch = [file("a.ts", "walrus"), file("b.ts", "ibex")];
        apply_incremental(&tx, &pid, &now_ts(), &batch, &[], &[], &[]).unwrap();
        tx.commit().unwrap();

        let names = |q: &str| search(&conn, &pid, q, 50).unwrap().len();
        assert_eq!(names("quokka"), 0);
        assert_eq!(names("emu"), 0);
        assert_eq!(names("walrus"), 1);
        assert_eq!(names("ibex"), 1);
        assert_eq!(names("tapir"), 1);
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("symbols_fts"), count("symbols"));
        assert_eq!(count("symbols"), 3);
    }

    /// `reindex_rolls_back_completely_on_relationship_error` at the
    /// `apply_incremental` in full, AND must leave `pending_files` exactly
    #[test]
    fn apply_incremental_rolls_back_and_leaves_pending_files_set() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let symbols_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        let files_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();

        {
            let tx = conn.transaction().unwrap();
            set_pending_files(&tx, &pid, "ts-t1", 1).unwrap();
            tx.commit().unwrap();
        }

        // violates the `source_symbol_id` foreign key — the whole batch
        // transaction must roll back before `mark_verified` ever runs.
        let result = (|| -> Result<()> {
            let tx = conn.transaction()?;
            let files = vec![FileInput {
                relative_path: "src/member.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "new-hash".to_string(),
                modified_ns: 999,
                size_bytes: 42,
                symbols: vec![symbol("MemberService", SymbolKind::Class, 0)],
            }];
            let bogus = vec![RelationshipInput {
                source_symbol_id: "sym-does-not-exist".to_string(),
                target_symbol_id: None,
                target_external: None,
                kind: RelationshipKind::Contains,
                provenance: Provenance::Extracted,
                confidence: Confidence::Exact,
                source_file_id: "fil-does-not-exist".to_string(),
                start_line: None,
                start_column: None,
                reason: None,
            }];
            apply_incremental(&tx, &pid, "ts-t2", &files, &bogus, &[], &[])?;
            mark_verified(&tx, &pid, "ts-t2")?;
            tx.commit()?;
            Ok(())
        })();
        assert!(result.is_err());

        let symbols_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        let files_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(symbols_after, symbols_before, "previous generation intact");
        assert_eq!(files_after, files_before, "previous generation intact");

        let pending: i64 = conn
            .query_row(
                "SELECT pending_files FROM index_state WHERE project_id = ?1",
                params![pid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            pending, 1,
            "the pending count set before the failed batch survives its rollback"
        );
    }

    /// Edges to Unresolved"): deleting `src/a.ts` removes its own symbols,
    /// and `src/b.ts`'s dangling call edge becomes an
    /// `unresolved_references` row rather than disappearing silently.
    #[test]
    fn delete_file_converts_inbound_edge_to_unresolved() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![
            FileInput {
                relative_path: "src/a.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "hash-a".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("doWork", SymbolKind::Function, 0)],
            },
            FileInput {
                relative_path: "src/b.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "hash-b".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("run", SymbolKind::Function, 0)],
            },
        ];
        reindex(&mut conn, &project, &files, &[], &[]).unwrap();

        let sym_id = |path: &str, name: &str| -> String {
            conn.query_row(
                "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE f.relative_path = ?1 AND s.name = ?2",
                params![path, name],
                |r| r.get(0),
            )
            .unwrap()
        };
        let fil_id = |path: &str| -> String {
            conn.query_row(
                "SELECT id FROM files WHERE relative_path = ?1",
                params![path],
                |r| r.get(0),
            )
            .unwrap()
        };
        let do_work = sym_id("src/a.ts", "doWork");
        let run = sym_id("src/b.ts", "run");
        let file_b = fil_id("src/b.ts");

        let relationships = vec![RelationshipInput {
            source_symbol_id: run.clone(),
            target_symbol_id: Some(do_work.clone()),
            target_external: None,
            kind: RelationshipKind::Calls,
            provenance: Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_b,
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        }];
        reindex(&mut conn, &project, &files, &relationships, &[]).unwrap();

        {
            let tx = conn.transaction().unwrap();
            delete_file(&tx, &project, "ts-delete", "src/a.ts").unwrap();
            tx.commit().unwrap();
        }

        let a_files: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE relative_path = 'src/a.ts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(a_files, 0);

        let remaining_calls: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM relationships WHERE source_symbol_id = ?1",
                params![run],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            remaining_calls, 0,
            "the dangling edge was removed, not left dangling"
        );

        let (target_text, kind): (String, String) = conn
            .query_row(
                "SELECT target_text, relationship_kind FROM unresolved_references
                 WHERE source_symbol_id = ?1",
                params![run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(target_text, "doWork");
        assert_eq!(kind, "calls");
    }

    /// Regression (Fase 8 pilot, real-repo incremental edit crash): when an
    /// incremental batch re-submits BOTH a file whose symbol is targeted by
    /// "Dependent Re-Resolution Scope" D-set correctly pulls the dependent
    /// in), `apply_incremental` must not delete the target's symbols before
    /// the dependent's own edge referencing them is gone too — `foreign_keys
    /// = ON` checks are immediate, so doing it file-by-file in one
    /// interleaved pass trips `FOREIGN KEY constraint failed` depending on
    /// slice order, even though the edge is about to be rebuilt identically
    /// a few statements later in the same transaction.
    #[test]
    fn apply_incremental_reindexing_a_target_and_its_dependent_together_does_not_violate_fk() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![
            FileInput {
                relative_path: "src/a.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "hash-a".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("doWork", SymbolKind::Function, 0)],
            },
            FileInput {
                relative_path: "src/b.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "hash-b".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("run", SymbolKind::Function, 0)],
            },
        ];
        reindex(&mut conn, &project, &files, &[], &[]).unwrap();

        let sym_id = |path: &str, name: &str| -> String {
            conn.query_row(
                "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE f.relative_path = ?1 AND s.name = ?2",
                params![path, name],
                |r| r.get(0),
            )
            .unwrap()
        };
        let fil_id = |path: &str| -> String {
            conn.query_row(
                "SELECT id FROM files WHERE relative_path = ?1",
                params![path],
                |r| r.get(0),
            )
            .unwrap()
        };
        let do_work = sym_id("src/a.ts", "doWork");
        let run = sym_id("src/b.ts", "run");
        let file_b = fil_id("src/b.ts");

        let relationships = vec![RelationshipInput {
            source_symbol_id: run.clone(),
            target_symbol_id: Some(do_work.clone()),
            target_external: None,
            kind: RelationshipKind::Calls,
            provenance: Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_b,
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        }];
        reindex(&mut conn, &project, &files, &relationships, &[]).unwrap();

        // Incremental batch re-submits BOTH files (a.ts is "the edit", b.ts
        // is the D-set dependent pulled in because its edge targets a.ts's
        // symbol) — same content, so the same deterministic symbol/file ids
        // come back out, but the delete-then-reinsert sequence must not trip
        // over the still-live inbound edge partway through.
        let tx = conn.transaction().unwrap();
        apply_incremental(&tx, &project, "ts-incr", &files, &relationships, &[], &[])
            .expect("must not violate the foreign-key constraint mid-batch");
        tx.commit().unwrap();

        let remaining_calls: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM relationships WHERE kind = 'calls'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            remaining_calls, 1,
            "the edge survives the round-trip intact"
        );
    }
}
