//! The walk state shared by every declaration handler, and the qualified-name and key helpers built on it.

use std::collections::HashMap;

use codekurve_core::{Confidence, Provenance, RelationshipKind, SourceSpan};

use crate::ir::{EdgeTarget, ExtractedRelationship, ExtractedSymbol};
use crate::languages::PendingRel;

/// Everything the recursive walk needs that doesn't change with tree depth.
/// `namespace_stack`/`type_stack` hold the *plain* names of enclosing
/// namespaces/types (not local keys) so `cs_qualified_name` can join them;
/// `partial_ordinals` is keyed by `qualified_name` so two `partial`
/// fragments of the same type/method in one file get distinct ordinals
///.
pub(super) struct CsCtx<'a> {
    pub(super) source: &'a [u8],
    pub(super) relative_path: &'a str,
    pub(super) namespace_stack: Vec<String>,
    pub(super) type_stack: Vec<String>,
    pub(super) partial_ordinals: HashMap<String, u32>,
    pub(super) out: Vec<ExtractedSymbol>,
    pub(super) out_rels: Vec<ExtractedRelationship>,
    /// Deferred `Calls`/`Constructs` targets
    /// rows for `invocation_expression`/`object_creation_expression") —
    /// resolved same-file at the end of `analyze` via `resolve_pending`, same
    /// as TypeScript. `using`/base-list/attribute edges never go through this
    /// list.
    pub(super) pending: Vec<PendingRel>,
    /// Declared types of the names visible in the member body being walked,
    /// so a call records its receiver's type.
    pub(super) receiver_types: super::receivers::TypeEnv,
}

pub(super) fn enclosing_name(ctx: &CsCtx) -> Option<String> {
    ctx.type_stack.last().cloned().or_else(|| {
        if ctx.namespace_stack.is_empty() {
            None
        } else {
            Some(ctx.namespace_stack.join("."))
        }
    })
}

pub(super) fn local_key_for(
    qualified_name: &str,
    partial_ordinal: Option<u32>,
    fingerprint: &str,
) -> String {
    match partial_ordinal {
        // Two partial fragments in one file share a `qualified_name`; the
        // in-memory `local_key` needs its own disambiguator too (persisted
        // identity disambiguation is `symbol_key`'s job) so each fragment's own members attribute their
        // `Contains` edge to the right fragment, not either one arbitrarily.
        Some(ordinal) => format!("{qualified_name}#{ordinal}"),
        // Overloads share a `qualified_name` too; fold the signature
        // fingerprint into the local key so composition-root lookups can
        // attribute each `Contains` edge to the right member.
        None if !fingerprint.is_empty() => format!("{qualified_name}${fingerprint}"),
        None => qualified_name.to_string(),
    }
}

/// Per-file, per-`qualified_name` counter so two `partial class Invoice`
/// fragments in one file get ordinals 0 and 1.
pub(super) fn next_partial_ordinal(ctx: &mut CsCtx, qualified_name: &str) -> u32 {
    let counter = ctx
        .partial_ordinals
        .entry(qualified_name.to_string())
        .or_insert(0);
    let ordinal = *counter;
    *counter += 1;
    ordinal
}

///: `relative_path::Namespace.Type.member`, the same
/// two-component shape TS uses (`path::dotted-name`).
pub(super) fn cs_qualified_name(
    relative_path: &str,
    ns: &[String],
    types: &[String],
    name: &str,
) -> String {
    let mut segs: Vec<&str> = ns.iter().map(String::as_str).collect();
    segs.extend(types.iter().map(String::as_str));
    segs.push(name);
    format!("{relative_path}::{}", segs.join("."))
}

pub(super) fn push_contains(
    out: &mut Vec<ExtractedRelationship>,
    container_key: &str,
    target_key: &str,
    span: SourceSpan,
) {
    out.push(ExtractedRelationship {
        receiver_type: None,
        source_local_key: container_key.to_string(),
        target: EdgeTarget::Local(target_key.to_string()),
        kind: RelationshipKind::Contains,
        span,
        provenance: Provenance::Extracted,
        confidence: Confidence::Exact,
        reason: None,
    });
}
