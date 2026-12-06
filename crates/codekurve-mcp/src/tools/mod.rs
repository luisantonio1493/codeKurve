//! The MCP tool registry: one `#[tool]` method per tool. Each method hands its
//! decoded arguments to a body in a submodule and runs it through
//! [`CodeKurve::blocking`], which owns the session lock. Bodies are sync, so
//! no `.await` is ever held across the lock.

mod graph;
mod inputs;
mod lookup;
mod project;
mod response;

use codekurve::query::RelKind;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router, ErrorData as McpError};

use crate::server::CodeKurve;
use inputs::{
    AnalyzeImpactInput, DoctorInput, FindRoutesInput, FindUnresolvedInput, GetSymbolInput,
    ProjectOverviewInput, ProjectStatusInput, ReindexInput, RelationshipInput, SearchSymbolsInput,
    TracePathInput,
};

#[tool_router(vis = "pub(crate)")]
impl CodeKurve {
    #[tool(description = "Report index freshness, counts, and staleness for the current project")]
    async fn codekurve_project_status(
        &self,
        Parameters(ProjectStatusInput {}): Parameters<ProjectStatusInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(|session| project::status(session)).await
    }

    #[tool(
        description = "Search symbols by name or qualified name. Uses a partial-name fallback when exact full-text search has no results."
    )]
    async fn codekurve_search_symbols(
        &self,
        Parameters(input): Parameters<SearchSymbolsInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| lookup::search(session, input))
            .await
    }

    #[tool(
        description = "Find framework-recognized HTTP route bindings by method or path, with offset pagination"
    )]
    async fn codekurve_find_routes(
        &self,
        Parameters(input): Parameters<FindRoutesInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| lookup::routes(session, input))
            .await
    }

    #[tool(
        description = "Resolve one symbol by id; reads the current source from disk on every call and flags drift from the indexed span"
    )]
    async fn codekurve_get_symbol(
        &self,
        Parameters(input): Parameters<GetSymbolInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| lookup::get_symbol(session, input))
            .await
    }

    #[tool(description = "Find every relationship that references a symbol")]
    async fn codekurve_find_references(
        &self,
        Parameters(input): Parameters<RelationshipInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::relationships(session, input, RelKind::References))
            .await
    }

    #[tool(description = "Find call sites that call a symbol")]
    async fn codekurve_find_callers(
        &self,
        Parameters(input): Parameters<RelationshipInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::relationships(session, input, RelKind::Callers))
            .await
    }

    #[tool(description = "Find calls made by a symbol")]
    async fn codekurve_find_callees(
        &self,
        Parameters(input): Parameters<RelationshipInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::relationships(session, input, RelKind::Callees))
            .await
    }

    #[tool(description = "Find symbols that implement or inherit/extend a symbol")]
    async fn codekurve_find_implementations(
        &self,
        Parameters(input): Parameters<RelationshipInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::relationships(session, input, RelKind::Implementations))
            .await
    }

    #[tool(
        description = "Explain a missing relationship: lists references the analyzer could not resolve, with the reason (e.g. external base class, no or ambiguous candidates). Use when find_callers/find_implementations come back empty. Filter by target_text (exact) or symbol_id/symbol_name; with no filter, returns one row per missing name (by_target: references, files), most referenced first"
    )]
    async fn codekurve_find_unresolved(
        &self,
        Parameters(input): Parameters<FindUnresolvedInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::unresolved(session, input))
            .await
    }

    #[tool(description = "Bounded forward path from one symbol to another")]
    async fn codekurve_trace_path(
        &self,
        Parameters(input): Parameters<TracePathInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::trace_path(session, input))
            .await
    }

    #[tool(
        description = "Bounded reverse traversal over dependency edges (calls, references, types, inheritance, DI, routes): what a change to a symbol can reach, nearest first. Pages with limit/offset; next_offset is present when more rows remain"
    )]
    async fn codekurve_analyze_impact(
        &self,
        Parameters(input): Parameters<AnalyzeImpactInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(move |session| graph::impact(session, input))
            .await
    }

    #[tool(
        description = "Report project-wide counts, language breakdown, and framework-recognized route entry points"
    )]
    async fn codekurve_project_overview(
        &self,
        Parameters(ProjectOverviewInput {}): Parameters<ProjectOverviewInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(|session| project::overview(session)).await
    }

    #[tool(
        description = "Run the same diagnostic checks as the CLI `doctor` command (sqlite/fts5 availability, schema version, config validity, index presence)"
    )]
    async fn codekurve_doctor(
        &self,
        Parameters(DoctorInput {}): Parameters<DoctorInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(|session| project::doctor(session)).await
    }

    /// Registered unconditionally by `#[tool_router]` (a compile-time list).
    /// `server.rs`'s `list_tools`/`call_tool` overrides do the actual
    /// `[mcp] allow_reindex` gating, so this body never checks the flag.
    #[tool(
        description = "Trigger an index run for the current project (only available when [mcp] allow_reindex = true)"
    )]
    async fn codekurve_reindex(
        &self,
        Parameters(ReindexInput {}): Parameters<ReindexInput>,
    ) -> Result<CallToolResult, McpError> {
        self.blocking(project::reindex).await
    }
}
