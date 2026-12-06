//! Change detection: classifies every file the engine looks at against the
//! stored snapshot. A full sweep (`filter = None`) and a debounced watch batch
//! (`filter = Some(paths)`) go through the same code.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use codekurve_analysis::discovery::{self, DiscoveredFile, DiscoveryOptions};
use codekurve_store::{repo, Connection};

use super::analyze::{mtime_ns, read_stable};
use super::FileChange;
use crate::commands::CommandError;

/// Why [`detect`] failed.
#[derive(Debug)]
pub enum DetectError {
    /// Discovery rejected the project as configured: more files than
    /// `index.max_total_files`, or an invalid `[ignore] patterns` entry.
    /// Retrying cannot help until the project or its config changes, so the
    /// watcher stops on it instead of failing again on every batch.
    Discovery(codekurve_core::Error),
    /// Anything else (reading stored state, stat-ing a file): may be
    /// transient.
    Other(String),
}

impl std::fmt::Display for DetectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DetectError::Discovery(e) => e.fmt(f),
            DetectError::Other(message) => f.write_str(message),
        }
    }
}

impl From<DetectError> for String {
    fn from(e: DetectError) -> Self {
        e.to_string()
    }
}

impl From<DetectError> for CommandError {
    fn from(e: DetectError) -> Self {
        e.to_string().into()
    }
}

/// Classifies every file against what is stored. `filter = None` is a full
/// sweep; `filter = Some(paths)` restricts both the walk and the deletion check
/// to a debounced batch. `force_full` treats every discovered file as new, so
/// `apply_batch` routes the batch into a full reindex. Callers set it after an
/// analyzer-version change, when content hashes alone cannot see the change.
///
/// Fast path: `(size_bytes, modified_ns)` equal to the stored values means
/// unchanged, with no read. Otherwise the content hash decides, so an mtime
/// touch without a content change is not reported as a modification.
pub fn detect(
    conn: &Connection,
    project_id: &str,
    root: &Path,
    opts: &DiscoveryOptions,
    filter: Option<&HashSet<String>>,
    force_full: bool,
) -> Result<Vec<FileChange>, DetectError> {
    detect_with_outside_root(conn, project_id, root, opts, filter, force_full)
        .map(|(changes, _)| changes)
}

/// [`detect`] plus the root-relative paths of symlinks skipped for pointing
/// outside the project root, so `index` can report them.
pub fn detect_with_outside_root(
    conn: &Connection,
    project_id: &str,
    root: &Path,
    opts: &DiscoveryOptions,
    filter: Option<&HashSet<String>>,
    force_full: bool,
) -> Result<(Vec<FileChange>, Vec<String>), DetectError> {
    // A batch names the entries it may touch, so only those are walked; a
    // sweep walks the whole project.
    let report = match filter {
        Some(paths) => discovery::discover_report_for(root, opts, paths),
        None => discovery::discover_report(root, opts),
    }
    .map_err(DetectError::Discovery)?;
    let snapshot =
        repo::file_snapshot(conn, project_id).map_err(|e| DetectError::Other(e.to_string()))?;
    // `force_full` re-reads everything (every file looks new), but deletions
    // are still judged against what is really stored.
    let no_prior = HashMap::new();
    let stored = if force_full { &no_prior } else { &snapshot };

    let mut changes = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for file in &report.files {
        if filter.is_some_and(|f| !filter_matches(f, &file.relative_path)) {
            continue;
        }
        seen.insert(file.relative_path.clone());
        if let Some(change) = classify_present(file, stored.get(&file.relative_path))? {
            changes.push(change);
        }
    }

    for path in snapshot.keys() {
        if seen.contains(path) {
            continue;
        }
        if filter.is_some_and(|f| !filter_matches(f, path)) {
            continue;
        }
        // The walk could not look here: absence is not evidence of deletion.
        if report.is_unverified(path) {
            changes.push(FileChange::Unverified {
                relative_path: path.clone(),
            });
            continue;
        }
        changes.push(FileChange::Deleted {
            relative_path: path.clone(),
        });
    }

    check_batch_cap(&changes, filter.is_some(), opts, snapshot.len())?;
    Ok((changes, report.outside_root))
}

