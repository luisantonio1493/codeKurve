//! Row writers. [`reindex`] rebuilds a whole project; the `pub(super)` helpers
//! here are also used one batch at a time by `incremental.rs`.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, Transaction};

use super::ids::{file_id, stable_id, symbol_id, symbol_key};
use super::model::{FileInput, IndexOutcome, RelationshipInput, UnresolvedReferenceInput};
use super::sql::{exec, now_ts, placeholders, ID_CHUNK};
use super::status::mark_verified;
use crate::error::Result;

/// Rebuild the whole index for a project in a single transaction. The index is
/// disposable: the previous generation is wiped and replaced.
pub fn reindex(
    conn: &mut Connection,
    project_id: &str,
    files: &[FileInput],
    relationships: &[RelationshipInput],
    unresolved: &[UnresolvedReferenceInput],
) -> Result<IndexOutcome> {
    let tx = conn.transaction()?;

    // Relationships and unresolved rows reference symbols and files, so they
    // must go first: `foreign_keys = ON` makes the later deletes fail otherwise.
    for sql in [
        "DELETE FROM relationships WHERE project_id = ?1",
        "DELETE FROM unresolved_references WHERE project_id = ?1",
        "DELETE FROM symbols_fts WHERE symbol_id IN
             (SELECT id FROM symbols WHERE project_id = ?1)",
        "DELETE FROM symbols WHERE project_id = ?1",
        "DELETE FROM files WHERE project_id = ?1",
    ] {
        exec(&tx, sql, params![project_id])?;
    }

    let ts = now_ts();
    let mut symbols = 0;
    for file in files {
        symbols += insert_file_and_symbols(&tx, project_id, &ts, file)?;
    }

    persist_relationships(&tx, project_id, &ts, relationships)?;
    persist_unresolved(&tx, project_id, &ts, unresolved)?;
    // A full reindex is itself a maximal batch, so it verifies the whole
    // project and clears any pending count in the same transaction.
    mark_verified(&tx, project_id, &ts)?;

    tx.commit()?;
    Ok(IndexOutcome {
        files: files.len(),
        symbols,
    })
}

/// Inserts (or, via `ON CONFLICT`, updates) one file's row and every symbol it
/// owns. Shared by [`reindex`] (prior rows already wiped by the caller) and
/// `apply_incremental` (prior rows cleared by [`delete_file_owned_rows`]
/// first). Returns the number of symbol rows written.
pub(super) fn insert_file_and_symbols(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    file: &FileInput,
) -> Result<usize> {
    let file_id = file_id(project_id, &file.relative_path);
    exec(
        tx,
        "INSERT INTO files(id, project_id, relative_path, language, size_bytes,
             content_hash, modified_ns, parse_status, generation, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'ok', 1, ?8, ?8)
         ON CONFLICT(project_id, relative_path) DO UPDATE SET
             language = excluded.language,
             size_bytes = excluded.size_bytes,
             content_hash = excluded.content_hash,
             modified_ns = excluded.modified_ns,
             updated_at = excluded.updated_at",
        params![
            file_id,
            project_id,
            file.relative_path,
            file.language,
            file.size_bytes as i64,
            file.content_hash,
            file.modified_ns,
            ts,
        ],
    )?;

    let mut count = 0;
    // Same-named blocks (`namespace A.B { } namespace A.B { }`) share a key.
    // Keep the first, so one such file cannot fail the whole index.
    let mut seen_keys = HashSet::new();
    for symbol in &file.symbols {
        let symbol_key = symbol_key(
            symbol.language.as_str(),
            &file.relative_path,
            symbol.kind.as_str(),
            &symbol.qualified_name,
            &symbol.signature_fingerprint,
            symbol.partial_ordinal,
        );
        if !seen_keys.insert(symbol_key.clone()) {
            continue;
        }
        let symbol_id = symbol_id(&file_id, &symbol_key);
        let mut roles = symbol.roles.clone();
        roles.sort();
        roles.dedup();
        let roles_text = roles
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>()
            .join(",");
        exec(
            tx,
            "INSERT INTO symbols(id, project_id, file_id, symbol_key, name, qualified_name,
                 kind, language, start_byte, end_byte, start_line, start_column,
                 end_line, end_column, provenance, confidence, visibility, is_partial,
                 is_record, roles, generation, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                 'tree-sitter', 'high', ?15, ?16, ?17, ?18, 1, ?19, ?19)",
            params![
                symbol_id,
                project_id,
                file_id,
                symbol_key,
                symbol.name,
                symbol.qualified_name,
                symbol.kind.as_str(),
                symbol.language.as_str(),
                symbol.span.start_byte as i64,
                symbol.span.end_byte as i64,
                symbol.span.start_line as i64,
                symbol.span.start_column as i64,
                symbol.span.end_line as i64,
                symbol.span.end_column as i64,
                symbol.visibility.as_str(),
                symbol.is_partial,
                symbol.is_record,
                roles_text,
                ts,
            ],
        )?;
        exec(
            tx,
            "INSERT INTO symbols_fts(symbol_id, name, qualified_name, kind, relative_path)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                symbol_id,
                symbol.name,
                symbol.qualified_name,
                symbol.kind.as_str(),
                file.relative_path
            ],
        )?;
        count += 1;
    }
    Ok(count)
}

