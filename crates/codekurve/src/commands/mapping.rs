//! Maps analysis output (`codekurve-analysis` IR) onto `codekurve-store` input
//! rows. The store never depends on the analysis crate, so this glue lives in
//! the composition root.

use std::collections::HashMap;

use codekurve_analysis::ir::{EdgeTarget, FileAnalysis};
use codekurve_analysis::resolve;
use codekurve_core::{LanguageId, SourceSpan, Symbol, SymbolKind};
use codekurve_store::repo::{self, FileInput, RelationshipInput, UnresolvedReferenceInput};

/// Per-file metadata the store needs next to each `FileAnalysis`: language,
/// size, content hash and mtime.
pub(crate) struct FileMeta {
    pub language: LanguageId,
    pub size_bytes: u64,
    pub content_hash: String,
    pub modified_ns: i64,
}

/// The stand-in symbol for a file's own module. `Imports` and `Exports` edges
/// are sourced at the whole-file level, but `relationships.source_symbol_id` is
/// `NOT NULL`, and `extract::analyze` emits no `Module` symbol. Registering one
/// here, keyed by the file's relative path (the same string file-level edges
/// already use), fills that gap without touching the analysis crate.
fn module_symbol(relative_path: &str, language: LanguageId) -> Symbol {
    Symbol {
        name: relative_path.to_string(),
        qualified_name: relative_path.to_string(),
        kind: SymbolKind::Module,
        language,
        span: SourceSpan {
            start_byte: 0,
            end_byte: 0,
            start_line: 1,
            start_column: 0,
            end_line: 1,
            end_column: 0,
        },
        parent: None,
        // A module stand-in has no call signature.
        signature_fingerprint: String::new(),
        visibility: codekurve_core::Visibility::Default,
        is_partial: false,
        is_record: false,
        partial_ordinal: None,
        roles: Vec::new(),
    }
}

/// Builds the `FileInput`s and a `(relative_path, lookup_key) -> symbol_id`
/// table. Ids come from the same deterministic functions `repo::reindex` uses,
/// so the ids here match what ends up in the `symbols` table.
///
/// Lookup keys are each symbol's `local_key` (so C# `partial` fragments and
/// fingerprint-disambiguated overloads attribute `Contains`/`Inherits` sources
/// correctly) and, when distinct, `qualified_name` (so `EdgeTarget::Global`
/// resolution still hits). The first writer wins on a shared `qualified_name`.
pub(crate) fn build_file_inputs(
    project_id: &str,
    analyses: &[FileAnalysis],
    file_meta: &[FileMeta],
) -> (Vec<FileInput>, HashMap<(String, String), String>) {
    let mut files = Vec::with_capacity(analyses.len());
    let mut symbol_ids: HashMap<(String, String), String> = HashMap::new();

    for (analysis, meta) in analyses.iter().zip(file_meta) {
        let file_id = repo::file_id(project_id, &analysis.file);
        let mut symbols: Vec<Symbol> = analysis
            .symbols
            .iter()
            .map(|s| Symbol {
                name: s.name.clone(),
                qualified_name: s.qualified_name.clone(),
                kind: s.kind,
                language: s.language,
                span: s.span,
                parent: s.parent.clone(),
                signature_fingerprint: s.signature_fingerprint.clone(),
                visibility: s.visibility,
                is_partial: s.is_partial,
                is_record: s.is_record,
                partial_ordinal: s.partial_ordinal,
                roles: s.roles.clone(),
            })
            .collect();

        for extracted in &analysis.symbols {
            let key = repo::symbol_key(
                meta.language.as_str(),
                &analysis.file,
                extracted.kind.as_str(),
                &extracted.qualified_name,
                &extracted.signature_fingerprint,
                extracted.partial_ordinal,
            );
            let id = repo::symbol_id(&file_id, &key);
            symbol_ids.insert(
                (analysis.file.clone(), extracted.local_key.clone()),
                id.clone(),
            );
            symbol_ids
                .entry((analysis.file.clone(), extracted.qualified_name.clone()))
                .or_insert(id);
        }

        // The module stand-in is keyed by the file's relative path, which is
        // how file-level edges name their source.
        let module = module_symbol(&analysis.file, meta.language);
        let module_key = repo::symbol_key(
            meta.language.as_str(),
            &analysis.file,
            module.kind.as_str(),
            &module.qualified_name,
            &module.signature_fingerprint,
            module.partial_ordinal,
        );
        symbol_ids.insert(
            (analysis.file.clone(), analysis.file.clone()),
            repo::symbol_id(&file_id, &module_key),
        );
        symbols.push(module);

        files.push(FileInput {
            relative_path: analysis.file.clone(),
            language: meta.language.as_str().to_string(),
            size_bytes: meta.size_bytes,
            content_hash: meta.content_hash.clone(),
            modified_ns: meta.modified_ns,
            symbols,
        });
    }

    (files, symbol_ids)
}

