//! `search`, `symbol`: name lookup over the index with source snippets.

use std::fs;
use std::path::Path;

use codekurve_store::repo::{self, StoredSymbol};
use codekurve_store::Connection;

use super::setup::{canonicalize, load_config, open_existing_db, project_id, warn_if_stale};

/// `codekurve search <query> --root <path>`
pub fn search(root: &Path, query: &str) -> Result<(), String> {
    let root = canonicalize(root)?;
    let config = load_config(&root)?;
    let conn = open_existing_db(&root, &config)?;
    let project_id = project_id(&conn, &root)?;
    warn_if_stale(&conn, &project_id);

    let hits = repo::search(&conn, &project_id, query, config.queries.default_limit)
        .map_err(|e| e.to_string())?;
    if hits.is_empty() {
        println!("no matches for {query:?}");
        return Ok(());
    }
    for hit in hits {
        println!(
            "{}  {}  {}  {}:{}{}",
            hit.name,
            hit.kind,
            hit.visibility,
            hit.relative_path,
            hit.span.start_line,
            modifiers_suffix(hit.is_partial, hit.is_record)
        );
    }
    Ok(())
}

fn modifiers_suffix(is_partial: bool, is_record: bool) -> &'static str {
    match (is_partial, is_record) {
        (true, true) => "  [partial, record]",
        (true, false) => "  [partial]",
        (false, true) => "  [record]",
        (false, false) => "",
    }
}

/// An optional field prints only when non-empty, like `modifiers_suffix`. No `--json` output exists
/// for `symbol` yet, so there is no key to omit there.
fn roles_suffix(roles: &[codekurve_core::FrameworkRole]) -> String {
    if roles.is_empty() {
        return String::new();
    }
    format!(
        "  roles={}",
        roles
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// `codekurve symbol <name> --root <path>`
pub fn symbol(root: &Path, name: &str) -> Result<(), String> {
    let root = canonicalize(root)?;
    let config = load_config(&root)?;
    let conn = open_existing_db(&root, &config)?;
    let project_id = project_id(&conn, &root)?;
    warn_if_stale(&conn, &project_id);

    let hits = repo::find_by_name(&conn, &project_id, name).map_err(|e| e.to_string())?;
    if hits.is_empty() {
        return Err(format!("no symbol named {name:?}"));
    }
    for hit in &hits {
        println!(
            "{} ({}) [{}] visibility={}{}{}",
            hit.name,
            hit.kind,
            hit.language,
            hit.visibility,
            modifiers_suffix(hit.is_partial, hit.is_record),
            roles_suffix(&hit.roles)
        );
        println!(
            "  {}:{}:{}-{}:{}",
            hit.relative_path,
            hit.span.start_line,
            hit.span.start_column,
            hit.span.end_line,
            hit.span.end_column
        );
        println!(
            "  --- snippet {} ---",
            snippet(&conn, &project_id, &root, hit)
        );
    }
    Ok(())
}
fn snippet(conn: &Connection, project_id: &str, root: &Path, symbol: &StoredSymbol) -> String {
    let path = root.join(&symbol.relative_path);
    let Ok(bytes) = fs::read(&path) else {
        return "(unavailable: file not found) ---".to_string();
    };
    // The bounds check alone missed an edit that kept the file long enough:
    // the stored byte span then sliced unrelated text and called it live.
    let changed = repo::indexed_content_hash(conn, project_id, &symbol.relative_path)
        .ok()
        .flatten()
        .is_some_and(|hash| hash != repo::content_hash(&bytes));
    if changed || symbol.span.end_byte > bytes.len() {
        return "(stale: file changed since index; run `codekurve index`) ---".to_string();
    }
    match std::str::from_utf8(&bytes[symbol.span.start_byte..symbol.span.end_byte]) {
        Ok(text) => format!("(live) ---\n{text}"),
        Err(_) => "(unavailable: non-utf8 span) ---".to_string(),
    }
}