/// Deletes one file's own symbols (and their FTS rows) plus its own outbound
/// relationships and unresolved rows, as source. Does not touch the `files`
/// row: `insert_file_and_symbols` upserts it, and `delete_file` removes it
/// outright for a genuine delete.
pub(super) fn delete_file_owned_rows(
    tx: &Transaction,
    project_id: &str,
    file_id: &str,
) -> Result<()> {
    delete_file_owned_relationships(tx, project_id, file_id)?;
    delete_file_owned_symbols(tx, file_id)
}

/// First half of [`delete_file_owned_rows`]: this file's own outbound
/// `relationships` and `unresolved_references` rows.
///
/// A multi-file batch must clear every file's own edges before it deletes any
/// file's symbols. Foreign-key checks are immediate here, not deferred. If
/// file A's symbols go while file B, later in the batch, still owns an edge
/// that targets one of them, the delete fails with `FOREIGN KEY constraint
/// failed`, even though B's edge is about to be rebuilt in the same
/// transaction.
pub(super) fn delete_file_owned_relationships(
    tx: &Transaction,
    project_id: &str,
    file_id: &str,
) -> Result<()> {
    exec(
        tx,
        "DELETE FROM relationships WHERE project_id = ?1 AND source_file_id = ?2",
        params![project_id, file_id],
    )?;
    exec(
        tx,
        "DELETE FROM unresolved_references WHERE project_id = ?1 AND source_file_id = ?2",
        params![project_id, file_id],
    )?;
    Ok(())
}

/// Second half of [`delete_file_owned_rows`]: this file's own symbols and their
/// FTS rows. Across a batch, it must run only after every batch file's
/// [`delete_file_owned_relationships`] has run.
fn delete_file_owned_symbols(tx: &Transaction, file_id: &str) -> Result<()> {
    exec(
        tx,
        "DELETE FROM symbols_fts WHERE symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)",
        params![file_id],
    )?;
    exec(
        tx,
        "DELETE FROM symbols WHERE file_id = ?1",
        params![file_id],
    )?;
    Ok(())
}

/// [`delete_file_owned_symbols`] for a whole batch. `symbols_fts` can only be
/// matched by its unindexed `symbol_id`, so every FTS delete scans the whole
/// table. One statement per [`ID_CHUNK`] files, instead of one per file, turns
/// N full scans into one (measured 72 ms down to 5 ms for 50 files of a 5.5k
/// symbol index).
pub(super) fn delete_symbols_of_files(tx: &Transaction, file_ids: &[String]) -> Result<()> {
    for chunk in file_ids.chunks(ID_CHUNK) {
        let list = placeholders(chunk.len());
        exec(
            tx,
            &format!(
                "DELETE FROM symbols_fts WHERE symbol_id IN
                     (SELECT id FROM symbols WHERE file_id IN ({list}))"
            ),
            rusqlite::params_from_iter(chunk.iter()),
        )?;
        exec(
            tx,
            &format!("DELETE FROM symbols WHERE file_id IN ({list})"),
            rusqlite::params_from_iter(chunk.iter()),
        )?;
    }
    Ok(())
}

pub(super) fn persist_relationships(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    relationships: &[RelationshipInput],
) -> Result<()> {
    let mut seen = HashMap::new();
    for rel in relationships {
        let target = rel
            .target_symbol_id
            .as_deref()
            .or(rel.target_external.as_deref())
            .unwrap_or("");
        let start_line = rel.start_line.map(|v| v.to_string()).unwrap_or_default();
        let start_column = rel.start_column.map(|v| v.to_string()).unwrap_or_default();
        let id = stable_id(
            "rel",
            &mut seen,
            &[
                project_id,
                &rel.source_symbol_id,
                rel.kind.as_str(),
                target,
                &start_line,
                &start_column,
            ],
        );
        exec(
            tx,
            "INSERT INTO relationships(id, project_id, source_symbol_id, target_symbol_id,
                 target_external, kind, provenance, confidence, source_file_id,
                 start_line, start_column, reason, generation, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, ?13, ?13)",
            params![
                id,
                project_id,
                rel.source_symbol_id,
                rel.target_symbol_id,
                rel.target_external,
                rel.kind.as_str(),
                rel.provenance.as_str(),
                rel.confidence.as_str(),
                rel.source_file_id,
                rel.start_line,
                rel.start_column,
                rel.reason,
                ts,
            ],
        )?;
    }
    Ok(())
}

