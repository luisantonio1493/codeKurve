//! Argument structs decoded from each tool's MCP `arguments` object. The
//! `JsonSchema` derive turns these doc comments into the descriptions that
//! `tools/list` advertises, so they are written for the MCP client.

use rmcp::schemars;

/// `codekurve_project_status` takes no arguments; the schema exists so
/// `tools/list` advertises an (empty) input shape rather than omitting one.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ProjectStatusInput {}

/// `codekurve_project_overview` takes no arguments — same reasoning as
/// [`ProjectStatusInput`].
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ProjectOverviewInput {}

/// `codekurve_doctor` takes no arguments — same reasoning as
/// [`ProjectStatusInput`].
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct DoctorInput {}

/// `codekurve_reindex` takes no arguments; only registered/callable when
/// `[mcp] allow_reindex = true` (`server.rs`'s `list_tools`/`call_tool`
/// gating).
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReindexInput {}

/// `search_symbols` accepts only the filters it can execute. Unknown fields
/// are rejected rather than advertised and then refused at runtime.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchSymbolsInput {
    pub query: String,
    /// Max rows (default 50, max 500).
    pub limit: Option<u32>,
}

/// Find framework-recognized HTTP route bindings. `query` matches a verb,
/// path fragment, or both (for example `POST /api/PatientReferrals/Submit`).
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindRoutesInput {
    pub query: Option<String>,
    /// Max rows (default 50, max 500).
    pub limit: Option<u32>,
    /// Rows to skip (default 0).
    pub offset: Option<u32>,
}

/// `get_symbol`: `ctx_lines` extra lines of context on each side of the
/// symbol's span; `include_source` (default `true`) lets a client skip the
/// disk read/staleness check entirely when it only wants the symbol's
/// location.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetSymbolInput {
    pub id: String,
    /// Extra source lines on each side (default 0, max 200).
    pub ctx_lines: Option<u32>,
    /// Read the source (default true); false returns only the location.
    pub include_source: Option<bool>,
}

/// Shared input shape for the four flat relationship tools
/// (`find_references`/`find_callers`/`find_callees`/`find_implementations`)
/// — mirrors the CLI's `--symbol-id`/`--symbol-name`/`--min-confidence`/
/// `--limit`/`--offset` flags.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct RelationshipInput {
    pub symbol_id: Option<String>,
    pub symbol_name: Option<String>,
    /// Confidence floor: exact|high|medium|low|unresolved. By-name matches are often `low`; leave unset to see them.
    pub min_confidence: Option<String>,
    /// Max rows (default 50, max 500).
    pub limit: Option<u32>,
    /// Rows to skip (default 0).
    pub offset: Option<u32>,
}

/// `find_unresolved`: every field optional — with none set the tool lists the
/// whole project's unresolved references. `target_text` is matched exactly
/// (the store's index is `(project_id, target_text)`), so pass the type/symbol
/// name as it appears in the source.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct FindUnresolvedInput {
    pub target_text: Option<String>,
    pub symbol_id: Option<String>,
    pub symbol_name: Option<String>,
    /// Max rows (default 50, max 500).
    pub limit: Option<u32>,
    /// Rows to skip (default 0).
    pub offset: Option<u32>,
}

/// `trace_path`: same subject resolution as [`RelationshipInput`] plus the
/// CLI's positional `to` target and `--depth`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct TracePathInput {
    pub symbol_id: Option<String>,
    pub symbol_name: Option<String>,
    pub to: String,
    /// Confidence floor: exact|high|medium|low|unresolved. By-name matches are often `low`; leave unset to see them.
    pub min_confidence: Option<String>,
    /// Max hops (default 10).
    pub depth: Option<u32>,
}

/// `analyze_impact`: same subject resolution as [`RelationshipInput`] plus
/// `--depth`; no `to` (reverse BFS explores everything reachable, no single
/// target). `limit`/`offset` page the reached rows in BFS order.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct AnalyzeImpactInput {
    pub symbol_id: Option<String>,
    pub symbol_name: Option<String>,
    /// Confidence floor: exact|high|medium|low|unresolved (default medium: by-name guesses, which are `low`, are skipped; pass `low` to follow them).
    pub min_confidence: Option<String>,
    /// Max hops (default 10).
    pub depth: Option<u32>,
    /// Max reached rows returned (default and cap from `[queries]`).
    pub limit: Option<u32>,
    /// Reached rows to skip before `limit` (default 0). `total` is the full reached count.
    pub offset: Option<u32>,
}
