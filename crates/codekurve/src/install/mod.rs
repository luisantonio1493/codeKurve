//! `codekurve install`: wires the running binary into a supported MCP client's
//! config file directly, with no subprocess. The entry launches
//! `codekurve mcp --root <path>`, the same invocation `codekurve-mcp` serves.
//!
//! Each client's config shape:
//!
//! - `claude-code`: `.mcp.json`, `mcpServers`, `{"type": "stdio"}` on each
//!   entry (what `claude mcp add` writes).
//! - `cursor`: `.cursor/mcp.json`, `mcpServers`, no `type` key.
//! - `copilot`: `.vscode/mcp.json`, `servers`, `{"type": "stdio"}` on each entry.
//! - `opencode`: `opencode.json`, `mcp`, `{"type": "local"}` and one `command`
//!   array holding the binary and its arguments (no `args` key).
//! - `codex-cli`: `$CODEX_HOME/config.toml` (else `~/.codex/config.toml`),
//!   `[mcp_servers.codekurve]`. Edited with `toml_edit` so comments survive.
//!
//! Detection is filesystem probing only; nothing shells out to a client CLI:
//!
//! | client | signal (relative to `$HOME`, `%USERPROFILE%` on Windows) |
//! |---|---|
//! | `claude-code` | `.claude/` |
//! | `cursor` | `.cursor/` |
//! | `codex-cli` | `$CODEX_HOME` if set, else `.codex/` |
//! | `copilot` | VS Code user dir: `Library/Application Support/Code/User` (macOS), `%APPDATA%\Code\User` (Windows), `.config/Code/User` (Linux) |
//! | `opencode` | `.config/opencode/` or `.opencode/` |

mod client;
mod codex;
mod files;
mod json;
mod uninstall;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use client::{home_dir, Client, SUPPORTED_CLIENTS};

pub use uninstall::uninstall;

/// One supported client's row in the no-arg install plan: its name, where
/// its config would be written, and whether the machine actually has it.
///
/// Public so `codekurve-tui`'s interactive picker renders the same plan
/// `install` prints, without re-deriving detection signals or config layout.
#[derive(Debug, Clone)]
pub struct ClientPlan {
    /// Client name as accepted by `codekurve install <client>`.
    pub name: &'static str,
    /// File the entry would be written to.
    pub config_path: PathBuf,
    /// `"project scope"` or `"user scope"`.
    pub scope: &'static str,
    /// Whether the client's detection signal exists on this machine.
    pub detected: bool,
}

/// Every supported client (detected or not) with its resolved config path.
/// The picker's row source; detection matches [`run`]'s no-arg mode.
pub fn plan(root: &Path) -> Result<Vec<ClientPlan>, String> {
    let root = canonical_root(root)?;
    let home = home_dir()?;
    Client::ALL
        .into_iter()
        .map(|client| {
            Ok(ClientPlan {
                name: client.name(),
                config_path: client.config_path(&root)?,
                scope: client.scope(),
                detected: client.is_installed(&home),
            })
        })
        .collect()
}

