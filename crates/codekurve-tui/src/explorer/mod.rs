//! `codekurve tui`: the code-graph explorer.
//!
//! Layout: a search box on top, the symbol hits on the left, the selected
//! symbol's detail on the right, one hint line at the bottom.
//!
//! ```text
//! ┌─ codekurve ────────────────────────────────────────┐
//! │ search: TodoItem█                                  │
//! ├─ symbols ─────────┬─ TodoItem (class) ─────────────┤
//! │ > TodoItem  class │ Source/Models/TodoItem.cs:5    │
//! │   TodoItemInput   │                                │
//! │   TodoItemOutput  │ references (4)                 │
//! │                   │  ← TodoDbContext   persiststo  │
//! │                   │  ← CreateTodoItem  constructs  │
//! └───────────────────┴────────────────────────────────┘
//! ```
//!
//! The right panel lists **references**, not callers: a framework-invoked
//! symbol (a controller action, a DI-registered service, an Angular
//! component) has no `Calls` edge pointing at it, so `find_callers` would
//! render an empty panel for exactly the symbols a user most wants to walk
//! from (`docs/AGENT_USAGE.md`, "`find_callers` empty ≠ nothing calls
//! this"). `RelKind::References` returns every edge kind, framework edges
//! included.
//!
//! The module is split by concern: [`state`] holds the state machine, [`keys`]
//! maps key presses onto it, [`data`] loads panel content through
//! `codekurve::query`, and [`render`] draws it. Only [`state`] and the
//! [`run`] entry point are public.

mod data;
mod keys;
mod render;
mod state;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use codekurve::commands::CommandError;
use codekurve::query::Session;

pub use state::{Detail, Explorer, Focus, ImpactRow, Pane, RelRow, SymbolRow};

use crate::read_key;
use data::{load_detail, load_impact, load_results};
use render::render;

/// `codekurve tui [--root <path>]`.
///
/// A project with no completed index fails with the CLI's own message
/// ("run `codekurve init`" / "run `codekurve index`") and the CLI's own exit
/// code 4 ("query before first index") rather than opening an empty screen
/// the user cannot act on.
pub fn run(root: &Path) -> Result<(), CommandError> {
    // Checked before `Session::open` so a piped invocation gets this instead
    // of `ratatui::try_init`'s raw OS error ("Device not configured (os error
    // 6)"), which says nothing about what the caller did wrong. Agents and
    // scripts reach for `codekurve tui` by mistake, and the CLI subcommands are
    // what they actually want, so name them.
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(CommandError::from(
            "codekurve tui needs an interactive terminal (stdin and stdout must both be a TTY).\n\
             For scripted or agent use, the query subcommands print the same data: \
             search, symbol, references, callers, callees, trace, impact (add --json)."
                .to_string(),
        ));
    }

    let session = Session::open(root)?;
    if let Session::NotIndexed { reason, .. } = &session {
        return Err(CommandError {
            code: 4,
            message: reason.clone(),
        });
    }
    let root: PathBuf = session.root().to_path_buf();
    let mut app = Explorer::new(session.warnings());

    let mut terminal = ratatui::try_init().map_err(|e| CommandError::from(e.to_string()))?;
    let outcome = event_loop(&mut terminal, &session, &root, &mut app);
    ratatui::restore();
    outcome.map_err(CommandError::from)
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    session: &Session,
    root: &Path,
    app: &mut Explorer,
) -> Result<(), String> {
    loop {
        refresh(session, root, app);
        terminal
            .draw(|frame| render(frame, app))
            .map_err(|e| e.to_string())?;
        if let Some(key) = read_key()? {
            app.on_key(key);
        }
        if app.quit {
            return Ok(());
        }
    }
}

/// Satisfies whatever the last keypress asked for, before drawing. A failed
/// load becomes a message plus an empty panel, never a retry loop, since the
/// placeholder clears the pending flag.
fn refresh(session: &Session, root: &Path, app: &mut Explorer) {
    if app.search_dirty {
        match load_results(session, &app.query) {
            Ok(rows) => app.set_results(rows),
            Err(e) => {
                app.set_results(Vec::new());
                app.message = Some(e.message);
            }
        }
    }
    if let Some(id) = app.pending_detail().map(str::to_string) {
        match load_detail(session, root, &id) {
            Ok(detail) => app.set_detail(detail),
            Err(e) => {
                app.set_detail(Detail::default());
                app.message = Some(e.message);
            }
        }
    }
    if let Some(id) = app.pending_impact().map(str::to_string) {
        match load_impact(session, root, &id) {
            Ok(rows) => app.set_impact(rows),
            Err(e) => {
                app.set_impact(Vec::new());
                app.message = Some(e.message);
            }
        }
    }
}
