use codekurve_core::{FrameworkRole, SymbolKind};
use tree_sitter::Node;

use crate::ir::FileAnalysis;

use super::di::process_di;
use super::helpers::*;
use super::metadata::{decorator_metadata_object, process_metadata};
use super::*;

/// A class's own decorator list, or — when it has none — its enclosing
/// `export_statement`'s decorator list. `export class Foo {}` moves the
/// class's decorator(s) onto `export_statement`'s `decorator` field rather
/// than `class_declaration`'s own, so an
/// exported `@Component`/`@Injectable` class would otherwise be silently
/// missed.
pub(super) fn class_decorators(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    let own: Vec<Node> = node
        .children_by_field_name("decorator", &mut cursor)
        .collect();
    if !own.is_empty() {
        return own;
    }
    match node.parent() {
        Some(parent) if parent.kind() == "export_statement" => {
            let mut pcursor = parent.walk();
            parent
                .children_by_field_name("decorator", &mut pcursor)
                .collect()
        }
        _ => Vec::new(),
    }
}

pub(super) fn process_class(
    node: Node,
    relative_path: &str,
    source: &[u8],
    analysis: &mut FileAnalysis,
) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let Ok(class_name) = name_node.utf8_text(source) else {
        return;
    };
    let class_key = qualified_name(relative_path, class_name);
    let decorators = class_decorators(node);

    // role tagging from the closed decorator list.
    let mut roles: Vec<FrameworkRole> = Vec::new();
    for decorator in &decorators {
        let Some(dname) = decorator_name(*decorator, source) else {
            continue;
        };
        if COMPONENT.matches(&dname) {
            roles.push(FrameworkRole::Component);
        } else if DIRECTIVE.matches(&dname) || PIPE.matches(&dname) {
            roles.push(FrameworkRole::Decorator);
        } else if INJECTABLE.matches(&dname) {
            roles.push(FrameworkRole::Service);
            if class_name.ends_with("Repository") || class_name.ends_with("Store") {
                roles.push(FrameworkRole::Repository);
            }
        }
    }
    if !roles.is_empty() {
        roles.sort();
        roles.dedup();
        apply_roles(analysis, class_name, &roles);
    }

    // `@Component`/`@NgModule` metadata (`providers`/`imports`,
    // `HTTP_INTERCEPTORS`) — independent of the DI-host precondition below,
    // since `providers`/`imports` are registrations, not injections.
    for decorator in &decorators {
        let Some(dname) = decorator_name(*decorator, source) else {
            continue;
        };
        if COMPONENT.matches(&dname) || NG_MODULE.matches(&dname) {
            if let Some(metadata) = decorator_metadata_object(*decorator) {
                process_metadata(metadata, &class_key, source, analysis);
            }
        }
    }

    // the DI-host precondition — an ordinary class constructor
    // (no matching role) emits nothing, which is the false-positive guard.
    if is_di_host(&roles) {
        process_di(node, &class_key, source, analysis);
    }
}

pub(super) fn is_di_host(roles: &[FrameworkRole]) -> bool {
    roles.iter().any(|r| {
        matches!(
            r,
            FrameworkRole::Component
                | FrameworkRole::Service
                | FrameworkRole::Controller
                | FrameworkRole::Repository
                | FrameworkRole::Decorator
        )
    })
}

pub(super) fn apply_roles(analysis: &mut FileAnalysis, name: &str, roles: &[FrameworkRole]) {
    if let Some(sym) = analysis
        .symbols
        .iter_mut()
        .find(|s| s.name == name && s.kind == SymbolKind::Class)
    {
        let mut merged = sym.roles.clone();
        merged.extend_from_slice(roles);
        merged.sort();
        merged.dedup();
        sym.roles = merged;
    }
}
