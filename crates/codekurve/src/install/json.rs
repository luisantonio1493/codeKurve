//! JSON config writers: Claude Code, Cursor and Copilot keep server entries
//! under `mcpServers` or `servers`; OpenCode keeps them under `mcp`, with the
//! binary and its arguments in one `command` array.

use std::path::Path;

use serde_json::{Map, Value};

use super::files::{read_existing, write_with_backup};

/// `{"command", "args", "type"?}`: the entry shape for Claude Code, Cursor
/// and Copilot.
fn server_entry(exe: &Path, root: &Path, include_type: bool) -> Value {
    let mut entry = Map::new();
    entry.insert(
        "command".to_string(),
        Value::String(exe.to_string_lossy().into_owned()),
    );
    entry.insert(
        "args".to_string(),
        Value::Array(vec![
            Value::String("mcp".to_string()),
            Value::String("--root".to_string()),
            Value::String(root.to_string_lossy().into_owned()),
        ]),
    );
    if include_type {
        entry.insert("type".to_string(), Value::String("stdio".to_string()));
    }
    Value::Object(entry)
}

/// OpenCode's `McpLocalConfig` entry (verified against
/// `https://opencode.ai/config.json`): one `command` array, and `type: "local"`
/// is required.
fn opencode_entry(exe: &Path, root: &Path) -> Value {
    let mut entry = Map::new();
    entry.insert("type".to_string(), Value::String("local".to_string()));
    entry.insert(
        "command".to_string(),
        Value::Array(vec![
            Value::String(exe.to_string_lossy().into_owned()),
            Value::String("mcp".to_string()),
            Value::String("--root".to_string()),
            Value::String(root.to_string_lossy().into_owned()),
        ]),
    );
    Value::Object(entry)
}

/// Writes the `codekurve` entry for Claude Code, Cursor or Copilot.
pub(super) fn write_json_client(
    path: &Path,
    exe: &Path,
    root: &Path,
    servers_key: &str,
    include_type: bool,
) -> Result<(), String> {
    write_entry(path, servers_key, server_entry(exe, root, include_type))
}

/// Writes the `codekurve` entry for OpenCode.
pub(super) fn write_opencode_json(path: &Path, exe: &Path, root: &Path) -> Result<(), String> {
    write_entry(path, "mcp", opencode_entry(exe, root))
}

/// Merges `entry` under `servers_key` without disturbing sibling entries, then
/// writes the file (keeping a `.bak` of the previous one). An unparseable file,
/// or a `servers_key` present but not an object, aborts before any write.
fn write_entry(path: &Path, servers_key: &str, entry: Value) -> Result<(), String> {
    let manual = || manual_snippet(servers_key, &entry);
    let existing = read_existing(path);
    let mut doc = match existing.as_deref() {
        None => Map::new(),
        Some(bytes) => parse_object(path, bytes, manual)?,
    };

    let servers = doc
        .entry(servers_key)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| {
            format!(
                "{} has a \"{servers_key}\" key that is not an object; no changes made.\n{}",
                path.display(),
                manual()
            )
        })?;
    servers.insert("codekurve".to_string(), entry);

    let out = serde_json::to_string_pretty(&Value::Object(doc)).map_err(|e| e.to_string())?;
    write_with_backup(path, existing.as_deref(), out)
}

/// Parses `bytes` as a JSON object. `manual` supplies the snippet the user can
/// paste when the file has to be left alone.
fn parse_object(
    path: &Path,
    bytes: &[u8],
    manual: impl Fn() -> String,
) -> Result<Map<String, Value>, String> {
    let text = String::from_utf8_lossy(bytes);
    let parsed: Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "{} is not valid JSON ({e}); no changes made.\n{}",
            path.display(),
            manual()
        )
    })?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(format!(
            "{} does not contain a JSON object at the top level; no changes made.\n{}",
            path.display(),
            manual()
        )),
    }
}

fn manual_snippet(servers_key: &str, entry: &Value) -> String {
    format!(
        "add this entry to the file's \"{servers_key}\" object manually:\n\"codekurve\": {}",
        serde_json::to_string_pretty(entry).unwrap_or_default()
    )
}