/// Configures exactly the named clients, the set the interactive picker
/// checked. Uses the same writers as `install <client>`. An unknown name is an
/// error, never a silent skip.
pub fn install_named(root: &Path, names: &[&str]) -> Result<(), String> {
    if names.is_empty() {
        println!("no agents selected; no changes made.");
        return Ok(());
    }
    let exe = current_exe()?;
    let root = canonical_root(root)?;

    let targets = names
        .iter()
        .map(|name| {
            let client = parse_client(name)?;
            Ok((client, client.config_path(&root)?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    apply(&exe, &root, &targets)
}

/// `codekurve install [<client>] [--root <path>] [--yes]`. Without a client
/// name, every detected agent is configured after a `[y/N]` confirmation.
pub fn run(root: &Path, client: Option<&str>, yes: bool) -> Result<(), String> {
    let exe = current_exe()?;
    let root = canonical_root(root)?;

    let Some(client_name) = client else {
        return install_detected(&exe, &root, yes);
    };
    let Some(client) = Client::parse(client_name) else {
        return Err(format!(
            "unsupported client \"{client_name}\"\n{}",
            manual_instructions(&exe.to_string_lossy(), &root.to_string_lossy())
        ));
    };

    let config_path = client.config_path(&root)?;
    install_one(client, &config_path, &exe, &root)?;
    println!(
        "installed codekurve MCP server into {} ({})",
        config_path.display(),
        client.scope()
    );
    Ok(())
}

/// No-arg `install`: probes every supported client, prints the plan, confirms,
/// then configures each detected one.
fn install_detected(exe: &Path, root: &Path, yes: bool) -> Result<(), String> {
    let home = home_dir()?;
    let (detected, missing): (Vec<Client>, Vec<Client>) =
        Client::ALL.into_iter().partition(|c| c.is_installed(&home));

    if detected.is_empty() {
        return Err(format!(
            "no supported MCP client detected on this machine\n{}",
            manual_instructions(&exe.to_string_lossy(), &root.to_string_lossy())
        ));
    }

    let targets = detected
        .into_iter()
        .map(|client| Ok((client, client.config_path(root)?)))
        .collect::<Result<Vec<_>, String>>()?;

    println!("codekurve install will configure these detected agents:");
    for (client, path) in &targets {
        println!(
            "  {:<12} {} ({})",
            client.name(),
            path.display(),
            client.scope()
        );
    }
    report_missing(&missing);
    if !confirm(yes, "configure these agents?")? {
        println!("aborted; no changes made.");
        return Ok(());
    }

    apply(exe, root, &targets)
}

fn install_one(client: Client, config_path: &Path, exe: &Path, root: &Path) -> Result<(), String> {
    match client {
        Client::Codex => codex::write_codex_toml(config_path, exe, root),
        Client::OpenCode => json::write_opencode_json(config_path, exe, root),
        Client::ClaudeCode | Client::Cursor | Client::Copilot => json::write_json_client(
            config_path,
            exe,
            root,
            client.servers_key(),
            client.includes_stdio_type(),
        ),
    }
}

/// The write loop shared by no-arg `install` and [`install_named`]: one client
/// per line, and a partial failure is reported rather than aborting the rest.
fn apply(exe: &Path, root: &Path, targets: &[(Client, PathBuf)]) -> Result<(), String> {
    let mut failures = Vec::new();
    for (client, path) in targets {
        match install_one(*client, path, exe, root) {
            Ok(()) => println!("configured {} -> {}", client.name(), path.display()),
            Err(e) => {
                println!("failed {}: {e}", client.name());
                failures.push(client.name());
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("could not configure: {}", failures.join(", ")))
    }
}

fn parse_client(name: &str) -> Result<Client, String> {
    Client::parse(name).ok_or_else(|| {
        format!("unsupported client \"{name}\"\nsupported clients: {SUPPORTED_CLIENTS}")
    })
}

fn manual_instructions(exe: &str, root: &str) -> String {
    format!(
        "supported clients: {SUPPORTED_CLIENTS}\n\
         to configure Claude Code/Cursor manually, add this entry to the \
         client's MCP config under \"mcpServers\":\n\
         \"codekurve\": {{\"command\": \"{exe}\", \"args\": [\"mcp\", \"--root\", \"{root}\"]}}\n\
         to configure Codex CLI manually, add this table to config.toml:\n\
         [mcp_servers.codekurve]\n\
         command = \"{exe}\"\n\
         args = [\"mcp\", \"--root\", \"{root}\"]\n\
         to configure GitHub Copilot (VS Code) manually, add this entry to \
         .vscode/mcp.json under \"servers\":\n\
         \"codekurve\": {{\"command\": \"{exe}\", \"args\": [\"mcp\", \"--root\", \"{root}\"], \"type\": \"stdio\"}}\n\
         to configure OpenCode manually, add this entry to opencode.json \
         under \"mcp\":\n\
         \"codekurve\": {{\"type\": \"local\", \"command\": [\"{exe}\", \"mcp\", \"--root\", \"{root}\"]}}"
    )
}

fn report_missing(missing: &[Client]) {
    if missing.is_empty() {
        return;
    }
    let names: Vec<&str> = missing.iter().map(|c| c.name()).collect();
    println!("not detected, skipped: {}", names.join(", "));
}

/// `[y/N]` on stdin. Proceeds without asking when `--yes` was passed or stdin
/// is not a terminal, so scripted and agent use never hangs on a prompt.
fn confirm(yes: bool, question: &str) -> Result<bool, String> {
    if yes || !std::io::stdin().is_terminal() {
        return Ok(true);
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("failed to resolve codekurve binary path: {e}"))
}

fn canonical_root(root: &Path) -> Result<PathBuf, String> {
    root.canonicalize()
        .map_err(|e| format!("failed to resolve --root: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn unsupported_client_makes_no_filesystem_changes() {
        let dir = tempdir().unwrap();
        let err = run(dir.path(), Some("vscode"), true).unwrap_err();
        assert!(err.contains("unsupported client"));
        assert!(err.contains("claude-code, cursor"));
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn cursor_config_lands_under_dot_cursor_dir() {
        let dir = tempdir().unwrap();
        run(dir.path(), Some("cursor"), true).unwrap();
        assert!(dir.path().join(".cursor").join("mcp.json").exists());
    }

    #[test]
    fn claude_code_config_lands_at_root() {
        let dir = tempdir().unwrap();
        run(dir.path(), Some("claude-code"), true).unwrap();
        assert!(dir.path().join(".mcp.json").exists());
    }

    #[test]
    fn copilot_config_lands_under_dot_vscode_dir_under_servers_key() {
        let dir = tempdir().unwrap();
        run(dir.path(), Some("copilot"), true).unwrap();
        let path = dir.path().join(".vscode").join("mcp.json");
        assert!(path.exists());
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["servers"]["codekurve"]["type"], "stdio");
        assert!(value.get("mcpServers").is_none());
    }

    #[test]
    fn opencode_config_lands_at_root_with_single_command_array() {
        let dir = tempdir().unwrap();
        run(dir.path(), Some("opencode"), true).unwrap();
        let path = dir.path().join("opencode.json");
        assert!(path.exists());
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["mcp"]["codekurve"]["type"], "local");
        let command = value["mcp"]["codekurve"]["command"].as_array().unwrap();
        assert_eq!(command[1], "mcp");
        assert_eq!(command[2], "--root");
        assert!(value["mcp"]["codekurve"].get("args").is_none());
    }

    #[test]
    fn unsupported_client_message_lists_codex_cli() {
        let dir = tempdir().unwrap();
        let err = run(dir.path(), Some("vscode"), true).unwrap_err();
        assert!(err.contains("claude-code, cursor, codex-cli"));
    }
}
