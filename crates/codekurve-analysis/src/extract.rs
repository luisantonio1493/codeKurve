//! Dispatcher over the per-language analyzers, plus the helpers that do not
//! depend on any one grammar. Node-kind strings live in `languages/`.

use codekurve_core::error::Result;
use codekurve_core::{LanguageId, SourceSpan};
use tree_sitter::Node;

use crate::ir::FileAnalysis;
use crate::languages::{
    analyzer_for, parse_tree, syntax_depth_exceeds, too_deep, MAX_SYNTAX_DEPTH,
};

/// Parses `source` for `language` and extracts its symbols and intra-file
/// relationships into a per-file [`FileAnalysis`].
///
/// Framework recognition runs here, right after the per-language analyzer
/// returns. This is the one entry point every caller goes through, and the
/// only place that holds both the source text and the finished symbol list.
///
/// The file is parsed exactly once. The same tree feeds the language analyzer
/// and then the framework pass, so no later stage re-parses it.
///
/// A file deeper than [`MAX_SYNTAX_DEPTH`] comes back empty with a diagnostic
/// ([`FileAnalysis::skipped_too_deep`]) and skips framework recognition.
/// Below that limit extraction still recurses once per tree level, so run it
/// on [`on_analysis_stack`].
pub fn analyze(source: &str, language: LanguageId, relative_path: &str) -> Result<FileAnalysis> {
    let tree = parse_tree(language, relative_path, source)?;
    if syntax_depth_exceeds(&tree, MAX_SYNTAX_DEPTH) {
        return Ok(too_deep(language, relative_path));
    }
    let mut analysis = analyzer_for(language).analyze(source, &tree, relative_path)?;
    crate::frameworks::recognize(source, &tree, language, &mut analysis);
    disambiguate_duplicate_keys(&mut analysis);
    Ok(analysis)
}

/// Reason text for a deferred target with zero same-file candidates. Shared
/// with `resolve` so cross-file resolution can tell a same-file-miss `Exports`
/// edge apart from a module-specifier re-export.
pub(crate) const NO_SAME_FILE_MATCH_REASON: &str = "no matching same-file symbol";

/// First ordinal handed to a duplicate by [`disambiguate_duplicate_keys`].
/// Far above any C# `partial` fragment ordinal, so the two never meet.
const DUPLICATE_ORDINAL_BASE: u32 = 1 << 20;

/// Makes every symbol's storage key unique within its file. The key hashes
/// (kind, qualified name, signature, `partial_ordinal`), and ordinary code
/// produces exact duplicates of that tuple: TypeScript interfaces of one name
/// in different namespaces or merged declarations, same-named classes in two
/// test callbacks, C# explicit interface implementations (`Descriptor` and
/// `IMessage.Descriptor` in generated gRPC code), and a generic and a
/// non-generic interface of one name. A single duplicate would violate the
/// `UNIQUE(project_id, symbol_key)` constraint and fail the whole index.
///
/// The first occurrence keeps its key, so existing indexes keep their ids.
/// Each later one gets the next free ordinal from [`DUPLICATE_ORDINAL_BASE`],
/// in source order. This only keeps the index writable: the qualified names
/// stay ambiguous until the analyzers qualify them.
fn disambiguate_duplicate_keys(analysis: &mut FileAnalysis) {
    let mut seen = std::collections::HashSet::new();
    let mut next = DUPLICATE_ORDINAL_BASE;
    for symbol in &mut analysis.symbols {
        let key = |ordinal: Option<u32>| {
            (
                symbol.kind,
                symbol.qualified_name.clone(),
                symbol.signature_fingerprint.clone(),
                ordinal,
            )
        };
        if seen.insert(key(symbol.partial_ordinal)) {
            continue;
        }
        loop {
            let candidate = Some(next);
            next += 1;
            if seen.insert(key(candidate)) {
                symbol.partial_ordinal = candidate;
                break;
            }
        }
    }
}

/// Stack reserved for [`on_analysis_stack`]. A reservation, not an
/// allocation: pages are only committed as recursion actually touches them.
/// Sized so a tree right at [`MAX_SYNTAX_DEPTH`] fits with margin even in a
/// debug build (about 4 KiB per level measured for TypeScript).
pub const ANALYSIS_STACK_BYTES: usize = 256 << 20;

/// Runs `work` (a batch of [`analyze`] calls and whatever follows them) on a
/// dedicated thread with an [`ANALYSIS_STACK_BYTES`] stack, and returns its
/// result. Callers' own stacks vary: 8 MiB on the main thread, and 2 MiB on
/// tokio's blocking pool, where a few hundred nested levels already overflow.
/// One thread per batch, not per file. A panic in `work` is re-raised on the
/// caller's thread. Fails only when the OS cannot create the thread.
pub fn on_analysis_stack<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("codekurve-analysis".to_string())
            .stack_size(ANALYSIS_STACK_BYTES)
            .spawn_scoped(scope, work)?;
        Ok(worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// The first named child of `node` with the given kind.
pub(crate) fn find_child<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    let found = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == kind);
    found
}

/// The source span of `node`, with 1-based lines and 0-based columns.
pub(crate) fn span_of(node: Node) -> SourceSpan {
    let start = node.start_position();
    let end = node.end_position();
    SourceSpan {
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        start_line: start.row + 1,
        start_column: start.column,
        end_line: end.row + 1,
        end_column: end.column,
    }
}

/// Whitespace-normalized declaration text of the given `fields`, joined with
/// `\x1f`. Empty for declarations without any of those fields (for example a
/// class or an interface). The field names differ per language, so each
/// language passes its own list.
pub(crate) fn fingerprint_fields(node: Node, source: &[u8], fields: &[&str]) -> String {
    fields
        .iter()
        .filter_map(|f| node.child_by_field_name(f)?.utf8_text(source).ok())
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\u{1f}")
}
