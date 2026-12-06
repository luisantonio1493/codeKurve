//! Fixtures shared by the repository submodule tests.

use codekurve_core::{
    Confidence, LanguageId, Provenance, RelationshipKind, SourceSpan, Symbol, SymbolKind,
    Visibility,
};
use rusqlite::{params, Connection};

use crate::db;
use crate::repo::*;

pub(crate) fn symbol(name: &str, kind: SymbolKind, start_byte: usize) -> Symbol {
    Symbol {
        name: name.to_string(),
        qualified_name: format!("src/member.ts::{name}"),
        kind,
        language: LanguageId::TypeScript,
        span: SourceSpan {
            start_byte,
            end_byte: start_byte + 10,
            start_line: 1,
            start_column: 0,
            end_line: 2,
            end_column: 1,
        },
        parent: None,
        signature_fingerprint: String::new(),
        visibility: Visibility::Default,
        is_partial: false,
        is_record: false,
        partial_ordinal: None,
        roles: Vec::new(),
    }
}

pub(crate) fn seed() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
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
    let outcome = reindex(&mut conn, &project, &files, &[], &[]).unwrap();
    assert_eq!(outcome.files, 1);
    assert_eq!(outcome.symbols, 2);
    conn
}

pub(crate) fn project_id(conn: &Connection) -> String {
    conn.query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .unwrap()
}

/// The `IMemberService`/`MemberService`/`findMember`/
pub(crate) fn graph_files() -> Vec<FileInput> {
    vec![FileInput {
        relative_path: "src/member.ts".to_string(),
        language: "typescript".to_string(),
        content_hash: "test-hash".to_string(),
        modified_ns: 0,
        size_bytes: 42,
        symbols: vec![
            symbol("IMemberService", SymbolKind::Interface, 0),
            symbol("MemberService", SymbolKind::Class, 50),
            symbol("findMember", SymbolKind::Function, 100),
            symbol("EligibilityController", SymbolKind::Class, 150),
        ],
    }]
}

pub(crate) fn seed_graph() -> (Connection, String, String, String, String, String) {
    let mut conn = db::open_in_memory().unwrap();
    let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
    reindex(&mut conn, &project, &graph_files(), &[], &[]).unwrap();

    let get = |n: &str| -> String {
        conn.query_row("SELECT id FROM symbols WHERE name = ?1", params![n], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let (interface, class, function, controller) = (
        get("IMemberService"),
        get("MemberService"),
        get("findMember"),
        get("EligibilityController"),
    );
    (conn, project, interface, class, function, controller)
}

pub(crate) fn file_with(path: &str, names: &[&str]) -> FileInput {
    FileInput {
        relative_path: path.to_string(),
        language: "typescript".to_string(),
        content_hash: format!("hash-{path}"),
        modified_ns: 0,
        size_bytes: 10,
        symbols: names
            .iter()
            .enumerate()
            .map(|(i, n)| symbol(n, SymbolKind::Function, i * 100))
            .collect(),
    }
}

pub(crate) fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

pub(crate) fn named_file(dir: &str, name: &str) -> FileInput {
    let mut f = file_with(&format!("{dir}.ts"), &[name]);
    f.symbols[0].qualified_name = format!("{dir}.ts::{name}");
    f
}

/// A 300-function call chain: enough rows that the planner's choice
/// reflects statistics rather than "any index will do".
pub(crate) fn seed_call_chain() -> (Connection, String) {
    let mut conn = db::open_in_memory().unwrap();
    let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
    let files = vec![FileInput {
        relative_path: "src/member.ts".to_string(),
        language: "typescript".to_string(),
        content_hash: "test-hash".to_string(),
        modified_ns: 0,
        size_bytes: 42,
        symbols: (0..300)
            .map(|n| symbol(&format!("f{n}"), SymbolKind::Function, n * 10))
            .collect(),
    }];
    reindex(&mut conn, &pid, &files, &[], &[]).unwrap();
    let file_id: String = conn
        .query_row("SELECT id FROM files LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let id = |n: usize| -> String {
        conn.query_row(
            "SELECT id FROM symbols WHERE name = ?1",
            params![format!("f{n}")],
            |r| r.get(0),
        )
        .unwrap()
    };
    let relationships: Vec<_> = (1..300)
        .map(|n| RelationshipInput {
            source_symbol_id: id(n),
            target_symbol_id: Some(id(n - 1)),
            target_external: None,
            kind: RelationshipKind::Calls,
            provenance: Provenance::Extracted,
            confidence: Confidence::Exact,
            source_file_id: file_id.clone(),
            start_line: Some(n as u32),
            start_column: Some(0),
            reason: None,
        })
        .collect();
    reindex(&mut conn, &pid, &files, &relationships, &[]).unwrap();
    (conn, pid)
}

pub(crate) fn query_plan(conn: &Connection, sql: &str) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(3)).unwrap();
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join("\n")
}

