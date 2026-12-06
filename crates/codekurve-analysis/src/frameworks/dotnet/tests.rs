use crate::ir::{EdgeTarget, ExtractedRelationship, FileAnalysis};
use codekurve_core::{Confidence, FrameworkRole, LanguageId, Provenance, RelationshipKind};

use crate::extract;

fn analyze(source: &str) -> FileAnalysis {
    extract::analyze(
        source,
        LanguageId::CSharp,
        "src/Controllers/InvoiceController.cs",
    )
    .unwrap()
}

fn roles_of<'a>(analysis: &'a FileAnalysis, name: &str) -> &'a [FrameworkRole] {
    &analysis
        .symbols
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no symbol named {name}"))
        .roles
}

#[test]
fn api_controller_route_and_httpget_join_class_and_method_templates() {
    let source = r#"
[ApiController]
[Route("api/invoices")]
public class InvoiceController : ControllerBase
{
    [HttpGet("{id}")]
    public IActionResult GetById(int id) => Ok();
}
"#;
    let analysis = analyze(source);

    assert_eq!(
        roles_of(&analysis, "InvoiceController"),
        &[FrameworkRole::Controller]
    );
    assert_eq!(roles_of(&analysis, "GetById"), &[FrameworkRole::Route]);

    let route = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::HandlesRoute)
        .expect("expected a HandlesRoute edge");
    assert_eq!(
        route.target,
        EdgeTarget::External("GET api/invoices/{id}".to_string())
    );
    assert_eq!(route.reason.as_deref(), Some("route:GET api/invoices/{id}"));
    assert_eq!(route.provenance, Provenance::Heuristic);
}

#[test]
fn controller_named_class_without_api_controller_still_tagged_by_http_member() {
    let source = r#"
public class InvoiceController
{
    [HttpGet("api/invoices")]
    public IActionResult List() => Ok();
}
"#;
    let analysis = analyze(source);
    assert_eq!(
        roles_of(&analysis, "InvoiceController"),
        &[FrameworkRole::Controller]
    );
}

#[test]
fn controller_named_class_with_no_routing_attribute_gets_no_role() {
    let source = r#"
public class InvoiceController
{
    public void DoWork() {}
}
"#;
    let analysis = analyze(source);
    assert!(roles_of(&analysis, "InvoiceController").is_empty());
}

#[test]
fn azure_function_and_each_trigger_attribute_produce_triggers_edges() {
    let source = r#"
public class InvoiceFunctions
{
    [Function("GetInvoice")]
    public IActionResult Run(
        [HttpTrigger(AuthorizationLevel.Function, "get", Route = "invoices/{id}")] HttpRequest req,
        [QueueTrigger("invoices-queue")] string message)
    {
        return null;
    }
}
"#;
    let analysis = analyze(source);
    assert_eq!(roles_of(&analysis, "Run"), &[FrameworkRole::Route]);

    let triggers: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| r.kind == RelationshipKind::Triggers)
        .collect();
    assert_eq!(triggers.len(), 2);

    let http_trigger = triggers
        .iter()
        .find(|r| r.target == EdgeTarget::External("HttpTrigger".to_string()))
        .expect("expected an HttpTrigger edge");
    // First *string-literal* argument in source order — `AuthorizationLevel.Function` is
    // not a string literal so it's skipped, leaving `"get"` as the first one.
    assert_eq!(http_trigger.reason.as_deref(), Some("trigger:get"));

    let queue_trigger = triggers
        .iter()
        .find(|r| r.target == EdgeTarget::External("QueueTrigger".to_string()))
        .expect("expected a QueueTrigger edge");
    assert_eq!(
        queue_trigger.reason.as_deref(),
        Some("trigger:invoices-queue")
    );

    for edge in &triggers {
        assert_eq!(edge.provenance, Provenance::Heuristic);
    }
}

#[test]
fn route_target_is_external_not_a_synthetic_symbol() {
    let source = r#"
[ApiController]
public class InvoiceController
{
    [HttpGet("api/invoices")]
    public IActionResult List() => Ok();
}
"#;
    let analysis = analyze(source);
    let route = analysis
        .relationships
        .iter()
        .find(|r| r.kind == RelationshipKind::HandlesRoute)
        .unwrap();
    assert!(matches!(route.target, EdgeTarget::External(_)));
}

