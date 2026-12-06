//! `doctor`: environment and project health checks.

use std::path::Path;

use crate::query;

use super::setup::load_config;

/// `codekurve doctor --root <path>`
pub fn doctor(root: &Path) -> Result<(), String> {
    let mut ok = true;

    for check in query::engine_checks() {
        report(check.name, check.ok, &check.detail);
        ok &= check.ok;
    }

    match root.canonicalize() {
        Ok(root) => {
            report("project root", true, &root.to_string_lossy());
            match load_config(&root) {
                Ok(_) => report("config", true, ".codekurve/config.toml"),
                Err(msg) => {
                    report("config", false, &msg);
                    ok = false;
                }
            }
        }
        Err(_) => {
            report("project root", false, &root.to_string_lossy());
            ok = false;
        }
    }

    if ok {
        Ok(())
    } else {
        Err("doctor found problems".to_string())
    }
}

fn report(check: &str, ok: bool, detail: &str) {
    let mark = if ok { "ok" } else { "FAIL" };
    println!("[{mark}] {check}: {detail}");
}
