//! Warnings the engine prints. They go to stderr, never stdout: the engine also
//! runs inside the MCP server, whose stdout carries only JSON-RPC.

use codekurve_analysis::ir::FileAnalysis;

use super::BatchOutcome;

/// Warns when a file was skipped because its syntax tree is too deep to analyze.
pub(super) fn warn_if_skipped(analysis: &FileAnalysis) {
    if analysis.skipped_too_deep() {
        eprintln!(
            "warning: {} not indexed: {}",
            analysis.file,
            analysis.diagnostics.join("; ")
        );
    }
}

/// One line per symlink skipped for pointing outside the project root, in the
/// same form as the other discovery skips.
pub fn warn_outside_root(outside_root: &[String]) {
    for path in outside_root {
        eprintln!("warning: skipped symlink {path}: its target lies outside the project root");
    }
}

/// One line when files could not be verified. Shared by `index`, `watch` and
/// MCP reindex.
pub fn warn_unverified(outcome: &BatchOutcome) {
    if outcome.unverified > 0 {
        eprintln!(
            "warning: {} indexed file(s) could not be read; their existing rows were kept and the index is marked stale until they can be verified",
            outcome.unverified
        );
    }
}
