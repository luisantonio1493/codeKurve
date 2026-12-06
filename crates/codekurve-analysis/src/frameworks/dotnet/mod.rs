mod attributes;
mod call_parse;
mod calls;
mod ef;
mod tables;

#[cfg(test)]
mod tests;

use attributes::*;
use call_parse::*;
use calls::*;
use ef::*;
use tables::*;

use codekurve_core::{LanguageId, SourceSpan, SymbolKind, Visibility};
use tree_sitter::Node;

use crate::extract::span_of;
use crate::ir::{ExtractedSymbol, FileAnalysis};

/// Entry point, called from `frameworks::recognize` once the marker
/// prefilter and this file's own parse have already run.
pub(crate) fn recognize(root: Node, source: &[u8], analysis: &mut FileAnalysis) {
    let mut top_level_key: Option<String> = None;
    walk(root, source, analysis, None, &mut top_level_key);
}

/// `current_method` is the local key of the nearest enclosing
/// `method_declaration`/`constructor_declaration` symbol, threaded down
/// through recursion; `None` means the call site is a top-level statement
/// (`global_statement` — modern `Program.cs`'s implicit entry point, which
/// `languages/csharp.rs` extracts no symbol for at all), in which case
/// `top_level_key` lazily synthesizes one shared `Program.Main` `Method`
/// symbol per file.
pub(super) fn walk(
    node: Node,
    source: &[u8],
    analysis: &mut FileAnalysis,
    current_method: Option<&str>,
    top_level_key: &mut Option<String>,
) {
    let mut next_method: Option<String> = None;

    match node.kind() {
        "class_declaration" => {
            recognize_class(node, source, analysis);
            recognize_dbcontext(node, source, analysis);
        }
        "method_declaration" | "constructor_declaration" => {
            let kind = if node.kind() == "constructor_declaration" {
                SymbolKind::Constructor
            } else {
                SymbolKind::Method
            };
            next_method = find_local_key(analysis, span_of(node), kind);
        }
        "invocation_expression" => {
            let source_key = match current_method {
                Some(key) => key.to_string(),
                None => ensure_program_main_symbol(analysis, top_level_key, span_of(node)),
            };
            recognize_call(node, source, analysis, &source_key);
        }
        _ => {}
    }

    let next_method = next_method.as_deref().or(current_method);
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk(child, source, analysis, next_method, top_level_key);
    }
}

/// 's synthetic source symbol for top-level `Program.cs` statements
/// — created once per file, on first use, and reused for every subsequent
/// top-level call-driven edge. Not something `languages/csharp.rs` would
/// ever emit (top-level statements have no enclosing declaration at all);
/// this is `frameworks/`'s own bookkeeping, entirely local to this file.
pub(super) fn ensure_program_main_symbol(
    analysis: &mut FileAnalysis,
    top_level_key: &mut Option<String>,
    span: SourceSpan,
) -> String {
    if let Some(key) = top_level_key {
        return key.clone();
    }
    let key = format!("{}::Program.Main", analysis.file);
    analysis.symbols.push(ExtractedSymbol {
        local_key: key.clone(),
        name: "Main".to_string(),
        qualified_name: key.clone(),
        kind: SymbolKind::Method,
        language: LanguageId::CSharp,
        span,
        parent: None,
        is_exported: false,
        signature_fingerprint: String::new(),
        visibility: Visibility::Public,
        is_partial: false,
        is_record: false,
        partial_ordinal: None,
        roles: Vec::new(),
    });
    *top_level_key = Some(key.clone());
    key
}