/// Classifies one discovered file. `None` means unchanged or skipped this round.
fn classify_present(
    file: &DiscoveredFile,
    prior: Option<&repo::StoredFileMeta>,
) -> Result<Option<FileChange>, DetectError> {
    let Some(prior) = prior else {
        return Ok(Some(FileChange::Created(file.clone())));
    };

    // Vanished between the walk and the stat; the next sweep sees it as
    // Deleted, so it is safe to skip it this round.
    let Ok(meta) = fs::metadata(&file.absolute_path) else {
        return Ok(None);
    };
    let mtime = mtime_ns(&meta).map_err(DetectError::Other)?;
    if meta.len() == prior.size_bytes && Some(mtime) == prior.modified_ns {
        return Ok(None);
    }

    // One stable read serves the hash check here and, through
    // `FileChange::Modified`, the analysis in `apply_batch`.
    let Ok(read) = read_stable(&file.absolute_path) else {
        return Ok(Some(FileChange::Unverified {
            relative_path: file.relative_path.clone(),
        }));
    };
    if prior.content_hash.as_deref() == Some(repo::content_hash(&read.bytes).as_str()) {
        return Ok(Some(FileChange::Touched {
            relative_path: file.relative_path.clone(),
            modified_ns: mtime,
        }));
    }
    Ok(Some(FileChange::Modified(file.clone(), Arc::new(read))))
}

/// A restricted walk counts only the entries it lists, so the
/// `max_total_files` cap is checked here against the stored file count (what
/// a full walk would have counted). A sweep enforces the cap in discovery.
/// Only a batch that grows the project past the cap fails; a project already
/// over it keeps getting precise batches.
fn check_batch_cap(
    changes: &[FileChange],
    filtered: bool,
    opts: &DiscoveryOptions,
    stored_count: usize,
) -> Result<(), DetectError> {
    if !filtered || opts.max_total_files == 0 || stored_count > opts.max_total_files {
        return Ok(());
    }
    let created = changes
        .iter()
        .filter(|c| matches!(c, FileChange::Created(_)))
        .count();
    let deleted = changes
        .iter()
        .filter(|c| matches!(c, FileChange::Deleted { .. }))
        .count();
    let projected = (stored_count + created).saturating_sub(deleted);
    if projected > opts.max_total_files {
        return Err(DetectError::Discovery(
            codekurve_core::Error::TooManyFiles {
                limit: opts.max_total_files,
            },
        ));
    }
    Ok(())
}