#[test]
fn every_dotnet_attribute_driven_edge_is_heuristic_never_extracted_or_resolved() {
    let source = r#"
[ApiController]
[Route("api/invoices")]
public class InvoiceController : ControllerBase
{
    [HttpGet("{id}")]
    public IActionResult GetById(int id) => Ok();
}

public class InvoiceFunctions
{
    [Function("GetInvoice")]
    public IActionResult Run([HttpTrigger(AuthorizationLevel.Function, "get")] HttpRequest req)
    {
        return null;
    }
}
"#;
    let analysis = analyze(source);
    let framework_edges: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| {
            matches!(
                r.kind,
                RelationshipKind::HandlesRoute | RelationshipKind::Triggers
            )
        })
        .collect();
    assert!(!framework_edges.is_empty());
    for edge in framework_edges {
        assert_eq!(edge.provenance, Provenance::Heuristic);
        assert_ne!(edge.provenance, Provenance::Extracted);
        assert_ne!(edge.provenance, Provenance::Resolved);
    }
}

// ==================== call-driven + EF Core ====================

fn analyze_program(source: &str) -> FileAnalysis {
    extract::analyze(source, LanguageId::CSharp, "src/Program.cs").unwrap()
}

fn call_driven_rel(analysis: &FileAnalysis, kind: RelationshipKind) -> Vec<&ExtractedRelationship> {
    analysis
        .relationships
        .iter()
        .filter(|r| r.kind == kind)
        .collect()
}

#[test]
fn map_get_with_literal_template_and_handler_produces_two_handles_route_edges() {
    let source = r#"
var app = WebApplication.Create();
app.MapGet("/invoices/{id}", GetInvoice);
"#;
    let analysis = analyze_program(source);
    let routes = call_driven_rel(&analysis, RelationshipKind::HandlesRoute);
    assert_eq!(routes.len(), 2);

    let template_edge = routes
        .iter()
        .find(|r| matches!(&r.target, EdgeTarget::External(t) if t == "GET /invoices/{id}"))
        .expect("expected the External route-template edge");
    assert_eq!(
        template_edge.reason.as_deref(),
        Some("route:GET /invoices/{id}")
    );
    assert_eq!(template_edge.confidence, Confidence::High);

    let handler_edge = routes
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("GetInvoice".to_string()))
        .expect("expected the Unresolved handler edge");
    assert_eq!(
        handler_edge.reason.as_deref(),
        Some("route:GET /invoices/{id}")
    );
}

#[test]
fn map_get_without_a_literal_first_argument_produces_no_edge() {
    let source = r#"
var app = WebApplication.Create();
string template = "/invoices/{id}";
app.MapGet(template, GetInvoice);
"#;
    let analysis = analyze_program(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::HandlesRoute).is_empty());
}

#[test]
fn map_group_chained_on_the_same_statement_prefixes_the_joined_path() {
    let source = r#"
var app = WebApplication.Create();
app.MapGroup("api").MapGet("/users", GetUsers);
"#;
    let analysis = analyze_program(source);
    let routes = call_driven_rel(&analysis, RelationshipKind::HandlesRoute);
    let template_edge = routes
        .iter()
        .find(|r| matches!(&r.target, EdgeTarget::External(_)))
        .expect("expected the External route-template edge");
    assert_eq!(
        template_edge.target,
        EdgeTarget::External("GET api/users".to_string())
    );
}

#[test]
fn map_group_held_in_a_variable_is_the_published_limitation_no_prefix() {
    let source = r#"
var app = WebApplication.Create();
var api = app.MapGroup("api");
api.MapGet("/users", GetUsers);
"#;
    let analysis = analyze_program(source);
    let routes = call_driven_rel(&analysis, RelationshipKind::HandlesRoute);
    let template_edge = routes
        .iter()
        .find(|r| matches!(&r.target, EdgeTarget::External(_)))
        .expect("expected the External route-template edge");
    // No prefix applied — `api` is a plain identifier receiver, not the
    // `MapGroup(...)` invocation itself.
    assert_eq!(
        template_edge.target,
        EdgeTarget::External("GET /users".to_string())
    );
}

