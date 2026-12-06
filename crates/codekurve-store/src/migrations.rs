//! Numbered, forward-only schema migrations. Each migration runs in its own
//! transaction and is recorded in `schema_migrations`.

use rusqlite::{params, Connection};

use crate::error::{Error, Result};

/// Schema version applied by this build.
pub const SCHEMA_VERSION: i64 = 7;

/// Creates projects, files, symbols and the symbol full-text index.
const MIGRATION_0001: &str = r#"
CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL UNIQUE,
    config_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE files (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    language TEXT,
    size_bytes INTEGER NOT NULL,
    parse_status TEXT NOT NULL,
    parse_error TEXT,
    generation INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(project_id, relative_path),
    FOREIGN KEY(project_id) REFERENCES projects(id)
);

CREATE TABLE symbols (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    file_id TEXT NOT NULL,
    symbol_key TEXT NOT NULL,
    name TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    kind TEXT NOT NULL,
    language TEXT NOT NULL,
    start_byte INTEGER NOT NULL,
    end_byte INTEGER NOT NULL,
    start_line INTEGER NOT NULL,
    start_column INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    end_column INTEGER NOT NULL,
    provenance TEXT NOT NULL,
    confidence TEXT NOT NULL,
    is_exported INTEGER NOT NULL DEFAULT 0,
    generation INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(project_id, symbol_key),
    FOREIGN KEY(file_id) REFERENCES files(id)
);

CREATE INDEX idx_symbols_project_name ON symbols(project_id, name);
CREATE INDEX idx_symbols_project_qname ON symbols(project_id, qualified_name);
CREATE INDEX idx_symbols_file ON symbols(file_id);
CREATE INDEX idx_files_project_path ON files(project_id, relative_path);

CREATE VIRTUAL TABLE symbols_fts USING fts5(
    symbol_id UNINDEXED,
    name,
    qualified_name,
    kind,
    relative_path
);
"#;

/// Migration 0002: the relationship graph tables. Purely additive, with no
/// ALTER on any 0001 table. `Contains` (parent and child) travels as a
/// relationship row, not a `symbols` column, which keeps the index disposable
/// and safe to reindex.
const MIGRATION_0002: &str = r#"
CREATE TABLE relationships (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    source_symbol_id TEXT NOT NULL,
    target_symbol_id TEXT,
    target_external TEXT,
    kind TEXT NOT NULL,
    provenance TEXT NOT NULL,
    confidence TEXT NOT NULL,
    source_file_id TEXT NOT NULL,
    start_line INTEGER,
    start_column INTEGER,
    reason TEXT,
    generation INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(source_symbol_id) REFERENCES symbols(id),
    FOREIGN KEY(target_symbol_id) REFERENCES symbols(id),
    FOREIGN KEY(source_file_id) REFERENCES files(id)
);

