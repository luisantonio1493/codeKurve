//! Expressions inside member bodies: invocations and object creations.

use codekurve_core::RelationshipKind;
use tree_sitter::Node;

use super::*;
use crate::extract::span_of;
use crate::languages::{push_unresolved_edge, PendingRel};

/// Recursively finds `invocation_expression`/`object_creation_expression`/
/// `implicit_object_creation_expression` nodes within a body and either
/// defers them via `PendingRel` (calls/constructs with a real type name) or
/// emits an unresolved `Constructs` edge directly (target-typed `new()` —
///, never dropped or guessed).
pub(super) fn walk_expressions(node: Node, scope: &str, ctx: &mut CsCtx) {
    match node.kind() {
        "invocation_expression" => {
            if let Some(target_name) = cs_callee_name(node, ctx.source) {
                let receiver_type = node.child_by_field_name("function").and_then(|f| {
                    super::receivers::receiver_type(f, ctx.source, &ctx.receiver_types)
                });
                ctx.pending.push(PendingRel {
                    receiver_type,
                    source_key: scope.to_string(),
                    kind: RelationshipKind::Calls,
                    target_name,
                    span: span_of(node),
                });
            }
        }
        "object_creation_expression" => {
            if let Some(target_name) = created_type_name(node, ctx.source) {
                ctx.pending.push(PendingRel {
                    receiver_type: None,
                    source_key: scope.to_string(),
                    kind: RelationshipKind::Constructs,
                    target_name,
                    span: span_of(node),
                });
            }
        }
        "implicit_object_creation_expression" => {
            push_unresolved_edge(
                &mut ctx.out_rels,
                scope,
                RelationshipKind::Constructs,
                "",
                span_of(node),
                Some(TARGET_TYPED_NEW_REASON.to_string()),
            );
        }
        // `obj.Member` read anywhere it isn't itself the callee of an
        // `invocation_expression` (that case is already `Calls` above) —
        // catches EF Core's dominant access pattern, `_context.Entities.
        // Where(...)`, where the inner `member_access_expression` names the
        // `DbSet<T>` property. Deferred like `Calls`/`Constructs` so a
        // same-file property/field wins over the project-wide fallback.
        "member_access_expression" if !is_invoked_callee(node) => {
            if let Some(target_name) = node
                .child_by_field_name("name")
                .and_then(|n| cs_simple_type_name(n, ctx.source))
            {
                ctx.pending.push(PendingRel {
                    receiver_type: None,
                    source_key: scope.to_string(),
                    kind: RelationshipKind::Reads,
                    target_name,
                    span: span_of(node),
                });
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk_expressions(child, scope, ctx);
    }
}

/// True when `node` (a `member_access_expression`) is the `function` of its
/// parent `invocation_expression` — i.e. it's the callee of a call (`.Where(
/// ...)`), already covered by the `Calls` edge, not a plain member read.
pub(super) fn is_invoked_callee(node: Node) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == "invocation_expression"
            && p.child_by_field_name("function")
                .is_some_and(|f| f.id() == node.id())
    })
}

/// The callee name of an `invocation_expression`: the bare identifier for `Foo()`, the accessed member for
/// `obj.Foo()`/`this.Foo()`, or a generic method's own name for `Foo<T>()`.
pub(super) fn cs_callee_name(node: Node, source: &[u8]) -> Option<String> {
    let func = node.child_by_field_name("function")?;
    match func.kind() {
        "identifier" => func.utf8_text(source).ok().map(str::to_string),
        "member_access_expression" => func
            .child_by_field_name("name")
            .and_then(|n| cs_simple_type_name(n, source)),
        "generic_name" => cs_simple_type_name(func, source),
        _ => None,
    }
}

/// The constructed type name of an `object_creation_expression` (`new Foo()`,
/// `new Ns.Foo()`, `new Foo<T>()`). `implicit_object_creation_expression`
/// (target-typed `new()`) has no `type` field and is handled separately —
/// there is no name to extract here.
pub(super) fn created_type_name(node: Node, source: &[u8]) -> Option<String> {
    let ty = node.child_by_field_name("type")?;
    cs_simple_type_name(ty, source)
}
