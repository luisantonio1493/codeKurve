//! EF Core: `DbSet<T>` members of a `DbContext` subclass.

use codekurve_core::{Confidence, RelationshipKind, SourceSpan, SymbolKind};
use tree_sitter::Node;

use super::*;
use crate::extract::{find_child, span_of};
use crate::ir::FileAnalysis;

/// /the ONE type-argument-derived edge in the whole system. A
/// class whose `base_list` names (or ends in) `DbContext` gets each of its
/// `property_declaration`/`field_declaration` members checked for a
/// `DbSet<T>`-shaped declared type; every other generic (`List<T>`,
/// `Task<T>`, `IQueryable<T>`, ...) — and every `DbSet<T>` member outside a
/// `DbContext` subclass — is left alone, exactly as `languages/csharp.rs`
/// already does for every other generic.
pub(super) fn recognize_dbcontext(class: Node, source: &[u8], analysis: &mut FileAnalysis) {
    if !base_list_contains_dbcontext(class, source) {
        return;
    }
    let Some(class_local_key) = find_local_key(analysis, span_of(class), SymbolKind::Class) else {
        return;
    };
    let Some(body) = class.child_by_field_name("body") else {
        return;
    };
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        match member.kind() {
            "property_declaration" => {
                if let (Some(name_node), Some(type_node)) = (
                    member.child_by_field_name("name"),
                    member.child_by_field_name("type"),
                ) {
                    recognize_dbset_member(
                        &class_local_key,
                        name_node,
                        type_node,
                        span_of(member),
                        SymbolKind::Property,
                        source,
                        analysis,
                    );
                }
            }
            "field_declaration" => {
                let Some(var_decl) = find_child(member, "variable_declaration") else {
                    continue;
                };
                let Some(type_node) = var_decl.child_by_field_name("type") else {
                    continue;
                };
                let mut dcursor = var_decl.walk();
                for declarator in var_decl.named_children(&mut dcursor) {
                    if declarator.kind() != "variable_declarator" {
                        continue;
                    }
                    let Some(name_node) = declarator.child_by_field_name("name") else {
                        continue;
                    };
                    recognize_dbset_member(
                        &class_local_key,
                        name_node,
                        type_node,
                        span_of(declarator),
                        SymbolKind::Field,
                        source,
                        analysis,
                    );
                }
            }
            _ => {}
        }
    }
}

pub(super) fn base_list_contains_dbcontext(class: Node, source: &[u8]) -> bool {
    let Some(base_list) = find_child(class, "base_list") else {
        return false;
    };
    let mut cursor = base_list.walk();
    let result = base_list.named_children(&mut cursor).any(|entry| {
        let type_node = match entry.kind() {
            "primary_constructor_base_type" => entry.child_by_field_name("type"),
            "argument_list" => None,
            _ => Some(entry),
        };
        type_node
            .and_then(|t| simple_type_text(t, source))
            .map(|name| name == "DbContext" || name.ends_with("DbContext"))
            .unwrap_or(false)
    });
    result
}

/// One `PersistsTo` edge iff `type_node` is exactly `generic_name DbSet<T>`
/// with a single type argument — `List<T>`/`Task<T>`/`IQueryable<T>`/a
/// non-generic type/a 2+-argument generic (`Dictionary<A, B>`) all fall
/// through to nothing, per exact bound.
pub(super) fn recognize_dbset_member(
    class_local_key: &str,
    name_node: Node,
    type_node: Node,
    span: SourceSpan,
    member_kind: SymbolKind,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    if type_node.kind() != "generic_name" {
        return;
    }
    let Some((type_name, type_args)) = generic_name_parts(type_node, source) else {
        return;
    };
    if type_name != "DbSet" || type_args.len() != 1 {
        return;
    }
    let Ok(prop_name) = name_node.utf8_text(source) else {
        return;
    };
    push_heuristic_unresolved(
        analysis,
        class_local_key,
        RelationshipKind::PersistsTo,
        &type_args[0],
        span,
        Confidence::High,
        Some(format!("dbset:{prop_name}")),
    );
    // Also sourced from the DbSet member itself (not just its declaring
    // class): a `Reads` edge onto `_context.<AnyPropName>` resolves by name
    // to this property/field regardless of whether <AnyPropName> matches
    // the entity's own name (e.g. `DbSet<Invoice> Invoices`) — this second
    // edge is what lets that chain one more BFS hop to reach the entity.
    if let Some(member_local_key) = find_local_key(analysis, span, member_kind) {
        push_heuristic_unresolved(
            analysis,
            &member_local_key,
            RelationshipKind::PersistsTo,
            &type_args[0],
            span,
            Confidence::High,
            Some(format!("dbset:{prop_name}")),
        );
    }
}
