//! Whole-project baseline read back for incremental re-resolution, so a batch
//! does not re-parse every already-indexed file.

use codekurve_core::{LanguageId, SymbolKind};
use rusqlite::{params, Connection, Row};

use crate::error::Result;

/// One stored symbol as the analysis crate needs it. The store never depends
/// on `codekurve-analysis`, so the caller maps this into the analysis-side type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineSymbolRow {
    pub name: String,
    pub relative_path: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub language: LanguageId,
    /// Mirrors the export rules of the analysis crate's `SymbolTable::build_with`:
    /// true when a persisted `exports` relationship targets this symbol, or
    /// when it is a top-level TypeScript class, function or interface (a plain
    /// `export` declaration leaves no edge). Either way it was resolvable as an
    /// import binding at index time.
    pub exported: bool,
}

/// Every stored file path plus symbol row for a project. Module stand-in
/// symbols (`kind = 'module'`) are excluded: they are a storage-only construct,
/// never part of a fresh `SymbolTable::build` input.
#[derive(Debug, Clone, Default)]
pub struct ResolutionSnapshot {
    pub files: Vec<String>,
    pub symbols: Vec<BaselineSymbolRow>,
}

/// Reads back the whole-project baseline that re-resolution needs. Unlike the
/// dependent-set queries, this is not scoped to a changed set. It is the full
/// prior index, and reading rows is far cheaper than tree-sitter parsing.
pub fn resolution_snapshot(conn: &Connection, project_id: &str) -> Result<ResolutionSnapshot> {
    let mut file_stmt =
        conn.prepare_cached("SELECT relative_path FROM files WHERE project_id = ?1")?;
    let files = file_stmt
        .query_map(params![project_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut sym_stmt = conn.prepare_cached(
        "SELECT s.name, f.relative_path, s.qualified_name, s.kind, s.language,
                EXISTS(SELECT 1 FROM relationships r
                       WHERE r.target_symbol_id = s.id AND r.kind = 'exports') AS exported
         FROM symbols s
         JOIN files f ON f.id = s.file_id
         WHERE s.project_id = ?1 AND s.kind != 'module'",
    )?;
    let symbols = sym_stmt
        .query_map(params![project_id], read_baseline_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(ResolutionSnapshot { files, symbols })
}

/// Reads one row shaped by the SELECT in [`resolution_snapshot`].
fn read_baseline_row(row: &Row) -> rusqlite::Result<BaselineSymbolRow> {
    let qualified_name: String = row.get(2)?;
    let kind = parse_symbol_kind(&row.get::<_, String>(3)?);
    let language = parse_language(&row.get::<_, String>(4)?);
    let explicit_export = row.get::<_, i64>(5)? != 0;
    Ok(BaselineSymbolRow {
        name: row.get(0)?,
        relative_path: row.get(1)?,
        exported: explicit_export
            || is_top_level_typescript_declaration(language, kind, &qualified_name),
        qualified_name,
        kind,
        language,
    })
}

/// `export class Foo {}` and `export function f() {}` leave no `exports` edge,
/// so the persisted edge alone would make every plain declaration look
/// un-exported on an incremental pass. A top-level TypeScript class, function
/// or interface counts as exported. Its qualified name is `<path>::<Name>` with
/// no member separator.
fn is_top_level_typescript_declaration(
    language: LanguageId,
    kind: SymbolKind,
    qualified_name: &str,
) -> bool {
    language == LanguageId::TypeScript
        && matches!(
            kind,
            SymbolKind::Class | SymbolKind::Function | SymbolKind::Interface
        )
        && qualified_name
            .split_once("::")
            .is_some_and(|(_, local)| !local.contains('.'))
}

/// Reverse of `SymbolKind::as_str`. Every stored value was written by `as_str`,
/// so the fallback is unreachable in practice. It stays total rather than
/// panicking on a read path.
fn parse_symbol_kind(s: &str) -> SymbolKind {
    match s {
        "namespace" => SymbolKind::Namespace,
        "class" => SymbolKind::Class,
        "interface" => SymbolKind::Interface,
        "struct" => SymbolKind::Struct,
        "enum" => SymbolKind::Enum,
        "function" => SymbolKind::Function,
        "method" => SymbolKind::Method,
        "constructor" => SymbolKind::Constructor,
        "property" => SymbolKind::Property,
        "field" => SymbolKind::Field,
        "variable" => SymbolKind::Variable,
        "parameter" => SymbolKind::Parameter,
        "typealias" => SymbolKind::TypeAlias,
        "import" => SymbolKind::Import,
        "export" => SymbolKind::Export,
        _ => SymbolKind::Module,
    }
}

/// Reverse of `LanguageId::as_str`, kept total for rows written by older
/// database versions or malformed external databases.
fn parse_language(s: &str) -> LanguageId {
    match s {
        "javascript" => LanguageId::JavaScript,
        "csharp" => LanguageId::CSharp,
        _ => LanguageId::TypeScript,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codekurve_core::SymbolKind;
    use codekurve_core::{Confidence, Provenance, RelationshipKind};

    use crate::repo::test_support::*;
    use crate::repo::*;

    /// non-module symbol, tagging `exported` from the persisted `exports`
    /// relationship — `MemberService`'s class-decl fallback path never
    /// stores an `exports` edge in this fixture, so `findMember` (explicitly
    /// exported below) is the one asserted true.
    #[test]
    fn resolution_snapshot_reads_files_and_symbols() {
        let mut conn = seed();
        let pid = project_id(&conn);
        let source_id: String = conn
            .query_row(
                "SELECT id FROM symbols WHERE name = 'MemberService'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let target_id: String = conn
            .query_row(
                "SELECT id FROM symbols WHERE name = 'findMember'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let file_id: String = conn
            .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let files = vec![FileInput {
            relative_path: "src/member.ts".to_string(),
            language: "typescript".to_string(),
            content_hash: "test-hash".to_string(),
            modified_ns: 0,
            size_bytes: 42,
            symbols: vec![
                symbol("MemberService", SymbolKind::Class, 0),
                symbol("findMember", SymbolKind::Function, 100),
            ],
        }];
        let relationships = vec![RelationshipInput {
            source_symbol_id: source_id,
            target_symbol_id: Some(target_id.clone()),
            target_external: None,
            kind: RelationshipKind::Exports,
            provenance: Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_id,
            start_line: None,
            start_column: None,
            reason: None,
        }];
        reindex(&mut conn, &pid, &files, &relationships, &[]).unwrap();

        let snapshot = resolution_snapshot(&conn, &pid).unwrap();
        assert_eq!(snapshot.files, vec!["src/member.ts".to_string()]);
        assert_eq!(snapshot.symbols.len(), 2);
        let find_member = snapshot
            .symbols
            .iter()
            .find(|s| s.name == "findMember")
            .unwrap();
        assert_eq!(find_member.kind, SymbolKind::Function);
        assert!(find_member.exported);
        let member_service = snapshot
            .symbols
            .iter()
            .find(|s| s.name == "MemberService")
            .unwrap();
        // No `exports` edge targets it, but a top-level TypeScript class is
        // exported by the clean build's declaration fallback, and the
        // snapshot must agree or incremental passes lose its importers.
        assert!(member_service.exported);
    }
}
