//! Dependent-set queries for incremental re-resolution. Each answers "which
//! files outside the changed set might need re-resolving" after a batch changed
//! symbols, namespaces or module names.

use std::collections::HashSet;

use rusqlite::Connection;

use super::ids::file_id;
use super::sql::{escape_like, strings_in_chunks};
use crate::error::Result;

/// Stems per `LIKE` statement in [`dependents_by_unresolved_module`]. Each stem
/// binds two patterns, so this keeps the bound-parameter count small.
const STEM_CHUNK: usize = 100;

/// Files outside `changed_files` with a relationship that points at one of
/// `target_symbol_ids`: a symbol the batch changed or deleted. Bounded by
/// `idx_relationships_target_kind`, since `target_symbol_id` is its leading
/// column.
pub fn dependents_by_target_symbol(
    conn: &Connection,
    project_id: &str,
    target_symbol_ids: &[String],
    changed_files: &[String],
) -> Result<Vec<String>> {
    if target_symbol_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = strings_in_chunks(
        conn,
        project_id,
        "SELECT DISTINCT f.relative_path
         FROM relationships r
         JOIN files f ON f.id = r.source_file_id
         WHERE r.project_id = ? AND r.target_symbol_id",
        target_symbol_ids,
    )?;
    retain_unchanged(&mut out, changed_files);
    Ok(out)
}

/// Files with an `unresolved_references` row whose `target_text` matches one
/// of `target_texts`: names or module specifiers the batch might now satisfy.
/// Bounded by `idx_unresolved_project_target` (`project_id, target_text`).
pub fn dependents_by_unresolved_target(
    conn: &Connection,
    project_id: &str,
    target_texts: &[String],
) -> Result<Vec<String>> {
    if target_texts.is_empty() {
        return Ok(Vec::new());
    }
    strings_in_chunks(
        conn,
        project_id,
        "SELECT DISTINCT f.relative_path
         FROM unresolved_references u
         JOIN files f ON f.id = u.source_file_id
         WHERE u.project_id = ? AND u.target_text",
        target_texts,
    )
}

/// Files outside `changed_files` with a by-name edge into a symbol named like
/// one of `names`. A batch that introduces a symbol with one of these names
/// adds a candidate to every such lookup: a single match can become
/// ambiguous, an ambiguous set grows or passes the candidate cap. Bounded by
/// `idx_symbols_project_name` and `idx_relationships_target_kind`.
pub fn dependents_by_target_name(
    conn: &Connection,
    project_id: &str,
    names: &[String],
    changed_files: &[String],
) -> Result<Vec<String>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = strings_in_chunks(
        conn,
        project_id,
        "SELECT DISTINCT f.relative_path
         FROM symbols t
         JOIN relationships r ON r.target_symbol_id = t.id AND r.kind NOT IN ('contains', 'imports')
         JOIN files f ON f.id = r.source_file_id
         WHERE t.project_id = ? AND t.name",
        names,
    )?;
    retain_unchanged(&mut out, changed_files);
    Ok(out)
}

/// Distinct names of every symbol the stored index holds for `relative_paths`:
/// what those files declared before a batch replaces them.
pub fn symbol_names_for_files(
    conn: &Connection,
    project_id: &str,
    relative_paths: &[String],
) -> Result<HashSet<String>> {
    let file_ids: Vec<String> = relative_paths
        .iter()
        .map(|p| file_id(project_id, p))
        .collect();
    Ok(strings_in_chunks(
        conn,
        project_id,
        "SELECT DISTINCT name FROM symbols WHERE project_id = ? AND file_id",
        &file_ids,
    )?
    .into_iter()
    .collect())
}

