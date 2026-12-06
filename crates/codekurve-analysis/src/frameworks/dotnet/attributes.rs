//! Attribute-driven recognition: MVC controllers, routes and Azure Functions triggers.

use codekurve_core::{
    Confidence, FrameworkRole, Provenance, RelationshipKind, SourceSpan, SymbolKind,
};
use tree_sitter::Node;

use super::*;
use crate::extract::span_of;
use crate::frameworks::AttrPattern;
use crate::ir::{EdgeTarget, ExtractedRelationship, FileAnalysis};

/// One `attribute` node's resolved name plus its string-literal arguments
/// (in source order), the only argument shape the route rules need
/// (`[Route("tpl")]`, `[HttpGet("tpl")]`, `[Function("Name")]`, a trigger
/// attribute's first literal argument).
#[derive(Debug, Clone)]
pub(super) struct Attr {
    pub(super) name: String,
    pub(super) args: Vec<String>,
}

/// table rows 1-2: `[ApiController]`/`*Controller`-named role
/// tagging, `[Route("tpl")]` class-level prefix, per-method route walking.
pub(super) fn recognize_class(class: Node, source: &[u8], analysis: &mut FileAnalysis) {
    let Some(name_node) = class.child_by_field_name("name") else {
        return;
    };
    let Ok(name) = name_node.utf8_text(source) else {
        return;
    };
    let Some(class_local_key) = find_local_key(analysis, span_of(class), SymbolKind::Class) else {
        return;
    };

    let class_attrs = attribute_lists_of(class, source);
    let has_api_controller = class_attrs.iter().any(|a| {
        AttrPattern {
            name: "ApiController",
        }
        .matches(&a.name)
    });
    let class_route_prefix = class_attrs
        .iter()
        .find(|a| AttrPattern { name: "Route" }.matches(&a.name))
        .and_then(|a| a.args.first().cloned());
    let name_ends_controller = name.ends_with("Controller");

    let mut has_route_member = false;
    if let Some(body) = class.child_by_field_name("body") {
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            if member.kind() != "method_declaration" {
                continue;
            }
            if recognize_method(member, source, analysis, class_route_prefix.as_deref()) {
                has_route_member = true;
            }
        }
    }

    // `[ApiController]` alone is enough; a `*Controller`-named
    // class needs at least one `[Route]`/`[Http*]` member to earn the role
    // (a `*Controller`-named class with no routing attribute at all is not
    // evidence, just a name).
    if has_api_controller || (name_ends_controller && has_route_member) {
        add_role(analysis, &class_local_key, FrameworkRole::Controller);
    }
}

/// table rows 3-5: HTTP verb attributes -> `HandlesRoute` +
/// `Route` role; `[Function("Name")]` -> `Route` role only; a trigger
/// attribute (on the method or one of its parameters) -> `Triggers`.
/// Returns whether the method carried an `[Http*]`/`[Route]` attribute, so
/// the caller can decide `*Controller`-name role tagging.
pub(super) fn recognize_method(
    method: Node,
    source: &[u8],
    analysis: &mut FileAnalysis,
    class_prefix: Option<&str>,
) -> bool {
    let Some(method_local_key) = find_local_key(analysis, span_of(method), SymbolKind::Method)
    else {
        return false;
    };
    let method_attrs = attribute_lists_of(method, source);
    let mut had_route_attr = false;

    for attr in &method_attrs {
        if let Some((_, verb)) = HTTP_VERB_ATTRS.iter().find(|(n, _)| *n == attr.name) {
            had_route_attr = true;
            add_role(analysis, &method_local_key, FrameworkRole::Route);
            let template = join_template(class_prefix, attr.args.first().map(String::as_str));
            let target_text = format!("{verb} {template}").trim_end().to_string();
            push_handles_route(analysis, &method_local_key, span_of(method), target_text);
        }
        if (AttrPattern { name: "Function" }).matches(&attr.name) {
            had_route_attr = true;
            add_role(analysis, &method_local_key, FrameworkRole::Route);
        }
    }

    for attr in trigger_attrs(method, &method_attrs, source) {
        push_triggers(analysis, &method_local_key, span_of(method), &attr);
    }

    had_route_attr
}

/// table row 6: any attribute name ending in `Trigger`, whether
/// it sits on the method itself or on one of its parameters — the trigger
/// source is always the enclosing method, not the parameter.
pub(super) fn trigger_attrs(method: Node, method_attrs: &[Attr], source: &[u8]) -> Vec<Attr> {
    let mut out: Vec<Attr> = method_attrs
        .iter()
        .filter(|a| a.name.ends_with("Trigger"))
        .cloned()
        .collect();

    if let Some(params) = method.child_by_field_name("parameters") {
        let mut cursor = params.walk();
        for param in params.named_children(&mut cursor) {
            if param.kind() != "parameter" {
                continue;
            }
            out.extend(
                attribute_lists_of(param, source)
                    .into_iter()
                    .filter(|a| a.name.ends_with("Trigger")),
            );
        }
    }
    out
}

