//! Angular recognition for TypeScript and JavaScript files. The pass walks the
//! tree that `frameworks::recognize` is handed and never re-parses. It
//! role-tags decorated classes, infers `Injects` from DI-host constructors and
//! `inject()` calls, and reads the `providers`, `imports`, and routes array
//! literals.
//!
//! Every edge emitted here carries `Provenance::Heuristic` and a non-`Exact`
//! confidence. `resolve` never upgrades a single-candidate match past that
//! ceiling.

mod classes;
mod di;
mod helpers;
mod metadata;
mod routes;

#[cfg(test)]
mod tests;

use tree_sitter::{Node, Tree};

use crate::ir::FileAnalysis;

use super::AttrPattern;
use classes::process_class;
use routes::process_routes_declaration;

/// Angular's decorator list, matched by literal name.
pub(super) const COMPONENT: AttrPattern = AttrPattern { name: "Component" };
pub(super) const DIRECTIVE: AttrPattern = AttrPattern { name: "Directive" };
pub(super) const PIPE: AttrPattern = AttrPattern { name: "Pipe" };
pub(super) const INJECTABLE: AttrPattern = AttrPattern { name: "Injectable" };
pub(super) const NG_MODULE: AttrPattern = AttrPattern { name: "NgModule" };
pub(super) const INJECT: AttrPattern = AttrPattern { name: "Inject" };

/// Entry point consumed by `frameworks::recognize`. Walks the already-parsed
/// `tree` and records the Angular roles, DI edges, and metadata it finds.
pub(crate) fn recognize(
    tree: &Tree,
    source: &str,
    relative_path: &str,
    analysis: &mut FileAnalysis,
) {
    let bytes = source.as_bytes();
    walk(tree.root_node(), relative_path, bytes, analysis);
}

fn walk(node: Node, relative_path: &str, source: &[u8], analysis: &mut FileAnalysis) {
    match node.kind() {
        "class_declaration" | "abstract_class_declaration" => {
            process_class(node, relative_path, source, analysis);
        }
        "lexical_declaration" | "variable_declaration" => {
            process_routes_declaration(node, relative_path, source, analysis);
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk(child, relative_path, source, analysis);
    }
}
