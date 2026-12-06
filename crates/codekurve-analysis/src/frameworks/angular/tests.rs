use crate::ir::EdgeTarget;
use crate::ir::ExtractedRelationship;
use codekurve_core::{Confidence, FrameworkRole, Provenance, RelationshipKind, SymbolKind};

use super::*;
use crate::extract;
use crate::resolve;
use codekurve_core::LanguageId;

fn rel(analysis: &FileAnalysis, kind: RelationshipKind) -> Vec<&ExtractedRelationship> {
    analysis
        .relationships
        .iter()
        .filter(|r| r.kind == kind)
        .collect()
}

// --- role tagging -------------------------------------------

#[test]
fn component_decorator_tags_component_role() {
    let analysis = extract::analyze(
        "@Component({ selector: 'app-x' })\nexport class Widget {}",
        LanguageId::TypeScript,
        "src/widget.ts",
    )
    .unwrap();
    let sym = analysis
        .symbols
        .iter()
        .find(|s| s.name == "Widget")
        .unwrap();
    assert_eq!(sym.roles, vec![FrameworkRole::Component]);
}

#[test]
fn directive_and_pipe_tag_decorator_role() {
    for (decorator, name) in [
        ("@Directive({})", "HighlightDirective"),
        ("@Pipe({})", "TruncatePipe"),
    ] {
        let source = format!("{decorator}\nexport class {name} {{}}");
        let analysis = extract::analyze(&source, LanguageId::TypeScript, "src/d.ts").unwrap();
        let sym = analysis.symbols.iter().find(|s| s.name == name).unwrap();
        assert_eq!(sym.roles, vec![FrameworkRole::Decorator]);
    }
}

#[test]
fn injectable_tags_service_role() {
    let analysis = extract::analyze(
        "@Injectable()\nexport class InvoiceApi {}",
        LanguageId::TypeScript,
        "src/api.ts",
    )
    .unwrap();
    let sym = analysis
        .symbols
        .iter()
        .find(|s| s.name == "InvoiceApi")
        .unwrap();
    assert_eq!(sym.roles, vec![FrameworkRole::Service]);
}

#[test]
fn injectable_with_repository_or_store_suffix_tags_both_roles() {
    for name in ["InvoiceRepository", "InvoiceStore"] {
        let source = format!("@Injectable()\nexport class {name} {{}}");
        let analysis = extract::analyze(&source, LanguageId::TypeScript, "src/repo.ts").unwrap();
        let sym = analysis.symbols.iter().find(|s| s.name == name).unwrap();
        // `FrameworkRole`'s declaration order (Service < Repository) is
        // what `roles.sort()` orders by.
        assert_eq!(
            sym.roles,
            vec![FrameworkRole::Service, FrameworkRole::Repository]
        );
    }
}

#[test]
fn combined_component_and_injectable_yields_both_roles() {
    let analysis = extract::analyze(
        "@Component({})\n@Injectable()\nexport class Weird {}",
        LanguageId::TypeScript,
        "src/weird.ts",
    )
    .unwrap();
    let sym = analysis.symbols.iter().find(|s| s.name == "Weird").unwrap();
    assert_eq!(
        sym.roles,
        vec![FrameworkRole::Service, FrameworkRole::Component]
    );
}

// --- DI ladder ----------------------------------------------

#[test]
fn di_ctor_param_with_explicit_type_on_di_host_produces_high_injects() {
    let source = r#"
@Injectable()
export class Logger {}

@Component({})
export class Widget {
  constructor(private logger: Logger) {}
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/widget.ts").unwrap();
    let edges = rel(&analysis, RelationshipKind::Injects);
    assert_eq!(edges.len(), 1);
    let edge = edges[0];
    assert_eq!(edge.source_local_key, "src/widget.ts::Widget");
    assert_eq!(edge.target, EdgeTarget::Unresolved("Logger".to_string()));
    assert_eq!(edge.provenance, Provenance::Heuristic);
    assert_eq!(edge.confidence, Confidence::High);
    assert_eq!(edge.reason.as_deref(), Some("di:ctor-param:0"));
}

#[test]
fn inject_fn_bare_identifier_in_di_host_produces_high_injects() {
    let source = r#"
@Injectable()
export class Logger {}

@Injectable()
export class Widget {
  private logger = inject(Logger);
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/w.ts").unwrap();
    let edges = rel(&analysis, RelationshipKind::Injects);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].reason.as_deref(), Some("di:inject-fn"));
    assert_eq!(edges[0].confidence, Confidence::High);
    assert_eq!(edges[0].provenance, Provenance::Heuristic);
}

