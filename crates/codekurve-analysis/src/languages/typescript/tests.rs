use crate::ir::{EdgeTarget, ExtractedRelationship, FileAnalysis};
use codekurve_core::error::Result;
use codekurve_core::{Confidence, LanguageId, Provenance, RelationshipKind, SymbolKind};

/// Test-only convenience: parses `source` the way `extract::analyze` does and
/// runs the analyzer on that tree.
fn analyze(source: &str, language: LanguageId, relative_path: &str) -> Result<FileAnalysis> {
    let tree = crate::languages::parse_tree(language, relative_path, source)?;
    analyze_tree(source, &tree, language, relative_path)
}

use super::*;

const SOURCE: &str = r#"
export class MemberService {
  find(id: string) { return id; }
}

export function topLevel(): void {}

function alsoTop() {
  function nested() {}
  return nested;
}
"#;

#[test]
fn extracts_classes_functions_and_methods() {
    let analysis = analyze(SOURCE, LanguageId::TypeScript, "src/member.ts").unwrap();
    let names: Vec<(&str, SymbolKind)> = analysis
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.kind))
        .collect();

    assert!(names.contains(&("MemberService", SymbolKind::Class)));
    assert!(names.contains(&("topLevel", SymbolKind::Function)));
    assert!(names.contains(&("alsoTop", SymbolKind::Function)));
    assert!(names.contains(&("find", SymbolKind::Method)));
    // Nested function inside a function body is not extracted.
    assert!(!names.iter().any(|(n, _)| *n == "nested"));
}

#[test]
fn span_points_at_declaration() {
    let analysis = analyze(SOURCE, LanguageId::TypeScript, "src/member.ts").unwrap();
    let svc = analysis
        .symbols
        .iter()
        .find(|s| s.name == "MemberService")
        .unwrap();
    assert_eq!(svc.span.start_line, 2);
    assert!(svc.span.end_byte > svc.span.start_byte);
}

/// Spec scenario "Nested member qualified name" (Requirement "Real
/// Qualified Name Computation").
#[test]
fn nested_method_qualified_name() {
    let source = "export class MemberService {\n  getEligibility(id: string) { return id; }\n}\n";
    let analysis = analyze(
        source,
        LanguageId::TypeScript,
        "src/services/member.service.ts",
    )
    .unwrap();

    let method = analysis
        .symbols
        .iter()
        .find(|s| s.name == "getEligibility")
        .unwrap();
    assert_eq!(
        method.qualified_name,
        "src/services/member.service.ts::MemberService.getEligibility"
    );
    assert_eq!(method.parent.as_deref(), Some("MemberService"));
}

/// Spec scenario "Contains hierarchy" (Requirement "Relationship Kind
/// Extraction").
#[test]
fn contains_edges_link_class_to_methods() {
    let source = "class Box {\n  a() {}\n  b() {}\n}\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/box.ts").unwrap();

    let contains: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Contains)
        .collect();
    assert_eq!(contains.len(), 2);
    for edge in &contains {
        assert_eq!(edge.source_local_key, "src/box.ts::Box");
        assert_eq!(edge.provenance, Provenance::Extracted);
        assert_eq!(edge.confidence, Confidence::Exact);
    }
}

/// Spec scenario "Class extends and implements" (Requirement
/// "Relationship Kind Extraction").
#[test]
fn heritage_edges_extends_and_implements() {
    let source = "class Base {}\nclass Foo extends Base implements IFoo {}\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/heritage.ts").unwrap();

    let extends = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Inherits)
        .unwrap();
    assert_eq!(extends.source_local_key, "src/heritage.ts::Foo");
    assert_eq!(
        extends.target,
        EdgeTarget::Local("src/heritage.ts::Base".to_string())
    );
    assert_eq!(extends.confidence, Confidence::Exact);

    // No same-file symbol named IFoo (interfaces aren't extracted as
    // symbols yet) — the edge still exists, per, rather than being
    // silently dropped.
    let implements = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Implements)
        .unwrap();
    assert_eq!(implements.source_local_key, "src/heritage.ts::Foo");
    assert_eq!(
        implements.target,
        EdgeTarget::Unresolved("IFoo".to_string())
    );
    assert_eq!(implements.confidence, Confidence::Unresolved);
}

/// A method calling a sibling method resolves to a same-file `Calls`
/// edge.
#[test]
fn method_call_to_sibling_resolves_locally() {
    let source =
        "class Service {\n  run() { return this.helper(); }\n  helper() { return 1; }\n}\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/service.ts").unwrap();

    let call = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Calls)
        .unwrap();
    assert_eq!(call.source_local_key, "src/service.ts::Service.run");
    assert_eq!(
        call.target,
        EdgeTarget::Local("src/service.ts::Service.helper".to_string())
    );
    assert_eq!(call.confidence, Confidence::Exact);
}

