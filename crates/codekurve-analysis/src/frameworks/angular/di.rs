use codekurve_core::{Confidence, RelationshipKind};
use tree_sitter::Node;

use crate::extract::span_of;
use crate::ir::FileAnalysis;

use super::helpers::*;
use super::INJECT;

/// the DI ladder for a class already proven to be a DI host.
pub(super) fn process_di(
    class_node: Node,
    class_key: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    let Some(body) = class_node.child_by_field_name("body") else {
        return;
    };

    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        if member.kind() == "method_definition" && is_constructor(member, source) {
            process_constructor_params(member, class_key, source, analysis);
        }
    }

    // `inject(X)` bare-identifier calls anywhere in the class body (field
    // initializer or constructor body, ) — a manual recursion
    // confined to this class body, not the shared `walk` above.
    let mut icursor = body.walk();
    for child in body.named_children(&mut icursor) {
        collect_inject_calls(child, class_key, source, analysis);
    }
}

pub(super) fn is_constructor(node: Node, source: &[u8]) -> bool {
    node.child_by_field_name("name")
        .and_then(|n| n.utf8_text(source).ok())
        == Some("constructor")
}

pub(super) fn process_constructor_params(
    ctor: Node,
    class_key: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    let Some(params) = ctor.child_by_field_name("parameters") else {
        return;
    };
    let mut cursor = params.walk();
    for (index, param) in params.named_children(&mut cursor).enumerate() {
        if !matches!(param.kind(), "required_parameter" | "optional_parameter") {
            continue;
        }

        // `@Inject(TOKEN)` overrides the declared type.
        let mut dcursor = param.walk();
        let inject_decorator = param
            .children_by_field_name("decorator", &mut dcursor)
            .find(|d| decorator_name(*d, source).is_some_and(|n| INJECT.matches(&n)));
        if let Some(decorator) = inject_decorator {
            match inject_call_token(decorator, source) {
                Some(token) => push_heuristic_edge(
                    analysis,
                    class_key,
                    RelationshipKind::Injects,
                    &token,
                    span_of(decorator),
                    Confidence::Medium,
                    Some(format!("di:token:{index}")),
                ),
                None => push_unresolved(
                    analysis,
                    class_key,
                    RelationshipKind::Injects,
                    "@Inject",
                    &format!("di:token:{index}: token is not a bare identifier"),
                ),
            }
            continue;
        }

        // an explicit, non-builtin, non-generic, non-union
        // declared type; everything else is a documented no-edge case.
        match param_di_type(param, source) {
            Some(type_name) => push_heuristic_edge(
                analysis,
                class_key,
                RelationshipKind::Injects,
                &type_name,
                span_of(param),
                Confidence::High,
                Some(format!("di:ctor-param:{index}")),
            ),
            None => push_unresolved(
                analysis,
                class_key,
                RelationshipKind::Injects,
                param.utf8_text(source).unwrap_or("").trim(),
                &format!("di:ctor-param:{index}: {}", di_reject_reason(param, source)),
            ),
        }
    }
}

/// TS predefined/compound type shapes (`predefined_type`, `union_type`, ...)
/// are already rejected by `param_di_type` returning `None` for anything but
/// a bare `type_identifier`; `Date` is the one built-in that the grammar
/// still parses as a `type_identifier`,
/// so it needs its own name check.
pub(super) const BUILTIN_TYPE_NAMES: &[&str] = &["Date"];

pub(super) fn param_di_type(param: Node, source: &[u8]) -> Option<String> {
    let type_ann = param.child_by_field_name("type")?;
    let ty = type_ann.named_child(0)?;
    if ty.kind() != "type_identifier" {
        return None;
    }
    let name = ty.utf8_text(source).ok()?.to_string();
    if BUILTIN_TYPE_NAMES.contains(&name.as_str()) {
        return None;
    }
    Some(name)
}

pub(super) fn di_reject_reason(param: Node, source: &[u8]) -> &'static str {
    match param
        .child_by_field_name("type")
        .and_then(|t| t.named_child(0))
    {
        None => "no type annotation",
        Some(ty) => match ty.kind() {
            "predefined_type" => "primitive/builtin type",
            "union_type" | "intersection_type" => "union/intersection type",
            "literal_type" => "literal type",
            "object_type" => "anonymous type",
            "generic_type" => "generic instantiation",
            "type_identifier" if ty.utf8_text(source).ok() == Some("Date") => "builtin type name",
            _ => "unsupported type shape",
        },
    }
}

/// `@Inject(TOKEN)`'s argument, when it is a bare identifier.
pub(super) fn inject_call_token(decorator: Node, source: &[u8]) -> Option<String> {
    let inner = decorator.named_child(0)?;
    if inner.kind() != "call_expression" {
        return None;
    }
    let args = inner.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let first = args.named_children(&mut cursor).next()?;
    if first.kind() == "identifier" {
        first.utf8_text(source).ok().map(str::to_string)
    } else {
        None
    }
}

pub(super) fn collect_inject_calls(
    node: Node,
    class_key: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    if node.kind() == "call_expression" {
        if let Some(func) = node.child_by_field_name("function") {
            if func.kind() == "identifier" && func.utf8_text(source) == Ok("inject") {
                if let Some(args) = node.child_by_field_name("arguments") {
                    let mut acursor = args.walk();
                    let first_arg = args.named_children(&mut acursor).next();
                    match first_arg {
                        Some(first) if first.kind() == "identifier" => {
                            if let Ok(name) = first.utf8_text(source) {
                                push_heuristic_edge(
                                    analysis,
                                    class_key,
                                    RelationshipKind::Injects,
                                    name,
                                    span_of(node),
                                    Confidence::High,
                                    Some("di:inject-fn".to_string()),
                                );
                            }
                        }
                        Some(_) => push_unresolved(
                            analysis,
                            class_key,
                            RelationshipKind::Injects,
                            "inject()",
                            "di:inject-fn: argument is not a bare identifier",
                        ),
                        None => {}
                    }
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_inject_calls(child, class_key, source, analysis);
    }
}
