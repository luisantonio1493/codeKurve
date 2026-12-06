//! Declared types of the names a member body can call through: the enclosing
//! type's fields and properties, the member's parameters and its local
//! variables. They let `x.Run()` name the type `Run` is looked up on.

use std::collections::HashMap;

use tree_sitter::Node;

use super::expressions::created_type_name;
use super::names::cs_simple_type_name;
use crate::ir::Receiver;

/// Variable name to declared type name, for one member body.
pub(super) type TypeEnv = HashMap<String, String>;

/// The names visible in `member`'s body with a known type. Locals override
/// parameters, which override the enclosing type's fields and properties.
/// Scoping inside the body is not tracked: a name declared twice keeps its
/// last type.
pub(super) fn member_env(member: Node, source: &[u8]) -> TypeEnv {
    let mut env = TypeEnv::new();
    if let Some(type_body) = member.parent() {
        let mut cursor = type_body.walk();
        for sibling in type_body.named_children(&mut cursor) {
            match sibling.kind() {
                "field_declaration" => {
                    if let Some(decl) = first_child_of_kind(sibling, "variable_declaration") {
                        add_declaration(decl, source, &mut env);
                    }
                }
                "property_declaration" => add_named(sibling, source, &mut env),
                _ => {}
            }
        }
    }
    if let Some(parameters) = member.child_by_field_name("parameters") {
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            if parameter.kind() == "parameter" {
                add_named(parameter, source, &mut env);
            }
        }
    }
    for field in ["body", "value", "accessors"] {
        if let Some(body) = member.child_by_field_name(field) {
            add_locals(body, source, &mut env);
        }
    }
    env
}

/// What the receiver of a call's `function` node (`x.Run`, `this.x.Run`,
/// `Logger.Log`) says about its type: declared when `env` has the name, and
/// named when it is a capitalized identifier the file does not declare.
pub(super) fn call_receiver(function: Node, source: &[u8], env: &TypeEnv) -> Option<Receiver> {
    if function.kind() != "member_access_expression" {
        return None;
    }
    let receiver = function.child_by_field_name("expression")?;
    let (name, bare) = match receiver.kind() {
        "identifier" => (receiver, true),
        "member_access_expression"
            if receiver
                .child_by_field_name("expression")
                .is_some_and(|e| e.kind() == "this") =>
        {
            (receiver.child_by_field_name("name")?, false)
        }
        _ => return None,
    };
    let name = name.utf8_text(source).ok()?;
    match env.get(name) {
        Some(ty) => Some(Receiver::Declared(ty.clone())),
        None if bare && name.starts_with(|c: char| c.is_ascii_uppercase()) => {
            Some(Receiver::Named(name.to_string()))
        }
        None => None,
    }
}

fn first_child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor).find(|c| c.kind() == kind);
    found
}

/// A node with `type` and `name` fields (a parameter or a property).
fn add_named(node: Node, source: &[u8], env: &mut TypeEnv) {
    let (Some(ty), Some(name)) = (
        node.child_by_field_name("type")
            .and_then(|t| type_name(t, source)),
        node.child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok()),
    ) else {
        return;
    };
    env.insert(name.to_string(), ty);
}

/// Every local `variable_declaration` under `node`, including `using` and
/// `for` declarations.
fn add_locals(node: Node, source: &[u8], env: &mut TypeEnv) {
    if node.kind() == "variable_declaration" {
        add_declaration(node, source, env);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        add_locals(child, source, env);
    }
}

/// `T a, b = ...;` or `var a = new T(...);`.
fn add_declaration(decl: Node, source: &[u8], env: &mut TypeEnv) {
    let declared = decl
        .child_by_field_name("type")
        .and_then(|t| type_name(t, source));
    let mut cursor = decl.walk();
    for declarator in decl.named_children(&mut cursor) {
        if declarator.kind() != "variable_declarator" {
            continue;
        }
        let Some(name) = declarator
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
        else {
            continue;
        };
        let ty = declared.clone().or_else(|| {
            let mut inner = declarator.walk();
            let created = declarator
                .named_children(&mut inner)
                .find(|c| c.kind() == "object_creation_expression");
            created.and_then(|c| created_type_name(c, source))
        });
        if let Some(ty) = ty {
            env.insert(name.to_string(), ty);
        }
    }
}

/// A declared type's simple name; `None` for `var` and built-in types, which
/// name no project type. `T?` is `T`.
fn type_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "nullable_type" => type_name(node.child_by_field_name("type")?, source),
        "predefined_type" | "implicit_type" => None,
        _ => cs_simple_type_name(node, source).filter(|name| name != "var"),
    }
}