/// A file outside the batch with edges into same-named symbols of two
/// batch files (C# `x.Name`) has both edges parked as unresolved rows;
/// their ids must not collide across the per-file conversions.
pub(crate) fn inbound_fixture() -> (Connection, String, String, String) {
    let named = |dir: &str, name: &str| {
        let mut f = file_with(&format!("{dir}.ts"), &[name]);
        f.symbols[0].qualified_name = format!("{dir}.ts::{name}");
        f
    };
    let mut conn = db::open_in_memory().unwrap();
    let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
    let files = [named("x", "run"), named("a", "Name"), named("b", "Name")];
    reindex(&mut conn, &pid, &files, &[], &[]).unwrap();
    let sym = |path: &str| -> String {
        conn.query_row(
            "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE f.relative_path = ?1",
            params![path],
            |r| r.get(0),
        )
        .unwrap()
    };
    let fid = |path: &str| -> String {
        conn.query_row(
            "SELECT id FROM files WHERE relative_path = ?1",
            params![path],
            |r| r.get(0),
        )
        .unwrap()
    };
    let (run, a_name, b_name) = (sym("x.ts"), sym("a.ts"), sym("b.ts"));
    let file_x = fid("x.ts");
    let reads = |target: &str| RelationshipInput {
        source_symbol_id: run.clone(),
        target_symbol_id: Some(target.to_string()),
        target_external: None,
        kind: RelationshipKind::Reads,
        provenance: Provenance::Heuristic,
        confidence: Confidence::Low,
        source_file_id: file_x.clone(),
        start_line: Some(1),
        start_column: Some(0),
        reason: None,
    };
    reindex(
        &mut conn,
        &pid,
        &files,
        &[reads(&a_name), reads(&b_name)],
        &[],
    )
    .unwrap();
    (conn, pid, run, file_x)
}

/// `x.ts`'s `run` reads three symbols of `t.ts`; deleting `t.ts` parks
pub(crate) fn parked_edges_fixture() -> (Connection, String) {
    let mut conn = db::open_in_memory().unwrap();
    let pid = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
    let mut target = file_with("t.ts", &["Alpha", "Beta", "Gamma"]);
    for sym in &mut target.symbols {
        sym.qualified_name = format!("t.ts::{}", sym.name);
    }
    let mut caller = file_with("x.ts", &["run"]);
    caller.symbols[0].qualified_name = "x.ts::run".to_string();
    let files = [caller, target];
    reindex(&mut conn, &pid, &files, &[], &[]).unwrap();

    let symbol_id = |conn: &Connection, path: &str, name: &str| -> String {
        conn.query_row(
            "SELECT s.id FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE f.relative_path = ?1 AND s.name = ?2",
            params![path, name],
            |r| r.get(0),
        )
        .unwrap()
    };
    let run = symbol_id(&conn, "x.ts", "run");
    let file_x: String = conn
        .query_row(
            "SELECT id FROM files WHERE relative_path = 'x.ts'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let edges: Vec<RelationshipInput> = ["Alpha", "Beta", "Gamma"]
        .iter()
        .map(|name| RelationshipInput {
            source_symbol_id: run.clone(),
            target_symbol_id: Some(symbol_id(&conn, "t.ts", name)),
            target_external: None,
            kind: RelationshipKind::Reads,
            provenance: Provenance::Heuristic,
            confidence: Confidence::Low,
            source_file_id: file_x.clone(),
            start_line: Some(1),
            start_column: Some(0),
            reason: None,
        })
        .collect();
    reindex(&mut conn, &pid, &files, &edges, &[]).unwrap();
    (conn, pid)
}

/// Seeds `seed()`'s project with three unresolved rows: two different
/// targets owned by `MemberService`, and one file-level row (no source
/// symbol) for a third target — enough to exercise every filter
/// combination `unresolved` supports.
pub(crate) fn seed_unresolved() -> (Connection, String) {
    let mut conn = seed();
    let pid = project_id(&conn);
    let file = conn
        .query_row("SELECT id FROM files LIMIT 1", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();
    let owner: String = conn
        .query_row(
            "SELECT id FROM symbols WHERE name = 'MemberService'",
            [],
            |r| r.get(0),
        )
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
    let row = |source: Option<&str>, target: &str, reason: &str| UnresolvedReferenceInput {
        source_symbol_id: source.map(str::to_string),
        source_file_id: file.clone(),
        relationship_kind: RelationshipKind::UsesType,
        target_text: target.to_string(),
        context_json: None,
        candidate_count: 0,
        reason: reason.to_string(),
        confidence: Confidence::Unresolved,
    };
    let unresolved_rows = vec![
        row(
            Some(&owner),
            "IOpenApiDocumentTransformer",
            "base list entry not found in project; class vs interface undeterminable",
        ),
        row(Some(&owner), "ILogger", "zero candidates"),
        row(None, "ExternalThing", "zero candidates"),
    ];
    reindex(&mut conn, &pid, &files, &[], &unresolved_rows).unwrap();
    (conn, pid)
}
