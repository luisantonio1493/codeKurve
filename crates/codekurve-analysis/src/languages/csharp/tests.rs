use crate::ir::{EdgeTarget, ExtractedRelationship, ExtractedSymbol, FileAnalysis};
use crate::languages::{BASE_LIST_REASON, PROPERTY_TYPE_REASON};
use codekurve_core::error::Result;
use codekurve_core::{Confidence, LanguageId, RelationshipKind, SymbolKind, Visibility};

/// Test-only convenience: parses `source` the way `extract::analyze` does and
/// runs the analyzer on that tree.
fn analyze(source: &str, relative_path: &str) -> Result<FileAnalysis> {
    let tree = crate::languages::parse_tree(LanguageId::CSharp, relative_path, source)?;
    analyze_tree(source, &tree, relative_path)
}

use super::*;

fn symbols(source: &str) -> Vec<ExtractedSymbol> {
    analyze(source, "src/test.cs").unwrap().symbols
}

fn find<'a>(syms: &'a [ExtractedSymbol], name: &str) -> &'a ExtractedSymbol {
    syms.iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no symbol named {name}"))
}

/// Spec scenario "File-scoped namespace".
#[test]
fn file_scoped_namespace() {
    let syms = symbols("namespace Acme.Billing;\npublic class Invoice {}\n");
    let ns = find(&syms, "Acme.Billing");
    assert_eq!(ns.kind, SymbolKind::Namespace);
    let invoice = find(&syms, "Invoice");
    assert_eq!(invoice.qualified_name, "src/test.cs::Acme.Billing.Invoice");
}

/// Spec scenario "Block-scoped namespace with nested class".
#[test]
fn block_namespace_with_nested_class() {
    let source = "namespace Acme.Billing {\n  public class Invoice {\n    private class LineItem {}\n  }\n}\n";
    let syms = symbols(source);
    let invoice = find(&syms, "Invoice");
    let line_item = find(&syms, "LineItem");
    assert_eq!(line_item.parent.as_deref(), Some("Invoice"));
    assert_eq!(
        line_item.qualified_name,
        "src/test.cs::Acme.Billing.Invoice.LineItem"
    );
    assert_eq!(invoice.parent.as_deref(), Some("Acme.Billing"));
}

/// Spec scenario "Enum members index as Field".
#[test]
fn enum_members_index_as_field() {
    let syms = symbols("public enum Status { Draft, Sent, Paid }\n");
    let status = find(&syms, "Status");
    assert_eq!(status.kind, SymbolKind::Enum);
    for member in ["Draft", "Sent", "Paid"] {
        let sym = find(&syms, member);
        assert_eq!(sym.kind, SymbolKind::Field);
        assert_eq!(sym.parent.as_deref(), Some("Status"));
    }
}

/// Spec scenario "Constructor, method, property, and field are all
/// indexed".
#[test]
fn constructor_method_property_field_all_indexed() {
    let source = r#"
public class Widget {
    public Widget() {}
    public void Run() {}
    public int Count { get; set; }
    private string _name;
}
"#;
    let syms = symbols(source);
    assert!(syms
        .iter()
        .any(|s| s.name == "Widget" && s.kind == SymbolKind::Constructor));
    assert_eq!(find(&syms, "Run").kind, SymbolKind::Method);
    assert_eq!(find(&syms, "Count").kind, SymbolKind::Property);
    assert_eq!(find(&syms, "_name").kind, SymbolKind::Field);

    let analysis = analyze(source, "src/test.cs").unwrap();
    let contains_count = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Contains)
        .count();
    assert_eq!(contains_count, 4);
}

/// all six visibility levels, including both compounds.
#[test]
fn visibility_matrix_all_six_levels() {
    let source = r#"
public class Widget {
    public int A;
    protected int B;
    internal int C;
    private int D;
    protected internal int E;
    private protected int F;
}
"#;
    let syms = symbols(source);
    assert_eq!(find(&syms, "A").visibility, Visibility::Public);
    assert_eq!(find(&syms, "B").visibility, Visibility::Protected);
    assert_eq!(find(&syms, "C").visibility, Visibility::Internal);
    assert_eq!(find(&syms, "D").visibility, Visibility::Private);
    assert_eq!(find(&syms, "E").visibility, Visibility::ProtectedInternal);
    assert_eq!(find(&syms, "F").visibility, Visibility::PrivateProtected);
}

