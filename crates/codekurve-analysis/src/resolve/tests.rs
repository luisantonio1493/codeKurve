use codekurve_core::{Confidence, LanguageId, Provenance, RelationshipKind, SourceSpan, SymbolKind};

use super::*;
use crate::extract::analyze;
use crate::ir::{EdgeTarget, ExtractedRelationship, FileAnalysis};
use crate::languages::PROPERTY_TYPE_REASON;

    fn analyzed(path: &str, source: &str) -> FileAnalysis {
        analyze(source, LanguageId::TypeScript, path).unwrap()
    }

    fn csharp(path: &str, source: &str) -> FileAnalysis {
        analyze(source, LanguageId::CSharp, path).unwrap()
    }

    /// Relative import + implicit extension/`index.*`, end to end through
    /// `resolve()` (spec "Implicit extension resolution").
    #[test]
    fn resolve_named_import_across_files() {
        let mut files = vec![
            analyzed("src/app.ts", "import { helper } from './utils';\n"),
            analyzed("src/utils.ts", "export function helper() {}\n"),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);

        let edge = files[0].relationships.first().unwrap();
        assert_eq!(
            edge.target,
            EdgeTarget::Global {
                file: "src/utils.ts".to_string(),
                qualified_name: "src/utils.ts::helper".to_string(),
            }
        );
        assert_eq!(edge.confidence, Confidence::Exact);
    }

    /// A bare package specifier resolves to an external node, never an
    /// `UnresolvedReference` row (spec "External package import").
    #[test]
    fn external_package_import_has_no_unresolved_row() {
        let mut files = vec![analyzed("src/main.ts", "import { z } from 'zod';\n")];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);
        assert!(files[0].unresolved.is_empty());
        assert_eq!(
            files[0].relationships.first().unwrap().target,
            EdgeTarget::External("zod".to_string())
        );
    }

    /// A cross-file nav-property (`PROPERTY_TYPE_REASON`) resolves through
    /// `resolve_property_type`, never `resolve_base_entry` — the resolved
    /// edge must stay `UsesType` (not get reclassified to `Inherits` the way
    /// a base-list entry would) and must keep its `reason` so a consumer can
    /// still tell it apart from a call-site usage after resolution.
    #[test]
    fn cross_file_nav_property_resolves_to_uses_type_not_inherits() {
        let mut files = vec![
            csharp(
                "src/ClaimHeader.cs",
                "public class ClaimHeader { public HealthCareEntity HealthCareEntity { get; set; } }\n",
            ),
            csharp(
                "src/HealthCareEntity.cs",
                "public class HealthCareEntity {}\n",
            ),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);

        let nav_edge = files[0]
            .relationships
            .iter()
            .find(|r| r.kind == RelationshipKind::UsesType)
            .expect("expected a resolved UsesType edge, not reclassified to Inherits/Implements");
        assert_eq!(nav_edge.reason.as_deref(), Some(PROPERTY_TYPE_REASON));
        assert_eq!(nav_edge.confidence, Confidence::High);
        assert_eq!(nav_edge.provenance, Provenance::Resolved);
        assert_eq!(
            nav_edge.target,
            EdgeTarget::Global {
                file: "src/HealthCareEntity.cs".to_string(),
                qualified_name: "src/HealthCareEntity.cs::HealthCareEntity".to_string(),
            }
        );
        assert!(files[0].relationships.iter().all(
            |r| r.kind != RelationshipKind::Inherits && r.kind != RelationshipKind::Implements
        ));
    }

    /// A same-file-unresolved `Calls` edge resolves to the single cross-file
    /// candidate at High confidence (spec-adjacent to "Exact local call").
    #[test]
    fn cross_file_call_resolves_to_single_candidate() {
        let mut files = vec![
            analyzed("src/caller.ts", "function run() { return doWork(); }\n"),
            analyzed("src/worker.ts", "export function doWork() { return 1; }\n"),
        ];

        resolve(&mut files, &TsconfigAliases::new());

        let call = files[0]
            .relationships
            .iter()
            .find(|r| r.kind == RelationshipKind::Calls)
            .unwrap();
        assert_eq!(
            call.target,
            EdgeTarget::Global {
                file: "src/worker.ts".to_string(),
                qualified_name: "src/worker.ts::doWork".to_string(),
            }
        );
        assert_eq!(call.provenance, Provenance::Resolved);
        assert_eq!(call.confidence, Confidence::High);
    }

    /// Two cross-file candidates -> two Low-confidence edges, never pick
    /// one (spec "Multi-candidate call is not unresolved").
    #[test]
    fn multi_candidate_call_produces_one_low_confidence_edge_per_candidate() {
        let mut files = vec![
            analyzed("src/caller.ts", "function run() { return doWork(); }\n"),
            analyzed("src/worker1.ts", "export function doWork() { return 1; }\n"),
            analyzed("src/worker2.ts", "export function doWork() { return 2; }\n"),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);

        let calls: Vec<_> = files[0]
            .relationships
            .iter()
            .filter(|r| r.kind == RelationshipKind::Calls)
            .collect();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|r| r.confidence == Confidence::Low));
        assert!(calls.iter().all(|r| r.provenance == Provenance::Heuristic));
        assert!(files[0].unresolved.is_empty());
    }

    fn caller_with_candidates(n: usize) -> Vec<FileAnalysis> {
        let mut files = vec![analyzed(
            "src/caller.ts",
            "function run() { return doWork(); }\n",
        )];
        for i in 0..n {
            files.push(analyzed(
                &format!("src/worker{i}.ts"),
                "export function doWork() { return 1; }\n",
            ));
        }
        files
    }

    /// At the cap, every candidate still gets its Low-confidence edge.
    #[test]
    fn candidates_at_the_cap_still_produce_edges() {
        let mut files = caller_with_candidates(MAX_AMBIGUOUS_CANDIDATES);
        let report = resolve(&mut files, &TsconfigAliases::new());

        let calls = files[0]
            .relationships
            .iter()
            .filter(|r| r.kind == RelationshipKind::Calls)
            .count();
        assert_eq!(calls, MAX_AMBIGUOUS_CANDIDATES);
        assert_eq!(report.unresolved, 0);
    }

    /// Past the cap a by-name hit is noise, not information: no edges, one
    /// unresolved row that says how many candidates there were.
    #[test]
    fn candidates_over_the_cap_become_one_unresolved_reference() {
        let n = MAX_AMBIGUOUS_CANDIDATES + 1;
        let mut files = caller_with_candidates(n);
        let report = resolve(&mut files, &TsconfigAliases::new());

        assert!(files[0]
            .relationships
            .iter()
            .all(|r| r.kind != RelationshipKind::Calls));
        assert_eq!(report.unresolved, 1);
        let unresolved = &files[0].unresolved;
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].target_text, "doWork");
        assert_eq!(unresolved[0].reason, format!("ambiguous: {n} candidates"));
        assert_eq!(unresolved[0].candidate_count, n);
        assert_eq!(unresolved[0].confidence, Confidence::Unresolved);
    }

    /// Task 4.1/4.2 (design "Baseline for re-resolution"): `resolve_with`
    /// resolves a batch file's call/import against a `ProjectBaseline`
    /// symbol from a file that is NOT in `files` at all (never re-parsed),
    /// exercising both `by_name` (`Calls`) and `exports`/`known_files`
    /// (`Imports`) seeding in one pass.
    #[test]
    fn resolve_with_baseline_resolves_against_unparsed_file() {
        let mut files = vec![analyzed(
            "src/caller.ts",
            "import { doWork } from './worker';\nfunction run() { return doWork(); }\n",
        )];
        let baseline = ProjectBaseline::new(
            vec!["src/worker.ts".to_string()],
            vec![BaselineSymbol {
                name: "doWork".to_string(),
                file: "src/worker.ts".to_string(),
                qualified_name: "src/worker.ts::doWork".to_string(),
                kind: SymbolKind::Function,
                language: LanguageId::TypeScript,
                exported: true,
            }],
        );

        let report = resolve_with(&mut files, &TsconfigAliases::new(), &baseline);
        assert_eq!(report.unresolved, 0);

        let expected = EdgeTarget::Global {
            file: "src/worker.ts".to_string(),
            qualified_name: "src/worker.ts::doWork".to_string(),
        };
        let import = files[0]
            .relationships
            .iter()
            .find(|r| r.kind == RelationshipKind::Imports)
            .unwrap();
        assert_eq!(import.target, expected);
        let call = files[0]
            .relationships
            .iter()
            .find(|r| r.kind == RelationshipKind::Calls)
            .unwrap();
        assert_eq!(call.target, expected);
    }

    /// `resolve()` still delegates to `EMPTY` (zero regression, task 4.1):
    /// with no baseline, the same unparsed-file import is legitimately
    /// unresolved.
    #[test]
    fn resolve_without_baseline_leaves_unparsed_file_unresolved() {
        let mut files = vec![analyzed(
            "src/caller.ts",
            "import { doWork } from './worker';\n",
        )];
        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 1);
    }

    /// Zero candidates anywhere in the project -> `UnresolvedReference`,
    /// never dropped and never left as a relationships-table row (spec
    /// "Zero-candidate import" principle applies equally to calls).
    /// PERF-7 (d) equivalence pin: unresolved edges keep their target text,
    /// kind and reason, and resolved edges keep their targets, in the file's
    /// relationship order.
    #[test]
    fn unresolved_targets_keep_text_kind_and_reason() {
        let mut files = vec![
            analyzed("src/a.ts", "export function helper() { return 1; }\n"),
            analyzed(
                "src/b.ts",
                "import { helper } from './a';\nimport { gone } from './missing';\nfunction run() { helper(); missingCall(); }\n",
            ),
        ];
        resolve(&mut files, &TsconfigAliases::new());

        let unresolved: Vec<(RelationshipKind, String, String)> = files[1]
            .unresolved
            .iter()
            .map(|u| (u.relationship_kind, u.target_text.clone(), u.reason.clone()))
            .collect();
        assert_eq!(
            unresolved,
            vec![
                (
                    RelationshipKind::Imports,
                    "./missing".to_string(),
                    "module not found in project".to_string(),
                ),
                (
                    RelationshipKind::Calls,
                    "missingCall".to_string(),
                    "no matching symbol in project".to_string(),
                ),
            ]
        );
        let targets: Vec<(RelationshipKind, String, String)> = files[1]
            .relationships
            .iter()
            .filter_map(|r| match &r.target {
                EdgeTarget::Global {
                    file,
                    qualified_name,
                } => Some((r.kind, file.clone(), qualified_name.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            targets,
            vec![
                (
                    RelationshipKind::Imports,
                    "src/a.ts".to_string(),
                    "src/a.ts::helper".to_string(),
                ),
                (
                    RelationshipKind::Calls,
                    "src/a.ts".to_string(),
                    "src/a.ts::helper".to_string(),
                ),
            ]
        );
    }

    #[test]
    fn zero_candidate_call_becomes_unresolved_reference() {
        let mut files = vec![analyzed(
            "src/lonely.ts",
            "function run() { return neverDefined(); }\n",
        )];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 1);

        assert!(!files[0]
            .relationships
            .iter()
            .any(|r| r.kind == RelationshipKind::Calls));

        let unresolved = files[0].unresolved.first().unwrap();
        assert_eq!(unresolved.relationship_kind, RelationshipKind::Calls);
        assert_eq!(unresolved.target_text, "neverDefined");
        assert_eq!(unresolved.candidate_count, 0);
        assert_eq!(unresolved.confidence, Confidence::Unresolved);
    }

    #[test]
    fn csharp_base_list_resolves_classes_and_interfaces_across_files() {
        let mut files = vec![
            csharp(
                "src/base.cs",
                "namespace Acme { public class Base {} public interface IBillable {} }",
            ),
            csharp(
                "src/invoice.cs",
                "namespace Acme { public class Invoice : Base, IBillable {} }",
            ),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);
        let edges = &files[1].relationships;
        assert!(edges
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Inherits
                && edge.target
                    == EdgeTarget::Global {
                        file: "src/base.cs".to_string(),
                        qualified_name: "src/base.cs::Acme.Base".to_string()
                    }
                && edge.confidence == Confidence::High));
        assert!(edges
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Implements
                && edge.target
                    == EdgeTarget::Global {
                        file: "src/base.cs".to_string(),
                        qualified_name: "src/base.cs::Acme.IBillable".to_string()
                    }
                && edge.confidence == Confidence::High));
    }

    /// EF Core's dominant access pattern, reported as a `find_references`
    /// recall gap: `_context.HealthCareEntity.Where(...)` in a controller
    /// file, with `HealthCareEntity` declared as a `DbSet<HealthCareEntity>`
    /// property on a `DbContext` subclass in another file (property name
    /// equal to the entity's own name — the common EF Core convention).
    /// `_context`'s member access resolves by name project-wide to both the
    /// `DbSet<T>` property AND the entity class itself sharing that name, so
    /// `find_references(HealthCareEntity)` now sees the controller as a
    /// (heuristic, low-confidence) consumer instead of missing it entirely.
    #[test]
    fn csharp_linq_dbset_access_resolves_reads_edge_to_the_entity_class() {
        let mut files = vec![
            csharp(
                "src/Entity.cs",
                "public class HealthCareEntity { public int Id; }",
            ),
            csharp(
                "src/Context.cs",
                "public class AppContext : DbContext { public DbSet<HealthCareEntity> HealthCareEntity { get; set; } }",
            ),
            csharp(
                "src/Controller.cs",
                "public class Controller { void Find() { var x = _context.HealthCareEntity.Where(i => i.Id == 1).FirstOrDefault(); } }",
            ),
        ];

        resolve(&mut files, &TsconfigAliases::new());
        let edges = &files[2].relationships;
        assert!(
            edges.iter().any(|edge| edge.kind == RelationshipKind::Reads
                && edge.target
                    == EdgeTarget::Global {
                        file: "src/Entity.cs".to_string(),
                        qualified_name: "src/Entity.cs::HealthCareEntity".to_string()
                    }),
            "expected a Reads edge to the entity class among: {edges:?}"
        );
    }

    /// Same gap, but the DbSet property name does NOT match the entity's
    /// own name (`DbSet<Invoice> Invoices` — arguably the more common EF
    /// Core convention, plural property / singular entity). By-name lookup
    /// alone can't bridge `Reads("Invoices")` straight to class `Invoice`;
    /// it resolves to the `Invoices` property, which now carries its own
    /// `PersistsTo` edge to `Invoice` (frameworks/dotnet.rs), so the BFS
    /// traversal `find_references`/`analyze_impact` already run (depth 10)
    /// reaches the entity two hops out: Method -Reads-> Property
    /// -PersistsTo-> Invoice.
    #[test]
    fn csharp_linq_dbset_access_chains_through_the_property_when_names_differ() {
        let mut files = vec![
            csharp("src/Invoice.cs", "public class Invoice { public int Id; }"),
            csharp(
                "src/Context.cs",
                "public class AppContext : DbContext { public DbSet<Invoice> Invoices { get; set; } }",
            ),
            csharp(
                "src/Controller.cs",
                "public class Controller { void Find() { var x = _context.Invoices.Where(i => i.Id == 1).FirstOrDefault(); } }",
            ),
        ];

        resolve(&mut files, &TsconfigAliases::new());
        let reads_target = files[2]
            .relationships
            .iter()
            .find(|edge| edge.kind == RelationshipKind::Reads)
            .expect("_context.Invoices resolves to a Reads edge")
            .target
            .clone();
        let EdgeTarget::Global {
            file,
            qualified_name,
        } = reads_target
        else {
            panic!("expected a Global Reads target");
        };
        assert_eq!(file, "src/Context.cs");

        let context_analysis = files
            .iter()
            .find(|f| f.symbols.iter().any(|s| s.qualified_name == qualified_name))
            .unwrap();
        let property_local_key = context_analysis
            .symbols
            .iter()
            .find(|s| s.qualified_name == qualified_name)
            .unwrap()
            .local_key
            .clone();
        assert!(
            context_analysis.relationships.iter().any(|edge| {
                edge.kind == RelationshipKind::PersistsTo
                    && edge.source_local_key == property_local_key
                    && matches!(
                        &edge.target,
                        EdgeTarget::Global { qualified_name, .. }
                            if qualified_name == "src/Invoice.cs::Invoice"
                    )
            }),
            "the Invoices property itself must carry a PersistsTo edge resolved to Invoice: {:?}",
            context_analysis.relationships
        );
    }

    #[test]
    fn csharp_unresolved_base_list_is_preserved_without_a_guess() {
        let mut files = vec![csharp(
            "src/invoice.cs",
            "namespace Acme { public class Invoice : MissingBase {} }",
        )];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 1);
        assert!(files[0]
            .relationships
            .iter()
            .all(|edge| edge.kind != RelationshipKind::UsesType));
        assert!(files[0].unresolved.iter().any(|reference| {
            reference.relationship_kind == RelationshipKind::UsesType
                && reference.target_text == "MissingBase"
                && reference.reason
                    == "base list entry not found in project; class vs interface undeterminable"
        }));
    }

    #[test]
    fn language_filter_prevents_cross_language_resolution() {
        let mut files = vec![
            analyzed("src/caller.ts", "function run() { return new Invoice(); }"),
            csharp("src/invoice.cs", "public class Invoice {}"),
            csharp(
                "src/caller.cs",
                "public class Caller { void Run() { new TsOnly(); } }",
            ),
            analyzed("src/ts-only.ts", "export class TsOnly {}"),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 2);
        assert!(files[0]
            .relationships
            .iter()
            .all(|edge| edge.kind != RelationshipKind::Constructs));
        assert!(files[2]
            .relationships
            .iter()
            .all(|edge| edge.kind != RelationshipKind::Constructs));
    }

    #[test]
    fn csharp_visibility_does_not_change_unambiguous_call_confidence() {
        let mut files = vec![
            csharp("src/targets.cs", "public class Targets { public void PublicTarget() {} internal void InternalTarget() {} protected internal void ProtectedInternalTarget() {} private protected void PrivateProtectedTarget() {} }"),
            csharp("src/caller.cs", "public class Caller { void Run() { PublicTarget(); InternalTarget(); ProtectedInternalTarget(); PrivateProtectedTarget(); } }"),
        ];

        resolve(&mut files, &TsconfigAliases::new());
        let calls: Vec<_> = files[1]
            .relationships
            .iter()
            .filter(|edge| edge.kind == RelationshipKind::Calls)
            .collect();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().all(|edge| edge.confidence == Confidence::High));
    }

    #[test]
    fn csharp_partial_type_reference_keeps_each_fragment_as_a_low_confidence_candidate() {
        let mut files = vec![
            csharp("src/first.cs", "public partial class Invoice {}"),
            csharp("src/second.cs", "public partial class Invoice {}"),
            csharp(
                "src/caller.cs",
                "public class Caller { void Run() { new Invoice(); } }",
            ),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);
        let constructs: Vec<_> = files[2]
            .relationships
            .iter()
            .filter(|edge| edge.kind == RelationshipKind::Constructs)
            .collect();
        assert_eq!(constructs.len(), 2);
        assert!(constructs
            .iter()
            .all(|edge| edge.confidence == Confidence::Low));
    }

    #[test]
    fn typescript_cross_file_calls_still_resolve_in_any_parse_order() {
        let mut files = vec![
            analyzed("src/worker.ts", "export function doWork() { return 1; }"),
            analyzed("src/caller.ts", "function run() { return doWork(); }"),
        ];

        resolve(&mut files, &TsconfigAliases::new());
        assert!(files[1]
            .relationships
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Calls
                && edge.target
                    == EdgeTarget::Global {
                        file: "src/worker.ts".to_string(),
                        qualified_name: "src/worker.ts::doWork".to_string()
                    }));
    }

    #[test]
    fn csharp_multifile_runtime_resolution_preserves_unresolved_rows() {
        let mut files = vec![
            csharp("src/Billing.cs", "namespace Acme.Billing { public class BillingDocument {} public interface IBillable {} }"),
            csharp("src/Worker.cs", "namespace Acme.App { public class Worker { public void Execute() {} } }"),
            csharp("src/Invoice.cs", "using Acme.Billing; namespace Acme.App { public class Invoice : BillingDocument, IBillable { void Run() { new Worker(); Execute(); new Missing(); } } }"),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 1);
        let edges = &files[2].relationships;
        assert!(edges
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Imports
                && matches!(edge.target, EdgeTarget::Global { .. })));
        assert!(edges
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Inherits
                && matches!(edge.target, EdgeTarget::Global { .. })));
        assert!(edges
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Implements
                && matches!(edge.target, EdgeTarget::Global { .. })));
        assert!(edges
            .iter()
            .any(|edge| edge.kind == RelationshipKind::Constructs
                && matches!(edge.target, EdgeTarget::Global { .. })));
        assert!(edges.iter().any(|edge| edge.kind == RelationshipKind::Calls
            && matches!(edge.target, EdgeTarget::Global { .. })));
        assert!(files[2]
            .unresolved
            .iter()
            .any(|reference| reference.target_text == "Missing"));
    }

    /// `using static` only affects the `Imports` edge (task 4.1/design
    /// "Resolution Changes") — it does not make an unqualified call to a
    /// statically-imported member resolvable. `WriteLine` has no project
    /// symbol, so the `Calls` edge must land in `unresolved` with the
    /// generic by-name reason, never silently dropped or guessed.
    #[test]
    fn using_static_call_site_stays_unresolved() {
        let mut files = vec![csharp(
            "src/program.cs",
            "using static System.Console; public class Program { void Run() { WriteLine(\"hi\"); } }",
        )];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert!(files[0]
            .relationships
            .iter()
            .all(|edge| edge.kind != RelationshipKind::Calls));
        assert!(files[0].unresolved.iter().any(|reference| {
            reference.relationship_kind == RelationshipKind::Calls
                && reference.target_text == "WriteLine"
                && reference.reason == "no matching symbol in project"
        }));
        assert!(report.unresolved >= 1);
    }

    /// `using Alias = X.Y;` introduces no project symbol named `Alias`
    /// (design "Resolution Changes" — aliases are never expanded at
    /// resolve time). Constructing `new Alias()` must therefore land in
    /// `unresolved` with an explicit reason, never guessed or dropped.
    #[test]
    fn alias_qualified_reference_stays_unresolved_with_reason() {
        let mut files = vec![csharp(
            "src/program.cs",
            "using Alias = System.Collections.Generic.List<int>; public class Program { void Run() { new Alias(); } }",
        )];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert!(files[0]
            .relationships
            .iter()
            .all(|edge| edge.kind != RelationshipKind::Constructs));
        assert!(files[0].unresolved.iter().any(|reference| {
            reference.relationship_kind == RelationshipKind::Constructs
                && reference.target_text == "Alias"
                && reference.reason == "no matching symbol in project"
        }));
        assert!(report.unresolved >= 1);
    }

    /// Task 3.9 — the D5 provenance floor, unit-tested with a synthetic
    /// edge *before any catalogue exists* (PR4/5/6 land later): a
    /// `Heuristic`/`Medium` framework edge with exactly one project-wide
    /// candidate must resolve to `Heuristic`/`Medium`, never `Resolved`/
    /// `Exact` — proving the floor holds even though the by-name lookup
    /// below is the exact same "exactly one candidate" shape that gives
    /// `resolve_by_name` `Provenance::Resolved`/`Confidence::High`.
    #[test]
    fn provenance_floor_never_upgrades_a_heuristic_framework_edge() {
        let dummy_span = SourceSpan {
            start_byte: 0,
            end_byte: 0,
            start_line: 1,
            start_column: 0,
            end_line: 1,
            end_column: 0,
        };
        let synthetic = FileAnalysis {
            file: "src/widget.ts".to_string(),
            language: LanguageId::TypeScript,
            symbols: vec![],
            relationships: vec![ExtractedRelationship {
                source_local_key: "widget".to_string(),
                target: EdgeTarget::Unresolved("Service".to_string()),
                kind: RelationshipKind::Injects,
                span: dummy_span,
                provenance: Provenance::Heuristic,
                confidence: Confidence::Medium,
                reason: Some("di:ctor-param:0".to_string()),
            }],
            unresolved: vec![],
            diagnostics: vec![],
        };
        let mut files = vec![
            synthetic,
            analyzed("src/service.ts", "export class Service {}"),
        ];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 0);

        let edge = files[0]
            .relationships
            .iter()
            .find(|r| r.kind == RelationshipKind::Injects)
            .expect("Injects edge must survive resolution");

        // Exactly one candidate ("Service" the class) would give
        // `resolve_by_name` `Provenance::Resolved`/`Confidence::High` — the
        // floor must keep provenance at `Heuristic` and cap confidence at
        // the recognition-time ceiling (`Medium`), never let resolution
        // raise it to `High`.
        assert_eq!(edge.provenance, Provenance::Heuristic);
        assert_eq!(edge.confidence, Confidence::Medium);
        assert_eq!(
            edge.target,
            EdgeTarget::Global {
                file: "src/service.ts".to_string(),
                qualified_name: "src/service.ts::Service".to_string(),
            }
        );
    }

    /// Same shape, zero candidates: an `UnresolvedReference` is preserved
    /// exactly as any other kind's zero-candidate case, never dropped.
    #[test]
    fn provenance_floor_zero_candidates_becomes_unresolved_reference() {
        let dummy_span = SourceSpan {
            start_byte: 0,
            end_byte: 0,
            start_line: 1,
            start_column: 0,
            end_line: 1,
            end_column: 0,
        };
        let synthetic = FileAnalysis {
            file: "src/widget.ts".to_string(),
            language: LanguageId::TypeScript,
            symbols: vec![],
            relationships: vec![ExtractedRelationship {
                source_local_key: "widget".to_string(),
                target: EdgeTarget::Unresolved("NeverDefined".to_string()),
                kind: RelationshipKind::Injects,
                span: dummy_span,
                provenance: Provenance::Heuristic,
                confidence: Confidence::High,
                reason: Some("di:ctor-param:0".to_string()),
            }],
            unresolved: vec![],
            diagnostics: vec![],
        };
        let mut files = vec![synthetic];

        let report = resolve(&mut files, &TsconfigAliases::new());
        assert_eq!(report.unresolved, 1);
        assert!(files[0]
            .relationships
            .iter()
            .all(|r| r.kind != RelationshipKind::Injects));
        assert!(files[0]
            .unresolved
            .iter()
            .any(|r| r.relationship_kind == RelationshipKind::Injects
                && r.target_text == "NeverDefined"));
    }