#[test]
fn add_scoped_with_two_type_arguments_produces_paired_registered_as_edges_at_high() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddScoped<IInvoiceRepository, InvoiceRepository>();
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 2);

    let impl_edge = regs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("InvoiceRepository".to_string()))
        .expect("expected the impl edge");
    assert_eq!(
        impl_edge.reason.as_deref(),
        Some("lifetime:scoped;role:impl;service:IInvoiceRepository")
    );
    assert_eq!(impl_edge.confidence, Confidence::High);

    let service_edge = regs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("IInvoiceRepository".to_string()))
        .expect("expected the service edge");
    assert_eq!(
        service_edge.reason.as_deref(),
        Some("lifetime:scoped;role:service;impl:InvoiceRepository")
    );
    assert_eq!(service_edge.confidence, Confidence::High);
}

#[test]
fn add_scoped_with_one_type_argument_produces_the_same_pair_at_low() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddScoped<InvoiceService>();
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 2);
    for edge in regs {
        assert_eq!(
            edge.target,
            EdgeTarget::Unresolved("InvoiceService".to_string())
        );
        assert_eq!(edge.confidence, Confidence::Low);
    }
}

#[test]
fn add_singleton_typeof_pair_produces_the_same_pair_at_low() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddSingleton(typeof(IFoo), typeof(Foo));
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 2);
    for edge in &regs {
        assert_eq!(edge.confidence, Confidence::Low);
    }
    assert!(regs
        .iter()
        .any(|r| r.target == EdgeTarget::Unresolved("Foo".to_string())));
    assert!(regs
        .iter()
        .any(|r| r.target == EdgeTarget::Unresolved("IFoo".to_string())));
}

#[test]
fn add_with_zero_type_arguments_and_no_typeof_shape_produces_no_edge() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddScoped();
"#;
    let analysis = analyze_program(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::RegisteredAs).is_empty());
}

// --- middleware ------------------------------------------------

#[test]
fn use_middleware_generic_and_closed_list_use_call_produce_registered_as() {
    let source = r#"
var app = WebApplication.Create();
app.UseMiddleware<RequestLoggingMiddleware>();
app.UseCors();
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 2);
    assert!(regs.iter().any(|r| r.target
        == EdgeTarget::Unresolved("RequestLoggingMiddleware".to_string())
        && r.reason.as_deref() == Some("key:middleware")));
    assert!(regs
        .iter()
        .any(|r| r.target == EdgeTarget::Unresolved("Cors".to_string())
            && r.reason.as_deref() == Some("key:middleware")));
}

// --- typed / bare feature registrations ----------------------------------

#[test]
fn typed_feature_add_call_registers_its_type_argument() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddDbContextFactory<TodoDbContext>();
builder.Services.AddHostedService<CleanupWorker>();
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 2);

    let db = regs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("TodoDbContext".to_string()))
        .expect("expected the AddDbContextFactory edge");
    assert_eq!(
        db.reason.as_deref(),
        Some("key:feature:AddDbContextFactory")
    );
    assert_eq!(db.confidence, Confidence::High);
    assert_eq!(db.provenance, Provenance::Heuristic);

    let worker = regs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("CleanupWorker".to_string()))
        .expect("expected the AddHostedService edge");
    assert_eq!(
        worker.reason.as_deref(),
        Some("key:feature:AddHostedService")
    );
    assert_eq!(worker.confidence, Confidence::High);
}

