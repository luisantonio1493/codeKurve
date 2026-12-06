//! Namespace and type declarations: their symbols and containment edges.

use codekurve_core::{LanguageId, SymbolKind, Visibility};
use tree_sitter::Node;

use super::*;
use crate::extract::span_of;
use crate::ir::ExtractedSymbol;

/// Block-scoped `namespace X { ... }`: pushes/pops the namespace stack
/// around its body so sibling declarations after the closing brace don't see
/// it (unlike the file-scoped form).
pub(super) fn handle_block_namespace(node: Node, container_key: Option<&str>, ctx: &mut CsCtx) {
    let Some((local_key, full_name)) = push_namespace_symbol(node, container_key, ctx) else {
        return;
    };
    if let Some(body) = node.child_by_field_name("body") {
        let mut cursor = body.walk();
        for child in body.named_children(&mut cursor) {
            collect(child, Some(local_key.as_str()), ctx);
        }
    }
    debug_assert_eq!(ctx.namespace_stack.last(), Some(&full_name));
    ctx.namespace_stack.pop();
}

/// `namespace X;` at the top of a file — no body, applies to every following
/// top-level declaration. Returns the new container key (the caller keeps it
/// active across subsequent siblings) without popping the namespace stack.
pub(super) fn handle_file_scoped_namespace(
    node: Node,
    container_key: Option<&str>,
    ctx: &mut CsCtx,
) -> Option<String> {
    push_namespace_symbol(node, container_key, ctx).map(|(local_key, _)| local_key)
}

/// Shared by both namespace forms: extracts the name, computes the fully
/// dotted name — dotted even across lexical
/// nesting), pushes the symbol and the `Contains` edge, and pushes the new
/// segment onto `namespace_stack`. Returns `(local_key, full_name)` so the
/// caller can pop the right thing.
pub(super) fn push_namespace_symbol(
    node: Node,
    container_key: Option<&str>,
    ctx: &mut CsCtx,
) -> Option<(String, String)> {
    let name_node = node.child_by_field_name("name")?;
    let raw_name = name_node.utf8_text(ctx.source).ok()?;
    let full_name = if ctx.namespace_stack.is_empty() {
        raw_name.to_string()
    } else {
        format!("{}.{}", ctx.namespace_stack.join("."), raw_name)
    };
    let qualified = cs_qualified_name(ctx.relative_path, &[], &[], &full_name);
    let local_key = qualified.clone();
    let parent = if ctx.namespace_stack.is_empty() {
        None
    } else {
        Some(ctx.namespace_stack.join("."))
    };

    if let Some(container) = container_key {
        push_contains(&mut ctx.out_rels, container, &local_key, span_of(node));
    }
    ctx.out.push(ExtractedSymbol {
        local_key: local_key.clone(),
        name: full_name.clone(),
        qualified_name: qualified,
        kind: SymbolKind::Namespace,
        language: LanguageId::CSharp,
        span: span_of(node),
        parent,
        is_exported: false,
        signature_fingerprint: String::new(),
        visibility: Visibility::Default,
        is_partial: false,
        is_record: false,
        partial_ordinal: None,
        roles: Vec::new(),
    });
    ctx.namespace_stack.push(full_name.clone());
    Some((local_key, full_name))
}