/// Maps every resolved relationship to a `RelationshipInput`. After
/// `resolve::resolve`, every target is `Local`, `Global` or `External`. A
/// zero-candidate edge is moved to `analysis.unresolved` instead, so it never
/// reaches this function.
pub(crate) fn build_relationships(
    project_id: &str,
    analyses: &[FileAnalysis],
    symbol_ids: &HashMap<(String, String), String>,
) -> Vec<RelationshipInput> {
    let mut out = Vec::new();
    for analysis in analyses {
        let file_id = repo::file_id(project_id, &analysis.file);
        for rel in &analysis.relationships {
            let Some(source_symbol_id) = symbol_ids
                .get(&(analysis.file.clone(), rel.source_local_key.clone()))
                .cloned()
            else {
                // Post-resolution invariant: every source is a real symbol or
                // the file's module symbol. A miss is a resolver bug, not an
                // unresolved reference (those moved to `analysis.unresolved`).
                // Skip it rather than violate the NOT NULL `source_symbol_id`.
                continue;
            };
            let (target_symbol_id, target_external) = match &rel.target {
                EdgeTarget::External(pkg) => (None, Some(pkg.clone())),
                EdgeTarget::Local(key) => (
                    symbol_ids
                        .get(&(analysis.file.clone(), key.clone()))
                        .cloned(),
                    None,
                ),
                EdgeTarget::Global {
                    file,
                    qualified_name,
                } => (
                    symbol_ids
                        .get(&(file.clone(), qualified_name.clone()))
                        .cloned(),
                    None,
                ),
                // Never emitted after `resolve()`, kept for exhaustiveness. A
                // whole-module target (namespace import or `export *`) also
                // lands here as a row with no target: no member id exists to
                // look up for a `Module` symbol.
                EdgeTarget::Unresolved(_) => (None, None),
            };
            out.push(RelationshipInput {
                source_symbol_id,
                target_symbol_id,
                target_external,
                kind: rel.kind,
                provenance: rel.provenance,
                confidence: rel.confidence,
                source_file_id: file_id.clone(),
                start_line: Some(rel.span.start_line as u32),
                start_column: Some(rel.span.start_column as u32),
                reason: rel.reason.clone(),
            });
        }
    }
    out
}

/// Maps every `UnresolvedReference` left after resolution to an
/// `UnresolvedReferenceInput`. Unresolved references are kept, never dropped.
pub(crate) fn build_unresolved(
    project_id: &str,
    analyses: &[FileAnalysis],
    symbol_ids: &HashMap<(String, String), String>,
) -> Vec<UnresolvedReferenceInput> {
    let mut out = Vec::new();
    for analysis in analyses {
        let file_id = repo::file_id(project_id, &analysis.file);
        for u in &analysis.unresolved {
            let source_symbol_id = symbol_ids
                .get(&(analysis.file.clone(), u.source_local_key.clone()))
                .cloned();
            out.push(UnresolvedReferenceInput {
                source_symbol_id,
                source_file_id: file_id.clone(),
                relationship_kind: u.relationship_kind,
                target_text: u.target_text.clone(),
                context_json: u.context.clone(),
                candidate_count: u.candidate_count as u32,
                reason: u.reason.clone(),
                confidence: u.confidence,
            });
        }
    }
    out
}

