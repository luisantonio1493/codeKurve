//! `codekurve uninstall`: removes only the `codekurve` entry from each client
//! config that has one, leaving sibling entries and the file itself intact.
//!
//! The binary is removed only with `--binary`, never by default. Escalating a
//! config-only command into one that deletes an executable would be a
//! surprising default, and ADR 0012 reserves the subprocess path for explicit
//! user intent.

use std::path::Path;

use super::client::Client;
use super::codex::remove_codex_toml_entry;
use super::confirm;
use super::json::remove_json_entry;
use super::{canonical_root, parse_client};

/// Removes the `codekurve` entry from the named client, or from every client
/// when `client` is `None`. Only files that contain an entry are touched.
pub fn uninstall(
    root: &Path,
    client: Option<&str>,
    yes: bool,
    remove_binary: bool,
) -> Result<(), String> {
    // Checked up front, before any config is edited: `--binary` on a
    // non-terminal stdin without `--yes` must refuse outright rather than
    // clean the configs and then bail halfway through (ADR 0012).
    if remove_binary {
        crate::update::precheck_binary_removal(yes)?;
    }

    let root = canonical_root(root)?;
    let clients: Vec<Client> = match client {
        Some(name) => vec![parse_client(name)?],
        None => Client::ALL.to_vec(),
    };

    // Collected rather than printed inline: the plan below is the headline,
    // and per-client "nothing here" notes interleaved before it would read as
    // if the command had already started removing things.
    let mut targets = Vec::new();
    let mut absent = Vec::new();
    let mut unreadable = Vec::new();
    for client in clients {
        let path = client.config_path(&root)?;
        match remove_entry(client, &path, false) {
            Ok(true) => targets.push((client, path)),
            Ok(false) => absent.push(client.name()),
            Err(e) => unreadable.push(format!("{} ({e})", client.name())),
        }
    }

    if targets.is_empty() {
        println!("no codekurve entries found; nothing to do.");
        if !unreadable.is_empty() {
            println!("could not read: {}", unreadable.join(", "));
        }
        return finish_uninstall(remove_binary, yes, Vec::new());
    }

    println!("codekurve uninstall will remove the codekurve entry from:");
    for (client, path) in &targets {
        println!("  {:<12} {}", client.name(), path.display());
    }
    if !absent.is_empty() {
        println!("no codekurve entry, skipped: {}", absent.join(", "));
    }
    if !unreadable.is_empty() {
        println!("could not read: {}", unreadable.join(", "));
    }
    if !confirm(yes, "remove these entries?")? {
        println!("aborted; no changes made.");
        return Ok(());
    }

    let mut failures = Vec::new();
    for (client, path) in &targets {
        match remove_entry(*client, path, true) {
            Ok(_) => println!("removed codekurve from {}", path.display()),
            Err(e) => {
                println!("failed {}: {e}", client.name());
                failures.push(client.name());
            }
        }
    }
    finish_uninstall(remove_binary, yes, failures)
}

/// Shared tail of both `uninstall` exits: reports config failures, then either
/// prints the "configs only" note (default) or hands off to the one subprocess
/// path that can delete the executable (`--binary`, ADR 0012).
fn finish_uninstall(remove_binary: bool, yes: bool, failures: Vec<&str>) -> Result<(), String> {
    if !failures.is_empty() {
        return Err(format!("could not clean: {}", failures.join(", ")));
    }
    if remove_binary {
        println!();
        crate::update::remove_binary(yes)
    } else {
        println!("{UNINSTALL_BINARY_NOTE}");
        Ok(())
    }
}

const UNINSTALL_BINARY_NOTE: &str =
    "note: this removes agent configs only. To remove the codekurve binary \
     itself too, re-run as `codekurve uninstall --binary` (or use \
     install.sh --uninstall / install.ps1 -Uninstall directly).";

/// Dispatches to the format-specific remover. `apply == false` only reports
/// whether an entry exists (used to build the confirmation plan), touching
/// nothing.
fn remove_entry(client: Client, path: &Path, apply: bool) -> Result<bool, String> {
    match client {
        Client::Codex => remove_codex_toml_entry(path, apply),
        Client::ClaudeCode | Client::Cursor | Client::Copilot | Client::OpenCode => {
            remove_json_entry(path, client.servers_key(), apply)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::codex::write_codex_toml;
    use super::super::json::write_json_client;
    use super::*;
    use serde_json::Value;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;
    use toml_edit::DocumentMut;

    fn exe() -> PathBuf {
        PathBuf::from("/usr/local/bin/codekurve")
    }
    fn root() -> PathBuf {
        PathBuf::from("/home/user/project")
    }

    #[test]
    fn uninstall_removes_only_codekurve_entry_from_json() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        fs::write(
            &path,
            r#"{"mcpServers":{"other":{"command":"foo"}},"extra":1}"#,
        )
        .unwrap();
        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();

        assert!(remove_json_entry(&path, "mcpServers", true).unwrap());

        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["mcpServers"]["other"]["command"], "foo");
        assert!(value["mcpServers"].get("codekurve").is_none());
        assert_eq!(value["extra"], 1);
    }

    #[test]
    fn uninstall_leaves_valid_json_when_removing_last_entry() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();

        assert!(remove_json_entry(&path, "mcpServers", true).unwrap());

        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value["mcpServers"].as_object().unwrap().is_empty());
    }

    #[test]
    fn uninstall_without_entry_is_a_no_op() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        let original = r#"{"mcpServers":{"other":{"command":"foo"}}}"#;
        fs::write(&path, original).unwrap();

        assert!(!remove_json_entry(&path, "mcpServers", true).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_extension("json.bak").exists());

        // A file that does not exist at all is equally a no-op.
        assert!(!remove_json_entry(&dir.path().join("absent.json"), "mcpServers", true).unwrap());
    }

    #[test]
    fn uninstall_removes_only_codekurve_table_from_codex_toml() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "# user comment\nmodel = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"foo\"\n",
        )
        .unwrap();
        write_codex_toml(&path, &exe(), &root()).unwrap();

        assert!(remove_codex_toml_entry(&path, true).unwrap());

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# user comment"));
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["other"]["command"].as_str().unwrap(),
            "foo"
        );
        assert!(doc["mcp_servers"]
            .as_table()
            .unwrap()
            .get("codekurve")
            .is_none());
    }

    #[test]
    fn uninstall_codex_toml_without_entry_is_a_no_op() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "model = \"gpt-5\"\n";
        fs::write(&path, original).unwrap();

        assert!(!remove_codex_toml_entry(&path, true).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!remove_codex_toml_entry(&dir.path().join("absent.toml"), true).unwrap());
    }

    #[test]
    fn plan_mode_reports_entry_without_writing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();
        let before = fs::read_to_string(&path).unwrap();

        assert!(remove_json_entry(&path, "mcpServers", false).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }
}