/// `relative_path` matches `filter` when it is an exact entry, or when a filter
/// entry is a slash-separated directory prefix of it. A directory-level watch
/// event therefore resolves to the files underneath it: `"src"` matches
/// `"src/a.ts"`, but `"src2"` does not, since it is not a path component.
pub(super) fn filter_matches(filter: &HashSet<String>, relative_path: &str) -> bool {
    if filter.contains(relative_path) {
        return true;
    }
    // Ancestor directories, nearest first: one hash lookup per path segment
    // instead of a scan over every filter entry.
    let mut rest = relative_path;
    while let Some(slash) = rest.rfind('/') {
        rest = &rest[..slash];
        if filter.contains(rest) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::incremental::test_support::*;
    use codekurve_store::db;
    use codekurve_store::repo::upsert_project;
    use std::fs as std_fs;
    use std::time::SystemTime;

    /// Reporting: a symlink skipped for pointing outside the root is listed
    /// for `index` to print, and never becomes a change.
    #[cfg(unix)]
    #[test]
    fn symlink_skipped_for_pointing_outside_the_root_is_reported() {
        let outside = tempfile::tempdir().unwrap();
        std_fs::write(outside.path().join("secret.ts"), "export const s = 1;\n").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::write(root.join("a.ts"), "export const a = 1;\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.ts"), root.join("link.ts")).unwrap();
        let mut opts = discovery_opts();
        opts.follow_symlinks = true;
        let conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();

        let (changes, outside_root) =
            detect_with_outside_root(&conn, &project, root, &opts, None, true).unwrap();

        assert_eq!(outside_root, vec!["link.ts".to_string()]);
        assert!(!changes.iter().any(|c| change_path(c) == "link.ts"));
    }

    /// `detect` classifies a touch-only edit (mtime changed,
    /// content byte-identical) as unchanged, a real content edit as
    /// `Modified`, a brand-new file as `Created`, and a removed file as
    /// `Deleted` — never conflating any of the four.
    #[test]
    fn detect_classifies_touch_only_changed_new_and_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::write(root.join("touched.ts"), "export const a = 1;\n").unwrap();
        std_fs::write(root.join("changed.ts"), "export const b = 1;\n").unwrap();
        std_fs::write(root.join("removed.ts"), "export const c = 1;\n").unwrap();

        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(
            &mut conn,
            &project,
            root,
            &["touched.ts", "changed.ts", "removed.ts"],
        );

        // touch-only: bump mtime, keep bytes identical.
        let touched_path = root.join("touched.ts");
        let future = SystemTime::now() + std::time::Duration::from_secs(3600);
        std_fs::File::options()
            .write(true)
            .open(&touched_path)
            .unwrap()
            .set_modified(future)
            .unwrap();

        // real content edit — bump mtime explicitly too, so this doesn't
        // depend on the filesystem's mtime-tick granularity vs. this
        // process's write speed (the fast path trusts an unchanged mtime
        // without hashing, by design).
        let changed_path = root.join("changed.ts");
        std_fs::write(&changed_path, "export const b = 2;\n").unwrap();
        std_fs::File::options()
            .write(true)
            .open(&changed_path)
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(7200))
            .unwrap();

        // deletion.
        std_fs::remove_file(root.join("removed.ts")).unwrap();

        // brand new file.
        std_fs::write(root.join("added.ts"), "export const d = 1;\n").unwrap();

        let changes = detect(&conn, &project, root, &discovery_opts(), None, false).unwrap();

        assert!(
            !changes.iter().any(
                |c| matches!(c, FileChange::Modified(f, _) if f.relative_path == "touched.ts")
            ),
            "touch-only edit must not be classified as changed"
        );
        assert!(changes
            .iter()
            .any(|c| matches!(c, FileChange::Modified(f, _) if f.relative_path == "changed.ts")));
        assert!(changes
            .iter()
            .any(|c| matches!(c, FileChange::Created(f) if f.relative_path == "added.ts")));
        assert!(changes.iter().any(
            |c| matches!(c, FileChange::Deleted { relative_path } if relative_path == "removed.ts")
        ));
        // The touched file only gets its mtime refreshed (`Touched`), so the
        // real changes are changed + added + removed = 3.
        let real = changes
            .iter()
            .filter(|c| !matches!(c, FileChange::Touched { .. }))
            .count();
        assert_eq!(real, 3);
    }

    /// `force_full` treats every discovered file as new, but files
    /// deleted while nothing was watching must still be reported as deleted.
    #[test]
    fn force_full_still_reports_offline_deletions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["a.ts", "b.ts", "c.ts", "d.ts"] {
            std_fs::write(root.join(name), "export const x = 1;\n").unwrap();
        }
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(&mut conn, &project, root, &["a.ts", "b.ts", "c.ts", "d.ts"]);
        for name in ["b.ts", "c.ts", "d.ts"] {
            std_fs::remove_file(root.join(name)).unwrap();
        }

        let changes = detect(&conn, &project, root, &discovery_opts(), None, true).unwrap();

        let deleted: Vec<_> = changes
            .iter()
            .filter_map(|c| match c {
                FileChange::Deleted { relative_path } => Some(relative_path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deleted.len(), 3, "got {changes:?}");
    }

    /// A directory the walk cannot read is a failure, not a deletion.
    #[cfg(unix)]
    #[test]
    fn unreadable_directory_does_not_delete_its_indexed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::create_dir(root.join("locked")).unwrap();
        std_fs::write(root.join("keep.ts"), "export const a = 1;\n").unwrap();
        std_fs::write(root.join("locked/b.ts"), "export const b = 1;\n").unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(&mut conn, &project, root, &["keep.ts", "locked/b.ts"]);

        if !deny(&root.join("locked")) {
            return;
        }
        let changes = detect(&conn, &project, root, &discovery_opts(), None, false);
        allow(&root.join("locked"));

        let changes = changes.unwrap();
        assert!(
            !changes
                .iter()
                .any(|c| matches!(c, FileChange::Deleted { .. })),
            "unreadable directory read as deletion: {changes:?}"
        );
    }

    /// macOS FSEvents can report a directory path in `pending` instead of the
    /// files inside it. `notify` can hand `watch::relative_paths` a bare
    /// directory (`"src"`) instead of the individual file that changed inside
    /// it. The filter must still resolve that file by intersecting the
    /// directory with the walked file list, instead of dropping the batch.
    #[test]
    fn directory_level_filter_entry_resolves_files_underneath() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::create_dir_all(root.join("src")).unwrap();
        std_fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
        std_fs::write(root.join("top.ts"), "export const b = 1;\n").unwrap();

        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(&mut conn, &project, root, &["src/a.ts", "top.ts"]);

        std_fs::write(root.join("src/a.ts"), "export const a = 2;\n").unwrap();

        // A raw directory path, exactly what a macOS FSEvents batch can
        // hand `watch::relative_paths` — not `src/a.ts` itself.
        let filter: HashSet<String> = ["src".to_string()].into_iter().collect();
        let changes = detect(
            &conn,
            &project,
            root,
            &discovery_opts(),
            Some(&filter),
            false,
        )
        .unwrap();

        match changes.as_slice() {
            [FileChange::Modified(file, read)] => {
                assert_eq!(file.relative_path, "src/a.ts");
                assert_eq!(read.text, "export const a = 2;\n");
            }
            other => panic!("expected one Modified change, got {other:?}"),
        }
    }

    #[test]
    fn filter_matches_exact_path_and_directory_prefix_only() {
        let filter: HashSet<String> = ["src".to_string()].into_iter().collect();
        assert!(filter_matches(&filter, "src/a.ts"));
        assert!(filter_matches(&filter, "src/nested/b.ts"));
        assert!(!filter_matches(&filter, "src2/a.ts"));
        assert!(!filter_matches(&filter, "other.ts"));

        let exact: HashSet<String> = ["top.ts".to_string()].into_iter().collect();
        assert!(filter_matches(&exact, "top.ts"));
        assert!(!filter_matches(&exact, "top.ts.bak"));
    }

    /// An event naming one file must not walk the whole project. A
    /// project over `max_total_files` fails a full walk, so a precise-path
    /// batch on it must still succeed.
    #[test]
    fn precise_filter_does_not_walk_the_whole_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::create_dir(root.join("src")).unwrap();
        std_fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
        for name in ["b.ts", "c.ts", "d.ts", "e.ts"] {
            std_fs::write(root.join(name), "export const x = 1;\n").unwrap();
        }
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(
            &mut conn,
            &project,
            root,
            &["src/a.ts", "b.ts", "c.ts", "d.ts", "e.ts"],
        );
        std_fs::write(root.join("src/a.ts"), "export const a = 2;\n").unwrap();
        std_fs::File::options()
            .write(true)
            .open(root.join("src/a.ts"))
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(7200))
            .unwrap();

        let mut opts = discovery_opts();
        opts.max_total_files = 2;
        let filter: HashSet<String> = ["src/a.ts".to_string()].into_iter().collect();
        let changes = detect(&conn, &project, root, &opts, Some(&filter), false);

        assert_eq!(changes.unwrap().len(), 1);
    }

    fn change_path(change: &FileChange) -> &str {
        match change {
            FileChange::Created(f) | FileChange::Modified(f, _) => &f.relative_path,
            FileChange::Deleted { relative_path }
            | FileChange::Touched { relative_path, .. }
            | FileChange::Unverified { relative_path } => relative_path,
        }
    }

    /// Output guard: for a set of changes, a filtered detect reports
    /// exactly what a full sweep reports for the same paths, for file and
    /// directory entries, gitignored files and deletions.
    #[test]
    fn filtered_detect_matches_full_sweep_for_the_same_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std_fs::create_dir_all(root.join("src/nested")).unwrap();
        std_fs::create_dir(root.join("build")).unwrap();
        std_fs::write(root.join(".gitignore"), "src/ignored.ts\nbuild/\n").unwrap();
        std_fs::write(root.join("build/out.ts"), "export const o = 1;\n").unwrap();
        std_fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
        std_fs::write(root.join("src/ignored.ts"), "export const i = 1;\n").unwrap();
        std_fs::write(root.join("src/nested/n.ts"), "export const n = 1;\n").unwrap();
        std_fs::write(root.join("top.ts"), "export const t = 1;\n").unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        seed_indexed(
            &mut conn,
            &project,
            root,
            &["src/a.ts", "src/nested/n.ts", "top.ts"],
        );

        let later = SystemTime::now() + std::time::Duration::from_secs(7200);
        std_fs::write(root.join("src/a.ts"), "export const a = 2;\n").unwrap();
        std_fs::File::options()
            .write(true)
            .open(root.join("src/a.ts"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        std_fs::remove_file(root.join("src/nested/n.ts")).unwrap();
        std_fs::remove_file(root.join("top.ts")).unwrap();
        std_fs::write(root.join("src/new.ts"), "export const w = 1;\n").unwrap();
        std_fs::write(root.join("src/nested/m.ts"), "export const m = 1;\n").unwrap();

        let options = discovery_opts();
        let sorted = |mut v: Vec<FileChange>| {
            v.sort_by_key(|c| format!("{c:?}"));
            v
        };
        let full = detect(&conn, &project, root, &options, None, false).unwrap();
        for entries in [
            vec!["src/a.ts"],
            vec!["src"],
            vec!["src/nested"],
            vec!["top.ts"],
            vec!["src/new.ts"],
            vec!["src/ignored.ts"],
            vec!["build"],
            vec!["src/a.ts", "top.ts", "src/nested/m.ts"],
        ] {
            let filter: HashSet<String> = entries.iter().map(|e| e.to_string()).collect();
            let expected: Vec<FileChange> = full
                .iter()
                .filter(|c| filter_matches(&filter, change_path(c)))
                .cloned()
                .collect();
            let scoped = detect(&conn, &project, root, &options, Some(&filter), false).unwrap();
            assert_eq!(sorted(scoped), sorted(expected), "filter {entries:?}");
        }
    }
}