/// Maps the stored resolution snapshot to the analysis crate's
/// `ProjectBaseline`, which the incremental resolver reads.
pub(crate) fn project_baseline(snapshot: repo::ResolutionSnapshot) -> resolve::ProjectBaseline {
    let symbols = snapshot
        .symbols
        .into_iter()
        .map(|row| resolve::BaselineSymbol {
            name: row.name,
            file: row.relative_path,
            qualified_name: row.qualified_name,
            kind: row.kind,
            language: row.language,
            exported: row.exported,
        })
        .collect();
    resolve::ProjectBaseline::new(snapshot.files, symbols)
}

#[cfg(test)]
mod tests {
    use super::*;
    use codekurve_analysis::extract;
    use codekurve_analysis::resolve::TsconfigAliases;
    use codekurve_core::RelationshipKind;

    fn meta() -> FileMeta {
        FileMeta {
            language: LanguageId::CSharp,
            size_bytes: 1,
            content_hash: "hash".to_string(),
            modified_ns: 0,
        }
    }

    #[test]
    fn partial_csharp_edges_survive_symbol_ids_lookup() {
        let source = "namespace Acme;\npublic partial class Widget : Base {\n  public void Alpha() {}\n}\npublic class Base {}\n";
        let mut analysis =
            extract::analyze(source, LanguageId::CSharp, "src/widget.cs").expect("analyze");
        resolve::resolve(std::slice::from_mut(&mut analysis), &TsconfigAliases::new());

        let (_files, symbol_ids) = build_file_inputs("proj", &[analysis.clone()], &[meta()]);
        let rels = build_relationships("proj", &[analysis], &symbol_ids);

        let contains_alpha = rels.iter().any(|r| {
            r.kind == RelationshipKind::Contains
                && r.target_symbol_id.as_ref().is_some_and(|tid| {
                    symbol_ids
                        .iter()
                        .any(|(k, id)| k.1.contains("Alpha") && id == tid)
                })
        });
        assert!(
            contains_alpha,
            "partial Widget must keep Contains→Alpha through composition-root ids"
        );

        let inherits = rels
            .iter()
            .any(|r| r.kind == RelationshipKind::Inherits && r.target_symbol_id.is_some());
        assert!(
            inherits,
            "partial Widget must keep Inherits→Base through composition-root ids"
        );
        assert!(
            !rels.iter().any(|r| r.target_symbol_id.is_none()
                && r.target_external.is_none()
                && matches!(
                    r.kind,
                    RelationshipKind::Contains | RelationshipKind::Inherits
                )),
            "no dangling Contains/Inherits rows"
        );
    }

    #[test]
    fn overload_contains_targets_distinct_symbol_ids() {
        let source =
            "namespace Acme;\npublic class Widget {\n  public Widget() {}\n  public Widget(int x) {}\n}\n";
        let mut analysis =
            extract::analyze(source, LanguageId::CSharp, "src/widget.cs").expect("analyze");
        resolve::resolve(std::slice::from_mut(&mut analysis), &TsconfigAliases::new());

        let (_files, symbol_ids) = build_file_inputs("proj", &[analysis.clone()], &[meta()]);
        let rels = build_relationships("proj", &[analysis.clone()], &symbol_ids);

        let ctor_targets: Vec<_> = analysis
            .symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Constructor)
            .map(|s| symbol_ids.get(&(analysis.file.clone(), s.local_key.clone())))
            .collect();
        assert_eq!(ctor_targets.len(), 2);
        assert!(ctor_targets.iter().all(|t| t.is_some()));
        assert_ne!(ctor_targets[0], ctor_targets[1]);

        let contains_to_ctors: Vec<_> = rels
            .iter()
            .filter(|r| {
                r.kind == RelationshipKind::Contains
                    && ctor_targets.contains(&r.target_symbol_id.as_ref())
            })
            .collect();
        assert_eq!(
            contains_to_ctors.len(),
            2,
            "each overload must keep its own Contains edge"
        );
        assert_ne!(
            contains_to_ctors[0].target_symbol_id,
            contains_to_ctors[1].target_symbol_id
        );
    }
}
