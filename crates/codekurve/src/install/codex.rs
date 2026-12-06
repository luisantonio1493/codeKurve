//! Codex CLI writer: the `[mcp_servers.codekurve]` table in `config.toml`.
//! Edited with `toml_edit` rather than a serialize round-trip, so comments,
//! ordering and formatting in a hand-edited file survive.

use std::path::Path;

use toml_edit::{DocumentMut, Item, Table};

use super::files::{read_existing, write_with_backup};

/// Merges the `codekurve` table into `[mcp_servers]`, leaving sibling entries
/// and the rest of the file as they are, then writes it.
pub(super) fn write_codex_toml(path: &Path, exe: &Path, root: &Path) -> Result<(), String> {
    let manual = || manual_snippet_toml(exe, root);
    let existing = read_existing(path);
    let mut doc: DocumentMut = match existing.as_deref() {
        None => DocumentMut::new(),
        Some(bytes) => String::from_utf8_lossy(bytes)
            .parse::<DocumentMut>()
            .map_err(|e| {
                format!(
                    "{} is not valid TOML ({e}); no changes made.\n{}",
                    path.display(),
                    manual()
                )
            })?,
    };

    let servers = doc
        .as_table_mut()
        .entry("mcp_servers")
        .or_insert(Item::Table(Table::new()));
    let servers_table = servers.as_table_mut().ok_or_else(|| {
        format!(
            "{} has a \"mcp_servers\" key that is not a table; no changes made.\n{}",
            path.display(),
            manual()
        )
    })?;
    servers_table.insert("codekurve", Item::Table(codekurve_table(exe, root)));

    write_with_backup(path, existing.as_deref(), doc.to_string())
}

fn codekurve_table(exe: &Path, root: &Path) -> Table {
    let mut entry = Table::new();
    entry["command"] = toml_edit::value(exe.to_string_lossy().into_owned());
    let mut args = toml_edit::Array::new();
    args.push("mcp");
    args.push("--root");
    args.push(root.to_string_lossy().into_owned());
    entry["args"] = toml_edit::value(args);
    entry
}

fn manual_snippet_toml(exe: &Path, root: &Path) -> String {
    format!(
        "add this table to the file manually:\n\
         [mcp_servers.codekurve]\n\
         command = \"{}\"\n\
         args = [\"mcp\", \"--root\", \"{}\"]",
        exe.display(),
        root.display()
    )
}

/// Drops `[mcp_servers.codekurve]`, so sibling tables, comments and formatting
/// survive. Same contract as [`super::json::remove_json_entry`].
pub(super) fn remove_codex_toml_entry(path: &Path, apply: bool) -> Result<bool, String> {
    let Some(existing) = read_existing(path) else {
        return Ok(false);
    };
    let text = String::from_utf8_lossy(&existing);
    let mut doc: DocumentMut = text.parse().map_err(|e| {
        format!(
            "{} is not valid TOML ({e}); no changes made",
            path.display()
        )
    })?;

    let Some(servers) = doc.get_mut("mcp_servers") else {
        return Ok(false);
    };
    let servers_table = servers.as_table_mut().ok_or_else(|| {
        format!(
            "{} has a \"mcp_servers\" key that is not a table; no changes made",
            path.display()
        )
    })?;
    if servers_table.remove("codekurve").is_none() {
        return Ok(false);
    }
    if !apply {
        return Ok(true);
    }

    write_with_backup(path, Some(existing.as_slice()), doc.to_string())?;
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
    fn codex_toml_created_fresh_no_backup() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_codex_toml(&path, &exe(), &root()).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["codekurve"]["command"].as_str().unwrap(),
            "/usr/local/bin/codekurve"
        );
        assert!(!path.with_extension("toml.bak").exists());
    }

    #[test]
    fn codex_toml_preserves_comments_and_foreign_servers() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original =
            "# user comment\nmodel = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"foo\"\n";
        fs::write(&path, original).unwrap();

        write_codex_toml(&path, &exe(), &root()).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# user comment"));
        assert!(text.contains("model = \"gpt-5\""));

        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["other"]["command"].as_str().unwrap(),
            "foo"
        );
        assert_eq!(
            doc["mcp_servers"]["codekurve"]["command"].as_str().unwrap(),
            "/usr/local/bin/codekurve"
        );

        let bak_path = path.with_extension("toml.bak");
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), original);
    }

    #[test]
    fn codex_toml_install_twice_is_idempotent() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_codex_toml(&path, &exe(), &root()).unwrap();
        write_codex_toml(&path, &exe(), &root()).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["mcp_servers"].as_table().unwrap().len(), 1);
    }

    #[test]
    fn malformed_codex_toml_is_rejected_and_file_untouched() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "this is not [ valid toml";
        fs::write(&path, original).unwrap();

        let err = write_codex_toml(&path, &exe(), &root()).unwrap_err();
        assert!(err.contains("not valid TOML"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_extension("toml.bak").exists());
    }

    #[test]
    fn codex_toml_wrong_shape_mcp_servers_is_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "mcp_servers = \"not-a-table\"\n";
        fs::write(&path, original).unwrap();

        let err = write_codex_toml(&path, &exe(), &root()).unwrap_err();
        assert!(err.contains("not a table"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}
