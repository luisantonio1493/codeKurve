//! Call-driven recognition: minimal API endpoints, DI registrations and middleware.

use codekurve_core::{Confidence, RelationshipKind, SourceSpan};
use tree_sitter::Node;

use super::*;
use crate::extract::span_of;
use crate::ir::FileAnalysis;

/// Dispatches one `invocation_expression` to whichever call-driven pattern
/// (if any) it matches. `source_key` is already resolved to the enclosing
/// method (or the synthetic top-level one) by `walk`.
pub(super) fn recognize_call(
    node: Node,
    source: &[u8],
    analysis: &mut FileAnalysis,
    source_key: &str,
) {
    let Some(info) = call_info(node, source) else {
        return;
    };

    if let Some((_, verb)) = MAP_VERBS.iter().find(|(n, _)| *n == info.name) {
        recognize_map_call(node, source, analysis, source_key, verb, &info);
        return;
    }
    if let Some((_, lifetime)) = ADD_LIFETIMES.iter().find(|(n, _)| *n == info.name) {
        recognize_add_call(node, source, analysis, source_key, lifetime, &info);
        return;
    }
    if TYPED_FEATURE_NAMES.contains(&info.name.as_str()) {
        // Same shape as the `UseMiddleware<T>` branch below: the type
        // argument *is* the registered type. No type argument = a bare
        // framework-service overload, which names no project type — emit
        // nothing rather than guess one.
        if let Some(target) = info.type_args.first() {
            push_heuristic_unresolved(
                analysis,
                source_key,
                RelationshipKind::RegisteredAs,
                target,
                span_of(node),
                Confidence::High,
                Some(format!("key:feature:{}", info.name)),
            );
        }
        return;
    }
    if BARE_FEATURE_ADD_NAMES.contains(&info.name.as_str()) {
        let target = info.name.strip_prefix("Add").unwrap_or(&info.name);
        push_heuristic_unresolved(
            analysis,
            source_key,
            RelationshipKind::RegisteredAs,
            target,
            span_of(node),
            Confidence::High,
            Some(format!("key:feature:{}", info.name)),
        );
        return;
    }
    if info.name == "UseMiddleware" {
        if let Some(target) = info.type_args.first() {
            push_heuristic_unresolved(
                analysis,
                source_key,
                RelationshipKind::RegisteredAs,
                target,
                span_of(node),
                Confidence::High,
                Some("key:middleware".to_string()),
            );
        }
        return;
    }
    if MIDDLEWARE_USE_NAMES.contains(&info.name.as_str()) {
        let target = info.name.strip_prefix("Use").unwrap_or(&info.name);
        push_heuristic_unresolved(
            analysis,
            source_key,
            RelationshipKind::RegisteredAs,
            target,
            span_of(node),
            Confidence::High,
            Some("key:middleware".to_string()),
        );
    }
}

/// `Map{Get,Post,Put,Delete,Patch}(<string literal>, <handler>)`
/// — a first argument that isn't a string literal is a partial shape and
/// emits no edge, never a guessed template. `MapGroup("prefix")`
/// chained directly onto the same call (`app.MapGroup("api").MapGet(...)`,
/// i.e. the receiver *is* the `MapGroup` invocation, not a variable holding
/// its result) prefixes the joined path; a prefix held in a variable is the
/// published limitation names, and needs no special-casing here —
/// the receiver there is a plain `identifier`, which `map_group_prefix`
/// simply doesn't match.
pub(super) fn recognize_map_call(
    node: Node,
    source: &[u8],
    analysis: &mut FileAnalysis,
    source_key: &str,
    verb: &str,
    info: &CallInfo,
) {
    let args = call_arguments(node);
    let Some(first) = args.first() else {
        return;
    };
    let Some(template) = plain_string_literal_text(*first, source) else {
        return;
    };

    let full_path = match info.receiver.and_then(|r| map_group_prefix(r, source)) {
        Some(prefix) => format!(
            "{}/{}",
            prefix.trim_end_matches('/'),
            template.trim_start_matches('/')
        ),
        None => template,
    };
    let target_text = format!("{verb} {full_path}");
    push_handles_route(analysis, source_key, span_of(node), target_text.clone());

    if let Some(handler) = args.get(1) {
        if let Some(handler_name) = identifier_or_method_group_name(*handler, source) {
            push_heuristic_unresolved(
                analysis,
                source_key,
                RelationshipKind::HandlesRoute,
                &handler_name,
                span_of(node),
                Confidence::High,
                Some(format!("route:{target_text}")),
            );
        }
    }
}

pub(super) fn map_group_prefix(receiver: Node, source: &[u8]) -> Option<String> {
    if receiver.kind() != "invocation_expression" {
        return None;
    }
    let info = call_info(receiver, source)?;
    if info.name != "MapGroup" {
        return None;
    }
    let args = call_arguments(receiver);
    plain_string_literal_text(*args.first()?, source)
}

/// /`Add{Scoped,Transient,Singleton}` shape ladder — a full
/// `<TService, TImpl>` pair (>=2 type args) is a complete shape (`High`); a
/// single type argument (`Add*<T>()`, self-registration) or the non-generic
/// `AddSingleton(typeof(A), typeof(B))` form are both partial shapes (`Low`,
/// per the ceiling table's own `.Add*` row: "Name matched but the shape
/// was partial ... -> Low"); a bare name with neither shape (0 type args, no
/// `typeof` pair) matches nothing and emits no edge — never a silent guess.
pub(super) fn recognize_add_call(
    node: Node,
    source: &[u8],
    analysis: &mut FileAnalysis,
    source_key: &str,
    lifetime: &str,
    info: &CallInfo,
) {
    let span = span_of(node);
    if info.type_args.len() >= 2 {
        push_registered_pair(
            analysis,
            source_key,
            span,
            lifetime,
            &info.type_args[0],
            &info.type_args[1],
            Confidence::High,
        );
        return;
    }
    if info.type_args.len() == 1 {
        push_registered_pair(
            analysis,
            source_key,
            span,
            lifetime,
            &info.type_args[0],
            &info.type_args[0],
            Confidence::Low,
        );
        return;
    }
    let args = call_arguments(node);
    if let (Some(service), Some(impl_name)) = (
        args.first().and_then(|n| typeof_arg_name(*n, source)),
        args.get(1).and_then(|n| typeof_arg_name(*n, source)),
    ) {
        push_registered_pair(
            analysis,
            source_key,
            span,
            lifetime,
            &service,
            &impl_name,
            Confidence::Low,
        );
    }
}

/// The two `RegisteredAs` edges evidence table describes: one from the
/// enclosing method to `Unresolved(impl)` (so a consumer can find what runs),
/// one to `Unresolved(service)` (so a consumer can find the contract) — an
/// edge source must be a symbol, and the service/impl names are, at this
/// point, only names.
pub(super) fn push_registered_pair(
    analysis: &mut FileAnalysis,
    source_key: &str,
    span: SourceSpan,
    lifetime: &str,
    service: &str,
    impl_name: &str,
    confidence: Confidence,
) {
    push_heuristic_unresolved(
        analysis,
        source_key,
        RelationshipKind::RegisteredAs,
        impl_name,
        span,
        confidence,
        Some(format!("lifetime:{lifetime};role:impl;service:{service}")),
    );
    push_heuristic_unresolved(
        analysis,
        source_key,
        RelationshipKind::RegisteredAs,
        service,
        span,
        confidence,
        Some(format!("lifetime:{lifetime};role:service;impl:{impl_name}")),
    );
}
