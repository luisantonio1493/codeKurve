//! C# symbol and relationship extraction. The driver walks the syntax tree once,
//! keeping a namespace stack and a type stack in `CsCtx`, and dispatches each
//! declaration to the module that owns its node kind.

mod ctx;
mod expressions;
mod members;
mod modifiers;
mod names;
mod namespaces;
mod receivers;
mod relations;

#[cfg(test)]
mod tests;

use ctx::*;
use expressions::*;
use members::*;
use modifiers::*;
use names::*;
use namespaces::*;
use relations::*;

use std::collections::HashMap;

use codekurve_core::error::Result;
use codekurve_core::{LanguageId, RelationshipKind, SymbolKind};
use tree_sitter::{Node, Tree};

use crate::ir::FileAnalysis;
use crate::languages::{analyzer_for, resolve_pending, LanguageAnalyzer};

///: `implicit_object_creation_expression` (the
/// target-typed `new()` form) has no type name at the call site — emitted as
/// an unresolved `Constructs` edge with this reason rather than dropped or
/// guessed.
pub(super) const TARGET_TYPED_NEW_REASON: &str =
    "target-typed new() has no type name at the call site";

/// The C# language analyzer. Stateless; the shared instance is `CS`.
pub struct CSharpAnalyzer;

pub(crate) const CS: CSharpAnalyzer = CSharpAnalyzer;

impl LanguageAnalyzer for CSharpAnalyzer {
    fn language(&self) -> LanguageId {
        LanguageId::CSharp
    }

    fn analyze(&self, source: &str, tree: &Tree, relative_path: &str) -> Result<FileAnalysis> {
        analyze_tree(source, tree, relative_path)
    }

    fn kind_matches(&self, rel: RelationshipKind, sym: SymbolKind) -> bool {
        match rel {
            RelationshipKind::Constructs => matches!(sym, SymbolKind::Class | SymbolKind::Struct),
            RelationshipKind::Calls => matches!(
                sym,
                SymbolKind::Method | SymbolKind::Constructor | SymbolKind::Function
            ),
            RelationshipKind::Inherits => matches!(sym, SymbolKind::Class | SymbolKind::Struct),
            RelationshipKind::Implements => sym == SymbolKind::Interface,
            RelationshipKind::UsesType | RelationshipKind::References => matches!(
                sym,
                SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface | SymbolKind::Enum
            ),
            RelationshipKind::Imports => sym == SymbolKind::Namespace,
            RelationshipKind::Exports => false,
            _ => true,
        }
    }
}

/// Extracts symbols and edges from an already-parsed `tree`.
pub(super) fn analyze_tree(source: &str, tree: &Tree, relative_path: &str) -> Result<FileAnalysis> {
    let mut ctx = CsCtx {
        source: source.as_bytes(),
        relative_path,
        namespace_stack: Vec::new(),
        type_stack: Vec::new(),
        partial_ordinals: HashMap::new(),
        out: Vec::new(),
        out_rels: Vec::new(),
        pending: Vec::new(),
        receiver_types: receivers::TypeEnv::new(),
    };

    // A `file_scoped_namespace_declaration` has no body — it applies to every
    // following top-level declaration in the file, so the top-level walk is a manual loop that threads a
    // mutable "current container" across siblings, rather than the fixed
    // per-call `container_key` the rest of `collect` uses.
    let root = tree.root_node();
    let mut container: Option<String> = None;
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if child.kind() == "file_scoped_namespace_declaration" {
            if let Some(key) = handle_file_scoped_namespace(child, container.as_deref(), &mut ctx) {
                container = Some(key);
            }
            continue;
        }
        collect(child, container.as_deref(), &mut ctx);
    }

    let mut relationships = ctx.out_rels;
    resolve_pending(
        &ctx.out,
        ctx.pending,
        &mut relationships,
        analyzer_for(LanguageId::CSharp),
    );

    Ok(FileAnalysis {
        file: relative_path.to_string(),
        language: LanguageId::CSharp,
        symbols: ctx.out,
        relationships,
        unresolved: Vec::new(),
        diagnostics: Vec::new(),
    })
}

/// Recurses over one node, dispatching to a per-declaration handler and
/// falling through to plain recursion for everything else (statements,
/// expressions — nothing there is a symbol). `container_key` is the
/// local key of the nearest enclosing namespace/type/enum, used as the
/// `Contains` source when this node turns out to be a declaration.
fn collect(node: Node, container_key: Option<&str>, ctx: &mut CsCtx) {
    match node.kind() {
        "namespace_declaration" => {
            handle_block_namespace(node, container_key, ctx);
        }
        "class_declaration"
        | "interface_declaration"
        | "struct_declaration"
        | "record_declaration" => {
            handle_type_decl(node, container_key, ctx);
        }
        "enum_declaration" => {
            handle_enum_decl(node, container_key, ctx);
        }
        "constructor_declaration" | "method_declaration" | "property_declaration" => {
            handle_member(node, container_key, ctx);
        }
        "field_declaration" => {
            handle_field_decl(node, container_key, ctx);
        }
        "using_directive" => {
            collect_using(node, ctx);
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect(child, container_key, ctx);
            }
        }
    }
}