CREATE TABLE unresolved_references (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    source_symbol_id TEXT,
    source_file_id TEXT NOT NULL,
    relationship_kind TEXT NOT NULL,
    target_text TEXT NOT NULL,
    context_json TEXT,
    candidate_count INTEGER NOT NULL DEFAULT 0,
    reason TEXT NOT NULL,
    confidence TEXT NOT NULL,
    generation INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_relationships_source_kind ON relationships(source_symbol_id, kind);
CREATE INDEX idx_relationships_target_kind ON relationships(target_symbol_id, kind);
CREATE INDEX idx_relationships_project_kind ON relationships(project_id, kind);
CREATE INDEX idx_unresolved_project_target ON unresolved_references(project_id, target_text);
"#;

/// Migration 0003: additive `files.content_hash` and `files.modified_ns` for
/// the change-detection engine, plus the `index_state` freshness table. It
/// also wipes every project-data table. Ids move from `DefaultHasher` to BLAKE3
/// and `symbol_key` gains a `signature_fingerprint` component, so every stored
/// id and key is invalid. The wipe forces one full reindex under the new scheme
/// instead of leaving corrupt-but-queryable rows behind.
const MIGRATION_0003: &str = r#"
ALTER TABLE files ADD COLUMN content_hash TEXT;
ALTER TABLE files ADD COLUMN modified_ns INTEGER;

CREATE TABLE index_state (
    project_id TEXT PRIMARY KEY,
    pending_files INTEGER NOT NULL DEFAULT 0,
    last_verified_at TEXT,
    updated_at TEXT NOT NULL
);

DELETE FROM relationships;
DELETE FROM unresolved_references;
DELETE FROM symbols_fts;
DELETE FROM symbols;
DELETE FROM files;
DELETE FROM projects;
"#;

/// Migration 0004: additive `visibility`, `is_partial` and `is_record` columns
/// for the language-neutral `Visibility` enum and the C# `partial` and `record`
/// modifiers. Unlike 0003 this is not a wipe. None of the three columns takes
/// part in `symbol_key`, so no existing symbol id changes and no reindex is
/// forced.
const MIGRATION_0004: &str = r#"
ALTER TABLE symbols ADD COLUMN visibility TEXT NOT NULL DEFAULT 'default';
ALTER TABLE symbols ADD COLUMN is_partial INTEGER NOT NULL DEFAULT 0;
ALTER TABLE symbols ADD COLUMN is_record INTEGER NOT NULL DEFAULT 0;
"#;

/// Migration 0005: additive `symbols.roles`, the comma-joined `FrameworkRole`
/// tag list. Not a wipe, for the same reason as 0004: `roles` never takes part
/// in `symbol_key`.
const MIGRATION_0005: &str = r#"
ALTER TABLE symbols ADD COLUMN roles TEXT NOT NULL DEFAULT '';
"#;

/// Migration 0006: additive `projects.analyzer_version`, the `codekurve` binary
/// version that last fully indexed the project. Rows migrated from an earlier
/// schema stay NULL, because a legacy index never recorded a version. The index
/// commands read NULL as stale and force one full reindex, the same signal a
/// real version mismatch produces. The migration itself changes no existing id.
const MIGRATION_0006: &str = r#"
ALTER TABLE projects ADD COLUMN analyzer_version TEXT;
"#;

/// Migration 0007: indexes for the per-file and per-symbol lookups that the
/// 0002 indexes do not cover. These are relationship and unresolved rows by
/// `source_file_id` (reindex deletes and file scoping), and unresolved rows by
/// `source_symbol_id`. Purely additive: no table is rewritten and no row
/// changes. Project-prefixed `(project_id, target|source, kind)` composites are
/// deliberately not created. On a real 350-file C# project the traversal
/// queries never chose them, and they pinned the per-symbol indexes, while the
/// five-index set added 15 MB and 29% index time.
const MIGRATION_0007: &str = r#"
CREATE INDEX IF NOT EXISTS idx_relationships_source_file ON relationships(source_file_id);
CREATE INDEX IF NOT EXISTS idx_unresolved_source_file ON unresolved_references(source_file_id);
CREATE INDEX IF NOT EXISTS idx_unresolved_source_symbol ON unresolved_references(source_symbol_id);
"#;

/// Every migration in version order, keyed by the version it produces.
const MIGRATIONS: &[(i64, &str)] = &[
    (1, MIGRATION_0001),
    (2, MIGRATION_0002),
    (3, MIGRATION_0003),
    (4, MIGRATION_0004),
    (5, MIGRATION_0005),
    (6, MIGRATION_0006),
    (7, MIGRATION_0007),
];

/// Apply all pending migrations. Idempotent: already-applied versions are
/// skipped.
pub fn apply(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;

    let current = current_version(conn)?;
    for &(version, sql) in MIGRATIONS.iter().filter(|(version, _)| *version > current) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)
            .map_err(|e| Error::Migration(format!("{version:04}: {e}")))?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, datetime('now'))",
            params![version],
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// The schema version currently applied to `conn`, or 0 if migrations never
/// ran. `codekurve doctor` reports it.
pub fn current_version(conn: &Connection) -> Result<i64> {
    let version = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    /// A fresh DB ends at `SCHEMA_VERSION` (7), the relationship-graph tables
    /// exist, and the `index_state` table (plus the `files.content_hash` and
    /// `files.modified_ns` columns) is present.
    #[test]
    fn fresh_database_reaches_schema_version_7() {
        let conn = db::open_in_memory().unwrap();
        assert_eq!(current_version(&conn).unwrap(), 7);

        let table_exists = |name: &str| -> bool {
            conn.query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [name],
                |_| Ok(()),
            )
            .is_ok()
        };
        assert!(table_exists("relationships"));
        assert!(table_exists("unresolved_references"));
        assert!(table_exists("index_state"));

        let index_exists = |name: &str| -> bool {
            conn.query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [name],
                |_| Ok(()),
            )
            .is_ok()
        };
        assert!(index_exists("idx_relationships_source_kind"));
        assert!(index_exists("idx_relationships_target_kind"));
        assert!(index_exists("idx_relationships_project_kind"));
        assert!(index_exists("idx_unresolved_project_target"));

        let column_exists = |table: &str, column: &str| -> bool {
            conn.prepare(&format!("PRAGMA table_info({table})"))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .filter_map(|c| c.ok())
                .any(|c| c == column)
        };
        assert!(column_exists("files", "content_hash"));
        assert!(column_exists("files", "modified_ns"));
        assert!(column_exists("symbols", "visibility"));
        assert!(column_exists("symbols", "is_partial"));
        assert!(column_exists("symbols", "is_record"));
        assert!(column_exists("symbols", "roles"));
        assert!(column_exists("projects", "analyzer_version"));
    }

    /// Migrations must apply cleanly and idempotently on top of an
    /// already-migrated database (forward-only).
    #[test]
    fn migrations_apply_idempotently() {
        let conn = db::open_in_memory().unwrap();
        // Re-running apply() on an already-migrated connection must be a
        // no-op, not an error (idempotency).
        apply(&conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 7);
    }

    /// Migration 0004 applies to a populated index without wiping it: simulate a project indexed under `SCHEMA_VERSION = 3` (no
    /// `visibility`/`is_partial`/`is_record` columns), then apply migrations
    /// 0004+0005 (a single `apply()` call always drains every pending
    /// version) and assert every row and every `symbol_key`/`id` survives,
    /// with the new columns present at their documented defaults.
    #[test]
    fn migration_0004_applies_without_wiping_populated_v3_data() {
        let conn = db::open_in_memory().unwrap();
        // Roll the schema_migrations ledger back to "as if only 0001-0003
        // had run" by dropping the three new columns and downgrading the
        // recorded version — apply() then re-applies 0004 on real data.
        conn.execute_batch(
            "ALTER TABLE symbols DROP COLUMN visibility;
             ALTER TABLE symbols DROP COLUMN is_partial;
             ALTER TABLE symbols DROP COLUMN is_record;
             ALTER TABLE symbols DROP COLUMN roles;
             ALTER TABLE projects DROP COLUMN analyzer_version;
             DELETE FROM schema_migrations WHERE version >= 4;",
        )
        .unwrap();
        assert_eq!(current_version(&conn).unwrap(), 3);

        conn.execute(
            "INSERT INTO projects(id, name, root_path, config_hash, created_at, updated_at)
             VALUES ('prj-1', 'demo', '/tmp/demo', 'hash', '0', '0')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO files(id, project_id, relative_path, language, size_bytes,
                 parse_status, generation, created_at, updated_at)
             VALUES ('fil-1', 'prj-1', 'src/a.ts', 'typescript', 10, 'ok', 1, '0', '0')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols(id, project_id, file_id, symbol_key, name, qualified_name,
                 kind, language, start_byte, end_byte, start_line, start_column, end_line,
                 end_column, provenance, confidence, generation, created_at, updated_at)
             VALUES ('sym-1', 'prj-1', 'fil-1', 'preexisting-key', 'Foo', 'src/a.ts::Foo',
                 'class', 'typescript', 0, 10, 1, 0, 1, 10, 'tree-sitter', 'high', 1, '0', '0')",
            [],
        )
        .unwrap();

        let symbol_count_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();

        apply(&conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 7);

        let symbol_count_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        assert_eq!(symbol_count_before, symbol_count_after);

        let (id, key, visibility, is_partial, is_record, roles): (
            String,
            String,
            String,
            i64,
            i64,
            String,
        ) = conn
            .query_row(
                "SELECT id, symbol_key, visibility, is_partial, is_record, roles
                 FROM symbols WHERE id = 'sym-1'",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(id, "sym-1");
        assert_eq!(key, "preexisting-key", "pre-migration symbol_key unchanged");
        assert_eq!(visibility, "default");
        assert_eq!(is_partial, 0);
        assert_eq!(is_record, 0);
        assert_eq!(roles, "");
    }

    /// Migration 0005 adds role-tag storage without wiping data: simulate a project indexed
    /// under `SCHEMA_VERSION = 4` (no `roles` column), then apply migration
    /// 0005 and assert every row and every `symbol_key`/`id` survives, with
    /// `roles` present and `''` for the pre-migration row.
    #[test]
    fn migration_0005_applies_without_wiping_populated_v4_data() {
        let conn = db::open_in_memory().unwrap();
        // Roll the ledger back to "as if only 0001-0004 had run" by dropping
        // the `roles` column and downgrading the recorded version.
        conn.execute_batch(
            "ALTER TABLE symbols DROP COLUMN roles;
             ALTER TABLE projects DROP COLUMN analyzer_version;
             DELETE FROM schema_migrations WHERE version >= 5;",
        )
        .unwrap();
        assert_eq!(current_version(&conn).unwrap(), 4);

        conn.execute(
            "INSERT INTO projects(id, name, root_path, config_hash, created_at, updated_at)
             VALUES ('prj-1', 'demo', '/tmp/demo', 'hash', '0', '0')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO files(id, project_id, relative_path, language, size_bytes,
                 parse_status, generation, created_at, updated_at)
             VALUES ('fil-1', 'prj-1', 'src/a.ts', 'typescript', 10, 'ok', 1, '0', '0')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols(id, project_id, file_id, symbol_key, name, qualified_name,
                 kind, language, start_byte, end_byte, start_line, start_column, end_line,
                 end_column, provenance, confidence, visibility, is_partial, is_record,
                 generation, created_at, updated_at)
             VALUES ('sym-1', 'prj-1', 'fil-1', 'preexisting-key', 'Foo', 'src/a.ts::Foo',
                 'class', 'typescript', 0, 10, 1, 0, 1, 10, 'tree-sitter', 'high', 'default',
                 0, 0, 1, '0', '0')",
            [],
        )
        .unwrap();

        let symbol_count_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();

        apply(&conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 7);

        let symbol_count_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
            .unwrap();
        assert_eq!(symbol_count_before, symbol_count_after);

        let (id, key, roles): (String, String, String) = conn
            .query_row(
                "SELECT id, symbol_key, roles FROM symbols WHERE id = 'sym-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(id, "sym-1");
        assert_eq!(key, "preexisting-key", "pre-migration symbol_key unchanged");
        assert_eq!(roles, "");
    }

    /// A database indexed under `SCHEMA_VERSION = 6`
    /// upgrades to 7 with its relationship and unresolved-reference rows
    /// intact and gains the three query indexes from migration 0007.
    #[test]
    fn migration_0007_adds_query_indexes_without_wiping_v6_data() {
        let conn = db::open_in_memory().unwrap();
        // Roll the ledger back to "as if only 0001-0006 had run" by dropping
        // the 0007 indexes and downgrading the recorded version.
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_relationships_source_file;
             DROP INDEX IF EXISTS idx_unresolved_source_file;
             DROP INDEX IF EXISTS idx_unresolved_source_symbol;
             DELETE FROM schema_migrations WHERE version >= 7;",
        )
        .unwrap();
        assert_eq!(current_version(&conn).unwrap(), 6);

        conn.execute_batch(
            "INSERT INTO projects(id, name, root_path, config_hash, created_at, updated_at)
                 VALUES ('prj-1', 'demo', '/tmp/demo', 'hash', '0', '0');
             INSERT INTO files(id, project_id, relative_path, language, size_bytes,
                 parse_status, generation, created_at, updated_at)
                 VALUES ('fil-1', 'prj-1', 'src/a.ts', 'typescript', 10, 'ok', 1, '0', '0');
             INSERT INTO symbols(id, project_id, file_id, symbol_key, name, qualified_name,
                 kind, language, start_byte, end_byte, start_line, start_column, end_line,
                 end_column, provenance, confidence, generation, created_at, updated_at)
                 VALUES ('sym-1', 'prj-1', 'fil-1', 'preexisting-key', 'Foo', 'src/a.ts::Foo',
                 'class', 'typescript', 0, 10, 1, 0, 1, 10, 'tree-sitter', 'high', 1, '0', '0');
             INSERT INTO relationships(id, project_id, source_symbol_id, target_symbol_id,
                 kind, provenance, confidence, source_file_id, generation, created_at, updated_at)
                 VALUES ('rel-1', 'prj-1', 'sym-1', 'sym-1', 'calls', 'tree-sitter', 'high',
                 'fil-1', 1, '0', '0');
             INSERT INTO unresolved_references(id, project_id, source_symbol_id, source_file_id,
                 relationship_kind, target_text, reason, confidence, generation, created_at,
                 updated_at)
                 VALUES ('unr-1', 'prj-1', 'sym-1', 'fil-1', 'calls', 'Bar', 'not_found', 'low',
                 1, '0', '0');",
        )
        .unwrap();

        apply(&conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 7);

        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(
            count("SELECT COUNT(*) FROM relationships WHERE id = 'rel-1'"),
            1
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM unresolved_references WHERE id = 'unr-1'"),
            1
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN (
                    'idx_relationships_source_file',
                    'idx_unresolved_source_file',
                    'idx_unresolved_source_symbol')"
            ),
            3
        );
    }

    /// Returns the `EXPLAIN QUERY PLAN` detail lines for `sql`, joined.
    fn query_plan(conn: &Connection, sql: &str) -> String {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        stmt.query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A relationships lookup by `source_file_id` uses the new
    /// index rather than scanning the table.
    #[test]
    fn relationships_by_source_file_uses_index() {
        let conn = db::open_in_memory().unwrap();
        let plan = query_plan(
            &conn,
            "SELECT id FROM relationships WHERE source_file_id = 'fil-1'",
        );
        assert!(
            plan.contains("idx_relationships_source_file"),
            "plan was: {plan}"
        );
    }

    /// An unresolved-reference lookup by `source_symbol_id` uses
    /// the new index rather than scanning the table.
    #[test]
    fn unresolved_by_source_symbol_uses_index() {
        let conn = db::open_in_memory().unwrap();
        let plan = query_plan(
            &conn,
            "SELECT id FROM unresolved_references WHERE source_symbol_id = 'sym-1'",
        );
        assert!(
            plan.contains("idx_unresolved_source_symbol"),
            "plan was: {plan}"
        );
    }
}
