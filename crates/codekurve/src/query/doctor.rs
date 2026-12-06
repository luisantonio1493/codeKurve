//! `doctor`: the engine probe shared with the CLI, plus the session state.

use codekurve_store::db;
use codekurve_store::migrations;

use super::session::Session;

/// One `doctor` check result (name/ok/detail), mirroring
/// `commands::doctor`'s `report()` lines.
pub struct DoctorCheck {
    /// Short name of the check.
    pub name: &'static str,
    /// Whether the check passed.
    pub ok: bool,
    /// Human-readable result or failure reason.
    pub detail: String,
}

/// Result of every engine check, with the overall verdict.
pub struct DoctorReport {
    /// Individual check results, in run order.
    pub checks: Vec<DoctorCheck>,
    /// True when every check passed.
    pub ok: bool,
}

/// Backs the `codekurve_doctor` MCP tool: the shared [`engine_checks`] probe
/// plus the session's own resolved root/config/index state (never re-reads
/// the config file — `Session::open` already did). `commands::doctor` keeps
/// its own root/config half (it must keep reporting partial results even
/// when `root` itself fails to canonicalize, which a `Session`-gated
/// version — fatal on bad root — could never do).
pub fn doctor(s: &Session) -> DoctorReport {
    let mut checks = engine_checks();

    checks.push(DoctorCheck {
        name: "project root",
        ok: true,
        detail: s.root().to_string_lossy().into_owned(),
    });
    checks.push(DoctorCheck {
        name: "config",
        ok: true,
        detail: ".codekurve/config.toml".to_string(),
    });

    if let Session::NotIndexed { reason, .. } = s {
        checks.push(DoctorCheck {
            name: "index",
            ok: false,
            detail: reason.clone(),
        });
    }

    let ok = checks.iter().all(|c| c.ok);
    DoctorReport { checks, ok }
}

/// The engine probe both `doctor`s run (this one and `commands::doctor`):
/// SQLite, FTS5 and the migrated schema version, checked on a fresh
/// in-memory database. A failing probe is reported as a failed check, never
/// returned as an error, so the rest of the report still prints.
pub(crate) fn engine_checks() -> Vec<DoctorCheck> {
    let probe = match db::open_in_memory() {
        Ok(probe) => probe,
        Err(e) => {
            return vec![DoctorCheck {
                name: "sqlite",
                ok: false,
                detail: e.to_string(),
            }]
        }
    };
    let fts5 = db::has_fts5(&probe);
    let schema = match migrations::current_version(&probe) {
        Ok(version) => DoctorCheck {
            name: "schema",
            ok: version == migrations::SCHEMA_VERSION,
            detail: format!(
                "version {version} (expected {})",
                migrations::SCHEMA_VERSION
            ),
        },
        Err(e) => DoctorCheck {
            name: "schema",
            ok: false,
            detail: e.to_string(),
        },
    };
    vec![
        DoctorCheck {
            name: "sqlite",
            ok: true,
            detail: "available (bundled)".to_string(),
        },
        DoctorCheck {
            name: "fts5",
            ok: fts5,
            detail: if fts5 { "available" } else { "MISSING" }.to_string(),
        },
        schema,
    ]
}