/// row 2: class `[Route]` prefix joined with the method's own
/// template — a plain `/`-normalized join, neither half required.
pub(super) fn join_template(prefix: Option<&str>, method_tpl: Option<&str>) -> String {
    match (prefix, method_tpl.filter(|t| !t.is_empty())) {
        (Some(p), Some(m)) => format!("{}/{}", p.trim_end_matches('/'), m.trim_start_matches('/')),
        (Some(p), None) => p.to_string(),
        (None, Some(m)) => m.to_string(),
        (None, None) => String::new(),
    }
}

pub(super) fn push_handles_route(
    analysis: &mut FileAnalysis,
    source_local_key: &str,
    span: SourceSpan,
    target_text: String,
) {
    analysis.relationships.push(ExtractedRelationship {
        receiver_type: None,
        source_local_key: source_local_key.to_string(),
        // a route template is never a project symbol — stored as
        // `target_external` directly, not `Unresolved` (which would send it
        // through `resolve.rs`'s by-name project lookup and fail as
        // `no matching symbol in project`).
        target: EdgeTarget::External(target_text.clone()),
        kind: RelationshipKind::HandlesRoute,
        span,
        provenance: Provenance::Heuristic,
        confidence: Confidence::High,
        reason: Some(format!("route:{target_text}")),
    });
}

pub(super) fn push_triggers(
    analysis: &mut FileAnalysis,
    source_local_key: &str,
    span: SourceSpan,
    attr: &Attr,
) {
    let first_arg = attr.args.first().cloned().unwrap_or_default();
    analysis.relationships.push(ExtractedRelationship {
        receiver_type: None,
        source_local_key: source_local_key.to_string(),
        target: EdgeTarget::External(attr.name.clone()),
        kind: RelationshipKind::Triggers,
        span,
        provenance: Provenance::Heuristic,
        confidence: Confidence::High,
        reason: Some(format!("trigger:{first_arg}")),
    });
}

pub(super) fn find_local_key(
    analysis: &FileAnalysis,
    span: SourceSpan,
    kind: SymbolKind,
) -> Option<String> {
    analysis
        .symbols
        .iter()
        .find(|s| s.kind == kind && s.span == span)
        .map(|s| s.local_key.clone())
}

pub(super) fn add_role(analysis: &mut FileAnalysis, local_key: &str, role: FrameworkRole) {
    if let Some(sym) = analysis
        .symbols
        .iter_mut()
        .find(|s| s.local_key == local_key)
    {
        if !sym.roles.contains(&role) {
            sym.roles.push(role);
        }
    }
}

/// Every `attribute` inside every `attribute_list` child of `node` (the
/// same shape `languages/csharp.rs`'s `collect_attributes` walks for
/// `Decorates`), plus each attribute's string-literal arguments in source
/// order.
pub(super) fn attribute_lists_of(node: Node, source: &[u8]) -> Vec<Attr> {
    let mut cursor = node.walk();
    let mut out = Vec::new();
    for list in node
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "attribute_list")
    {
        let mut inner = list.walk();
        for attribute in list.named_children(&mut inner) {
            if attribute.kind() != "attribute" {
                continue;
            }
            let Some(name_node) = attribute.child_by_field_name("name") else {
                continue;
            };
            let Ok(name) = name_node.utf8_text(source) else {
                continue;
            };
            out.push(Attr {
                name: name.to_string(),
                args: attribute_string_args(attribute, source),
            });
        }
    }
    out
}

/// An `attribute`'s `attribute_argument_list` -> each `attribute_argument`'s
/// string-literal text, quotes stripped. A non-string-literal argument
/// (an enum member, a named argument's identifier value, ...) is skipped,
/// not guessed; the route rules only ever need the literal route
/// template / function name / trigger argument.
pub(super) fn attribute_string_args(attribute: Node, source: &[u8]) -> Vec<String> {
    let mut cursor = attribute.walk();
    let Some(arg_list) = attribute
        .named_children(&mut cursor)
        .find(|c| c.kind() == "attribute_argument_list")
    else {
        return Vec::new();
    };
    let mut acursor = arg_list.walk();
    arg_list
        .named_children(&mut acursor)
        .filter(|c| c.kind() == "attribute_argument")
        .filter_map(|arg| string_literal_text(arg, source))
        .collect()
}

pub(super) fn string_literal_text(attribute_argument: Node, source: &[u8]) -> Option<String> {
    let mut cursor = attribute_argument.walk();
    let expr = attribute_argument.named_children(&mut cursor).last()?;
    if expr.kind() != "string_literal" {
        return None;
    }
    let text = expr.utf8_text(source).ok()?;
    Some(text.trim_matches('"').to_string())
}
