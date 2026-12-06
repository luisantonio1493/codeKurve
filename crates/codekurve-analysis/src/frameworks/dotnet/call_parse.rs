//! Shared call and type-syntax helpers for the call-driven and EF recognizers.

use codekurve_core::{Confidence, Provenance, RelationshipKind, SourceSpan};
use tree_sitter::Node;

use crate::ir::{EdgeTarget, ExtractedRelationship, FileAnalysis};

/// One resolved `invocation_expression`'s callee name, its type-argument
/// list (empty when the call isn't generic), and — for a `receiver.Name(...)`
/// call — the receiver expression node itself ('s `MapGroup` chain
/// detection needs it; still never matches a call by the receiver's own
/// name/type).
pub(super) struct CallInfo<'a> {
    pub(super) name: String,
    pub(super) type_args: Vec<String>,
    pub(super) receiver: Option<Node<'a>>,
}

/// An `invocation_expression`'s callee name, type-argument list (if any),
/// and receiver expression (if any) — `Foo()` (bare, no receiver),
/// `Foo<T>()` (bare, generic), `obj.Foo()`/`obj.Foo<T>()` (member access,
/// receiver = `obj`).
pub(super) fn call_info<'a>(invocation: Node<'a>, source: &[u8]) -> Option<CallInfo<'a>> {
    let func = invocation.child_by_field_name("function")?;
    match func.kind() {
        "identifier" => Some(CallInfo {
            name: func.utf8_text(source).ok()?.to_string(),
            type_args: Vec::new(),
            receiver: None,
        }),
        "generic_name" => {
            let (name, type_args) = generic_name_parts(func, source)?;
            Some(CallInfo {
                name,
                type_args,
                receiver: None,
            })
        }
        "member_access_expression" => {
            let name_node = func.child_by_field_name("name")?;
            let receiver = func.child_by_field_name("expression");
            match name_node.kind() {
                "identifier" => Some(CallInfo {
                    name: name_node.utf8_text(source).ok()?.to_string(),
                    type_args: Vec::new(),
                    receiver,
                }),
                "generic_name" => {
                    let (name, type_args) = generic_name_parts(name_node, source)?;
                    Some(CallInfo {
                        name,
                        type_args,
                        receiver,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A `generic_name`'s own identifier and its `type_argument_list`'s entries,
/// each resolved to a simple name by `simple_type_text`. This reads the
/// type arguments from this file's own parse, since `cs_simple_type_name` in
/// `languages/` drops them.
pub(super) fn generic_name_parts(node: Node, source: &[u8]) -> Option<(String, Vec<String>)> {
    let mut cursor = node.walk();
    let ident = node
        .named_children(&mut cursor)
        .find(|c| c.kind() == "identifier")?;
    let name = ident.utf8_text(source).ok()?.to_string();
    let mut lcursor = node.walk();
    let type_args = node
        .named_children(&mut lcursor)
        .find(|c| c.kind() == "type_argument_list")
        .map(|list| {
            let mut acursor = list.walk();
            list.named_children(&mut acursor)
                .filter_map(|t| simple_type_text(t, source))
                .collect()
        })
        .unwrap_or_default();
    Some((name, type_args))
}

/// Same last-segment name resolution as `cs_simple_type_name` in
/// `languages/csharp`, duplicated here because this module never reads
/// `languages/`'s private helpers.
pub(super) fn simple_type_text(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(source).ok().map(str::to_string),
        "qualified_name" => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .map(str::to_string),
        "generic_name" => {
            let mut cursor = node.walk();
            let ident = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "identifier");
            ident
                .and_then(|n| n.utf8_text(source).ok())
                .map(str::to_string)
        }
        _ => node.utf8_text(source).ok().map(str::to_string),
    }
}

/// An `invocation_expression`'s positional argument expressions, in source
/// order — each `argument`'s own expression child, unwrapped exactly like
/// `attribute_string_args` unwraps an `attribute_argument`.
pub(super) fn call_arguments(invocation: Node) -> Vec<Node> {
    let Some(arg_list) = invocation.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut cursor = arg_list.walk();
    arg_list
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "argument")
        .filter_map(|arg| {
            let mut acursor = arg.walk();
            arg.named_children(&mut acursor).last()
        })
        .collect()
}

pub(super) fn plain_string_literal_text(node: Node, source: &[u8]) -> Option<String> {
    if node.kind() != "string_literal" {
        return None;
    }
    let text = node.utf8_text(source).ok()?;
    Some(text.trim_matches('"').to_string())
}

/// a `Map*` handler argument that names a project symbol — a bare
/// identifier (`GetInvoice`) or a method group's last segment
/// (`InvoiceHandlers.GetInvoice`). An inline lambda (`(req) => ...`) names
/// nothing and resolves to `None` here, never a guess.
pub(super) fn identifier_or_method_group_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(source).ok().map(str::to_string),
        "member_access_expression" => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .map(str::to_string),
        _ => None,
    }
}

pub(super) fn typeof_arg_name(node: Node, source: &[u8]) -> Option<String> {
    if node.kind() != "typeof_expression" {
        return None;
    }
    let ty = node.child_by_field_name("type")?;
    simple_type_text(ty, source)
}

pub(super) fn push_heuristic_unresolved(
    analysis: &mut FileAnalysis,
    source_key: &str,
    kind: RelationshipKind,
    target: &str,
    span: SourceSpan,
    confidence: Confidence,
    reason: Option<String>,
) {
    analysis.relationships.push(ExtractedRelationship {
        receiver_type: None,
        source_local_key: source_key.to_string(),
        target: EdgeTarget::Unresolved(target.to_string()),
        kind,
        span,
        provenance: Provenance::Heuristic,
        confidence,
        reason,
    });
}