/// A `new` expression targeting a same-file class resolves to a
/// `Constructs` edge tier applies equally to
/// constructs).
#[test]
fn new_expression_resolves_to_local_class() {
    let source = "class Widget {}\nfunction build() { return new Widget(); }\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/widget.ts").unwrap();

    let construct = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Constructs)
        .unwrap();
    assert_eq!(construct.source_local_key, "src/widget.ts::build");
    assert_eq!(
        construct.target,
        EdgeTarget::Local("src/widget.ts::Widget".to_string())
    );
    assert_eq!(construct.confidence, Confidence::Exact);
}

/// An `interface_declaration` is extracted as a `SymbolKind::Interface`
/// symbol, and a same-file `implements` clause now resolves to it
///.
#[test]
fn interface_is_extracted_and_implements_resolves_locally() {
    let source = "interface IFoo {}\nclass Foo implements IFoo {}\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/iface.ts").unwrap();

    let iface = analysis
        .symbols
        .iter()
        .find(|s| s.name == "IFoo")
        .expect("IFoo extracted as a symbol");
    assert_eq!(iface.kind, SymbolKind::Interface);

    let implements = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Implements)
        .unwrap();
    assert_eq!(
        implements.target,
        EdgeTarget::Local("src/iface.ts::IFoo".to_string())
    );
    assert_eq!(implements.confidence, Confidence::Exact);
}

/// A parameter/return type annotation naming a real declared type emits
/// a `References` edge — `Foo` is
/// one of the MUST-extracted kinds); a primitive type (`string`) does
/// not.
#[test]
fn type_annotation_emits_references_edge() {
    let source =
            "class Widget {}\nfunction build(): Widget { return new Widget(); }\nfunction id(x: string): string { return x; }\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/refs.ts").unwrap();

    let references: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::References)
        .collect();
    assert_eq!(references.len(), 1, "only Widget is a real type reference");
    let reference = references[0];
    assert_eq!(reference.source_local_key, "src/refs.ts::build");
    assert_eq!(
        reference.target,
        EdgeTarget::Local("src/refs.ts::Widget".to_string())
    );
    assert_eq!(reference.confidence, Confidence::Exact);
}

///: params/return-type
/// text feeds the fingerprint (whitespace-normalized); a class has no
/// call signature, so its fingerprint is empty.
#[test]
fn signature_fingerprint_reflects_params_and_return_type() {
    let source = "function id(x: string): string { return x; }\nclass Empty {}\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/sig.ts").unwrap();

    let func = analysis.symbols.iter().find(|s| s.name == "id").unwrap();
    assert_eq!(func.signature_fingerprint, "(x: string)\u{1f}: string");

    let class = analysis.symbols.iter().find(|s| s.name == "Empty").unwrap();
    assert_eq!(class.signature_fingerprint, "");
}

/// Extra internal whitespace within the parameter list (that doesn't
/// shift what touches the surrounding parens/brackets) collapses to the
/// same fingerprint — `split_whitespace().join(" ")` normalizes runs of
/// whitespace, not token adjacency.
#[test]
fn signature_fingerprint_ignores_extra_internal_whitespace() {
    let a = analyze(
        "function f(x: string): void {}\n",
        LanguageId::TypeScript,
        "src/sig.ts",
    )
    .unwrap();
    let b = analyze(
        "function f(x:    string): void {}\n",
        LanguageId::TypeScript,
        "src/sig.ts",
    )
    .unwrap();
    assert_eq!(
        a.symbols[0].signature_fingerprint,
        b.symbols[0].signature_fingerprint
    );
}

/// the same TypeScript source analyzed twice through the
/// post-seam dispatch path (`crate::extract::analyze` ->
/// `analyzer_for` -> `TypeScriptAnalyzer::analyze`) produces an
/// identical `FileAnalysis` — symbols, relationships, and unresolved
/// references all compare equal, proving the move introduced no
/// nondeterminism.
#[test]
fn same_source_produces_identical_file_analysis() {
    let source = "class Base {}\nclass Foo extends Base implements IFoo {\n  run() { return this.helper(); }\n  helper() { return new Base(); }\n}\n";
    let first =
        crate::extract::analyze(source, LanguageId::TypeScript, "src/idempotent.ts").unwrap();
    let second =
        crate::extract::analyze(source, LanguageId::TypeScript, "src/idempotent.ts").unwrap();
    assert_eq!(first, second);
}

