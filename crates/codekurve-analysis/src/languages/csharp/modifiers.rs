//! Access modifiers, `partial`, and the fingerprint of a declaration's signature.

use codekurve_core::Visibility;
use tree_sitter::Node;

use crate::extract::find_child;

/// Scans a declaration's `modifier` children (each one word — `protected
/// internal`/`private protected` are two separate `modifier` nodes, not one
/// compound token) and maps to `Visibility`. Compound levels are checked
/// before their single components, or `protected internal` would collapse
/// to `Protected`. No modifier written → `Default`,
/// never a guessed language-implicit default.
pub(super) fn visibility_of(node: Node, source: &[u8]) -> Visibility {
    let modifiers = modifier_texts(node, source);
    let has = |m: &str| modifiers.iter().any(|x| x == m);
    if has("protected") && has("internal") {
        Visibility::ProtectedInternal
    } else if has("private") && has("protected") {
        Visibility::PrivateProtected
    } else if has("public") {
        Visibility::Public
    } else if has("protected") {
        Visibility::Protected
    } else if has("internal") {
        Visibility::Internal
    } else if has("private") {
        Visibility::Private
    } else {
        Visibility::Default
    }
}

pub(super) fn has_modifier(node: Node, source: &[u8], modifier: &str) -> bool {
    modifier_texts(node, source).iter().any(|m| m == modifier)
}

pub(super) fn modifier_texts(node: Node, source: &[u8]) -> Vec<String> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|c| c.kind() == "modifier")
        .filter_map(|c| c.utf8_text(source).ok())
        .map(str::to_string)
        .collect()
}

/// `record struct` has no dedicated node kind in the pinned grammar — it's a
/// `record_declaration` with an unnamed `struct` token among its (all, not
/// just named) children, so this walks the full child list rather than
/// `find_child` (which only sees named nodes).
pub(super) fn has_child_kind(node: Node, kind: &str) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|c| c.kind() == kind);
    found
}

/// Generic type parameters and `where` constraints, structural only: no edge
/// of any kind is created from them. The
/// grammar exposes `type_parameters` as a named field only on
/// `interface_declaration`/`method_declaration`; `class`/`struct`/`record`
/// declarations carry the same `type_parameter_list` node as an unnamed
/// (positional) child instead, so it's read structurally rather than via
/// `fingerprint_fields`' field-name lookup. Likewise a method's return type
/// field is named `returns`, not `type`.
pub(super) fn cs_fingerprint(node: Node, source: &[u8]) -> String {
    let mut parts = Vec::new();
    if let Some(type_params) = node
        .child_by_field_name("type_parameters")
        .or_else(|| find_child(node, "type_parameter_list"))
    {
        parts.push(normalize_text(type_params, source));
    }
    if let Some(params) = node
        .child_by_field_name("parameters")
        .or_else(|| find_child(node, "parameter_list"))
    {
        parts.push(normalize_text(params, source));
    }
    if let Some(ty) = node
        .child_by_field_name("type")
        .or_else(|| node.child_by_field_name("returns"))
    {
        parts.push(normalize_text(ty, source));
    }
    let mut fingerprint = parts.join("\u{1f}");

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "type_parameter_constraints_clause" {
            if !fingerprint.is_empty() {
                fingerprint.push('\u{1f}');
            }
            fingerprint.push_str(&normalize_text(child, source));
        }
    }
    fingerprint
}

pub(super) fn normalize_text(node: Node, source: &[u8]) -> String {
    node.utf8_text(source)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
