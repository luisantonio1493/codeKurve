//! The supported MCP clients: names, detection signals and config locations.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(crate) enum Client {
    ClaudeCode,
    Cursor,
    Codex,
    Copilot,
    OpenCode,
}

impl Client {
    pub(super) const ALL: [Self; 5] = [
        Self::ClaudeCode,
        Self::Cursor,
        Self::Codex,
        Self::Copilot,
        Self::OpenCode,
    ];

    pub(super) fn parse(name: &str) -> Option<Self> {
        match name {
            "claude-code" => Some(Self::ClaudeCode),
            "cursor" => Some(Self::Cursor),
            "codex-cli" => Some(Self::Codex),
            "copilot" => Some(Self::Copilot),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Cursor => "cursor",
            Self::Codex => "codex-cli",
            Self::Copilot => "copilot",
            Self::OpenCode => "opencode",
        }
    }

    /// Key holding the server entries: the top-level object in a JSON config,
    /// or the `[mcp_servers]` table for Codex's TOML config.
    pub(super) fn servers_key(self) -> &'static str {
        match self {
            Self::ClaudeCode | Self::Cursor => "mcpServers",
            Self::Copilot => "servers",
            Self::OpenCode => "mcp",
            Self::Codex => "mcp_servers",
        }
    }

    /// Filesystem-only probe for an installed client. `home` is a parameter so
    /// tests probe a temporary directory instead of the real config dirs.
    pub(super) fn is_installed(self, home: &Path) -> bool {
        match self {
            Self::ClaudeCode => home.join(".claude").exists(),
            Self::Cursor => home.join(".cursor").exists(),
            Self::Codex => match std::env::var("CODEX_HOME") {
                Ok(dir) => Path::new(&dir).exists(),
                Err(_) => home.join(".codex").exists(),
            },
            Self::Copilot => vscode_user_dir(home).exists(),
            Self::OpenCode => {
                home.join(".config").join("opencode").exists() || home.join(".opencode").exists()
            }
        }
    }

    /// Config file this client reads and writes. Every client but Codex is
    /// project-scoped; Codex only reads its config from the user's home.
    pub(super) fn config_path(self, root: &Path) -> Result<PathBuf, String> {
        Ok(match self {
            Self::ClaudeCode => root.join(".mcp.json"),
            Self::Cursor => root.join(".cursor").join("mcp.json"),
            Self::Copilot => root.join(".vscode").join("mcp.json"),
            Self::OpenCode => root.join("opencode.json"),
            Self::Codex => return codex_config_path(),
        })
    }

    /// Claude Code and Copilot expect a `"type": "stdio"` key on each entry;
    /// Cursor's config carries none.
    pub(super) fn includes_stdio_type(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Copilot)
    }

    pub(super) fn scope(self) -> &'static str {
        match self {
            Self::ClaudeCode | Self::Cursor | Self::Copilot | Self::OpenCode => "project scope",
            Self::Codex => "user scope",
        }
    }
}

/// Every supported client, as listed in error messages.
pub(super) const SUPPORTED_CLIENTS: &str = "claude-code, cursor, codex-cli, copilot, opencode";

/// `$HOME` (`%USERPROFILE%` on Windows), the base for detection and for the
/// Codex config path.
pub(super) fn home_dir() -> Result<PathBuf, String> {
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(home_var)
        .map(PathBuf::from)
        .map_err(|_| format!("could not resolve home directory: ${home_var} is not set"))
}

/// VS Code's user-scope config directory, the `copilot` detection signal.
fn vscode_user_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library")
            .join("Application Support")
            .join("Code")
            .join("User")
    } else if cfg!(windows) {
        // %APPDATA% is `<home>\AppData\Roaming` on every supported Windows.
        home.join("AppData")
            .join("Roaming")
            .join("Code")
            .join("User")
    } else {
        home.join(".config").join("Code").join("User")
    }
}

/// `$CODEX_HOME/config.toml`, else `$HOME/.codex/config.toml`.
fn codex_config_path() -> Result<PathBuf, String> {
    if let Ok(home) = std::env::var("CODEX_HOME") {
        return Ok(PathBuf::from(home).join("config.toml"));
    }
    let home = home_dir()
        .map_err(|e| format!("could not resolve Codex config: $CODEX_HOME is not set and {e}"))?;
    Ok(home.join(".codex").join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn detection_finds_only_clients_whose_probe_dir_exists() {
        let home = tempdir().unwrap();
        fs::create_dir(home.path().join(".claude")).unwrap();
        fs::create_dir_all(home.path().join(".config").join("opencode")).unwrap();

        assert!(Client::ClaudeCode.is_installed(home.path()));
        assert!(Client::OpenCode.is_installed(home.path()));
        assert!(!Client::Cursor.is_installed(home.path()));
        assert!(!Client::Copilot.is_installed(home.path()));
    }

    #[test]
    fn opencode_detects_via_legacy_dot_opencode_dir() {
        let home = tempdir().unwrap();
        fs::create_dir(home.path().join(".opencode")).unwrap();
        assert!(Client::OpenCode.is_installed(home.path()));
    }

    #[test]
    fn copilot_detects_via_vscode_user_dir() {
        let home = tempdir().unwrap();
        assert!(!Client::Copilot.is_installed(home.path()));
        fs::create_dir_all(vscode_user_dir(home.path())).unwrap();
        assert!(Client::Copilot.is_installed(home.path()));
    }
    #[test]
    fn codex_home_override_is_honored() {
        // Mutates a process-global env var; no other test reads CODEX_HOME.
        let dir = tempdir().unwrap();
        std::env::set_var("CODEX_HOME", dir.path());
        let resolved = codex_config_path().unwrap();
        std::env::remove_var("CODEX_HOME");
        assert_eq!(resolved, dir.path().join("config.toml"));
    }
}
