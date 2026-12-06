//! Reads and analyzes source files. Every read is stable (size and mtime
//! unchanged across the read) so the stored hash and mtime describe the same
//! bytes, and parses run on a dedicated rayon pool.

use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use codekurve_analysis::extract;
use codekurve_analysis::ir::FileAnalysis;
use codekurve_core::LanguageId;
use codekurve_store::repo;
use rayon::prelude::*;

use super::report::warn_if_skipped;
use crate::commands::FileMeta;

/// Test-only log of every content read the engine performs, so a test can
/// count how many times one file is read across detect and apply.
#[cfg(test)]
pub(crate) static READ_LOG: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn note_read(path: &Path) {
    READ_LOG
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(path.to_path_buf());
}

/// A file's bytes, lossy UTF-8 text and mtime, taken from one stable read.
#[derive(Debug, PartialEq)]
pub struct StableRead {
    pub(super) bytes: Vec<u8>,
    pub(super) text: String,
    pub(super) modified_ns: i64,
}

pub(super) fn read_stable(path: &Path) -> Result<StableRead, String> {
    read_stable_with(path, || {})
}

/// Reads and analyzes one file: the per-file work the parse loops run on the
/// rayon pool. Pure per file (no DB access), so callers fold the results back
/// in discovery order.
pub(super) fn read_and_analyze(
    absolute: &Path,
    relative_path: &str,
    language: LanguageId,
) -> Result<(FileMeta, FileAnalysis), String> {
    let read = read_stable(absolute)?;
    analyze_read(&read, relative_path, language)
}

/// [`read_and_analyze`] for bytes that were already read, so the analysis and
/// the stored metadata both come from that one read.
pub(super) fn analyze_read(
    read: &StableRead,
    relative_path: &str,
    language: LanguageId,
) -> Result<(FileMeta, FileAnalysis), String> {
    let analysis =
        extract::analyze(&read.text, language, relative_path).map_err(|e| e.to_string())?;
    warn_if_skipped(&analysis);
    let meta = FileMeta {
        language,
        size_bytes: read.bytes.len() as u64,
        content_hash: repo::content_hash(&read.bytes),
        modified_ns: read.modified_ns,
    };
    Ok((meta, analysis))
}

/// Stats, reads, then stats again. If size or mtime moved, a write raced the
/// read, so it retries a few times before failing the file (the watcher retries
/// the batch). Hash and size come from the raw bytes, so a Latin-1 file is still
/// analyzed through a lossy UTF-8 view instead of failing the batch. `between`
/// runs after the read and before the second stat: a test seam, a no-op in
/// production.
fn read_stable_with(path: &Path, mut between: impl FnMut()) -> Result<StableRead, String> {
    #[cfg(test)]
    note_read(path);
    for _ in 0..3 {
        let before = fs::metadata(path).map_err(|e| e.to_string())?;
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        between();
        let after = fs::metadata(path).map_err(|e| e.to_string())?;
        let (before_ns, after_ns) = (mtime_ns(&before)?, mtime_ns(&after)?);
        if before.len() == after.len() && before_ns == after_ns {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return Ok(StableRead {
                bytes,
                text,
                modified_ns: after_ns,
            });
        }
    }
    Err(format!(
        "{} kept changing while it was being read",
        path.display()
    ))
}

pub(super) fn mtime_ns(meta: &fs::Metadata) -> Result<i64, String> {
    let modified = meta.modified().map_err(|e| e.to_string())?;
    let dur = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    Ok(dur.as_nanos() as i64)
}

/// Rayon pool for the batch parses. Its workers carry the analysis stack
/// ([`extract::ANALYSIS_STACK_BYTES`]): a default worker stack overflows on the
/// deep trees [`extract::analyze`] still walks recursively.
pub(crate) fn analysis_pool() -> Result<&'static rayon::ThreadPool, String> {
    static POOL: OnceLock<Result<rayon::ThreadPool, String>> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .thread_name(|i| format!("codekurve-analysis-{i}"))
            .stack_size(extract::ANALYSIS_STACK_BYTES)
            .build()
            .map_err(|e| format!("failed to build the analysis thread pool: {e}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Analyzes `items` on the analysis pool, keeping input order.
pub(super) fn analyze_parallel<T, R>(
    items: &[T],
    f: impl Fn(&T) -> R + Sync + Send,
) -> Result<Vec<R>, String>
where
    T: Sync,
    R: Send,
{
    Ok(analysis_pool()?.install(|| items.par_iter().map(f).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs as std_fs;
    use std::time::SystemTime;

    /// Bytes and mtime must describe the same version of the file. A
    /// write landing between the read and the stat used to store the new
    /// mtime with the old hash, hiding the change from the fast path forever.
    #[test]
    fn read_stable_retries_when_the_file_changes_mid_read() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.ts");
        std_fs::write(&path, "export const a = 1;\n").unwrap();
        let mut writes = 0;

        let read = read_stable_with(&path, || {
            if writes == 0 {
                writes += 1;
                std_fs::write(&path, "export const a = 22;\n").unwrap();
                std_fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(SystemTime::now() + std::time::Duration::from_secs(10))
                    .unwrap();
            }
        })
        .unwrap();

        assert_eq!(read.text, "export const a = 22;\n");
        assert_eq!(
            read.modified_ns,
            mtime_ns(&std_fs::metadata(&path).unwrap()).unwrap()
        );
    }

    #[test]
    fn read_stable_gives_up_on_a_file_that_keeps_changing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.ts");
        std_fs::write(&path, "x").unwrap();
        let mut n = 0u64;

        let result = read_stable_with(&path, || {
            n += 1;
            std_fs::write(&path, "x".repeat(n as usize + 1)).unwrap();
        });

        assert!(result.is_err());
    }
}