/// A member with no written modifier gets `Visibility::Default`, not a
/// guessed C#-implicit default.
#[test]
fn no_modifier_is_default_visibility() {
    let syms = symbols("public class Widget {\n  int _n;\n}\n");
    assert_eq!(find(&syms, "_n").visibility, Visibility::Default);
}

/// `record`/`record class` → `Class` + `is_record`; `record
/// struct` → `Struct` + `is_record`.
#[test]
fn records_map_to_class_or_struct_with_is_record() {
    let syms = symbols(
            "public record class Foo(int X);\npublic record struct Bar(int Y);\npublic record Baz(int Z);\n",
        );
    let foo = find(&syms, "Foo");
    assert_eq!(foo.kind, SymbolKind::Class);
    assert!(foo.is_record);
    let bar = find(&syms, "Bar");
    assert_eq!(bar.kind, SymbolKind::Struct);
    assert!(bar.is_record);
    let baz = find(&syms, "Baz");
    assert_eq!(baz.kind, SymbolKind::Class);
    assert!(baz.is_record);

    let widget = symbols("public class Widget {}\n");
    assert!(!find(&widget, "Widget").is_record);
}

/// generic class with a `where` constraint — fingerprint
/// contains the type param name and the constraint text, no edge
/// created.
#[test]
fn generic_constraint_recorded_in_fingerprint_no_edge() {
    let source = "public class Repository<T> where T : IComparable {}\n";
    let analysis = analyze(source, "src/test.cs").unwrap();
    let repo = find(&analysis.symbols, "Repository");
    assert!(repo.signature_fingerprint.contains('T'));
    assert!(repo.signature_fingerprint.contains("IComparable"));
    assert!(analysis
        .relationships
        .iter()
        .all(|r| r.kind != RelationshipKind::UsesType));
}

/// two `partial class Widget` fragments in one file get
/// distinct ordinals and distinct local keys; each keeps its own
/// members.
#[test]
fn partial_fragments_in_one_file_get_distinct_ordinals() {
    let source = "partial class Widget {\n  public void A() {}\n}\npartial class Widget {\n  public void B() {}\n}\n";
    let analysis = analyze(source, "src/test.cs").unwrap();
    let widgets: Vec<&ExtractedSymbol> = analysis
        .symbols
        .iter()
        .filter(|s| s.name == "Widget")
        .collect();
    assert_eq!(widgets.len(), 2);
    assert!(widgets.iter().all(|w| w.is_partial));
    assert_eq!(widgets[0].partial_ordinal, Some(0));
    assert_eq!(widgets[1].partial_ordinal, Some(1));
    assert_ne!(widgets[0].local_key, widgets[1].local_key);
    assert_eq!(widgets[0].qualified_name, widgets[1].qualified_name);

    // Each fragment's own member is `Contains`-linked to its own
    // fragment, not the other one.
    let a_contains = analysis
        .relationships
        .iter()
        .find(|r| r.target == EdgeTarget::Local(find(&analysis.symbols, "A").local_key.clone()))
        .unwrap();
    assert_eq!(a_contains.source_local_key, widgets[0].local_key);
    let b_contains = analysis
        .relationships
        .iter()
        .find(|r| r.target == EdgeTarget::Local(find(&analysis.symbols, "B").local_key.clone()))
        .unwrap();
    assert_eq!(b_contains.source_local_key, widgets[1].local_key);
}

/// Non-partial types get no ordinal at all.
#[test]
fn non_partial_type_has_no_ordinal() {
    let syms = symbols("public class Widget {}\n");
    assert_eq!(find(&syms, "Widget").partial_ordinal, None);
}

fn relationships(source: &str) -> Vec<ExtractedRelationship> {
    analyze(source, "src/test.cs").unwrap().relationships
}

/// plain/`static`/alias `using` forms each produce an
/// `Imports` edge with the correct `reason`.
#[test]
fn using_directive_forms_produce_imports_with_reason() {
    let rels = relationships(
            "using System.Collections.Generic;\nusing static System.Console;\nusing Alias = System.Collections.Generic.List<int>;\n",
        );
    let imports: Vec<&ExtractedRelationship> = rels
        .iter()
        .filter(|r| r.kind == RelationshipKind::Imports)
        .collect();
    assert_eq!(imports.len(), 3);

    let plain = imports
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("System.Collections.Generic".to_string()))
        .unwrap();
    assert_eq!(plain.reason, None);

    let static_import = imports
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("System.Console".to_string()))
        .unwrap();
    assert_eq!(static_import.reason.as_deref(), Some("static"));

    let alias_import = imports
        .iter()
        .find(|r| {
            r.target == EdgeTarget::Unresolved("System.Collections.Generic.List<int>".to_string())
        })
        .unwrap();
    assert_eq!(alias_import.reason.as_deref(), Some("alias:Alias"));
}