/// The classic (pre-minimal-API) host builder, still in production. Taken
/// from a real 350-file ASP.NET Core app: `UseStartup<Startup>` names a
/// project class exactly like the `Add*` typed registrations do, and
/// `UseMvc`/`AddMvcCore` are that app's pipeline, invisible to a catalogue
/// surveyed only from minimal-API code.
#[test]
fn classic_host_builder_registrations_are_recognized() {
    let source = r#"
public class Program {
    public static void Main(string[] args) {
        WebHost.CreateDefaultBuilder(args).UseStartup<Startup>().Build().Run();
    }
}
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    let startup = regs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("Startup".to_string()))
        .expect("expected the UseStartup edge");
    assert_eq!(startup.reason.as_deref(), Some("key:feature:UseStartup"));
    assert_eq!(startup.confidence, Confidence::High);
    assert_eq!(startup.provenance, Provenance::Heuristic);

    // `UseMvc`/`AddMvcCore` are middleware/bare-feature shapes: recognized,
    // but their target is a framework feature, not a project type.
    let classic = analyze_program(
        r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddMvcCore();
app.UseMvc();
"#,
    );
    let names: Vec<_> = call_driven_rel(&classic, RelationshipKind::RegisteredAs)
        .iter()
        .map(|r| r.target.clone())
        .collect();
    assert!(names.contains(&EdgeTarget::Unresolved("MvcCore".to_string())));
    assert!(names.contains(&EdgeTarget::Unresolved("Mvc".to_string())));
}

#[test]
fn typed_feature_add_call_without_a_type_argument_produces_no_edge() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddHttpClient();
builder.Services.AddDbContext(options => options.UseSqlServer(cs));
"#;
    let analysis = analyze_program(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::RegisteredAs).is_empty());
}

#[test]
fn bare_feature_add_call_registers_the_feature_name() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddOpenApi();
builder.Services.AddProblemDetails();
"#;
    let analysis = analyze_program(source);
    let regs = call_driven_rel(&analysis, RelationshipKind::RegisteredAs);
    assert_eq!(regs.len(), 2);

    let open_api = regs
        .iter()
        .find(|r| r.target == EdgeTarget::Unresolved("OpenApi".to_string()))
        .expect("expected the AddOpenApi edge");
    assert_eq!(open_api.reason.as_deref(), Some("key:feature:AddOpenApi"));
    assert_eq!(open_api.confidence, Confidence::High);
    assert_eq!(open_api.provenance, Provenance::Heuristic);

    assert!(regs.iter().any(
        |r| r.target == EdgeTarget::Unresolved("ProblemDetails".to_string())
            && r.reason.as_deref() == Some("key:feature:AddProblemDetails")
    ));
}

/// exact-name rule, proven negatively: EF migration/model-builder
/// calls and `DateTime` arithmetic all match a naive `.Add*(`/`.Use*(`
/// regex but are not registrations, so none of them is in either closed
/// list and none produces an edge.
#[test]
fn non_registration_add_and_use_calls_produce_no_edge() {
    let source = r#"
public class Migration
{
    public void Up(MigrationBuilder migrationBuilder, ModelBuilder modelBuilder)
    {
        migrationBuilder.AddColumn<string>("Title", "Todos");
        migrationBuilder.AddForeignKey("FK_Todo_User", "Todos", "UserId");
        modelBuilder.Entity<Todo>().Property(t => t.Id).UseIdentityColumn();
        modelBuilder.HasAnnotation("Relational:Collation", "x").AddAnnotation("a", "b");
        var later = DateTime.UtcNow.AddTicks(5);
        options.UseInMemoryDatabase("todos");
        options.UseSqlServer(connectionString);
        options.UseNpgsql(connectionString);
        options.UseSqlite(connectionString);
        options.AddPolicy("default", policy => policy.AllowAnyOrigin());
    }
}
"#;
    let analysis = analyze(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::RegisteredAs).is_empty());
}

#[test]
fn add_something_custom_not_in_the_closed_list_produces_no_edge() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddSomethingCustom<IFoo, Foo>();
"#;
    let analysis = analyze_program(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::RegisteredAs).is_empty());
}

#[test]
fn use_something_custom_not_in_the_closed_list_produces_no_edge() {
    let source = r#"
var app = WebApplication.Create();
app.UseSomethingCustom();
"#;
    let analysis = analyze_program(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::RegisteredAs).is_empty());
}