/// A genuine signature change (parameter added) must change the
/// fingerprint applies equally to
/// signature edits feeding `symbol_key`).
#[test]
fn signature_fingerprint_changes_when_parameters_differ() {
    let a = analyze(
        "function f(x: string): void {}\n",
        LanguageId::TypeScript,
        "src/sig.ts",
    )
    .unwrap();
    let b = analyze(
        "function f(x: string, y: number): void {}\n",
        LanguageId::TypeScript,
        "src/sig.ts",
    )
    .unwrap();
    assert_ne!(
        a.symbols[0].signature_fingerprint,
        b.symbols[0].signature_fingerprint
    );
}

/// class, method, property, and constructor-parameter
/// decorators each produce exactly one `Decorates` edge carrying the
/// literal decorator name text and the decorator's own span.
#[test]
fn all_four_decorator_positions_produce_decorates_edges() {
    let source = r#"
@Component({})
export class InvoiceList {
  @Input() name: string;

  @HostListener('click')
  onClick() {}

  constructor(@Inject(TOKEN) private svc: Foo) {}
}
"#;
    let analysis = analyze(source, LanguageId::TypeScript, "src/invoice-list.ts").unwrap();
    let decorates: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Decorates)
        .collect();
    assert_eq!(decorates.len(), 4, "class + property + method + param");

    let class_edge = decorates
        .iter()
        .find(|r| r.source_local_key == "src/invoice-list.ts::InvoiceList")
        .expect("class decorator");
    assert_eq!(
        class_edge.target,
        EdgeTarget::Unresolved("Component".to_string())
    );
    assert!(class_edge.span.start_byte < class_edge.span.end_byte);
    // The edge's own span is the decorator, not the whole class.
    assert!(source[class_edge.span.start_byte..class_edge.span.end_byte].starts_with('@'));

    let property_edge = decorates
        .iter()
        .find(|r| r.source_local_key == "src/invoice-list.ts::InvoiceList.name")
        .expect("property decorator");
    assert_eq!(
        property_edge.target,
        EdgeTarget::Unresolved("Input".to_string())
    );

    let method_edge = decorates
        .iter()
        .find(|r| r.source_local_key == "src/invoice-list.ts::InvoiceList.onClick")
        .expect("method decorator");
    assert_eq!(
        method_edge.target,
        EdgeTarget::Unresolved("HostListener".to_string())
    );

    let param_edge = decorates
        .iter()
        .find(|r| r.source_local_key == "src/invoice-list.ts::InvoiceList.constructor")
        .expect("constructor-param decorator");
    assert_eq!(
        param_edge.target,
        EdgeTarget::Unresolved("Inject".to_string())
    );
    assert_eq!(param_edge.reason.as_deref(), Some("param:0"));
}

/// `@Inject(TOKEN) private svc: Foo` on a constructor
/// parameter → `Decorates` edge with `reason = "param:<index>"`.
#[test]
fn constructor_param_decorator_carries_param_index_reason() {
    let source =
        "class Widget {\n  constructor(plain: Bar, @Inject(TOKEN) private svc: Foo) {}\n}\n";
    let analysis = analyze(source, LanguageId::TypeScript, "src/widget-di.ts").unwrap();

    let param_edge = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Decorates)
        .expect("one Decorates edge for the decorated parameter");
    assert_eq!(
        param_edge.source_local_key,
        "src/widget-di.ts::Widget.constructor"
    );
    assert_eq!(
        param_edge.target,
        EdgeTarget::Unresolved("Inject".to_string())
    );
    // svc is the second parameter (index 1) — plain has no decorator and
    // emits nothing.
    assert_eq!(param_edge.reason.as_deref(), Some("param:1"));
}

