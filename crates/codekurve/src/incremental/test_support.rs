//! Fixtures shared by the incremental engine tests.

use super::*;
use crate::incremental::analyze::mtime_ns;
use codekurve_analysis::discovery::DiscoveryOptions;
use codekurve_core::LanguageId;
use codekurve_store::repo::{upsert_project, FileInput};
use codekurve_store::{db, repo, Connection};
use std::fs as std_fs;
use std::path::Path;
use std::time::SystemTime;

pub(crate) fn discovery_opts() -> DiscoveryOptions {
    DiscoveryOptions {
        respect_gitignore: true,
        respect_global_gitignore: false,
        include_hidden: false,
        follow_symlinks: false,
        max_file_size_bytes: 2_097_152,
        max_total_files: 0,
        exclude_patterns: Vec::new(),
        languages: vec![LanguageId::TypeScript, LanguageId::CSharp],
    }
}

/// Indexes every `paths` entry's current on-disk content as the "prior"
/// state `detect` compares against, mirroring what a real `apply_batch`
/// writes (content_hash/modified_ns included) — one
/// `reindex` call, since `reindex` wipes the whole project first.
pub(crate) fn seed_indexed(conn: &mut Connection, project_id: &str, root: &Path, paths: &[&str]) {
    let files: Vec<FileInput> = paths
        .iter()
        .map(|path| {
            let absolute = root.join(path);
            let bytes = std_fs::read(&absolute).unwrap();
            let meta = std_fs::metadata(&absolute).unwrap();
            FileInput {
                relative_path: path.to_string(),
                language: "typescript".to_string(),
                size_bytes: bytes.len() as u64,
                content_hash: repo::content_hash(&bytes),
                modified_ns: mtime_ns(&meta).unwrap(),
                symbols: vec![],
            }
        })
        .collect();
    repo::reindex(conn, project_id, &files, &[], &[]).unwrap();
}

pub(crate) fn ctx<'a>(
    root: &'a Path,
    project_id: &'a str,
    aliases: &'a TsconfigAliases,
    options: &'a DiscoveryOptions,
) -> IndexContext<'a> {
    IndexContext {
        root,
        project_id,
        aliases,
        options,
        full_reindex_threshold_pct: 25,
    }
}

/// Run `detect` + `apply_batch` once, like a real `index` pass.
pub(crate) fn sync(
    conn: &mut Connection,
    project: &str,
    root: &Path,
) -> Result<BatchOutcome, String> {
    let options = discovery_opts();
    let aliases = TsconfigAliases::new();
    let changes = detect(conn, project, root, &options, None, false)?;
    apply_batch(conn, &ctx(root, project, &aliases, &options), &changes)
}

pub(crate) fn snapshot_of(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT 'unresolved|' || relationship_kind || '|' || target_text || '|' || reason
             FROM unresolved_references
             UNION ALL
             SELECT 'edge|' || r.kind || '|' || s.qualified_name || '|' ||
                    COALESCE(t.qualified_name, r.target_external, '') || '|' || r.confidence
             FROM relationships r
             JOIN symbols s ON s.id = r.source_symbol_id
             LEFT JOIN symbols t ON t.id = r.target_symbol_id
             ORDER BY 1",
        )
        .unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    for row in rows {
        out.push(row.unwrap());
    }
    out
}

/// Index `before` (plus filler so edits stay under the full-reindex
/// threshold), apply the transition to `after` incrementally, and compare
/// with a clean index of `after`. The plan's acceptance criterion:
/// "incremental results equal a clean rebuild".
pub(crate) fn assert_incremental_equals_clean(before: &[(&str, &str)], after: &[(&str, &str)]) {
    let filler = |root: &Path| {
        for i in 0..12 {
            std_fs::write(root.join(format!("f{i}.ts")), "export const k = 1;\n").unwrap();
        }
    };
    let write = |root: &Path, files: &[(&str, &str)]| {
        for (path, text) in files {
            if let Some(parent) = root.join(path).parent() {
                std_fs::create_dir_all(parent).unwrap();
            }
            std_fs::write(root.join(path), text).unwrap();
        }
    };

    let incremental = tempfile::tempdir().unwrap();
    filler(incremental.path());
    write(incremental.path(), before);
    let mut conn_a = db::open_in_memory().unwrap();
    let project_a = upsert_project(&conn_a, "demo", "/tmp/a", "hash").unwrap();
    sync(&mut conn_a, &project_a, incremental.path()).unwrap();

    // Transition: delete what `after` no longer has, then write `after`
    // with a bumped mtime so the fast path cannot hide the edit.
    for (path, _) in before {
        if !after.iter().any(|(p, _)| p == path) {
            std_fs::remove_file(incremental.path().join(path)).unwrap();
        }
    }
    write(incremental.path(), after);
    for (path, _) in after {
        std_fs::File::options()
            .write(true)
            .open(incremental.path().join(path))
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(7200))
            .unwrap();
    }
    let outcome = sync(&mut conn_a, &project_a, incremental.path()).unwrap();
    assert!(!outcome.fell_back_to_full_reindex, "must stay incremental");

    let clean = tempfile::tempdir().unwrap();
    filler(clean.path());
    write(clean.path(), after);
    let mut conn_b = db::open_in_memory().unwrap();
    let project_b = upsert_project(&conn_b, "demo", "/tmp/b", "hash").unwrap();
    sync(&mut conn_b, &project_b, clean.path()).unwrap();

    assert_eq!(snapshot_of(&conn_a), snapshot_of(&conn_b));
}

#[cfg(unix)]
pub(crate) fn deny(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std_fs::set_permissions(path, std_fs::Permissions::from_mode(0o000)).unwrap();
    // Running as root ignores the mode bits, so the unreadable-file case cannot be built.
    let readable = if path.is_dir() {
        std_fs::read_dir(path).is_ok()
    } else {
        std_fs::read(path).is_ok()
    };
    if readable {
        std_fs::set_permissions(path, std_fs::Permissions::from_mode(0o755)).unwrap();
    }
    !readable
}

#[cfg(unix)]
pub(crate) fn allow(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std_fs::set_permissions(path, std_fs::Permissions::from_mode(0o755)).unwrap();
}