/// `(relative_path, name)` of every namespace symbol the stored index holds for
/// `relative_paths`: what those files declared before a batch replaces them.
pub fn namespace_declarations_for_files(
    conn: &Connection,
    project_id: &str,
    relative_paths: &[String],
) -> Result<HashSet<(String, String)>> {
    let file_ids: Vec<String> = relative_paths
        .iter()
        .map(|p| file_id(project_id, p))
        .collect();
    let rows = strings_in_chunks(
        conn,
        project_id,
        "SELECT f.relative_path || char(31) || s.name
         FROM symbols s JOIN files f ON f.id = s.file_id
         WHERE s.project_id = ? AND s.kind = 'namespace' AND s.file_id",
        &file_ids,
    )?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            row.split_once('\u{1f}')
                .map(|(path, name)| (path.to_string(), name.to_string()))
        })
        .collect())
}

/// Files outside `changed_files` with an `imports` edge into a namespace symbol
/// named like one of `namespace_names`. A batch file that newly declares a
/// namespace adds a symbol that every `using N;` importer must now link to.
/// C# `using` imports the namespace, not a file, so none of those importers
/// targets a symbol the batch changed.
pub fn dependents_by_namespace(
    conn: &Connection,
    project_id: &str,
    namespace_names: &[String],
    changed_files: &[String],
) -> Result<Vec<String>> {
    let mut out = strings_in_chunks(
        conn,
        project_id,
        "SELECT DISTINCT f.relative_path
         FROM relationships r
         JOIN symbols t ON t.id = r.target_symbol_id AND t.kind = 'namespace'
         JOIN files f ON f.id = r.source_file_id
         WHERE r.project_id = ? AND r.kind = 'imports' AND t.name",
        namespace_names,
    )?;
    retain_unchanged(&mut out, changed_files);
    Ok(out)
}

/// Files holding a relative import that did not resolve to any project file
/// (`reason = 'module not found in project'`) and whose specifier ends in one
/// of `stems`. Those are imports a newly created module may now satisfy, even
/// when the import names no symbol, as in `import * as M from './m'` or
/// `import './m'`. Bare package specifiers such as `react` never match, since
/// they contain no `/`.
pub fn dependents_by_unresolved_module(
    conn: &Connection,
    project_id: &str,
    stems: &[String],
) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for chunk in stems.chunks(STEM_CHUNK) {
        let clauses = chunk
            .iter()
            .map(|_| "(u.target_text LIKE ? ESCAPE '\\' OR u.target_text LIKE ? ESCAPE '\\')")
            .collect::<Vec<_>>()
            .join(" OR ");
        let sql = format!(
            "SELECT DISTINCT f.relative_path
             FROM unresolved_references u
             JOIN files f ON f.id = u.source_file_id
             WHERE u.project_id = ? AND u.reason = 'module not found in project'
               AND u.target_text LIKE '%/%' AND ({clauses})"
        );
        let mut binds: Vec<String> = vec![project_id.to_string()];
        for stem in chunk {
            let escaped = escape_like(stem);
            binds.push(format!("%/{escaped}"));
            binds.push(format!("%/{escaped}.%"));
        }
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), |row| {
            row.get::<_, String>(0)
        })?;
        found.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// Drops every path that is in `changed_files`: those files are re-resolved