pub(super) fn persist_unresolved(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    unresolved: &[UnresolvedReferenceInput],
) -> Result<()> {
    persist_unresolved_rows(tx, project_id, ts, unresolved, Conflict::Fail)
}

/// What to do when an `unresolved_references` row with the same id already
/// exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Conflict {
    /// Fail the statement. A duplicate id inside one full build is a bug.
    Fail,
    /// Skip the row. An identical reference may already be parked from an
    /// earlier pass, and that row is kept.
    Ignore,
}

pub(super) fn persist_unresolved_rows(
    tx: &Transaction,
    project_id: &str,
    ts: &str,
    unresolved: &[UnresolvedReferenceInput],
    on_conflict: Conflict,
) -> Result<()> {
    let insert = match on_conflict {
        Conflict::Fail => "INSERT INTO",
        Conflict::Ignore => "INSERT OR IGNORE INTO",
    };
    let mut seen = HashMap::new();
    for u in unresolved {
        let source_symbol = u.source_symbol_id.as_deref().unwrap_or("");
        let id = stable_id(
            "unr",
            &mut seen,
            &[
                project_id,
                &u.source_file_id,
                source_symbol,
                u.relationship_kind.as_str(),
                &u.target_text,
            ],
        );
        exec(
            tx,
            &format!(
                "{insert} unresolved_references(id, project_id, source_symbol_id, source_file_id,
                 relationship_kind, target_text, context_json, candidate_count, reason,
                 confidence, generation, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?11)"
            ),
            params![
                id,
                project_id,
                u.source_symbol_id,
                u.source_file_id,
                u.relationship_kind.as_str(),
                u.target_text,
                u.context_json,
                u.candidate_count,
                u.reason,
                u.confidence.as_str(),
                ts,
            ],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;
    use codekurve_core::{Confidence, Provenance, RelationshipKind, SymbolKind};
    use rusqlite::Row;

    #[test]
    fn reindex_is_idempotent() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![symbol("MemberService", SymbolKind::Class, 0)],
        }];
        let outcome = reindex(&mut conn, &pid, &files, &[], &[]).unwrap();
        assert_eq!(outcome.symbols, 1);
        // Old symbols from the first generation are gone.
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 1);
        let fts_total: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_total, 1);
    }

    /// `namespace A.B { } namespace A.B { }` in one C# file yields two symbols
    /// with the same `symbol_key`. They must not fail the whole index.
    #[test]
    fn reindex_collapses_duplicate_symbol_keys_within_one_file() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let first = symbol("Shared", SymbolKind::Class, 0);
        let second = symbol("Shared", SymbolKind::Class, 100);
        let files = vec![FileInput {
            relative_path: "src/shared.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![first, second],
        }];

        let outcome = reindex(&mut conn, &project, &files, &[], &[]).unwrap();
        assert_eq!(outcome.symbols, 1);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        let fts_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        assert_eq!(fts_rows, 1);
    }

    /// produces once resolved to symbol ids by its caller.
    #[test]
    fn persists_and_reads_back_relationships() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let source_id: String = conn
            .query_row(
                "SELECT id FROM symbols WHERE name = 'MemberService'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let target_id: String = conn
            .query_row(
                "SELECT id FROM symbols WHERE name = 'findMember'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();

        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![
                symbol("MemberService", SymbolKind::Class, 0),
                symbol("findMember", SymbolKind::Function, 100),
            ],
        }];
        let relationships = vec![RelationshipInput {
            source_symbol_id: source_id.clone(),
            target_symbol_id: Some(target_id.clone()),
            target_external: None,
            kind: RelationshipKind::Contains,
            provenance: Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_id,
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        }];
        reindex(&mut conn, &pid, &files, &relationships, &[]).unwrap();

        let (kind, target): (String, Option<String>) = conn
            .query_row(
                "SELECT kind, target_symbol_id FROM relationships WHERE source_symbol_id = ?1",
                params![source_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "contains");
        assert_eq!(target.as_deref(), Some(target_id.as_str()));
    }

    /// rows must get identical ids whether persisted in one full-batch call
    /// or split across two per-file calls — the shape the incremental engine
    #[test]
    fn relationship_ids_match_full_batch_vs_split_by_file() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![
            FileInput {
                relative_path: "src/a.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![
                    symbol("Foo", SymbolKind::Class, 0),
                    symbol("bar", SymbolKind::Function, 20),
                ],
            },
            FileInput {
                relative_path: "src/b.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![
                    symbol("Baz", SymbolKind::Class, 0),
                    symbol("qux", SymbolKind::Function, 20),
                ],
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
        let (foo, bar) = (sym_id("src/a.ts", "Foo"), sym_id("src/a.ts", "bar"));
        let (baz, qux) = (sym_id("src/b.ts", "Baz"), sym_id("src/b.ts", "qux"));
        let (file_a, file_b) = (fil_id("src/a.ts"), fil_id("src/b.ts"));

        fn rel(source: &str, target: &str, file: &str) -> RelationshipInput {
            RelationshipInput {
                source_symbol_id: source.to_string(),
                target_symbol_id: Some(target.to_string()),
                target_external: None,
                kind: RelationshipKind::Calls,
                provenance: Provenance::Extracted,
                confidence: Confidence::Exact,
                source_file_id: file.to_string(),
                start_line: Some(1),
                start_column: Some(0),
                reason: None,
            }
        }

        let ids_of = |conn: &mut Connection, batches: Vec<Vec<RelationshipInput>>| -> Vec<String> {
            let tx = conn.transaction().unwrap();
            exec(&tx, "DELETE FROM relationships", []).unwrap();
            for batch in &batches {
                persist_relationships(&tx, &project, "ts1", batch).unwrap();
            }
            let mut ids = tx
                .prepare("SELECT id FROM relationships")
                .unwrap()
                .query_map([], |r: &Row| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            tx.commit().unwrap();
            ids.sort();
            ids
        };

        let full_batch = vec![vec![rel(&foo, &bar, &file_a), rel(&baz, &qux, &file_b)]];
        let full_ids = ids_of(&mut conn, full_batch);

        let split_batches = vec![
            vec![rel(&foo, &bar, &file_a)],
            vec![rel(&baz, &qux, &file_b)],
        ];
        let split_ids = ids_of(&mut conn, split_batches);

        assert_eq!(full_ids, split_ids);
        assert_eq!(full_ids.len(), 2);
    }

    #[test]
    fn unresolved_ids_match_full_batch_vs_split_by_file() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();

        fn unr(file: &str, target: &str) -> UnresolvedReferenceInput {
            UnresolvedReferenceInput {
                source_symbol_id: None,
                source_file_id: file.to_string(),
                relationship_kind: RelationshipKind::Calls,
                target_text: target.to_string(),
                context_json: None,
                candidate_count: 0,
                reason: "zero candidates".to_string(),
                confidence: Confidence::Low,
            }
        }

        let ids_of =
            |conn: &mut Connection, batches: Vec<Vec<UnresolvedReferenceInput>>| -> Vec<String> {
                let tx = conn.transaction().unwrap();
                exec(&tx, "DELETE FROM unresolved_references", []).unwrap();
                for batch in &batches {
                    persist_unresolved(&tx, &project, "ts1", batch).unwrap();
                }
                let mut ids = tx
                    .prepare("SELECT id FROM unresolved_references")
                    .unwrap()
                    .query_map([], |r: &Row| r.get::<_, String>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap();
                tx.commit().unwrap();
                ids.sort();
                ids
            };

        let full_batch = vec![vec![unr("fil-a", "doStuff"), unr("fil-b", "doOther")]];
        let full_ids = ids_of(&mut conn, full_batch);

        let split_batches = vec![vec![unr("fil-a", "doStuff")], vec![unr("fil-b", "doOther")]];
        let split_ids = ids_of(&mut conn, split_batches);

        assert_eq!(full_ids, split_ids);
        assert_eq!(full_ids.len(), 2);
    }

    /// relationship row that violates the `source_symbol_id` foreign key
    /// mid-transaction must roll back the whole reindex, leaving the
    /// previous generation's rows untouched rather than a partial write.
    #[test]
    fn reindex_rolls_back_completely_on_relationship_error() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let symbols_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        let files_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();

        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![symbol("MemberService", SymbolKind::Class, 0)],
        }];
        let bogus_relationships = vec![RelationshipInput {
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

        let result = reindex(&mut conn, &pid, &files, &bogus_relationships, &[]);
        assert!(result.is_err());

        let symbols_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        let files_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(symbols_after, symbols_before);
        assert_eq!(files_after, files_before);
    }
}
