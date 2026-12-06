//! The walk state and the symbol-building helpers that write to it.

use codekurve_core::{LanguageId, SymbolKind};
use tree_sitter::Node;

use crate::extract::span_of;
use crate::ir::{ExtractedRelationship, ExtractedSymbol};
use crate::languages::PendingRel;

/// Everything the recursive walk needs that doesn't change with tree depth —
/// bundled so `collect` stays under clippy's argument-count limit; `node`,
/// `parent` (enclosing class name, for qualified names), and `scope`
/// (enclosing function/method local key, for call/construct attribution)
/// are the only things that vary per call and stay as explicit arguments.
pub(super) struct CollectCtx<'a> {
    pub(super) source: &'a [u8],
    pub(super) language: LanguageId,
    pub(super) relative_path: &'a str,
    pub(super) out: Vec<ExtractedSymbol>,
    pub(super) out_rels: Vec<ExtractedRelationship>,
    pub(super) pending: Vec<PendingRel>,
}

pub(super) fn qualified_name(relative_path: &str, parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(p) => format!("{relative_path}::{p}.{name}"),
        None => format!("{relative_path}::{name}"),
    }
}

/// Extracts `node`'s name and pushes an `ExtractedSymbol`, returning the name
/// so callers can use it as the `parent` for a nested scope (e.g. a class
/// body). Returns `None` (and pushes nothing) when the node has no name
/// field.
pub(super) fn push_named(
    node: Node,
    source: &[u8],
    language: LanguageId,
    relative_path: &str,
    kind: SymbolKind,
    parent: Option<&str>,
    out: &mut Vec<ExtractedSymbol>,
) -> Option<String> {
    let name_node = node.child_by_field_name("name")?;
    let name = name_node.utf8_text(source).ok()?.to_string();
    let qualified = qualified_name(relative_path, parent, &name);
    out.push(ExtractedSymbol {
        // local_key = qualified_name for (single-file scope,
        // no cross-file collisions yet); revisit if pass 2 needs a distinct
        // pre-resolution key.
        local_key: qualified.clone(),
        name: name.clone(),
        qualified_name: qualified,
        kind,
        language,
        span: span_of(node),
        parent: parent.map(str::to_string),
        // export detection deferred to import/export edge
        // extraction.
        is_exported: false,
        signature_fingerprint: crate::extract::fingerprint_fields(
            node,
            source,
            &["type_parameters", "parameters", "return_type"],
        ),
        // TypeScript has none of these concepts; set
        // explicitly (never via `Default::default()`) so the wiring is
        // visible at every construction site.
        visibility: codekurve_core::Visibility::Default,
        is_partial: false,
        is_record: false,
        partial_ordinal: None,
        // Recognition (frameworks::recognize) sets roles after
        // analyze() returns; every analyzer construction site starts empty.
        roles: Vec::new(),
    });
    Some(name)
}

/// The best-effort enclosing symbol for a `References` edge: the innermost
/// function/method scope (parameter/return type), else the enclosing class
/// (a field's type annotation), else the file itself (a top-level
/// variable's type annotation).
pub(super) fn reference_scope(
    parent: Option<&str>,
    scope: Option<&str>,
    relative_path: &str,
) -> String {
    scope
        .map(str::to_string)
        .or_else(|| parent.map(|p| qualified_name(relative_path, None, p)))
        .unwrap_or_else(|| relative_path.to_string())
}

/// A function is top-level when it sits directly under the module, optionally
/// wrapped in an `export` statement.
pub(super) fn is_top_level(node: Node) -> bool {
    match node.parent() {
        None => false,
        Some(parent) if parent.kind() == "program" => true,
        Some(parent) if parent.kind() == "export_statement" => {
            parent.parent().is_some_and(|g| g.kind() == "program")
        }
        Some(_) => false,
    }
}

pub(super) fn method_kind(node: Node, source: &[u8]) -> SymbolKind {
    let is_constructor = node
        .child_by_field_name("name")
        .and_then(|n| n.utf8_text(source).ok())
        .is_some_and(|name| name == "constructor");
    if is_constructor {
        SymbolKind::Constructor
    } else {
        SymbolKind::Method
    }
}