/// `global using X.Y;` — the `global` prefix is ignored, still an
/// `Imports` edge with `reason: None`.
#[test]
fn global_using_prefix_is_ignored() {
    let rels = relationships("global using System.Linq;\n");
    let import = rels
        .iter()
        .find(|r| r.kind == RelationshipKind::Imports)
        .unwrap();
    assert_eq!(
        import.target,
        EdgeTarget::Unresolved("System.Linq".to_string())
    );
    assert_eq!(import.reason, None);
}

/// `public class Invoice : BillingDocument, IBillable,
/// IAuditable` emits three independent pending base-list references,
/// each `Unresolved` + `UsesType` + `BASE_LIST_REASON` — never routed
/// through `resolve_pending`, never guessed as `Inherits`/`Implements`
/// here.
#[test]
fn base_list_emits_one_pending_reference_per_entry() {
    let rels = relationships("public class Invoice : BillingDocument, IBillable, IAuditable {}\n");
    let bases: Vec<&ExtractedRelationship> = rels
        .iter()
        .filter(|r| r.kind == RelationshipKind::UsesType)
        .collect();
    assert_eq!(bases.len(), 3);
    for base in &bases {
        assert_eq!(base.confidence, Confidence::Unresolved);
        assert_eq!(base.reason.as_deref(), Some(BASE_LIST_REASON));
    }
    let targets: Vec<String> = bases
        .iter()
        .map(|r| match &r.target {
            EdgeTarget::Unresolved(name) => name.clone(),
            other => panic!("expected Unresolved target, got {other:?}"),
        })
        .collect();
    assert!(targets.contains(&"BillingDocument".to_string()));
    assert!(targets.contains(&"IBillable".to_string()));
    assert!(targets.contains(&"IAuditable".to_string()));
}

/// Nav-property support: a scalar nav-property (`HealthCareEntity`), a
/// collection nav-property (`ICollection<ClaimHeader>` — unwraps to the
/// type argument), a nullable scalar field (`int?` — unwraps and is then
/// filtered as a builtin), and a plain builtin property (`string`) all
/// declared on the same class. Only the two entity-shaped types should
/// produce a `PROPERTY_TYPE_REASON`-tagged `UsesType` edge.
#[test]
fn property_and_field_declared_types_emit_nav_property_edges() {
    let source = r#"
public class HealthCareGroupAssociation {
    public HealthCareEntity HealthCareEntity { get; set; }
    public ICollection<ClaimHeader> ClaimHeaders { get; set; }
    public string Name { get; set; }
    private int? _count;
}
"#;
    let rels = relationships(source);
    let nav_edges: Vec<&ExtractedRelationship> = rels
        .iter()
        .filter(|r| {
            r.kind == RelationshipKind::UsesType
                && r.reason.as_deref() == Some(PROPERTY_TYPE_REASON)
        })
        .collect();
    let targets: Vec<String> = nav_edges
        .iter()
        .map(|r| match &r.target {
            EdgeTarget::Unresolved(name) => name.clone(),
            other => panic!("expected Unresolved target, got {other:?}"),
        })
        .collect();
    assert_eq!(
        targets.len(),
        2,
        "expected exactly 2 nav-property edges: {targets:?}"
    );
    assert!(targets.contains(&"HealthCareEntity".to_string()));
    assert!(targets.contains(&"ClaimHeader".to_string()));
    for edge in &nav_edges {
        assert_eq!(edge.confidence, Confidence::Unresolved);
    }
}

