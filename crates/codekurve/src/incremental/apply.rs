//! Applies a detected batch to the index. An oversized batch falls back to a
//! full reindex; otherwise the batch and its dependents are parsed and
//! re-resolved without any DB write, then committed in one transaction.

use std::collections::{HashMap, HashSet};

use codekurve_analysis::discovery::{self, DiscoveredFile, DiscoveryReport};
use codekurve_analysis::ir::{EdgeTarget, FileAnalysis};
use codekurve_analysis::resolve;
use codekurve_core::LanguageId;
use codekurve_store::{db, repo, Connection};

use super::analyze::{analyze_parallel, analyze_read, read_and_analyze, StableRead};
use super::dependents::find_dependents;
use super::{BatchOutcome, FileChange, IndexContext};
use crate::commands::{self, FileMeta};

/// Applies one batch of detected changes.
///
/// The pending count is published first. An oversized batch then falls back to
/// [`repo::reindex`]. Otherwise the batch and its dependents are parsed and
/// resolved, and everything is written in one transaction.
pub fn apply_batch(
    conn: &mut Connection,
    ctx: &IndexContext,
    changes: &[FileChange],
) -> Result<BatchOutcome, String> {
    // Touch-only entries are bookkeeping, not changes: refresh their stored
    // mtime and carry on with whatever real changes remain.
    let touched: Vec<(&str, i64)> = changes
        .iter()
        .filter_map(|c| match c {
            FileChange::Touched {
                relative_path,
                modified_ns,
            } => Some((relative_path.as_str(), *modified_ns)),
            _ => None,
        })
        .collect();
    if !touched.is_empty() {
        repo::touch_files(conn, ctx.project_id, &touched).map_err(|e| e.to_string())?;
    }
    let unverified = changes
        .iter()
        .filter(|c| matches!(c, FileChange::Unverified { .. }))
        .count();
    let real: Vec<&FileChange> = changes
        .iter()
        .filter(|c| {
            !matches!(
                c,
                FileChange::Touched { .. } | FileChange::Unverified { .. }
            )
        })
        .collect();
    if real.is_empty() {
        record_unverified(conn, ctx.project_id, unverified)?;
        return Ok(BatchOutcome {
            unverified,
            ..BatchOutcome::default()
        });
    }
    let ts = repo::now_ts();

    {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        repo::set_pending_files(&tx, ctx.project_id, &ts, real.len() as i64)
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    // The gate uses the raw batch size, before dependents are known: computing
    // them needs the batch parsed first, so checking here skips that work for
    // the common "most of the project changed" case. A batch that is borderline
    // here and only pushed over by its dependents stays incremental. That is an
    // accepted edge case: dependents only narrow what is re-parsed, they never
    // break correctness.
    let tracked = repo::count_files(conn, ctx.project_id).map_err(|e| e.to_string())?;
    let mut outcome = if is_oversized(real.len(), tracked, ctx.full_reindex_threshold_pct) {
        apply_via_full_reindex(conn, ctx)?
    } else {
        apply_incremental_changes(conn, ctx, &real, &ts)?
    };
    // The batch above marked the index verified; files we could not look at
    // take that back.
    record_unverified(conn, ctx.project_id, unverified)?;
    outcome.unverified = unverified;
    refresh_planner_stats(conn);
    Ok(outcome)
}

/// [`db::refresh_planner_stats`], best effort: statistics only steer query
/// plans, so a failure here must not turn an index write that already
/// committed into a reported error.
pub(crate) fn refresh_planner_stats(conn: &Connection) {
    let _ = db::refresh_planner_stats(conn);
}

/// Publishes the verification state after a pass. With unverifiable files the
/// index is left stale (`pending_files` is how many). Otherwise a stale mark
/// left by an earlier failure is cleared.
fn record_unverified(
    conn: &mut Connection,
    project_id: &str,
    unverified: usize,
) -> Result<(), String> {
    let ts = repo::now_ts();
    if unverified > 0 {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        repo::set_pending_files(&tx, project_id, &ts, unverified as i64)
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    } else if repo::pending_files(conn, project_id).map_err(|e| e.to_string())? > 0 {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        repo::mark_verified(&tx, project_id, &ts).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

fn is_oversized(changed: usize, tracked: usize, threshold_pct: u32) -> bool {
    if tracked == 0 {
        // Bootstrap: nothing is tracked yet, so every discovered file reads as
        // `Created`. That is the whole project, which `reindex` handles well.
        return changed > 0;
    }
    changed * 100 > tracked * threshold_pct as usize
}

/// The full-reindex fallback. It ignores the batch and re-discovers and
/// re-parses the whole project, the one path that still needs a full walk.
fn apply_via_full_reindex(
    conn: &mut Connection,
    ctx: &IndexContext,
) -> Result<BatchOutcome, String> {
    let report: DiscoveryReport =
        discovery::discover_report(ctx.root, ctx.options).map_err(|e| e.to_string())?;

    // `analyze_parallel` keeps discovery order, so the fold below builds the
    // same `analyses` and `file_meta` a sequential loop would. Only the DB
    // writes that follow stay single-threaded.
    let parsed = analyze_parallel(&report.files, |file| {
        read_and_analyze(&file.absolute_path, &file.relative_path, file.language)
    })?;
    let mut analyses: Vec<FileAnalysis> = Vec::new();
    let mut file_meta: Vec<FileMeta> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (file, result) in report.files.iter().zip(parsed) {
        let Ok((meta, analysis)) = result else {
            skipped.push(file.relative_path.clone());
            continue;
        };
        file_meta.push(meta);
        analyses.push(analysis);
    }

    // `reindex` replaces the whole project, so a file we could not read or
    // walk would silently vanish from the index. Refuse and keep what is
    // stored; files that were never indexed are only warned about.
    let stored = repo::file_snapshot(conn, ctx.project_id).map_err(|e| e.to_string())?;
    let analyzed: HashSet<&str> = analyses.iter().map(|a| a.file.as_str()).collect();
    let mut lost: Vec<&String> = stored
        .keys()
        .filter(|path| !analyzed.contains(path.as_str()))
        .filter(|path| skipped.contains(path) || report.is_unverified(path))
        .collect();
    if !lost.is_empty() {
        lost.sort();
        return Err(format!(
            "{} previously indexed file(s) could not be read or parsed (e.g. {}); keeping the existing index",
            lost.len(),
            lost[0]
        ));
    }
    for path in &skipped {
        eprintln!("warning: skipped unreadable or unparsable file {path}");
    }
    resolve::resolve(&mut analyses, ctx.aliases);

    let (files, symbol_ids) = commands::build_file_inputs(ctx.project_id, &analyses, &file_meta);
    let relationships = commands::build_relationships(ctx.project_id, &analyses, &symbol_ids);
    let unresolved = commands::build_unresolved(ctx.project_id, &analyses, &symbol_ids);

    let outcome = repo::reindex(conn, ctx.project_id, &files, &relationships, &unresolved)
        .map_err(|e| e.to_string())?;

    Ok(BatchOutcome {
        files_changed: outcome.files,
        files_deleted: 0,
        fell_back_to_full_reindex: true,
        unverified: 0,
    })
}

/// The incremental path. It parses and resolves the batch's created and
/// modified files (`B`) plus their dependents (`D`) against a baseline of
/// everything else already stored, then applies deletes, `B` and `D` together
/// in one transaction.
fn apply_incremental_changes(
    conn: &mut Connection,
    ctx: &IndexContext,
    changes: &[&FileChange],
    ts: &str,
) -> Result<BatchOutcome, String> {
    // A modified file carries the read `detect` already made. A created one is read here.
    let mut created_or_modified: Vec<(&DiscoveredFile, Option<&StableRead>)> = Vec::new();
    let mut deleted: Vec<String> = Vec::new();
    for change in changes {
        match change {
            FileChange::Created(f) => created_or_modified.push((f, None)),
            FileChange::Modified(f, read) => created_or_modified.push((f, Some(read.as_ref()))),
            FileChange::Deleted { relative_path } => deleted.push(relative_path.clone()),
            FileChange::Touched { .. } | FileChange::Unverified { .. } => {}
        }
    }
    let b_paths: HashSet<String> = created_or_modified
        .iter()
        .map(|(f, _)| f.relative_path.clone())
        .collect();
    let deleted_set: HashSet<String> = deleted.iter().cloned().collect();

    // A parse error in `B` fails the whole batch. The full-reindex fallback is
    // lenient and skips such files instead. Discovery order decides which
    // failure is reported.
    let parsed = analyze_parallel(&created_or_modified, |(file, read)| match read {
        Some(read) => analyze_read(read, &file.relative_path, file.language),
        None => read_and_analyze(&file.absolute_path, &file.relative_path, file.language),
    })?;
    let mut analyses: Vec<FileAnalysis> = Vec::new();
    let mut file_meta: Vec<FileMeta> = Vec::new();
    for result in parsed {
        let (meta, analysis) = result?;
        file_meta.push(meta);
        analyses.push(analysis);
    }

    // Paths the batch touches, whether it changes or deletes them. A dependent
    // is never one of them.
    let changed_and_deleted: Vec<String> = b_paths
        .iter()
        .cloned()
        .chain(deleted.iter().cloned())
        .collect();
    let excluded: HashSet<String> = b_paths.iter().chain(&deleted_set).cloned().collect();
    let dependents = find_dependents(
        conn,
        ctx.project_id,
        &analyses,
        changes,
        &changed_and_deleted,
        &excluded,
    )?;

    // A dependent that vanished since it was last indexed (a rare race), or no
    // longer parses, is skipped this cycle and reconsidered on the next sweep.
    let root = ctx.root;
    let d_parsed = analyze_parallel(&dependents, |path| {
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let language = LanguageId::from_extension(ext)?;
        read_and_analyze(&root.join(path), path, language).ok()
    })?;
    for (meta, analysis) in d_parsed.into_iter().flatten() {
        file_meta.push(meta);
        analyses.push(analysis);
    }

    // The baseline holds everything that is not reparsed this batch (`B`, `D`
    // and deleted files). Deleted files must be excluded too, or a deleted
    // symbol that is still in storage would look resolvable to `D`'s fresh edges.
    let reparsed: HashSet<String> = b_paths
        .iter()
        .cloned()
        .chain(dependents.iter().cloned())
        .collect();
    let baseline_excluded: HashSet<String> = reparsed.iter().chain(&deleted_set).cloned().collect();
    let mut snapshot =
        repo::resolution_snapshot(conn, ctx.project_id).map_err(|e| e.to_string())?;
    snapshot.files.retain(|f| !baseline_excluded.contains(f));
    snapshot
        .symbols
        .retain(|s| !baseline_excluded.contains(&s.relative_path));
    let baseline = commands::project_baseline(snapshot);

    resolve::resolve_with(&mut analyses, ctx.aliases, &baseline);

    let (files, mut symbol_ids) =
        commands::build_file_inputs(ctx.project_id, &analyses, &file_meta);
    symbol_ids.extend(baseline_symbol_ids(
        conn,
        ctx.project_id,
        &analyses,
        &reparsed,
    )?);
    let relationships = commands::build_relationships(ctx.project_id, &analyses, &symbol_ids);
    let unresolved = commands::build_unresolved(ctx.project_id, &analyses, &symbol_ids);

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    repo::apply_incremental(
        &tx,
        ctx.project_id,
        ts,
        &files,
        &relationships,
        &unresolved,
        &deleted,
    )
    .map_err(|e| e.to_string())?;
    repo::mark_verified(&tx, ctx.project_id, ts).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;

    Ok(BatchOutcome {
        files_changed: b_paths.len(),
        files_deleted: deleted.len(),
        fell_back_to_full_reindex: false,
        unverified: 0,
    })
}

/// Resolves `analyses`' cross-file edge targets that land on a *baseline*
/// file (outside `reparsed`) to their stored symbol id. Those files were not
/// reparsed this batch, so `build_file_inputs`'s fresh map has no entry for them.
fn baseline_symbol_ids(
    conn: &Connection,
    project_id: &str,
    analyses: &[FileAnalysis],
    reparsed: &HashSet<String>,
) -> Result<HashMap<(String, String), String>, String> {
    let mut pairs: HashSet<(String, String)> = HashSet::new();
    for a in analyses {
        for rel in &a.relationships {
            if let EdgeTarget::Global {
                file,
                qualified_name,
            } = &rel.target
            {
                if !reparsed.contains(file) {
                    pairs.insert((file.clone(), qualified_name.clone()));
                }
            }
        }
    }
    repo::symbol_ids_by_qualified_names(conn, project_id, &pairs.into_iter().collect::<Vec<_>>())
        .map_err(|e| e.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::incremental::analyze::mtime_ns;
    use crate::incremental::test_support::*;
    use crate::incremental::{detect, READ_LOG};
    use codekurve_analysis::resolve::TsconfigAliases;
    use codekurve_store::repo::upsert_project;
    use codekurve_store::{db, Connection};
    use std::fs as std_fs;
    use std::time::SystemTime;

    /// Equivalence pin: an edited file that goes through `detect`
    /// and `apply_batch` is stored exactly as a clean index of the same tree
    /// stores it (size, content hash, mtime and symbol ids).
    #[test]
    fn modified_file_indexed_incrementally_matches_clean_index() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // Six files: one edit stays under the 25% full-reindex threshold.
        let names = ["a.ts", "b.ts", "c.ts", "d.ts", "e.ts", "f.ts"];
        for name in names {
            std_fs::write(root.join(name), "export const x = 1;\n").unwrap();
        }

        let mut incremental = db::open_in_memory().unwrap();
        let project = upsert_project(&incremental, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(&mut incremental, &project, root, &names);

        let edited = "export const a = 2;\nexport function extra() {}\n";
        std_fs::write(root.join("a.ts"), edited).unwrap();
        std_fs::File::options()
            .write(true)
            .open(root.join("a.ts"))
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        let outcome = sync(&mut incremental, &project, root).unwrap();
        assert_eq!(outcome.files_changed, 1);
        assert!(!outcome.fell_back_to_full_reindex);

        let mut clean = db::open_in_memory().unwrap();
        let clean_project = upsert_project(&clean, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut clean, &clean_project, root).unwrap();

        let stored_meta = |conn: &Connection, project: &str| {
            repo::file_snapshot(conn, project)
                .unwrap()
                .into_iter()
                .map(|(path, meta)| (path, (meta.size_bytes, meta.content_hash, meta.modified_ns)))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(
            stored_meta(&incremental, &project),
            stored_meta(&clean, &clean_project)
        );
        let mut incremental_ids =
            repo::symbol_ids_for_files(&incremental, &project, &["a.ts".to_string()]).unwrap();
        let mut clean_ids =
            repo::symbol_ids_for_files(&clean, &clean_project, &["a.ts".to_string()]).unwrap();
        incremental_ids.sort();
        clean_ids.sort();
        assert!(!clean_ids.is_empty());
        assert_eq!(incremental_ids, clean_ids);
        assert_eq!(
            stored_meta(&incremental, &project)["a.ts"].0,
            edited.len() as u64
        );
    }

    /// An edited file's bytes are read once per batch, by
    /// `detect`, and `apply_batch` reuses them instead of reading it again.
    #[test]
    fn modified_file_is_read_once_across_detect_and_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let names = ["read-once.ts", "b.ts", "c.ts", "d.ts", "e.ts", "f.ts"];
        for name in names {
            std_fs::write(root.join(name), "export const x = 1;\n").unwrap();
        }
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(&mut conn, &project, root, &names);
        std_fs::write(root.join("read-once.ts"), "export const x = 2;\n").unwrap();
        std_fs::File::options()
            .write(true)
            .open(root.join("read-once.ts"))
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();

        READ_LOG.lock().unwrap().clear();
        sync(&mut conn, &project, root).unwrap();

        let reads = READ_LOG
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == "read-once.ts"))
            .count();
        assert_eq!(reads, 1, "a changed file must be read once per batch");
    }

    /// A dependent file that cannot be re-read must not break the
    /// batch (stale edges to symbols about to be replaced used to violate a
    /// foreign key and roll the whole transaction back).
    #[cfg(unix)]
    #[test]
    fn unreadable_dependent_does_not_fail_the_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for i in 0..10 {
            std_fs::write(root.join(format!("f{i}.ts")), "export const k = 1;\n").unwrap();
        }
        std_fs::write(root.join("a.ts"), "export function foo() { return 1; }\n").unwrap();
        std_fs::write(
            root.join("b.ts"),
            "import { foo } from './a';\nexport function run() { return foo(); }\n",
        )
        .unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();
        let edges: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM relationships WHERE kind = 'calls' AND target_symbol_id IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(edges >= 1, "fixture must produce a call edge into a.ts");

        // Change a.ts so its symbol is replaced; make its dependent unreadable.
        std_fs::write(root.join("a.ts"), "export function foo() { return 2; }\n").unwrap();
        std_fs::File::options()
            .write(true)
            .open(root.join("a.ts"))
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(7200))
            .unwrap();
        if !deny(&root.join("b.ts")) {
            return;
        }
        let result = sync(&mut conn, &project, root);
        allow(&root.join("b.ts"));

        assert!(result.is_ok(), "batch failed: {result:?}");
        let dangling: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM relationships r
                 WHERE r.target_symbol_id IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM symbols s WHERE s.id = r.target_symbol_id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dangling, 0);
    }

    /// A touch-only edit (mtime moved, bytes identical) refreshes the
    /// stored mtime, so the fast path applies again instead of re-reading and
    /// re-hashing the file on every later pass.
    #[test]
    fn touch_only_edit_refreshes_the_stored_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::write(root.join("a.ts"), "export const a = 1;\n").unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();

        let future = SystemTime::now() + std::time::Duration::from_secs(3600);
        let file = std_fs::File::options()
            .write(true)
            .open(root.join("a.ts"))
            .unwrap();
        file.set_modified(future).unwrap();
        let new_mtime = mtime_ns(&std_fs::metadata(root.join("a.ts")).unwrap()).unwrap();

        sync(&mut conn, &project, root).unwrap();

        let stored = repo::file_snapshot(&conn, &project).unwrap();
        assert_eq!(stored["a.ts"].modified_ns, Some(new_mtime));
        assert_eq!(repo::pending_files(&conn, &project).unwrap(), 0);
    }

    /// A Latin-1 file is indexed (lossy decode) instead of failing the
    /// batch, and its hash is of the raw bytes so the next pass sees no change.
    #[test]
    fn non_utf8_file_is_indexed_and_stable() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for i in 0..10 {
            std_fs::write(root.join(format!("f{i}.ts")), "export const a = 1;\n").unwrap();
        }
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();

        // incremental path (1 change out of 10 tracked, under the 25% threshold)
        std_fs::write(
            root.join("latin1.ts"),
            b"export const caf = 1; // caf\xe9\n".as_slice(),
        )
        .unwrap();
        let outcome = sync(&mut conn, &project, root).expect("non-UTF-8 must not fail the batch");
        assert!(!outcome.fell_back_to_full_reindex);
        assert_eq!(repo::count_files(&conn, &project).unwrap(), 11);

        let again = detect(&conn, &project, root, &discovery_opts(), None, false).unwrap();
        assert!(again.is_empty(), "unchanged bytes re-detected as {again:?}");
    }

    /// The full-reindex fallback keeps non-UTF-8 files too.
    #[test]
    fn full_reindex_keeps_non_utf8_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::write(root.join("ok.ts"), "export const a = 1;\n").unwrap();
        std_fs::write(
            root.join("latin1.ts"),
            b"export const b = 1; // \xe9\n".as_slice(),
        )
        .unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();

        sync(&mut conn, &project, root).unwrap();

        assert_eq!(repo::count_files(&conn, &project).unwrap(), 2);
    }

    const UTIL: &str = "export function helper() { return 1; }\n";
    const MAIN: &str =
        "import { helper } from './util';\nexport function main() { return helper(); }\n";

    /// Editing a file that has named imports used to turn them into "not
    /// exported by target module".
    #[test]
    fn equivalence_edit_importer() {
        assert_incremental_equals_clean(
            &[("util.ts", UTIL), ("main.ts", MAIN)],
            &[
                ("util.ts", UTIL),
                ("main.ts", &MAIN.replace("helper()", "helper() + 1")),
            ],
        );
    }

    #[test]
    fn equivalence_rename_exported_symbol() {
        assert_incremental_equals_clean(
            &[("util.ts", UTIL), ("main.ts", MAIN)],
            &[
                ("util.ts", &UTIL.replace("helper", "helper2")),
                ("main.ts", MAIN),
            ],
        );
    }

    #[test]
    fn equivalence_delete_imported_module() {
        assert_incremental_equals_clean(
            &[("util.ts", UTIL), ("main.ts", MAIN)],
            &[("main.ts", MAIN)],
        );
    }

    /// A new C# file in an existing namespace adds a namespace symbol that
    /// unchanged files with `using <namespace>;` must now import too.
    #[test]
    fn equivalence_new_file_in_existing_csharp_namespace() {
        const A: &str = "namespace App.Services;\npublic class A { }\n";
        const B: &str = "namespace App.Services;\npublic class B { }\n";
        const CTL: &str = "namespace App.Web;\nusing App.Services;\npublic class Ctl { }\n";
        assert_incremental_equals_clean(
            &[("Svc/A.cs", A), ("Web/Ctl.cs", CTL)],
            &[("Svc/A.cs", A), ("Svc/B.cs", B), ("Web/Ctl.cs", CTL)],
        );
    }

    #[test]
    fn equivalence_create_missing_module() {
        assert_incremental_equals_clean(
            &[("main.ts", MAIN)],
            &[("util.ts", UTIL), ("main.ts", MAIN)],
        );
    }

    #[test]
    fn equivalence_move_module_and_fix_import() {
        assert_incremental_equals_clean(
            &[("util.ts", UTIL), ("main.ts", MAIN)],
            &[
                ("lib/util.ts", UTIL),
                ("main.ts", &MAIN.replace("./util", "./lib/util")),
            ],
        );
    }

    #[test]
    fn equivalence_class_inheritance_across_files() {
        assert_incremental_equals_clean(
            &[
                ("base.ts", "export class Base { run() { return 1; } }\n"),
                (
                    "child.ts",
                    "import { Base } from './base';\nexport class Child extends Base { go() { return this.run(); } }\n",
                ),
            ],
            &[
                ("base.ts", "export class Base { run() { return 2; } stop() {} }\n"),
                (
                    "child.ts",
                    "import { Base } from './base';\nexport class Child extends Base { go() { return this.run(); } }\n",
                ),
            ],
        );
    }

    /// Degraded status: files the engine could not verify keep their
    /// rows but must not be reported as a verified index.
    #[cfg(unix)]
    #[test]
    fn unverified_files_mark_the_index_stale_until_they_can_be_read() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::create_dir(root.join("locked")).unwrap();
        for i in 0..10 {
            std_fs::write(root.join(format!("f{i}.ts")), "export const k = 1;\n").unwrap();
        }
        std_fs::write(root.join("locked/b.ts"), "export const b = 1;\n").unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();
        assert_eq!(repo::pending_files(&conn, &project).unwrap(), 0);

        if !deny(&root.join("locked")) {
            return;
        }
        let outcome = sync(&mut conn, &project, root);
        let pending = repo::pending_files(&conn, &project).unwrap();
        let rows = repo::count_files(&conn, &project).unwrap();
        allow(&root.join("locked"));

        let outcome = outcome.unwrap();
        assert_eq!(outcome.unverified, 1);
        assert_eq!(
            pending, 1,
            "an unverifiable file must leave the index stale"
        );
        assert_eq!(rows, 11, "its rows are kept");

        let outcome = sync(&mut conn, &project, root).unwrap();
        assert_eq!(outcome.unverified, 0);
        assert_eq!(repo::pending_files(&conn, &project).unwrap(), 0);
    }

    /// A file that changed and then became unreadable is unverified too, not
    /// silently "unchanged".
    #[cfg(unix)]
    #[test]
    fn modified_then_unreadable_file_is_unverified() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::write(root.join("a.ts"), "export const a = 1;\n").unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(&mut conn, &project, root, &["a.ts"]);

        std_fs::write(root.join("a.ts"), "export const a = 22;\n").unwrap();
        if !deny(&root.join("a.ts")) {
            return;
        }
        let changes = detect(&conn, &project, root, &discovery_opts(), None, false);
        allow(&root.join("a.ts"));

        let changes = changes.unwrap();
        assert!(
            changes.iter().any(
                |c| matches!(c, FileChange::Unverified { relative_path } if relative_path == "a.ts")
            ),
            "got {changes:?}"
        );
    }

    /// A full reindex must not wipe the index when a previously
    /// indexed file can no longer be read.
    #[cfg(unix)]
    #[test]
    fn full_reindex_with_unreadable_indexed_file_keeps_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::write(root.join("a.ts"), "export const a = 1;\n").unwrap();
        std_fs::write(root.join("b.ts"), "export const b = 1;\n").unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();
        assert_eq!(repo::count_files(&conn, &project).unwrap(), 2);

        if !deny(&root.join("b.ts")) {
            return;
        }
        let options = discovery_opts();
        let aliases = TsconfigAliases::new();
        let result = apply_via_full_reindex(&mut conn, &ctx(root, &project, &aliases, &options));
        allow(&root.join("b.ts"));

        assert!(result.is_err(), "expected an error, got {result:?}");
        assert_eq!(repo::count_files(&conn, &project).unwrap(), 2);
    }

    /// `is_oversized`'s threshold arithmetic with a non-zero tracked count —
    /// the bootstrap branch (`tracked == 0`) is covered separately via
    /// `vertical_slice.rs`. `changed * 100 > tracked * threshold_pct` must
    /// stay false right at the threshold and flip true just past it.
    #[test]
    fn is_oversized_crosses_threshold_with_nonzero_tracked_count() {
        // 100 tracked files, 50% threshold: exactly 50 changed is NOT
        // oversized (50*100 == 100*50, not strictly greater); 51 is.
        assert!(!is_oversized(50, 100, 50));
        assert!(is_oversized(51, 100, 50));

        // Small tracked count, integer-division edge: 3 tracked, 50%
        // threshold -> boundary is 1.5 changed files. 1 stays under, 2 tips
        // over.
        assert!(!is_oversized(1, 3, 50));
        assert!(is_oversized(2, 3, 50));

        // Well below threshold stays incremental; well above falls back.
        assert!(!is_oversized(1, 100, 50));
        assert!(is_oversized(100, 100, 50));
    }
}