#[test]
fn dbset_in_a_dbcontext_subclass_produces_a_persists_to_edge_from_class_and_member() {
    let source = r#"
public class AppDbContext : DbContext
{
    public DbSet<Invoice> Invoices { get; set; }
}
"#;
    let analysis = analyze(source);
    let edges = call_driven_rel(&analysis, RelationshipKind::PersistsTo);
    // One edge from the declaring class (existing behavior) plus one
    // from the `Invoices` property itself — the second is what lets a
    // `Reads` edge onto `_context.Invoices` (property name != entity
    // name) still chain to the entity one more BFS hop.
    assert_eq!(edges.len(), 2);
    for edge in &edges {
        assert_eq!(edge.target, EdgeTarget::Unresolved("Invoice".to_string()));
        assert_eq!(edge.reason.as_deref(), Some("dbset:Invoices"));
        assert_eq!(edge.confidence, Confidence::High);
    }
    assert_ne!(edges[0].source_local_key, edges[1].source_local_key);
}

#[test]
fn dbset_outside_a_dbcontext_subclass_produces_no_edge() {
    let source = r#"
public class InvoiceRepository
{
    public DbSet<Invoice> Invoices { get; set; }
}
"#;
    let analysis = analyze(source);
    assert!(call_driven_rel(&analysis, RelationshipKind::PersistsTo).is_empty());
}

#[test]
fn non_dbset_generics_in_a_dbcontext_subclass_produce_no_edge() {
    let source = r#"
public class AppDbContext : DbContext
{
    public DbSet<Invoice> Invoices { get; set; }
    public List<Invoice> CachedInvoices { get; set; }
    public Task<Invoice> PendingInvoice { get; set; }
    public IQueryable<Invoice> QueryableInvoices { get; set; }
    public Dictionary<string, Invoice> InvoicesById { get; set; }
}
"#;
    let analysis = analyze(source);
    let edges = call_driven_rel(&analysis, RelationshipKind::PersistsTo);
    // Exactly the one `DbSet<Invoice>` member — every other generic
    // shape
    // is left alone, per exact bound. Two edges for that one
    // member: class-sourced and property-sourced.
    assert_eq!(edges.len(), 2);
    for edge in &edges {
        assert_eq!(edge.reason.as_deref(), Some("dbset:Invoices"));
    }
}

#[test]
fn every_dotnet_call_driven_and_efcore_edge_is_heuristic_never_extracted_or_resolved() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddScoped<IInvoiceRepository, InvoiceRepository>();
builder.Services.AddDbContext<AppDbContext>();
builder.Services.AddOpenApi();
var app = builder.Build();
app.UseMiddleware<RequestLoggingMiddleware>();
app.MapGet("/invoices/{id}", GetInvoice);

public class AppDbContext : DbContext
{
    public DbSet<Invoice> Invoices { get; set; }
}
"#;
    let analysis = analyze_program(source);
    let framework_edges: Vec<&ExtractedRelationship> = analysis
        .relationships
        .iter()
        .filter(|r| {
            matches!(
                r.kind,
                RelationshipKind::HandlesRoute
                    | RelationshipKind::RegisteredAs
                    | RelationshipKind::PersistsTo
            )
        })
        .collect();
    assert!(!framework_edges.is_empty());
    for edge in framework_edges {
        assert_eq!(edge.provenance, Provenance::Heuristic);
        assert_ne!(edge.provenance, Provenance::Extracted);
        assert_ne!(edge.provenance, Provenance::Resolved);
    }
}

#[test]
fn runtime_harness_program_cs_map_add_dbset_trio() {
    let source = r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddScoped<IInvoiceRepository, InvoiceRepository>();
var app = builder.Build();
app.MapGet("/invoices/{id}", GetInvoice);

public class AppDbContext : DbContext
{
    public DbSet<Invoice> Invoices { get; set; }
}
"#;
    let analysis = analyze_program(source);
    assert!(!call_driven_rel(&analysis, RelationshipKind::RegisteredAs).is_empty());
    assert!(!call_driven_rel(&analysis, RelationshipKind::HandlesRoute).is_empty());
    assert!(!call_driven_rel(&analysis, RelationshipKind::PersistsTo).is_empty());
}
