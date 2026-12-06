//! Stdio-only MCP server exposing `codekurve::query` to MCP clients.
//!
//! Stdout belongs to the JSON-RPC stream, so nothing in this crate may print
//! to either stream. The crate-level lints below enforce that at compile time.
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod server;
mod tools;

use std::path::Path;

use codekurve::query::Session;
use rmcp::ServiceExt;

/// Entry point for `codekurve mcp`: resolves the single project root once,
/// then serves stdio JSON-RPC on a current-thread tokio runtime until the
/// client disconnects. `tokio` is confined to this crate; `codekurve-core`,
/// `-store` and `-analysis` stay sync.
pub fn run(root: &Path) -> Result<(), String> {
    let mut session = Session::open(root).map_err(|e| e.message)?;
    let allow_reindex = session.config().mcp.allow_reindex;
    if !allow_reindex {
        // Nothing this server runs may write the index; enforce it.
        session.set_read_only().map_err(|e| e.message)?;
    }
    codekurve::commands::warn_elevated_settings(session.config());

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(async {
            let handler = server::CodeKurve::new(session, allow_reindex);
            let service = handler
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|e| e.to_string())?;
            service.waiting().await.map_err(|e| e.to_string())?;
            Ok(())
        })
}
