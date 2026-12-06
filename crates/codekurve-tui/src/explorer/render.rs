//! Drawing the explorer. Pure presentation over [`Explorer`]: no state is
//! changed here.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph};
use ratatui::Frame;

use super::state::{Explorer, Focus, Pane};

const ACCENT: Color = Color::Cyan;

/// Draws the whole screen: search box, optional warning line, the two
/// panels and the hint footer.
pub(super) fn render(frame: &mut Frame, app: &Explorer) {
    let warn_rows = u16::from(!app.warnings.is_empty());
    let [search, warn, body, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(warn_rows),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    frame.render_widget(
        Paragraph::new(format!("search: {}{}", app.query, cursor(app)))
            .block(Block::bordered().title(" codekurve ")),
        search,
    );
    if warn_rows == 1 {
        frame.render_widget(
            Paragraph::new(format!("⚠ {}", app.warnings.join("; ")))
                .style(Style::new().fg(Color::Yellow)),
            warn,
        );
    }

    let [left, right] =
        Layout::horizontal([Constraint::Percentage(35), Constraint::Min(20)]).areas(body);
    render_results(frame, app, left);
    render_detail(frame, app, right);

    frame.render_widget(
        Paragraph::new(footer_hint(app)).style(Style::new().fg(Color::DarkGray)),
        footer,
    );
}

fn cursor(app: &Explorer) -> &'static str {
    if app.focus == Focus::Search {
        "█"
    } else {
        ""
    }
}

fn render_results(frame: &mut Frame, app: &Explorer, area: Rect) {
    let items: Vec<ListItem> = app
        .results
        .iter()
        .map(|r| ListItem::new(format!("{}  {}", r.name, r.kind)))
        .collect();
    let title = format!(" symbols ({}) ", app.results.len());
    let list = List::new(items)
        .block(bordered(&title, app.focus == Focus::Results))
        .highlight_symbol("> ")
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(app.sel));
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_detail(frame: &mut Frame, app: &Explorer, area: Rect) {
    let Some(detail) = app.detail.as_ref() else {
        let hint = if app.results.is_empty() {
            "type to search"
        } else {
            "loading…"
        };
        frame.render_widget(
            Paragraph::new(hint).block(Block::bordered().title(" detail ")),
            area,
        );
        return;
    };

    let title = match app.pane {
        Pane::Rels => format!(" {} ", detail.title),
        Pane::Impact => format!(" impact — {} ", detail.title),
    };
    let block = bordered(&title, app.focus == Focus::Rels);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let [header, list_area] =
        Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(inner);

    let (heading, items): (String, Vec<ListItem>) = match app.pane {
        Pane::Rels => (
            format!("references ({})", detail.total_rels),
            detail
                .rels
                .iter()
                .map(|r| ListItem::new(format!(" ← {:<28} {}", r.name, r.kind)))
                .collect(),
        ),
        Pane::Impact => {
            let rows = detail.impact.as_deref().unwrap_or(&[]);
            let depth = rows.iter().map(|r| r.depth).max().unwrap_or(0);
            (
                format!("impact: {} nodes, depth {depth}", rows.len()),
                rows.iter()
                    .map(|r| ListItem::new(format!(" {} (depth {})", r.label, r.depth)))
                    .collect(),
            )
        }
    };

    frame.render_widget(
        Paragraph::new(vec![
            Line::from(detail.location.clone()).style(Style::new().fg(ACCENT)),
            Line::from(""),
            Line::from(heading),
        ]),
        header,
    );
    let list = List::new(items)
        .highlight_symbol("»")
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    // No marker while this pane is unfocused: two visible cursors read as two
    // live selections, and `↵` only ever acts on this one when it holds focus.
    let mut state =
        ListState::default().with_selected((app.focus == Focus::Rels).then_some(app.rel_sel));
    frame.render_stateful_widget(list, list_area, &mut state);
}

fn bordered<'a>(title: &'a str, focused: bool) -> Block<'a> {
    let block = Block::bordered().title(title);
    if focused {
        block.border_style(Style::new().fg(ACCENT))
    } else {
        block
    }
}

fn footer_hint(app: &Explorer) -> String {
    if let Some(message) = &app.message {
        return message.clone();
    }
    match app.focus {
        Focus::Search => " ↑↓ move  ↵ results  esc leave search  ^C quit".into(),
        _ => " ↑↓ move  ↵ open  i impact  esc back  / search  q quit".into(),
    }
}
