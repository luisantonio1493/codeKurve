//! Simple names read from call, type and constructor syntax.

use tree_sitter::Node;

/// The callee name of a `call_expression`: the bare identifier for
/// `foo()`, or the accessed property for `this.foo()`/`obj.foo()`.
pub(super) fn callee_name(node: Node, source: &[u8]) -> Option<String> {
    let func = node.child_by_field_name("function")?;
    match func.kind() {
        "identifier" => func.utf8_text(source).ok().map(str::to_string),
        "member_expression" => func
            .child_by_field_name("property")
            .and_then(|p| p.utf8_text(source).ok())
            .map(str::to_string),
        _ => None,
    }
}

/// The constructed type name of a `new_expression` (`new Foo()`).
pub(super) fn constructor_name(node: Node, source: &[u8]) -> Option<String> {
    let ctor = node.child_by_field_name("constructor")?;
    match ctor.kind() {
        "identifier" => ctor.utf8_text(source).ok().map(str::to_string),
        _ => None,
    }
}

/// A `type_identifier` or `generic_type` (e.g. `Comparable<T>`) name from an
/// `implements_clause` entry.
pub(super) fn type_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "generic_type" => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .map(str::to_string),
        _ => node.utf8_text(source).ok().map(str::to_string),
    }
}

/// The plain named-type target of a `type_annotation` (`: Foo`), when it's a
/// simple type reference. Deliberately narrow — primitives (`string`,
/// `number`, ...), unions, and generics (`Array<Foo>`) are skipped so
/// `References` edges only ever target a real declared type, not TypeScript
/// built-ins or compound type expressions.
pub(super) fn referenced_type_name(node: Node, source: &[u8]) -> Option<String> {
    let ty = node.named_child(0)?;
    if ty.kind() == "type_identifier" {
        return ty.utf8_text(source).ok().map(str::to_string);
    }
    None
}
