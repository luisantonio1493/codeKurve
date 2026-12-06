//! Index-level tools: freshness, overview, diagnostics and reindex.

use codekurve::query::{self, Session};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

use super::response::{envelope, internal, reply, without_path};

/// `codekurve_project_status`: index freshness, counts and staleness.
pub(super) fn status(session: &Session) -> Result<CallToolResult, McpError> {
    let data = query::status(session).map_err(internal)?;
    let warnings = session.warnings();
    let result = json!({
        "schema_version": data.schema_version,
        "files": data.files,
        "symbols": data.symbols,
        "relationships": data.relationships,
        "relationships_unresolved": data.relationships_unresolved,
        "pending_files": data.pending_files,
        "last_verified_at": data.last_verified_at,
        "stale": data.stale,
    });
    Ok(reply(envelope(session, warnings, result, false, None)))
}

/// `codekurve_project_overview`: counts, language breakdown and route entry
/// points.
pub(super) fn overview(session: &Session) -> Result<CallToolResult, McpError> {
    let data = query::overview(session).map_err(internal)?;
    let warnings = session.warnings();
    let languages: Vec<Value> = data
        .languages
        .iter()
        .map(|(language, files)| json!({ "language": language, "files": files }))
        .collect();
    let entry_points: Vec<Value> = data
        .entry_points
        .iter()
        .map(|r| without_path(query::relationship_row(r)))
        .collect();
    let result = json!({
        "files": data.files,
        "symbols": data.symbols,
        "relationships": data.relationships,
        "languages": languages,
        "entry_points": entry_points,
    });
    Ok(reply(envelope(session, warnings, result, false, None)))
}

/// `codekurve_doctor`: the CLI `doctor` checks (sqlite/fts5, schema version,
/// config validity, index presence).
pub(super) fn doctor(session: &Session) -> Result<CallToolResult, McpError> {
    let report = query::doctor(session);
    let warnings = session.warnings();
    let checks: Vec<Value> = report
        .checks
        .iter()
        .map(|c| json!({ "name": c.name, "ok": c.ok, "detail": c.detail }))
        .collect();
    let result = json!({ "ok": report.ok, "checks": checks });
    Ok(reply(envelope(session, warnings, result, false, None)))
}

/// `codekurve_reindex`: runs an index pass, then reopens the session so the
/// later calls on this same locked session see the refreshed index. That
/// holds whether it started `Indexed` or `NotIndexed`.
pub(super) fn reindex(session: &mut Session) -> Result<CallToolResult, McpError> {
    let root = session.root().to_path_buf();
    let outcome = query::reindex(&root).map_err(internal)?;
    *session = Session::open(&root).map_err(internal)?;
    let warnings = session.warnings();
    let result = json!({
        "files_changed": outcome.files_changed,
        "files_deleted": outcome.files_deleted,
        "fell_back_to_full_reindex": outcome.fell_back_to_full_reindex,
    });
    Ok(reply(envelope(session, warnings, result, false, None)))
}
