//! Guarded file access for config writes: symlink refusal, `.bak` copies and
//! atomic replacement.

use std::fs;
use std::path::Path;

/// The file's current bytes, or `None` when it does not exist (or cannot be read).
pub(super) fn read_existing(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok()
}

/// Writes `content` to `path`. When the file already existed (`previous`), its
/// bytes are first saved to a `.bak` beside it.
pub(super) fn write_with_backup(
    path: &Path,
    previous: Option<&[u8]>,
    content: impl AsRef<[u8]>,
) -> Result<(), String> {
    if let Some(bytes) = previous {
        backup(path, bytes)?;
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    safe_write(path, content)
}

/// `<file>.bak` written before any modification, overwriting a prior backup so
/// a user can roll back without git.
fn backup(path: &Path, bytes: &[u8]) -> Result<(), String> {
    // Refuse the target before creating any backup, so a refused write leaves no `.bak`.
    refuse_symlink(path)?;
    let bak = path.with_extension(match path.extension() {
        Some(ext) => format!("{}.bak", ext.to_string_lossy()),
        None => "bak".to_string(),
    });
    safe_write(&bak, bytes).map_err(|e| format!("failed to back up {}: {e}", path.display()))?;
    // A backup of a private file (e.g. `~/.codex/config.toml`) must not be
    // more readable than the original.
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&bak, meta.permissions());
    }
    Ok(())
}

/// Refuses to write through a symlink. A cloned repository controls its own
/// tree, so a planted `.mcp.json` or `.mcp.json.bak` link could redirect the
/// write onto another file, such as an agent's settings.
fn refuse_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "refusing to write through symlink: {}",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// Replaces `path` atomically: writes a sibling temp file, copies the existing
/// file's permissions, then renames it over the target.
fn safe_write(path: &Path, content: impl AsRef<[u8]>) -> Result<(), String> {
    refuse_symlink(path)?;
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        std::io::Write::write_all(&mut file, content.as_ref())?;
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&tmp, meta.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use tempfile::tempdir;

    #[test]
    fn backup_refuses_symlinked_bak() {
        let dir = tempdir().unwrap();
        let victim = dir.path().join("victim.json");
        fs::write(&victim, "keep").unwrap();
        let path = dir.path().join(".mcp.json");
        symlink(&victim, dir.path().join(".mcp.json.bak")).unwrap();

        let err = backup(&path, b"{\"attacker\":true}").unwrap_err();

        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    }

    #[test]
    fn safe_write_keeps_mode_and_leaves_no_temp_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        safe_write(&path, "new").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