/// exhaustive `(RelationshipKind, SymbolKind)` sweep —
/// `Decorates` matches unconditionally (mirroring `CSharpAnalyzer`'s own
/// `_ => true`), and every non-`Decorates` pair is unchanged from the
/// pre-existing table.
#[test]
fn kind_matches_accepts_decorates_and_leaves_other_answers_unchanged() {
    use crate::languages::analyzer_for;

    const ALL_SYMBOL_KINDS: [SymbolKind; 16] = [
        SymbolKind::Module,
        SymbolKind::Namespace,
        SymbolKind::Class,
        SymbolKind::Interface,
        SymbolKind::Struct,
        SymbolKind::Enum,
        SymbolKind::Function,
        SymbolKind::Method,
        SymbolKind::Constructor,
        SymbolKind::Property,
        SymbolKind::Field,
        SymbolKind::Variable,
        SymbolKind::Parameter,
        SymbolKind::TypeAlias,
        SymbolKind::Import,
        SymbolKind::Export,
    ];

    fn pre_pr2_kind_matches(rel_kind: RelationshipKind, sym_kind: SymbolKind) -> bool {
        match rel_kind {
            RelationshipKind::Constructs => sym_kind == SymbolKind::Class,
            RelationshipKind::Calls => matches!(
                sym_kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
            ),
            RelationshipKind::Inherits | RelationshipKind::Implements => {
                matches!(sym_kind, SymbolKind::Class | SymbolKind::Interface)
            }
            RelationshipKind::References => {
                matches!(
                    sym_kind,
                    SymbolKind::Class | SymbolKind::Interface | SymbolKind::TypeAlias
                )
            }
            RelationshipKind::Exports => {
                matches!(
                    sym_kind,
                    SymbolKind::Class | SymbolKind::Function | SymbolKind::Interface
                )
            }
            _ => true,
        }
    }

    for analyzer in [
        analyzer_for(LanguageId::TypeScript),
        analyzer_for(LanguageId::JavaScript),
    ] {
        for &sym_kind in &ALL_SYMBOL_KINDS {
            assert!(
                analyzer.kind_matches(RelationshipKind::Decorates, sym_kind),
                "Decorates must match every symbol kind, got false for {sym_kind:?}"
            );
            for &rel_kind in &[
                RelationshipKind::Defines,
                RelationshipKind::Contains,
                RelationshipKind::Imports,
                RelationshipKind::Exports,
                RelationshipKind::References,
                RelationshipKind::Calls,
                RelationshipKind::Constructs,
                RelationshipKind::Inherits,
                RelationshipKind::Implements,
                RelationshipKind::Overrides,
                RelationshipKind::UsesType,
                RelationshipKind::Reads,
                RelationshipKind::Writes,
            ] {
                assert_eq!(
                    analyzer.kind_matches(rel_kind, sym_kind),
                    pre_pr2_kind_matches(rel_kind, sym_kind),
                    "mismatch for ({rel_kind:?}, {sym_kind:?})"
                );
            }
        }
    }
}

/// no framework-specific string literal (Angular/ASP.NET/EF
/// Core catalogue names) is ever compared/matched against inside the
/// *production* extraction logic of `languages/typescript` or
/// `languages/csharp`. Comments
/// and the `#[cfg(test)]` module are stripped first — both files
/// legitimately use realistic decorator/attribute names (`@Component`,
/// `[HttpGet]`, ...) as generic, framework-blind extraction examples;
/// this check is about branching logic, not illustrative test fixtures.
#[test]
fn no_framework_specific_names_in_language_analyzer_logic() {
    const FRAMEWORK_MARKERS: &[&str] = &[
        "Component",
        "Injectable",
        "NgModule",
        "Directive",
        "HostListener",
        "Angular",
        "ApiController",
        "HttpGet",
        "HttpPost",
        "DbSet",
        "DbContext",
        "AddScoped",
        "AddSingleton",
        "AddTransient",
        "UseMiddleware",
        "MapGet",
        "MapPost",
        "AzureFunction",
        "TimerTrigger",
        "QueueTrigger",
    ];
    for (path, production_code) in crate::languages::production_sources() {
        for marker in FRAMEWORK_MARKERS {
            assert!(
                !production_code.contains(marker),
                "{path} contains framework-specific marker {marker:?} outside comments/tests"
            );
        }
    }
}

/// runtime harness — decorator extraction on a scratch `.ts`
/// source covering all four decorator positions, output asserted by
/// hand (name text + span + reason for every edge, no framework
/// semantics inferred).
#[test]
fn runtime_harness_scratch_file_all_decorator_positions() {
    let source = r#"
@Injectable()
export class TokenStore {
  @Input() token: string;

  @HostListener('window:resize')
  onResize() {}

  constructor(@Inject(WINDOW) private win: Window, plain: Logger) {}
}
"#;
    let analysis = analyze(source, LanguageId::TypeScript, "src/token-store.ts").unwrap();
    let mut decorates: Vec<(&str, String, Option<&str>)> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Decorates)
        .map(|r| {
            let EdgeTarget::Unresolved(name) = &r.target else {
                panic!("Decorates target must be Unresolved");
            };
            (
                r.source_local_key.as_str(),
                name.clone(),
                r.reason.as_deref(),
            )
        })
        .collect();
    decorates.sort();

    let mut expected = vec![
        (
            "src/token-store.ts::TokenStore",
            "Injectable".to_string(),
            None,
        ),
        (
            "src/token-store.ts::TokenStore.token",
            "Input".to_string(),
            None,
        ),
        (
            "src/token-store.ts::TokenStore.onResize",
            "HostListener".to_string(),
            None,
        ),
        (
            "src/token-store.ts::TokenStore.constructor",
            "Inject".to_string(),
            Some("param:0"),
        ),
    ];
    expected.sort();

    assert_eq!(decorates, expected);
}
