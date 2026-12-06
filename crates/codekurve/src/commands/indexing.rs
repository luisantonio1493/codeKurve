//! `index` and `status`: building and reporting the project index.

use std::path::Path;

use codekurve_store::repo;

use super::render::print_envelope;
use super::setup::{
    analysis_fingerprint, analyzer_version_changed, canonicalize, load_config, open_existing_db,
    project_id, setup_index,
};

/// `codekurve index --root <path>`:
/// delegates to [`crate::incremental::detect`] then
/// [`crate::incremental::apply_batch`] instead of always running a full
/// reindex. On a never-indexed project every discovered file is `Created`
/// and the oversized-batch fallback naturally takes the full
/// [`repo::reindex`] path — no separate bootstrap case needed. A binary
/// upgrade forces the same full-reindex path via `force_full`
/// ([`analyzer_version_changed`]), since unchanged source files would
/// otherwise hide new/fixed extraction logic behind "up to date, no changes
/// detected" forever.
pub fn index(root: &Path) -> Result<(), String> {
    let mut setup = setup_index(root)?;
    let fingerprint = analysis_fingerprint(&setup.config, &setup.aliases);
    let force_full = analyzer_version_changed(&setup.conn, &setup.project_id, &fingerprint)?;

    let (changes, outside_root) = crate::incremental::detect_with_outside_root(
        &setup.conn,
        &setup.project_id,
        &setup.root,
        &setup.options,
        None,
        force_full,
    )?;
    let ctx = crate::incremental::IndexContext {
        root: &setup.root,
        project_id: &setup.project_id,
        aliases: &setup.aliases,
        options: &setup.options,
        full_reindex_threshold_pct: setup.config.index.watch.full_reindex_threshold_pct,
    };
    let outcome = crate::incremental::apply_batch(&mut setup.conn, &ctx, &changes)?;
    repo::set_analyzer_version(&setup.conn, &setup.project_id, &fingerprint)
        .map_err(|e| e.to_string())?;
    // Also reached by an index built before planner statistics existed, when
    // nothing changed: a no-change run is enough to give it statistics.
    crate::incremental::refresh_planner_stats(&setup.conn);

    crate::incremental::warn_outside_root(&outside_root);
    crate::incremental::warn_unverified(&outcome);
    if outcome.files_changed == 0 && outcome.files_deleted == 0 {
        if outcome.unverified == 0 {
            println!("index up to date, no changes detected");
        } else {
            println!("no changes in the files that could be read");
        }
        return Ok(());
    }
    println!(
        "indexed {} file(s) changed, {} deleted{}",
        outcome.files_changed,
        outcome.files_deleted,
        if outcome.fell_back_to_full_reindex {
            " (full reindex)"
        } else {
            ""
        }
    );
    Ok(())
}

/// `codekurve status --root <path> [--json]`: counts plus stored freshness metadata, read
/// without a filesystem walk.
pub fn status(root: &Path, json: bool) -> Result<(), String> {
    let root = canonicalize(root)?;
    let config = load_config(&root)?;
    let conn = open_existing_db(&root, &config)?;
    let pid = project_id(&conn, &root)?;

    let s = repo::index_status(&conn, &pid).map_err(|e| e.to_string())?;
    let schema_version =
        codekurve_store::migrations::current_version(&conn).map_err(|e| e.to_string())?;
    let stale = s.pending_files > 0;

    if json {
        let result = serde_json::json!({
            "schema_version": schema_version,
            "files": s.files,
            "symbols": s.symbols,
            "relationships": s.relationships,
            "relationships_unresolved": s.relationships_unresolved,
            "pending_files": s.pending_files,
            "last_verified_at": s.last_verified_at,
            "stale": stale,
        });
        print_envelope(&config.project.name, result, Vec::new(), false);
    } else {
        println!("project: {}", config.project.name);
        println!(
            "database: {} (schema {schema_version})",
            config.storage.database
        );
        println!(
            "files: {}   symbols: {}   relationships: {} ({} unresolved)",
            s.files, s.symbols, s.relationships, s.relationships_unresolved
        );
        println!(
            "last verified: {}",
            s.last_verified_at.as_deref().unwrap_or("never")
        );
        println!("pending files: {}", s.pending_files);
        println!("status: {}", if stale { "stale" } else { "fresh" });
    }
    Ok(())
}
