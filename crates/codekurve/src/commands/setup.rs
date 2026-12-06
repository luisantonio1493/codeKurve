//! Project setup shared by the commands: config and database loading, the
//! analysis fingerprint that decides when an index must be rebuilt, and the
//! freshness warning.

use std::fs;
use std::path::{Path, PathBuf};

use codekurve_analysis::discovery::DiscoveryOptions;
use codekurve_analysis::resolve::TsconfigAliases;
use codekurve_core::{Config, LanguageId};
use codekurve_store::{db, repo, Connection};

use super::tsconfig::load_tsconfig_aliases;
use super::CommandError;
use crate::query;

/// Everything a project-rooted command (`index`, `watch`) needs before it
/// can call the shared `incremental` engine — canonicalized root, parsed
/// config, an open connection, and the project row. Factored out of `index`
/// so `watch`'s reconcile-on-start and event-loop batches share one
/// setup path instead of duplicating it.
pub(crate) struct IndexSetup {
    pub root: PathBuf,
    pub config: Config,
    pub conn: Connection,
    pub project_id: String,
    pub options: DiscoveryOptions,
    pub aliases: TsconfigAliases,
}

pub(crate) fn setup_index(root: &Path) -> Result<IndexSetup, String> {
    let root = canonicalize(root)?;
    let config = load_config(&root)?;
    let options = discovery_options(&config);
    let aliases = load_tsconfig_aliases(&root);

    let db_path = config.database_path(&root)?;
    warn_elevated_settings(&config);
    let conn = db::open(&db_path).map_err(|e| e.to_string())?;
    let config_text = config.to_toml().map_err(|e| e.to_string())?;
    let project_id = repo::upsert_project(
        &conn,
        &config.project.name,
        &root.to_string_lossy(),
        &repo::config_hash(&config_text),
    )
    .map_err(|e| e.to_string())?;

    Ok(IndexSetup {
        root,
        config,
        conn,
        project_id,
        options,
        aliases,
    })
}

/// The `codekurve` binary's own version — stamped onto a project after a
/// full (re)index and compared against the stored value on every run (see
/// [`analyzer_version_changed`]).
pub(crate) const ANALYZER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Bumped whenever the analyzer's output changes for unchanged source within
/// one package version, so existing indexes are rebuilt once instead of
/// keeping edges the current analyzer would not produce.
/// 1: C# calls resolve through the receiver's declared type.
/// 2: a known receiver type overrides a same-file match on another type.
/// 3: a by-name match on another type than a known receiver is `low`.
/// 4: static receivers and namespaces in scope narrow C# calls.
const ANALYSIS_REVISION: u32 = 4;

/// Everything outside the source files that changes what analysis produces:
/// the binary version and [`ANALYSIS_REVISION`], the config that decides what is indexed, and the
/// resolved tsconfig aliases. Stamped on the project after a full (re)index
/// and compared on every run, so changing any of them triggers one honest
/// full reindex instead of leaving stale edges behind.
pub(crate) fn analysis_fingerprint(config: &Config, aliases: &TsconfigAliases) -> String {
    let mut sorted: Vec<(&String, &String)> = aliases.iter().collect();
    sorted.sort();
    let mut canonical = format!("revision:{ANALYSIS_REVISION}\n");
    for (pattern, replacement) in sorted {
        canonical.push_str(&format!("alias:{pattern}={replacement}\n"));
    }
    for pattern in &config.ignore.patterns {
        canonical.push_str(&format!("ignore:{pattern}\n"));
    }
    for language in &config.index.languages {
        canonical.push_str(&format!("lang:{language}\n"));
    }
    canonical.push_str(&format!(
        "gitignore:{}:{}\nhidden:{}\nsymlinks:{}\nmax_size:{}\n",
        config.ignore.respect_gitignore,
        config.ignore.respect_global_gitignore,
        config.index.include_hidden,
        config.index.follow_symlinks,
        config.index.max_file_size_bytes,
    ));
    let hash = repo::content_hash(canonical.as_bytes());
    format!("{ANALYZER_VERSION}+{}", &hash[..12.min(hash.len())])
}

/// True when the project's stored fingerprint doesn't match the current one
/// (see [`analysis_fingerprint`]). `None` (never indexed, or an index from
/// before the fingerprint existed) counts as changed too — one honest full
/// reindex either way.
pub(crate) fn analyzer_version_changed(
    conn: &Connection,
    project_id: &str,
    fingerprint: &str,
) -> Result<bool, String> {
    let stored = repo::analyzer_version(conn, project_id).map_err(|e| e.to_string())?;
    Ok(stored.as_deref() != Some(fingerprint))
}
/// Prints exactly
/// one stderr warning when stored freshness metadata shows pending files,
/// without a filesystem walk. Called from [`require_indexed_project`] (the
/// six graph commands) plus one line each in [`search`]/[`symbol`] — stdout,
/// JSON, and exit codes are never touched.
pub(super) fn warn_if_stale(conn: &Connection, project_id: &str) {
    for w in query::pending_warning(conn, project_id) {
        eprintln!("warning: {w}");
    }
}
/// Fatal half (code 4) of the old `require_indexed_project` preamble:
/// resolve `root`, load config. `pub(crate)`: [`query::Session::open`] calls
/// this first — a missing project root/config is always fatal, degraded or
/// not.
pub(crate) fn load_project_config(root: &Path) -> Result<(PathBuf, Config), CommandError> {
    let root = canonicalize(root).map_err(|e| CommandError {
        code: 4,
        message: e,
    })?;
    let config = load_config(&root).map_err(|e| CommandError {
        code: 4,
        message: e,
    })?;
    Ok((root, config))
}

