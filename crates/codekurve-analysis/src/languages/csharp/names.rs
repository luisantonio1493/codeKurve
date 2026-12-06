//! Type-name simplification shared by the relationship and expression handlers.

use tree_sitter::Node;

use crate::extract::find_child;

/// The simple (last-segment) name of a type reference, used to match
/// same-domain project symbols by their plain `name` (symbols are indexed by
/// simple name, not a fully dotted path): `identifier` → its own text; `qualified_name` → its `name` field
/// (the last segment); `generic_name` → its own identifier child, dropping
/// the type-argument list. Anything else falls back to its full source text.
pub(super) fn cs_simple_type_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" => node.utf8_text(source).ok().map(str::to_string),
        "qualified_name" => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .map(str::to_string),
        "generic_name" => {
            let mut cursor = node.walk();
            let ident = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "identifier");
            ident
                .and_then(|n| n.utf8_text(source).ok())
                .map(str::to_string)
        }
        _ => node.utf8_text(source).ok().map(str::to_string),
    }
}

/// Generic wrappers whose own name is never the interesting reference for a
/// nav-property — the sole type argument is (`ICollection<Child>` should
/// point at `Child`, not `ICollection`). Not exhaustive (no `Dictionary`,
/// two type args have no single "the" entity) — EF Core's collection
/// nav-properties are overwhelmingly one of these.
pub(super) const COLLECTION_WRAPPERS: &[&str] = &[
    "ICollection",
    "IList",
    "IEnumerable",
    "IReadOnlyCollection",
    "IReadOnlyList",
    "List",
    "HashSet",
    "ISet",
    "Collection",
    "ObservableCollection",
    "Queue",
    "Stack",
];

/// BCL scalar types a property/field is routinely declared as — never a
/// project symbol, so extracting them would only pad `unresolved_references`
/// with noise.
pub(super) const BUILTIN_SCALAR_TYPES: &[&str] = &[
    "string",
    "bool",
    "byte",
    "sbyte",
    "char",
    "decimal",
    "double",
    "float",
    "int",
    "uint",
    "long",
    "ulong",
    "short",
    "ushort",
    "object",
    "dynamic",
    "void",
    "nint",
    "nuint",
    "DateTime",
    "DateTimeOffset",
    "DateOnly",
    "TimeOnly",
    "TimeSpan",
    "Guid",
];

/// A property/field declared type's entity name, for nav-property `UsesType`
/// edges — `int`/`string`/… and bare generic wrappers are filtered out
/// (`cs_simple_type_name` has no opinion on either, it just takes the
/// outermost name). Unwraps `int?` (`nullable_type`) and `Child[]`
/// (`array_type`) to their inner type, and `ICollection<Child>`/`List<Child>`
/// (`COLLECTION_WRAPPERS`) to their sole type argument — anything else
/// (`Dictionary<K, V>`, tuples, pointers) is skipped rather than guessed.
pub(super) fn cs_entity_type_name(node: Node, source: &[u8]) -> Option<String> {
    match node.kind() {
        "predefined_type" => None,
        "nullable_type" | "array_type" => {
            cs_entity_type_name(node.child_by_field_name("type")?, source)
        }
        "generic_name" => {
            let mut cursor = node.walk();
            let ident = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "identifier")?;
            let outer = ident.utf8_text(source).ok()?;
            if COLLECTION_WRAPPERS.contains(&outer) {
                let args = find_child(node, "type_argument_list")?;
                let mut arg_cursor = args.walk();
                let first_arg = args.named_children(&mut arg_cursor).next()?;
                return cs_entity_type_name(first_arg, source);
            }
            Some(outer.to_string())
        }
        "identifier" => {
            let name = node.utf8_text(source).ok()?;
            (!BUILTIN_SCALAR_TYPES.contains(&name)).then(|| name.to_string())
        }
        "qualified_name" => cs_entity_type_name(node.child_by_field_name("name")?, source),
        _ => None,
    }
}