#[test]
fn inject_token_decorator_overrides_type_at_medium_confidence() {
    let source = r#"
@Component({})
export class Widget {
  constructor(@Inject(APP_CONFIG) private config: Config) {}
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/w2.ts").unwrap();
    let edges = rel(&analysis, RelationshipKind::Injects);
    assert_eq!(edges.len(), 1);
    assert_eq!(
        edges[0].target,
        EdgeTarget::Unresolved("APP_CONFIG".to_string())
    );
    assert_eq!(edges[0].confidence, Confidence::Medium);
    assert_eq!(edges[0].reason.as_deref(), Some("di:token:0"));
}

#[test]
fn non_di_host_class_constructor_emits_nothing() {
    let source = r#"
@Injectable()
export class Logger {}

export class Plain {
  constructor(private logger: Logger) {}
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/plain.ts").unwrap();
    assert!(rel(&analysis, RelationshipKind::Injects).is_empty());
    assert!(analysis
        .unresolved
        .iter()
        .all(|u| u.source_local_key != "src/plain.ts::Plain"));
}

#[test]
fn every_di_no_edge_shape_emits_an_unresolved_reference_not_an_edge() {
    let source = r#"
@Injectable()
export class Widget {
  constructor(
    a,
    b: string,
    c: Foo | Bar,
    d: Array<Foo>,
    e: Date,
  ) {}
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/nodi.ts").unwrap();
    assert!(rel(&analysis, RelationshipKind::Injects).is_empty());
    let unresolved: Vec<_> = analysis
        .unresolved
        .iter()
        .filter(|u| u.relationship_kind == RelationshipKind::Injects)
        .collect();
    assert_eq!(unresolved.len(), 5);
}

#[test]
fn inject_with_non_identifier_argument_is_unresolved_not_an_edge() {
    let source = r#"
@Injectable()
export class Widget {
  private cfg = inject('token');
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/injnonid.ts").unwrap();
    assert!(rel(&analysis, RelationshipKind::Injects).is_empty());
    assert!(analysis
        .unresolved
        .iter()
        .any(|u| u.relationship_kind == RelationshipKind::Injects
            && u.reason.contains("di:inject-fn")));
}

#[test]
fn inject_token_decorator_with_non_identifier_token_is_unresolved() {
    let source = r#"
@Component({})
export class Widget {
  constructor(@Inject('literal-token') private config: Config) {}
}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/injliteral.ts").unwrap();
    assert!(rel(&analysis, RelationshipKind::Injects).is_empty());
    assert!(analysis.unresolved.iter().any(
        |u| u.relationship_kind == RelationshipKind::Injects && u.reason.contains("di:token:0")
    ));
}

// --- negative fixture ---------------------------------------

#[test]
fn negative_fixture_same_named_non_injectable_class_produces_two_low_edges_not_one_high() {
    let injectable_source = "@Injectable()\nexport class Foo {}";
    let plain_source = "export class Foo {}";
    let host_source = r#"
@Component({})
export class Widget {
  constructor(private foo: Foo) {}
}
"#;
    let mut files = vec![
        extract::analyze(
            injectable_source,
            LanguageId::TypeScript,
            "src/injectable-foo.ts",
        )
        .unwrap(),
        extract::analyze(plain_source, LanguageId::TypeScript, "src/plain-foo.ts").unwrap(),
        extract::analyze(host_source, LanguageId::TypeScript, "src/widget2.ts").unwrap(),
    ];
    resolve::resolve(&mut files, &Default::default());

    let widget = files.iter().find(|f| f.file == "src/widget2.ts").unwrap();
    let injects: Vec<_> = widget
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Injects)
        .collect();
    assert_eq!(
        injects.len(),
        2,
        "two same-named candidates must never collapse to one"
    );
    for edge in &injects {
        assert_eq!(edge.confidence, Confidence::Low);
        assert_eq!(edge.provenance, Provenance::Heuristic);
    }
}

// --- providers/imports/HTTP_INTERCEPTORS ----------------

#[test]
fn ng_module_providers_and_imports_produce_registered_as_edges() {
    let source = r#"
@NgModule({
  providers: [FooService, { provide: TOKEN, useClass: BarService }],
  imports: [SharedModule],
})
export class AppModule {}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/app.module.ts").unwrap();
    let regs = rel(&analysis, RelationshipKind::RegisteredAs);
    let providers: Vec<_> = regs
        .iter()
        .filter(|r| r.reason.as_deref() == Some("key:providers"))
        .collect();
    assert_eq!(providers.len(), 2);
    let imports: Vec<_> = regs
        .iter()
        .filter(|r| r.reason.as_deref() == Some("key:imports"))
        .collect();
    assert_eq!(imports.len(), 1);
    assert_eq!(
        imports[0].target,
        EdgeTarget::Unresolved("SharedModule".to_string())
    );
}

#[test]
fn http_interceptors_provider_resolves_to_use_class_with_dedicated_reason() {
    let source = r#"
@NgModule({
  providers: [
    { provide: HTTP_INTERCEPTORS, useClass: AuthInterceptor, multi: true },
  ],
})
export class AppModule {}
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/app2.module.ts").unwrap();
    let regs = rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 1);
    assert_eq!(
        regs[0].target,
        EdgeTarget::Unresolved("AuthInterceptor".to_string())
    );
    assert_eq!(
        regs[0].reason.as_deref(),
        Some("key:providers:HTTP_INTERCEPTORS")
    );
}

// --- routes array ---------------------------------------

#[test]
fn routes_array_with_guard_and_nested_children_produces_prefixed_edges() {
    let source = r#"
const routes: Routes = [
  {
    path: 'admin',
    canActivate: [AuthGuard],
    children: [
      { path: 'users', component: UsersComponent },
    ],
  },
];
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/app.routes.ts").unwrap();

    let handles = rel(&analysis, RelationshipKind::HandlesRoute);
    assert_eq!(handles.len(), 1);
    assert_eq!(
        handles[0].target,
        EdgeTarget::Unresolved("UsersComponent".to_string())
    );
    assert_eq!(handles[0].reason.as_deref(), Some("route:/admin/users"));
    assert_eq!(handles[0].source_local_key, "src/app.routes.ts::routes");

    let guards = rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(guards.len(), 1);
    assert_eq!(
        guards[0].target,
        EdgeTarget::Unresolved("AuthGuard".to_string())
    );
    assert_eq!(guards[0].reason.as_deref(), Some("key:canActivate"));

    let sym = analysis
        .symbols
        .iter()
        .find(|s| s.local_key == "src/app.routes.ts::routes")
        .unwrap();
    assert_eq!(sym.kind, SymbolKind::Variable);
}

#[test]
fn load_component_arrow_extracts_last_member_segment_at_medium_confidence() {
    let source = r#"
const routes: Routes = [
  { path: 'lazy', loadComponent: () => import('./lazy.component').then(m => m.LazyComponent) },
];
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/lazy.routes.ts").unwrap();
    let handles = rel(&analysis, RelationshipKind::HandlesRoute);
    assert_eq!(handles.len(), 1);
    assert_eq!(
        handles[0].target,
        EdgeTarget::Unresolved("LazyComponent".to_string())
    );
    assert_eq!(handles[0].confidence, Confidence::Medium);
    assert_eq!(handles[0].reason.as_deref(), Some("route:/lazy"));
}

#[test]
fn load_children_with_no_extractable_member_name_is_unresolved() {
    let source = r#"
const routes: Routes = [
  { path: 'admin', loadChildren: () => someDynamicThing() },
];
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/lc.routes.ts").unwrap();
    assert!(rel(&analysis, RelationshipKind::HandlesRoute).is_empty());
    assert!(analysis
        .unresolved
        .iter()
        .any(|u| u.target_text == "loadChildren"));
}

// --- provenance ----------------------------------------------

#[test]
fn every_angular_edge_is_heuristic_never_extracted_or_resolved() {
    let source = r#"
@Injectable()
export class Logger {}

@Component({ providers: [Logger], imports: [SharedModule] })
export class Widget {
  constructor(private logger: Logger) {}
}

const routes: Routes = [{ path: 'x', component: Widget, canActivate: [AuthGuard] }];
"#;
    let analysis = extract::analyze(source, LanguageId::TypeScript, "src/all.ts").unwrap();
    let framework_kinds = [
        RelationshipKind::Injects,
        RelationshipKind::RegisteredAs,
        RelationshipKind::HandlesRoute,
    ];
    let framework_edges: Vec<_> = analysis
        .relationships
        .iter()
        .filter(|r| framework_kinds.contains(&r.kind))
        .collect();
    assert!(!framework_edges.is_empty());
    for edge in framework_edges {
        assert_eq!(edge.provenance, Provenance::Heuristic);
        assert_ne!(edge.confidence, Confidence::Exact);
    }
}

// --- runtime harness ----------------------------------------

#[test]
fn runtime_harness_component_service_route_trio() {
    let component = "@Component({ selector: 'app-invoice', providers: [] })\nexport class InvoiceComponent {\n  constructor(private api: InvoiceApiService) {}\n}\n";
    let service = "@Injectable()\nexport class InvoiceApiService {}\n";
    let route_config =
        "const routes: Routes = [{ path: 'invoices', component: InvoiceComponent }];\n";

    let c = extract::analyze(
        component,
        LanguageId::TypeScript,
        "src/invoice.component.ts",
    )
    .unwrap();
    let s = extract::analyze(service, LanguageId::TypeScript, "src/invoice.service.ts").unwrap();
    let r = extract::analyze(route_config, LanguageId::TypeScript, "src/app.routes.ts").unwrap();

    assert!(
        c.symbols
            .iter()
            .any(|sym| sym.name == "InvoiceComponent"
                && sym.roles.contains(&FrameworkRole::Component))
    );
    assert!(s
        .symbols
        .iter()
        .any(|sym| sym.name == "InvoiceApiService" && sym.roles.contains(&FrameworkRole::Service)));
    assert!(c
        .relationships
        .iter()
        .any(|rel| rel.kind == RelationshipKind::Injects));
    assert!(r
        .relationships
        .iter()
        .any(|rel| rel.kind == RelationshipKind::HandlesRoute));
}