/// The other half: open the DB, find the project row. `pub(crate)`:
/// [`query::Session::open`] downgrades a failure here to `NotIndexed`
/// instead of propagating it — the six graph-query commands (via
/// [`query::Session::indexed`]) turn that back into the exact same code-4
/// `CommandError` this function used to return directly, so their behavior
/// is unchanged.
pub(crate) fn open_project_index(
    root: &Path,
    config: &Config,
) -> Result<(Connection, String), CommandError> {
    let conn = open_existing_db(root, config).map_err(|e| CommandError {
        code: 4,
        message: e,
    })?;
    let pid = project_id(&conn, root).map_err(|e| CommandError {
        code: 4,
        message: e,
    })?;
    Ok((conn, pid))
}
fn discovery_options(config: &Config) -> DiscoveryOptions {
    let languages = config
        .index
        .languages
        .iter()
        .filter_map(|name| LanguageId::from_name(name))
        .collect();
    DiscoveryOptions {
        respect_gitignore: config.ignore.respect_gitignore,
        respect_global_gitignore: config.ignore.respect_global_gitignore,
        include_hidden: config.index.include_hidden,
        follow_symlinks: config.index.follow_symlinks,
        max_file_size_bytes: config.index.max_file_size_bytes,
        max_total_files: config.index.max_total_files,
        exclude_patterns: config.ignore.patterns.clone(),
        languages,
    }
}
pub(super) fn canonicalize(root: &Path) -> Result<PathBuf, String> {
    root.canonicalize()
        .map_err(|_| format!("path does not exist: {}", root.display()))
}

fn config_path(root: &Path) -> PathBuf {
    root.join(".codekurve").join("config.toml")
}

pub(super) fn load_config(root: &Path) -> Result<Config, String> {
    let path = config_path(root);
    let text = fs::read_to_string(&path).map_err(|_| {
        format!(
            "not a codekurve project (missing {}). run `codekurve init` first.",
            path.display()
        )
    })?;
    Config::from_toml(&text).map_err(|e| e.to_string())
}

/// Tell the user (stderr — stdout may carry MCP or `--json` output) when the
/// project's own config switched on a setting that widens what is touched.
pub fn warn_elevated_settings(config: &Config) {
    for setting in config.elevated_settings() {
        eprintln!(
            "warning: {setting} is enabled by this project's .codekurve/config.toml; \
             only keep it on for repositories you trust"
        );
    }
}

pub(super) fn open_existing_db(root: &Path, config: &Config) -> Result<Connection, String> {
    let db_path = config.database_path(root)?;
    if !db_path.exists() {
        return Err(format!(
            "no index found ({}). run `codekurve index` first.",
            db_path.display()
        ));
    }
    db::open(&db_path).map_err(|e| e.to_string())
}

pub(super) fn project_id(conn: &Connection, root: &Path) -> Result<String, String> {
    repo::find_project(conn, &root.to_string_lossy())
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "project not indexed yet. run `codekurve index` first.".to_string())
}
#[cfg(test)]
mod fingerprint_tests {
    use super::*;

    /// Anything that changes what the analyzer produces changes the
    /// fingerprint; the order aliases were inserted in does not.
    #[test]
    fn analysis_fingerprint_tracks_analysis_inputs() {
        let config = Config::default();
        let aliases = TsconfigAliases::new();
        let base = analysis_fingerprint(&config, &aliases);
        assert!(base.starts_with(ANALYZER_VERSION), "{base}");
        assert_eq!(base, analysis_fingerprint(&config, &aliases));

        let mut other = config.clone();
        other.ignore.patterns.push("**/generated/**".to_string());
        assert_ne!(base, analysis_fingerprint(&other, &aliases));

        let mut other = config.clone();
        other.index.follow_symlinks = !other.index.follow_symlinks;
        assert_ne!(base, analysis_fingerprint(&other, &aliases));

        let mut with_alias = TsconfigAliases::new();
        with_alias.insert("@app/*".to_string(), "src/*".to_string());
        assert_ne!(base, analysis_fingerprint(&config, &with_alias));

        let mut a = TsconfigAliases::new();
        a.insert("@a/*".to_string(), "a/*".to_string());
        a.insert("@b/*".to_string(), "b/*".to_string());
        let mut b = TsconfigAliases::new();
        b.insert("@b/*".to_string(), "b/*".to_string());
        b.insert("@a/*".to_string(), "a/*".to_string());
        assert_eq!(
            analysis_fingerprint(&config, &a),
            analysis_fingerprint(&config, &b)
        );
    }
}
