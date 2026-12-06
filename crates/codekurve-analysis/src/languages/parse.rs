//! Parsing: the syntax-depth guard, the time budget, and the per-thread
//! tree-sitter parsers that every file goes through.

use std::cell::RefCell;
use std::ops::ControlFlow;
use std::thread::LocalKey;
use std::time::{Duration, Instant};

use tree_sitter::{ParseOptions, ParseState, Parser, Tree};

use codekurve_core::error::{Error, Result};
use codekurve_core::LanguageId;

use crate::ir::{FileAnalysis, TOO_DEEP_DIAGNOSTIC};

/// Deepest syntax tree the extractors will walk. They recurse once per tree
/// level, and a stack overflow aborts the process (it cannot be caught), so
/// a crafted file (10k nested `[` is ~20 KB) could kill `index`, `watch` or
/// the MCP server. Deeper files are skipped with a diagnostic instead.
///
/// Real code rarely passes a few hundred levels, but long operator chains
/// (`a + b + c + ...`, one level per term) in generated code can, so the
/// limit is generous and extraction runs on [`crate::extract::on_analysis_stack`],
/// which is sized for it. Measured on a 2 MiB stack: TypeScript overflowed
/// at ~500 levels in debug and ~2,000 in release (C#: ~1,500 / ~6,000).
pub const MAX_SYNTAX_DEPTH: usize = 10_000;

/// Whether `tree` is more than `limit` levels deep. Iterative (a cursor, no
/// recursion), so it is safe on any stack however deep the tree is.
pub(crate) fn syntax_depth_exceeds(tree: &Tree, limit: usize) -> bool {
    let mut cursor = tree.walk();
    let mut depth = 0usize;
    loop {
        if depth > limit {
            return true;
        }
        if cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return false;
            }
            depth -= 1;
        }
    }
}

/// The empty analysis an analyzer returns for a file past
/// [`MAX_SYNTAX_DEPTH`]. It is `Ok`, not `Err`, because an `Err` would fail
/// the whole incremental batch, and fail it again on every later batch.
pub(crate) fn too_deep(language: LanguageId, relative_path: &str) -> FileAnalysis {
    FileAnalysis {
        file: relative_path.to_string(),
        language,
        symbols: Vec::new(),
        relationships: Vec::new(),
        unresolved: Vec::new(),
        diagnostics: vec![format!("{TOO_DEEP_DIAGNOSTIC} {MAX_SYNTAX_DEPTH} levels")],
    }
}

/// Parse budget for one file. A parse that exceeds it yields no tree, which
/// callers treat as a failed parse.
const PARSE_BUDGET: Duration = Duration::from_secs(5);

/// Parses `source` with `parser`, giving up once [`PARSE_BUDGET`] elapses so
/// no pathological input can stall the pipeline.
pub(crate) fn parse_bounded(parser: &mut Parser, source: &str) -> Option<Tree> {
    let deadline = Instant::now() + PARSE_BUDGET;
    let mut over_budget = |_: &ParseState| {
        if Instant::now() >= deadline {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let bytes = source.as_bytes();
    parser.parse_with_options(
        &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
        None,
        Some(ParseOptions::new().progress_callback(&mut over_budget)),
    )
}

// Test-only count of every tree-sitter parse the pipeline runs. Thread-local,
// so parallel test threads never see each other's parses.
#[cfg(test)]
thread_local! {
    pub(crate) static PARSE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

thread_local! {
    // One parser per grammar and thread, reused across files. A rayon worker
    // keeps its own three parsers for its lifetime.
    static TS_PARSER: RefCell<Option<Parser>> = const { RefCell::new(None) };
    static TSX_PARSER: RefCell<Option<Parser>> = const { RefCell::new(None) };
    static CS_PARSER: RefCell<Option<Parser>> = const { RefCell::new(None) };
}

/// Parses `source` once for the whole analysis pipeline. The tree is handed to
/// the language analyzer and then to the framework pass, so no later stage
/// re-parses the file.
///
/// The TypeScript-family grammar is picked per file. `.tsx` needs the TSX
/// grammar, since the plain grammar turns JSX into ERROR nodes. `.ts` keeps
/// the plain grammar, since TSX reads `<T,>(x: T)` as a JSX tag. JavaScript
/// always uses TSX, which covers JSX.
pub(crate) fn parse_tree(language: LanguageId, relative_path: &str, source: &str) -> Result<Tree> {
    #[cfg(test)]
    PARSE_CALLS.with(|c| c.set(c.get() + 1));

    let (slot, grammar): (
        &'static LocalKey<RefCell<Option<Parser>>>,
        tree_sitter::Language,
    ) = match language {
        LanguageId::CSharp => (&CS_PARSER, tree_sitter_c_sharp::LANGUAGE.into()),
        LanguageId::TypeScript if relative_path.ends_with(".tsx") => {
            (&TSX_PARSER, tree_sitter_typescript::LANGUAGE_TSX.into())
        }
        LanguageId::TypeScript => (
            &TS_PARSER,
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        ),
        LanguageId::JavaScript => (&TSX_PARSER, tree_sitter_typescript::LANGUAGE_TSX.into()),
    };

    slot.with(|cell: &RefCell<Option<Parser>>| -> Result<Tree> {
        let mut parser = cell.borrow_mut();
        if parser.is_none() {
            let mut fresh = Parser::new();
            fresh
                .set_language(&grammar)
                .map_err(|e| Error::Parse(e.to_string()))?;
            *parser = Some(fresh);
        }
        let active = parser
            .as_mut()
            .ok_or_else(|| Error::Parse("parser unavailable".to_string()))?;
        parse_bounded(active, source)
            .ok_or_else(|| Error::Parse("parser returned no tree".to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_depth(node: tree_sitter::Node) -> usize {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .map(|child| 1 + reference_depth(child))
            .max()
            .unwrap_or(0)
    }

    /// `syntax_depth_exceeds(tree, limit)` is true exactly when the tree is
    /// deeper than `limit`, matching a straightforward recursive depth on
    /// trees small enough for recursion to be safe.
    #[test]
    fn syntax_depth_exceeds_matches_recursive_depth_at_the_boundary() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
            .unwrap();
        for source in [
            "",
            "let a = 1;",
            "function f() { if (a) { return [[1, [2]], g(h(3))]; } }",
            &format!("const x = {}{};", "[".repeat(60), "]".repeat(60)),
        ] {
            let tree = parser.parse(source, None).unwrap();
            let depth = reference_depth(tree.root_node());
            assert!(!syntax_depth_exceeds(&tree, depth), "{source:?} at {depth}");
            if depth > 0 {
                assert!(
                    syntax_depth_exceeds(&tree, depth - 1),
                    "{source:?} at {depth}"
                );
            }
        }
    }
}
