//! Declaration-level relationships: `using` directives, base lists, attributes, and declared property types.

use codekurve_core::RelationshipKind;
use tree_sitter::Node;

use super::*;
use crate::extract::{find_child, span_of};
use crate::languages::{push_unresolved_edge, BASE_LIST_REASON, PROPERTY_TYPE_REASON};

/// `using_directive` → `Imports`. Handles all
/// three forms without going through `PendingRel`/`resolve_pending` — a
/// `using` target is a namespace, never a same-file symbol, and 's
/// `resolve_using` looks it up by the full dotted text preserved here:
/// - `using X.Y;` → target `X.Y`, `reason: None`
/// - `using static X.Y;` → target `X.Y`, `reason: Some("static")`
/// - `using Alias = X.Y;` → target `X.Y`, `reason: Some("alias:Alias")`
/// - `global using X.Y;` → the `global` prefix is ignored (not a distinct form)
pub(super) fn collect_using(node: Node, ctx: &mut CsCtx) {
    let is_static = has_child_kind(node, "static");
    let alias_node = node.child_by_field_name("name");
    let mut cursor = node.walk();
    let target_node = node
        .named_children(&mut cursor)
        .find(|c| alias_node.map(|a| a.id() != c.id()).unwrap_or(true));
    let Some(target_node) = target_node else {
        return;
    };
    let Ok(target_text) = target_node.utf8_text(ctx.source) else {
        return;
    };
    let reason = match alias_node.and_then(|n| n.utf8_text(ctx.source).ok()) {
        Some(alias) => Some(format!("alias:{alias}")),
        None if is_static => Some("static".to_string()),
        None => None,
    };
    push_unresolved_edge(
        &mut ctx.out_rels,
        ctx.relative_path,
        RelationshipKind::Imports,
        target_text,
        span_of(node),
        reason,
    );
}

/// `base_list` → one entry per base — never
/// routed through `resolve_pending`; 's `resolve.rs` reclassifies each
/// entry to `Inherits`/`Implements` from the resolved candidate's own
/// `SymbolKind`, never guessed here by an `I`-prefix naming convention).
/// `primary_constructor_base_type` (a record's `: Base(args)` primary
/// constructor call) carries its type in a `type` field instead of being the
/// type node itself; everything else in a `base_list` names the base
/// directly.
pub(super) fn collect_bases(node: Node, source_key: &str, ctx: &mut CsCtx) {
    let Some(base_list) = find_child(node, "base_list") else {
        return;
    };
    let mut cursor = base_list.walk();
    for entry in base_list.named_children(&mut cursor) {
        let type_node = match entry.kind() {
            "primary_constructor_base_type" => entry.child_by_field_name("type"),
            "argument_list" => None,
            _ => Some(entry),
        };
        let Some(type_node) = type_node else {
            continue;
        };
        let Some(name) = cs_simple_type_name(type_node, ctx.source) else {
            continue;
        };
        push_unresolved_edge(
            &mut ctx.out_rels,
            source_key,
            RelationshipKind::UsesType,
            &name,
            span_of(entry),
            Some(BASE_LIST_REASON.to_string()),
        );
    }
}

/// Each `attribute` inside every `attribute_list` child of `node` →
/// `Decorates` — never deferred through
/// `PendingRel`, target is always `Unresolved(<attribute name>)`; no
/// framework-specific handling, `[HttpGet]`/`[Obsolete]`/a custom attribute
/// all take the same path). `span` is the individual attribute's own span,
/// not the enclosing `attribute_list`'s.
pub(super) fn collect_attributes(node: Node, source_key: &str, ctx: &mut CsCtx) {
    let mut cursor = node.walk();
    let attribute_lists: Vec<Node> = node
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "attribute_list")
        .collect();
    for attribute_list in attribute_lists {
        let mut inner = attribute_list.walk();
        for attribute in attribute_list.named_children(&mut inner) {
            if attribute.kind() != "attribute" {
                continue;
            }
            let Some(name_node) = attribute.child_by_field_name("name") else {
                continue;
            };
            let Ok(name) = name_node.utf8_text(ctx.source) else {
                continue;
            };
            push_unresolved_edge(
                &mut ctx.out_rels,
                source_key,
                RelationshipKind::Decorates,
                name,
                span_of(attribute),
                None,
            );
        }
    }
}

/// Emits the `UsesType`/`PROPERTY_TYPE_REASON` edge for one property/field
/// declared type, if `cs_entity_type_name` found an entity-shaped name.
pub(super) fn emit_property_type_edge(type_node: Node, source_key: &str, ctx: &mut CsCtx) {
    if let Some(name) = cs_entity_type_name(type_node, ctx.source) {
        push_unresolved_edge(
            &mut ctx.out_rels,
            source_key,
            RelationshipKind::UsesType,
            &name,
            span_of(type_node),
            Some(PROPERTY_TYPE_REASON.to_string()),
        );
    }
}