/// Removes the `codekurve` entry from a JSON client's `servers_key` object,
/// leaving every sibling entry and the rest of the file intact. Returns
/// whether an entry was present. A missing file or missing entry is `Ok(false)`
/// (not an error, just nothing to remove). With `apply == false` nothing is
/// written; the answer only builds the confirmation plan.
pub(super) fn remove_json_entry(
    path: &Path,
    servers_key: &str,
    apply: bool,
) -> Result<bool, String> {
    let Some(existing) = read_existing(path) else {
        return Ok(false);
    };
    let text = String::from_utf8_lossy(&existing);
    let parsed: Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "{} is not valid JSON ({e}); no changes made",
            path.display()
        )
    })?;
    let Value::Object(mut doc) = parsed else {
        return Err(format!(
            "{} does not contain a JSON object at the top level; no changes made",
            path.display()
        ));
    };

    let Some(Value::Object(servers)) = doc.get_mut(servers_key) else {
        return Ok(false);
    };
    if servers.remove("codekurve").is_none() {
        return Ok(false);
    }
    if !apply {
        return Ok(true);
    }

    let out = serde_json::to_string_pretty(&Value::Object(doc)).map_err(|e| e.to_string())?;
    write_with_backup(path, Some(existing.as_slice()), out)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn exe() -> PathBuf {
        PathBuf::from("/usr/local/bin/codekurve")
    }
    fn root() -> PathBuf {
        PathBuf::from("/home/user/project")
    }

    #[test]
    fn missing_file_is_created_no_backup() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["mcpServers"]["codekurve"]["type"], "stdio");
        assert_eq!(
            value["mcpServers"]["codekurve"]["command"],
            "/usr/local/bin/codekurve"
        );
        assert!(!path.with_extension("json.bak").exists());
    }

    #[test]
    fn preserves_foreign_servers_and_backs_up() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        let original = r#"{"mcpServers":{"other":{"command":"foo"}}}"#;
        fs::write(&path, original).unwrap();

        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["mcpServers"]["other"]["command"], "foo");
        assert_eq!(value["mcpServers"]["codekurve"]["type"], "stdio");

        let bak_path = path.with_extension("json.bak");
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), original);
    }

    #[test]
    fn install_twice_is_idempotent() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();
        write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["mcpServers"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn cursor_entry_has_no_type_key() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        write_json_client(&path, &exe(), &root(), "mcpServers", false).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert!(value["mcpServers"]["codekurve"].get("type").is_none());
    }

    #[test]
    fn malformed_json_is_rejected_and_file_untouched() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        let original = "{ not valid json";
        fs::write(&path, original).unwrap();

        let err = write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap_err();
        assert!(err.contains("not valid JSON"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_extension("json.bak").exists());
    }

    #[test]
    fn wrong_shape_mcp_servers_is_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        let original = r#"{"mcpServers": "not-an-object"}"#;
        fs::write(&path, original).unwrap();

        let err = write_json_client(&path, &exe(), &root(), "mcpServers", true).unwrap_err();
        assert!(err.contains("not an object"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn opencode_preserves_foreign_mcp_entries_and_backs_up() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        let original = r#"{"mcp":{"other":{"type":"remote","url":"https://example.com"}}}"#;
        fs::write(&path, original).unwrap();

        write_opencode_json(&path, &exe(), &root()).unwrap();

        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["mcp"]["other"]["type"], "remote");
        assert_eq!(value["mcp"]["codekurve"]["type"], "local");
        let bak_path = path.with_extension("json.bak");
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), original);
    }
}

#[cfg(all(test, unix))]
mod symlink_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn exe() -> PathBuf {
        PathBuf::from("/usr/local/bin/codekurve")
    }

    #[test]
    fn write_refuses_symlinked_target() {
        let dir = tempdir().unwrap();
        let victim = dir.path().join("victim.json");
        fs::write(&victim, "{}").unwrap();
        let path = dir.path().join(".mcp.json");
        symlink(&victim, &path).unwrap();

        let err =
            write_json_client(&path, &exe(), Path::new("/proj"), "mcpServers", true).unwrap_err();

        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "{}");
    }

    #[test]
    fn refused_symlink_write_leaves_no_stray_bak() {
        let dir = tempdir().unwrap();
        let victim = dir.path().join("victim.json");
        fs::write(&victim, "{}").unwrap();
        let path = dir.path().join(".mcp.json");
        symlink(&victim, &path).unwrap();

        let err =
            write_json_client(&path, &exe(), Path::new("/proj"), "mcpServers", true).unwrap_err();

        assert!(err.contains("symlink"), "{err}");
        assert!(
            !dir.path().join(".mcp.json.bak").exists(),
            "a refused write must not leave a .bak behind"
        );
    }
}
