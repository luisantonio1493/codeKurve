//! Resolves a query subject (`--symbol-id` or `--symbol-name`) to one symbol id.

use codekurve_core::Confidence;
use codekurve_store::repo;
use codekurve_store::Connection;

use super::CommandError;

/// Resolves one query subject. `--symbol-id` is used verbatim (already
/// disambiguated). `--symbol-name` accepts either a bare name — ambiguous
/// matches (>1 candidate) become `CommandError{code:6}` listing every
/// candidate's qualified name/kind/path, never
/// silently picking one — or a full qualified name (`path::Name` /
/// `path::Class.method`), which narrows to exactly one match by looking up the bare identifier tail
/// then filtering candidates down to the exact qualified-name match.
pub(crate) fn resolve_symbol(
    conn: &Connection,
    project_id: &str,
    symbol_id: Option<&str>,
    symbol_name: Option<&str>,
) -> Result<String, CommandError> {
    if let Some(id) = symbol_id {
        return Ok(id.to_string());
    }
    let name = symbol_name.ok_or_else(|| CommandError {
        code: 1,
        message: "expected --symbol-id or --symbol-name".to_string(),
    })?;

    let is_qualified = name.contains("::");
    let bare = if is_qualified { bare_name(name) } else { name };
    let candidates = repo::find_candidates_by_name(conn, project_id, bare)
        .map_err(|e| CommandError::from(e.to_string()))?;

    if is_qualified {
        return candidates
            .into_iter()
            .find(|c| c.qualified_name == name)
            .map(|c| c.id)
            .ok_or_else(|| CommandError {
                code: 1,
                message: format!("no symbol matching qualified name {name:?}"),
            });
    }
    match candidates.as_slice() {
        [] => Err(CommandError {
            code: 1,
            message: format!("no symbol named {name:?}"),
        }),
        [only] => Ok(only.id.clone()),
        many => type_over_own_constructors(many).ok_or_else(|| CommandError {
            code: 6,
            message: ambiguous_message(name, many),
        }),
    }
}

/// A type and its own constructors share a name (`RegisterManager`); the
/// type is what a bare name means there, so it wins instead of an ambiguity
/// error. Any other mix stays ambiguous.
fn type_over_own_constructors(candidates: &[repo::SymbolCandidate]) -> Option<String> {
    let (constructors, others): (Vec<_>, Vec<_>) =
        candidates.iter().partition(|c| c.kind == "constructor");
    let [owner] = others.as_slice() else {
        return None;
    };
    let own = |c: &&repo::SymbolCandidate| {
        c.qualified_name
            .strip_prefix(owner.qualified_name.as_str())
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|tail| !tail.contains('.'))
    };
    constructors.iter().all(own).then(|| owner.id.clone())
}

/// The bare identifier tail of a qualified name (`path::Class.method` ->
/// `method`; `path::name` -> `name`), matching what `symbols.name` stores.
fn bare_name(qualified: &str) -> &str {
    let local = qualified.rsplit("::").next().unwrap_or(qualified);
    local.rsplit('.').next().unwrap_or(local)
}

/// Lists each candidate with the id that selects it (`--symbol-id`, or
/// `symbol_id` over MCP), so the caller can retry without another search.
/// The path is not repeated: it is the `qualified_name` prefix.
fn ambiguous_message(name: &str, candidates: &[repo::SymbolCandidate]) -> String {
    let mut message = format!("ambiguous symbol name {name:?}; pass one symbol id:");
    for c in candidates {
        message.push_str(&format!("\n  {} {} ({})", c.id, c.qualified_name, c.kind));
    }
    message
}

pub(crate) fn parse_confidence(raw: Option<&str>) -> Result<Option<Confidence>, CommandError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw {
        "exact" => Ok(Some(Confidence::Exact)),
        "high" => Ok(Some(Confidence::High)),
        "medium" => Ok(Some(Confidence::Medium)),
        "low" => Ok(Some(Confidence::Low)),
        "unresolved" => Ok(Some(Confidence::Unresolved)),
        other => Err(CommandError {
            code: 1,
            message: format!("unknown --min-confidence value: {other:?}"),
        }),
    }
}