/// direct invocation resolves to a same-file `Calls` edge;
/// `new Foo()` resolves to a same-file `Constructs` edge; target-typed
/// `new()` emits an unresolved `Constructs` edge with an explicit reason.
#[test]
fn calls_constructs_and_target_typed_new() {
    let source = r#"
public class Foo {}
public class Widget {
    public void Run() {
        Helper();
        var a = new Foo();
        Foo b = new();
    }
    private void Helper() {}
}
"#;
    let analysis = analyze(source, "src/test.cs").unwrap();

    let call = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::Calls)
        .unwrap();
    assert_eq!(
        call.target,
        EdgeTarget::Local(find(&analysis.symbols, "Helper").local_key.clone())
    );
    assert_eq!(call.confidence, Confidence::Exact);

    let constructs: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Constructs)
        .collect();
    assert_eq!(constructs.len(), 2);

    let resolved_construct = constructs
        .iter()
        .find(|r| r.target == EdgeTarget::Local(find(&analysis.symbols, "Foo").local_key.clone()))
        .expect("new Foo() resolves to the same-file Foo class");
    assert_eq!(resolved_construct.confidence, Confidence::Exact);

    let unresolved_construct = constructs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved(String::new()))
        .expect("target-typed new() emits an unresolved Constructs edge");
    assert_eq!(
        unresolved_construct.reason.as_deref(),
        Some(TARGET_TYPED_NEW_REASON)
    );
}

/// EF Core's dominant access pattern — `_context.Entities.Where(...)` —
/// emits a `Reads` edge for the inner `member_access_expression`
/// (`_context.Entities`, resolving to the same-file `Entities` field)
/// without also emitting one for the outer `.Where(...)` callee, which
/// stays a plain `Calls` edge (`Where` itself is unresolved — no
/// same-file method by that name).
#[test]
fn linq_member_access_on_a_field_emits_reads_not_a_second_call_target() {
    let source = r#"
public class Repo {
    private DbSet<Entity> Entities;
    public void Query() {
        var found = _context.Entities.Where(x => x.Id == 1).FirstOrDefault();
    }
}
"#;
    let analysis = analyze(source, "src/test.cs").unwrap();
    let entities = find(&analysis.symbols, "Entities");

    // The lambda body's `x.Id` is also a plain member read (unresolved —
    // `x` isn't a same-file symbol), which is fine: a noisy low-value
    // extra hit beats silently missing the `Entities` access.
    let entities_read = analysis
        .relationships
        .iter()
        .find(|r| {
            r.kind == RelationshipKind::Reads
                && r.target == EdgeTarget::Local(entities.local_key.clone())
        })
        .expect("_context.Entities resolves to a Reads edge on the same-file field");
    assert_eq!(entities_read.confidence, Confidence::Exact);

    let call_targets: Vec<&EdgeTarget> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Calls)
        .map(|r| &r.target)
        .collect();
    assert!(
        call_targets.contains(&&EdgeTarget::Unresolved("Where".to_string())),
        "`.Where(...)` still emits a Calls edge: {call_targets:?}"
    );
}

/// attributes on a declaration produce `Decorates` edges whose
/// target text is the attribute name as written and whose span covers
/// only the attribute, not the declaration; `[HttpGet]` is recorded
/// literally with no framework semantics inferred (same path as
/// `[Serializable]`/a custom attribute).
#[test]
fn attributes_produce_decorates_with_own_span() {
    let source = "[Serializable]\n[HttpGet]\npublic class Widget {}\n";
    let analysis = analyze(source, "src/test.cs").unwrap();
    let widget = find(&analysis.symbols, "Widget");

    let decorates: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Decorates)
        .collect();
    assert_eq!(decorates.len(), 2);

    let serializable = decorates
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("Serializable".to_string()))
        .unwrap();
    assert_eq!(serializable.source_local_key, widget.local_key);
    // The attribute's own span covers only `[Serializable]`, not the
    // whole (much larger) class declaration.
    assert!(
        serializable.span.end_byte - serializable.span.start_byte
            < widget.span.end_byte - widget.span.start_byte
    );

    let http_get = decorates
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("HttpGet".to_string()))
        .unwrap();
    assert_eq!(http_get.source_local_key, widget.local_key);
}

/// Attributes on a method, and on every declarator of a multi-name field
/// declaration, still produce one `Decorates` edge per declaration/name.
#[test]
fn attributes_on_method_and_field_declarators() {
    let source = r#"
public class Widget {
    [Obsolete]
    public void Run() {}

    [Required]
    public int A, B;
}
"#;
    let analysis = analyze(source, "src/test.cs").unwrap();
    let run = find(&analysis.symbols, "Run");
    let a = find(&analysis.symbols, "A");
    let b = find(&analysis.symbols, "B");

    let decorates: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Decorates)
        .collect();
    assert_eq!(decorates.len(), 3);
    assert!(decorates
        .iter()
        .any(|r| r.source_local_key == run.local_key));
    assert!(decorates.iter().any(|r| r.source_local_key == a.local_key));
    assert!(decorates.iter().any(|r| r.source_local_key == b.local_key));
}