/// anyway, so they are not dependents.
fn retain_unchanged(paths: &mut Vec<String>, changed_files: &[String]) {
    let changed: HashSet<&str> = changed_files.iter().map(String::as_str).collect();
    paths.retain(|path| !changed.contains(path.as_str()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::repo::test_support::*;
    use crate::repo::*;
    use codekurve_core::{Confidence, Provenance, RelationshipKind, SymbolKind};
    use rusqlite::params;

    #[test]
    fn namespace_declarations_and_importers_are_found_by_namespace_name() {
        let (mut conn, pid, _run, file_x) = inbound_fixture();
        // a.ts declares a namespace symbol `NS`; x.ts imports it.
        let files = || {
            let mut a = file_with("a.ts", &["Name"]);
            a.symbols[0].qualified_name = "a.ts::Name".to_string();
            a.symbols.push(symbol("NS", SymbolKind::Namespace, 500));
            a.symbols[1].qualified_name = "a.ts::NS".to_string();
            [a, named_file("b", "Name"), named_file("x", "run")]
        };
        reindex(&mut conn, &pid, &files(), &[], &[]).unwrap();
        let sym = |name: &str| -> String {
            conn.query_row(
                "SELECT id FROM symbols WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .unwrap()
        };
        let edge = RelationshipInput {
            source_symbol_id: sym("run"),
            target_symbol_id: Some(sym("NS")),
            target_external: None,
            kind: RelationshipKind::Imports,
            provenance: Provenance::Heuristic,
            confidence: Confidence::Low,
            source_file_id: file_x,
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        };
        reindex(&mut conn, &pid, &files(), &[edge], &[]).unwrap();

        let declared = namespace_declarations_for_files(
            &conn,
            &pid,
            &["a.ts".to_string(), "b.ts".to_string()],
        )
        .unwrap();
        assert_eq!(
            declared,
            std::collections::HashSet::from([("a.ts".to_string(), "NS".to_string())])
        );
        let importers = dependents_by_namespace(&conn, &pid, &["NS".to_string()], &[]).unwrap();
        assert_eq!(importers, vec!["x.ts".to_string()]);
        assert!(
            dependents_by_namespace(&conn, &pid, &["NS".to_string()], &["x.ts".to_string()])
                .unwrap()
                .is_empty()
        );
    }

    /// exports `doWork`, `b.ts` calls it, `c.ts` is unrelated. When `a.ts`
    /// changes, `dependents_by_target_symbol` must surface `b.ts` and must
    /// NOT surface `c.ts`.
    #[test]
    fn dependents_by_target_symbol_finds_only_true_dependents() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![
            FileInput {
                relative_path: "src/a.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("doWork", SymbolKind::Function, 0)],
            },
            FileInput {
                relative_path: "src/b.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("run", SymbolKind::Function, 0)],
            },
            FileInput {
                relative_path: "src/c.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![symbol("unrelated", SymbolKind::Function, 0)],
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
            source_symbol_id: run,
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

        let dependents =
            dependents_by_target_symbol(&conn, &project, &[do_work], &["src/a.ts".to_string()])
                .unwrap();
        assert_eq!(dependents, vec!["src/b.ts".to_string()]);
    }

    /// `doStuff` reference; `dependents_by_unresolved_target` must surface it
    /// when `doStuff` is one of the newly-satisfiable target texts, and must
    /// NOT surface an unrelated `d.ts` with a different unresolved target.
    #[test]
    fn dependents_by_unresolved_target_finds_only_matching_targets() {
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        let files = vec![
            FileInput {
                relative_path: "src/c.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![],
            },
            FileInput {
                relative_path: "src/d.ts".to_string(),
                language: "typescript".to_string(),
                content_hash: "test-hash".to_string(),
                modified_ns: 0,
                size_bytes: 10,
                symbols: vec![],
            },
        ];
        reindex(&mut conn, &project, &files, &[], &[]).unwrap();
        let fil_id = |path: &str| -> String {
            conn.query_row(
                "SELECT id FROM files WHERE relative_path = ?1",
                params![path],
                |r| r.get(0),
            )
            .unwrap()
        };
        let unresolved = vec![
            UnresolvedReferenceInput {
                source_symbol_id: None,
                source_file_id: fil_id("src/c.ts"),
                relationship_kind: RelationshipKind::Calls,
                target_text: "doStuff".to_string(),
                context_json: None,
                candidate_count: 0,
                reason: "zero candidates".to_string(),
                confidence: Confidence::Unresolved,
            },
            UnresolvedReferenceInput {
                source_symbol_id: None,
                source_file_id: fil_id("src/d.ts"),
                relationship_kind: RelationshipKind::Calls,
                target_text: "doOther".to_string(),
                context_json: None,
                candidate_count: 0,
                reason: "zero candidates".to_string(),
                confidence: Confidence::Unresolved,
            },
        ];
        reindex(&mut conn, &project, &files, &[], &unresolved).unwrap();

        let dependents =
            dependents_by_unresolved_target(&conn, &project, &["doStuff".to_string()]).unwrap();
        assert_eq!(dependents, vec!["src/c.ts".to_string()]);
    }
}
