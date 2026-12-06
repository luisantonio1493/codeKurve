//! The dependent set of a batch: files outside the batch whose stored edges or
//! unresolved references point at something the batch creates, changes or
//! deletes. Their edges can resolve differently now, so they are re-resolved
//! together with the batch.

use std::collections::HashSet;
use std::path::Path;

use codekurve_analysis::ir::FileAnalysis;
use codekurve_core::SymbolKind;
use codekurve_store::{repo, Connection};

use super::FileChange;

/// Returns the sorted dependent paths. `changed_and_deleted` are the batch's
/// files (changed and deleted); `excluded` are the paths already in the batch,
/// which are never dependents of themselves.
pub(super) fn find_dependents(
    conn: &Connection,
    project_id: &str,
    analyses: &[FileAnalysis],
    changes: &[&FileChange],
    changed_and_deleted: &[String],
    excluded: &HashSet<String>,
) -> Result<Vec<String>, String> {
    // Files whose stored relationships target a symbol the batch changed or deleted.
    let old_symbol_ids = repo::symbol_ids_for_files(conn, project_id, changed_and_deleted)
        .map_err(|e| e.to_string())?;
    let mut dependents: HashSet<String> =
        repo::dependents_by_target_symbol(conn, project_id, &old_symbol_ids, changed_and_deleted)
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect();

    // Files with an unresolved reference that matches a name the batch declares.
    let batch_names: HashSet<&str> = analyses
        .iter()
        .flat_map(|a| a.symbols.iter().map(|s| s.name.as_str()))
        .collect();
    let batch_names_owned: Vec<String> = batch_names.iter().map(|n| n.to_string()).collect();
    dependents.extend(
        repo::dependents_by_unresolved_target(conn, project_id, &batch_names_owned)
            .map_err(|e| e.to_string())?,
    );

    // Files whose by-name edges target a name the batch introduces: the new
    // symbol is one more candidate for each of those lookups. Names the batch
    // files already declared add no candidate and are skipped, so an ordinary
    // edit does not drag in every caller of a common name.
    let old_names = repo::symbol_names_for_files(conn, project_id, changed_and_deleted)
        .map_err(|e| e.to_string())?;
    let introduced: Vec<String> = batch_names
        .into_iter()
        .filter(|name| !old_names.contains(*name))
        .map(str::to_string)
        .collect();
    dependents.extend(
        repo::dependents_by_target_name(conn, project_id, &introduced, changed_and_deleted)
            .map_err(|e| e.to_string())?,
    );

    // `using N;` links to every namespace symbol named `N`: a batch file that
    // newly declares `namespace N` adds one, so N's importers are dependents.
    // A file that already declared N keeps its symbol (same id), and its
    // importers keep their edge: re-analyzing them on every edit would be
    // wasted work for a popular namespace.
    let old_declarations =
        repo::namespace_declarations_for_files(conn, project_id, changed_and_deleted)
            .map_err(|e| e.to_string())?;
    let namespace_names: Vec<String> = analyses
        .iter()
        .flat_map(|a| {
            a.symbols
                .iter()
                .filter(|s| s.kind == SymbolKind::Namespace)
                .map(move |s| (a.file.clone(), s.name.clone()))
        })
        .filter(|declaration| !old_declarations.contains(declaration))
        .map(|(_, name)| name)
        .collect();
    dependents.extend(
        repo::dependents_by_namespace(conn, project_id, &namespace_names, changed_and_deleted)
            .map_err(|e| e.to_string())?,
    );

    // A newly created module can satisfy a relative import that named no
    // symbol, so by-name matching never sees it. Import specifiers are matched
    // against the new files' module names instead (`foo.ts` -> `foo`,
    // `a/index.ts` -> `a`).
    let new_modules: Vec<String> = changes
        .iter()
        .filter_map(|c| match c {
            FileChange::Created(f) => module_stem(&f.relative_path),
            _ => None,
        })
        .collect();
    dependents.extend(
        repo::dependents_by_unresolved_module(conn, project_id, &new_modules)
            .map_err(|e| e.to_string())?,
    );

    dependents.retain(|p| !excluded.contains(p));
    let mut sorted: Vec<String> = dependents.into_iter().collect();
    sorted.sort();
    Ok(sorted)
}

/// The last path segment an import of this file would end in: the file stem,
/// or the directory name for an `index` file.
fn module_stem(relative_path: &str) -> Option<String> {
    let path = Path::new(relative_path);
    let stem = path.file_stem()?.to_str()?;
    if stem == "index" {
        return path
            .parent()?
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
    }
    Some(stem.to_string())
}
#[cfg(test)]
mod tests {
    use crate::incremental::test_support::*;
    use codekurve_store::repo::upsert_project;
    use codekurve_store::{db, Connection};
    use std::fs as std_fs;

    fn unresolved_modules(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM unresolved_references WHERE reason = 'module not found in project'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// Creating the module a file already imports (even a namespace
    /// import that names no symbol) re-resolves that importer.
    #[test]
    fn creating_an_imported_module_re_resolves_its_importers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for i in 0..10 {
            std_fs::write(root.join(format!("f{i}.ts")), "export const k = 1;\n").unwrap();
        }
        std_fs::write(
            root.join("b.ts"),
            "import * as M from './missing';\nexport const x = M;\n",
        )
        .unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();
        assert_eq!(
            unresolved_modules(&conn),
            1,
            "fixture needs the dangling import"
        );

        std_fs::write(root.join("missing.ts"), "export const unrelated = 1;\n").unwrap();
        let outcome = sync(&mut conn, &project, root).unwrap();

        assert!(!outcome.fell_back_to_full_reindex, "must stay incremental");
        assert_eq!(unresolved_modules(&conn), 0, "importer was not re-resolved");
    }

    /// Unrelated new files do not drag every importer of an external
    /// package into the batch.
    #[test]
    fn creating_an_unrelated_file_does_not_re_resolve_package_importers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for i in 0..10 {
            std_fs::write(root.join(format!("f{i}.ts")), "export const k = 1;\n").unwrap();
        }
        std_fs::write(
            root.join("b.ts"),
            "import React from 'react';\nexport const x = React;\n",
        )
        .unwrap();
        let mut conn = db::open_in_memory().unwrap();
        let project = upsert_project(&conn, "demo", "/tmp/demo", "hash").unwrap();
        sync(&mut conn, &project, root).unwrap();

        std_fs::write(root.join("other.ts"), "export const unrelated = 1;\n").unwrap();
        let outcome = sync(&mut conn, &project, root).unwrap();

        assert_eq!(outcome.files_changed, 1, "only the new file is reindexed");
    }

    /// A new symbol named like an existing by-name call target adds a
    /// candidate to that call, so the unedited caller is re-resolved.
    #[test]
    fn introducing_a_same_named_symbol_re_resolves_by_name_callers() {
        let a = "class A { public void Run() {} }\n";
        let caller = "class P { void M(A x) { x.Run(); } }\n";
        assert_incremental_equals_clean(
            &[("A.cs", a), ("P.cs", caller), ("C.cs", "class C {}\n")],
            &[
                ("A.cs", a),
                ("P.cs", caller),
                ("C.cs", "class C { public void Run() {} }\n"),
            ],
        );
    }
}
