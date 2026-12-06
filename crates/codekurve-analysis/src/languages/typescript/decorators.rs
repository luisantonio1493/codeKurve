//! Decorator names, and the edges a decorator or a constructor parameter decorator produces.

use codekurve_core::RelationshipKind;
use tree_sitter::Node;

use crate::extract::span_of;
use crate::ir::ExtractedRelationship;
use crate::languages::push_unresolved_edge;

/// The literal decorator name text (— no framework name is ever
/// special-cased here, only grammar shapes): `@Foo` → `Foo`; `@Foo(...)` →
/// `Foo`; `@ns.Foo` / `@ns.Foo(...)` → `Foo` (last segment, mirroring
/// `cs_simple_type_name`'s precedent); `@(expr)` unwraps one level of
/// parens. Anything else falls back to its own source text.
pub(super) fn decorator_name(node: Node, source: &[u8]) -> Option<String> {
    let inner = node.named_child(0)?;
    decorator_expr_name(inner, source)
}

pub(super) fn decorator_expr_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(source).ok().map(str::to_string),
        "call_expression" => {
            let func = node.child_by_field_name("function")?;
            decorator_expr_name(func, source)
        }
        "member_expression" => node
            .child_by_field_name("property")
            .and_then(|p| p.utf8_text(source).ok())
            .map(str::to_string),
        "parenthesized_expression" => {
            let inner = node.named_child(0)?;
            decorator_expr_name(inner, source)
        }
        _ => node.utf8_text(source).ok().map(str::to_string),
    }
}

/// Emits one `Decorates` edge for `decorator`, target
/// `Unresolved(<literal name>)`, span = the decorator's own span.
/// Silently skips a decorator whose name text can't be extracted rather than
/// guessing.
pub(super) fn push_decorator_edge(
    out: &mut Vec<ExtractedRelationship>,
    source_key: &str,
    decorator: Node,
    source: &[u8],
    reason: Option<String>,
) {
    let Some(name) = decorator_name(decorator, source) else {
        return;
    };
    push_unresolved_edge(
        out,
        source_key,
        RelationshipKind::Decorates,
        &name,
        span_of(decorator),
        reason,
    );
}

/// The plain `name` field text of a class member node — used ahead of
/// `push_named` (by `class_body`'s decorator-pairing pass) so a member's
/// qualified key can be computed before the member itself is visited.
pub(super) fn member_name_text(node: Node, source: &[u8]) -> Option<String> {
    node.child_by_field_name("name")
        .and_then(|n| n.utf8_text(source).ok())
        .map(str::to_string)
}

/// Walks a constructor's `formal_parameters`, emitting one `Decorates` edge
/// per parameter decorator — `reason = "param:<index>"`, 0-based
/// position in the parameter list, source = the constructor itself (TS
/// synthesizes no parameter symbols).
pub(super) fn collect_constructor_param_decorators(
    node: Node,
    method_key: &str,
    source: &[u8],
    out_rels: &mut Vec<ExtractedRelationship>,
) {
    let Some(params) = node.child_by_field_name("parameters") else {
        return;
    };
    let mut cursor = params.walk();
    for (index, param) in params.named_children(&mut cursor).enumerate() {
        if !matches!(param.kind(), "required_parameter" | "optional_parameter") {
            continue;
        }
        let mut dcursor = param.walk();
        for decorator in param.children_by_field_name("decorator", &mut dcursor) {
            push_decorator_edge(
                out_rels,
                method_key,
                decorator,
                source,
                Some(format!("param:{index}")),
            );
        }
    }
}
