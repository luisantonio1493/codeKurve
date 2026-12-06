//! Name tables the .NET catalogue matches call and attribute names against.

/// table: attribute name -> HTTP verb text.
pub(super) const HTTP_VERB_ATTRS: &[(&str, &str)] = &[
    ("HttpGet", "GET"),
    ("HttpPost", "POST"),
    ("HttpPut", "PUT"),
    ("HttpDelete", "DELETE"),
    ("HttpPatch", "PATCH"),
];

/// table: `Map*` verb -> HTTP verb text.
pub(super) const MAP_VERBS: &[(&str, &str)] = &[
    ("MapGet", "GET"),
    ("MapPost", "POST"),
    ("MapPut", "PUT"),
    ("MapDelete", "DELETE"),
    ("MapPatch", "PATCH"),
];

/// table: `Add*` lifetime-method name -> the lowercase word
/// that rides in `reason` (`"lifetime:scoped;..."`).
pub(super) const ADD_LIFETIMES: &[(&str, &str)] = &[
    ("AddScoped", "scoped"),
    ("AddTransient", "transient"),
    ("AddSingleton", "singleton"),
];

/// Closed exact-name list of ASP.NET Core / EF Core registrations whose
/// **type argument** names the registered type — the same evidence shape
/// `UseMiddleware<T>()` already uses (the type argument is the target, the
/// method name is only the discriminator). Matched by exact name, never by
/// an `Add` prefix; a call from this list with **no** type
/// argument emits nothing, because its bare overload registers a framework
/// service rather than a project type and inventing one would be a guess.
// a representative closed list of the standard typed registration
// APIs, not an exhaustive one — same published bound as
// `MIDDLEWARE_USE_NAMES`; extend it if a real fixture needs one more entry.
//
// Not `*_ADD_NAMES`: `UseStartup<T>` is the same *shape* (the type argument
// names a project class) despite the `Use` prefix, so the list is keyed on
// shape, not on the verb. It stays separate from `UseMiddleware`, which is
// also typed but is semantically middleware and carries the middleware
// `reason` — folding the two would relabel existing edges.
pub(super) const TYPED_FEATURE_NAMES: &[&str] = &[
    "AddDbContext",
    "AddDbContextFactory",
    "AddDbContextPool",
    "AddPooledDbContextFactory",
    "AddDbContextCheck",
    "AddHostedService",
    "AddHttpClient",
    "AddDocumentTransformer",
    "AddOperationTransformer",
    "AddSchemaTransformer",
    // Classic (pre-minimal-API) host builder: `.UseStartup<Startup>()` names
    // the project's own startup class. Found on a production ASP.NET Core
    // app that predates the minimal-API style the rest of this list was
    // surveyed from.
    "UseStartup",
];

/// Closed exact-name list of ASP.NET Core feature registrations that take no
/// project type at all (`builder.Services.AddOpenApi()`) — the feature itself
/// is the target, exactly as `MIDDLEWARE_USE_NAMES` treats a `Use<Name>()`
/// call. Matched by exact name, never by an `Add` prefix, which is what
/// keeps unrelated `.Add*(` calls (`AddColumn`, `AddForeignKey`, `AddTicks`,
/// `AddPolicy`, `AddAnnotation`) out of the graph.
// a representative closed list of the standard ASP.NET Core
// service-registration call names, not an exhaustive one — same published
// bound as `MIDDLEWARE_USE_NAMES`; extend it if a real fixture needs one
// more entry.
pub(super) const BARE_FEATURE_ADD_NAMES: &[&str] = &[
    "AddAntiforgery",
    "AddApiVersioning",
    "AddAuthentication",
    "AddAuthorization",
    "AddControllers",
    "AddControllersWithViews",
    "AddCors",
    "AddDatabaseDeveloperPageExceptionFilter",
    "AddDistributedMemoryCache",
    "AddEndpointsApiExplorer",
    "AddHealthChecks",
    "AddHttpContextAccessor",
    "AddMemoryCache",
    "AddMvc",
    "AddMvcCore",
    "AddOpenApi",
    "AddOutputCache",
    "AddProblemDetails",
    "AddRateLimiter",
    "AddRazorPages",
    "AddResponseCaching",
    "AddResponseCompression",
    "AddRouting",
    "AddSession",
    "AddSignalR",
    "AddSwaggerGen",
];

/// 's closed exact-name list of ASP.NET Core middleware `Use*` calls
/// — matched by exact name, never by a `Use` prefix: "`Add*`
/// and `Use*` are matched by exact name from the closed list, never by
/// prefix"). `UseMiddleware<T>()` is handled separately (its evidence is the
/// type argument, not this name list).
// a representative closed list of the standard ASP.NET Core
// middleware call names, not an exhaustive one — `AddSomethingCustom`-shaped
// misses are the published limitation tests for; extend this list
// if a real fixture needs one more entry.
pub(super) const MIDDLEWARE_USE_NAMES: &[&str] = &[
    "UseAuthentication",
    "UseAuthorization",
    "UseCors",
    "UseHttpsRedirection",
    "UseRouting",
    "UseEndpoints",
    "UseStaticFiles",
    "UseSwagger",
    "UseSwaggerUI",
    "UseExceptionHandler",
    "UseDeveloperExceptionPage",
    "UseSession",
    "UseResponseCompression",
    "UseResponseCaching",
    "UseOutputCache",
    "UseRateLimiter",
    "UseWebSockets",
    "UseAntiforgery",
    "UseHsts",
    // Classic (pre-minimal-API) pipeline, still in production use — both
    // observed on a real ASP.NET Core app whose style predates the rest of
    // this list.
    "UseMvc",
    "UseIdentityServer",
];
