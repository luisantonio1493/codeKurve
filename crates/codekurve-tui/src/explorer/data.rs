//! Data loading for the explorer. Every call goes through `codekurve::query`,
//! so the panels show exactly what the CLI and MCP show.

use std::path::Path;

use codekurve::commands::{CommandError, QueryArgs};
use codekurve::query::{self, RelKind, SearchInput, Session};

use super::state::{Detail, ImpactRow, RelRow, SymbolRow};

/// Relationship rows fetched per symbol. Bounded like every other CodeKurve
/// query: a panel is not a place to stream 50k edges, and the count line still
/// reports the untruncated total.
const REL_LIMIT: usize = 500;

fn args<'a>(root: &'a Path, id: &'a str) -> QueryArgs<'a> {
    QueryArgs {
        root,
        symbol_id: Some(id),
        symbol_name: None,
        min_confidence: None,
        depth: None,
        limit: Some(REL_LIMIT),
        offset: None,
        json: false,
    }
}

/// Symbols matching `q`. A blank query clears the results without a search.
pub(super) fn load_results(session: &Session, q: &str) -> Result<Vec<SymbolRow>, CommandError> {
    if q.trim().is_empty() {
        return Ok(Vec::new());
    }
    let page = query::search(
        session,
        &SearchInput {
            query: q,
            limit: None,
        },
    )?;
    Ok(page
        .rows
        .into_iter()
        .map(|s| SymbolRow {
            id: s.id,
            name: s.name,
            kind: s.kind,
        })
        .collect())
}

/// The symbol's header plus its incoming references.
pub(super) fn load_detail(
    session: &Session,
    root: &Path,
    id: &str,
) -> Result<Detail, CommandError> {
    let sym = query::get_symbol(session, id, 0)?.symbol;
    let page = query::relationships(session, RelKind::References, &args(root, id))?;
    Ok(Detail {
        title: format!("{} ({})", sym.name, sym.kind),
        location: format!("{}:{}", sym.relative_path, sym.span.start_line),
        rels: page
            .rows
            .iter()
            .map(|r| RelRow {
                target: Some(r.source_symbol_id.clone()),
                name: local_name(&r.source_qualified_name),
                kind: r.kind.clone(),
            })
            .collect(),
        total_rels: page.total,
        impact: None,
    })
}

/// Every symbol reached by the reverse traversal from `id`.
pub(super) fn load_impact(
    session: &Session,
    root: &Path,
    id: &str,
) -> Result<Vec<ImpactRow>, CommandError> {
    let outcome = query::impact(session, &args(root, id))?;
    Ok(outcome
        .reached
        .iter()
        .map(|r| ImpactRow {
            label: describe(session, &r.symbol_id),
            depth: r.depth,
        })
        .collect())
}

/// `commands::describe_symbol`'s resolution, reproduced through the public
/// query layer (that helper is private to `commands`): a real name plus
/// `path:line`, falling back to the raw id only when the row itself is gone
/// from a stale index. An impact list must never show bare `sym-*` ids.
///
/// Only the display differs from the CLI's. Qualified names embed the file
/// (`Source/Models/TodoItem.cs::MinimalApi.Models.TodoItem`), so printing the
/// full one next to `path:line` repeats the path and overflows a half-width
/// panel. The tail plus the location carries the same information.
fn describe(session: &Session, id: &str) -> String {
    match query::get_symbol(session, id, 0) {
        Ok(d) => format!(
            "{} ({}:{})",
            local_name(&d.symbol.qualified_name),
            d.symbol.relative_path,
            d.symbol.span.start_line
        ),
        Err(_) => id.to_string(),
    }
}

/// The readable tail of a qualified name (`src/db.ts::TodoDbContext` becomes
/// `TodoDbContext`). A panel this narrow cannot show the path prefix, and the
/// location line above it already carries the file.
fn local_name(qualified: &str) -> String {
    qualified
        .rsplit("::")
        .next()
        .unwrap_or(qualified)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::local_name;

    #[test]
    fn local_name_keeps_only_the_symbol_tail() {
        assert_eq!(local_name("src/db.ts::TodoDbContext"), "TodoDbContext");
        assert_eq!(local_name("TodoItem"), "TodoItem");
    }
}