/// `class_declaration`/`interface_declaration`/`struct_declaration`/
/// `record_declaration` → `Class`/`Interface`/`Struct` (+ `is_record` for
/// the latter), visibility, `partial`, nested-type recursion.
pub(super) fn handle_type_decl(node: Node, container_key: Option<&str>, ctx: &mut CsCtx) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let Ok(name) = name_node.utf8_text(ctx.source) else {
        return;
    };
    let (kind, is_record) = match node.kind() {
        "class_declaration" => (SymbolKind::Class, false),
        "interface_declaration" => (SymbolKind::Interface, false),
        "struct_declaration" => (SymbolKind::Struct, false),
        // `record class Foo`/`record Foo` parse as `record_declaration` with
        // no distinguishing keyword child; `record struct Foo` has an
        // unnamed `struct` token among its children.
        "record_declaration" if has_child_kind(node, "struct") => (SymbolKind::Struct, true),
        "record_declaration" => (SymbolKind::Class, true),
        _ => return,
    };

    let is_partial = has_modifier(node, ctx.source, "partial");
    let visibility = visibility_of(node, ctx.source);
    let qualified = cs_qualified_name(
        ctx.relative_path,
        &ctx.namespace_stack,
        &ctx.type_stack,
        name,
    );
    let partial_ordinal = is_partial.then(|| next_partial_ordinal(ctx, &qualified));
    let signature_fingerprint = cs_fingerprint(node, ctx.source);
    let local_key = local_key_for(&qualified, partial_ordinal, &signature_fingerprint);
    let parent = enclosing_name(ctx);

    if let Some(container) = container_key {
        push_contains(&mut ctx.out_rels, container, &local_key, span_of(node));
    }
    ctx.out.push(ExtractedSymbol {
        local_key: local_key.clone(),
        name: name.to_string(),
        qualified_name: qualified,
        kind,
        language: LanguageId::CSharp,
        span: span_of(node),
        parent,
        is_exported: false,
        signature_fingerprint,
        visibility,
        is_partial,
        is_record,
        partial_ordinal,
        roles: Vec::new(),
    });
    collect_bases(node, &local_key, ctx);
    collect_attributes(node, &local_key, ctx);

    ctx.type_stack.push(name.to_string());
    if let Some(body) = node.child_by_field_name("body") {
        let mut cursor = body.walk();
        for child in body.named_children(&mut cursor) {
            collect(child, Some(local_key.as_str()), ctx);
        }
    }
    ctx.type_stack.pop();
}

/// `enum_declaration` → `Enum`; each `enum_member_declaration` → `Field`
/// with the enum as parent. There is no `SymbolKind::EnumMember`.
pub(super) fn handle_enum_decl(node: Node, container_key: Option<&str>, ctx: &mut CsCtx) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let Ok(name) = name_node.utf8_text(ctx.source) else {
        return;
    };
    let visibility = visibility_of(node, ctx.source);
    let qualified = cs_qualified_name(
        ctx.relative_path,
        &ctx.namespace_stack,
        &ctx.type_stack,
        name,
    );
    let local_key = qualified.clone();
    let parent = enclosing_name(ctx);

    if let Some(container) = container_key {
        push_contains(&mut ctx.out_rels, container, &local_key, span_of(node));
    }
    ctx.out.push(ExtractedSymbol {
        local_key: local_key.clone(),
        name: name.to_string(),
        qualified_name: qualified,
        kind: SymbolKind::Enum,
        language: LanguageId::CSharp,
        span: span_of(node),
        parent,
        is_exported: false,
        signature_fingerprint: String::new(),
        visibility,
        is_partial: false,
        is_record: false,
        partial_ordinal: None,
        roles: Vec::new(),
    });
    collect_attributes(node, &local_key, ctx);

    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    let mut member_types = ctx.type_stack.clone();
    member_types.push(name.to_string());
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        if member.kind() != "enum_member_declaration" {
            continue;
        }
        let Some(mname_node) = member.child_by_field_name("name") else {
            continue;
        };
        let Ok(mname) = mname_node.utf8_text(ctx.source) else {
            continue;
        };
        let mqualified = cs_qualified_name(
            ctx.relative_path,
            &ctx.namespace_stack,
            &member_types,
            mname,
        );
        let member_local_key = mqualified.clone();
        push_contains(
            &mut ctx.out_rels,
            &local_key,
            &member_local_key,
            span_of(member),
        );
        ctx.out.push(ExtractedSymbol {
            local_key: member_local_key.clone(),
            name: mname.to_string(),
            qualified_name: mqualified,
            kind: SymbolKind::Field,
            language: LanguageId::CSharp,
            span: span_of(member),
            parent: Some(name.to_string()),
            is_exported: false,
            signature_fingerprint: String::new(),
            visibility: Visibility::Default,
            is_partial: false,
            is_record: false,
            partial_ordinal: None,
            roles: Vec::new(),
        });
        collect_attributes(member, &member_local_key, ctx);
    }
}
