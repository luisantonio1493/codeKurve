//! The explorer's state machine: the selection, what the right panel shows and
//! how navigation moves between symbols. Key bindings live in [`super::keys`].
//! Nothing here touches the terminal or the database.

/// One row in the left-hand results list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRow {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// One relationship row in the right-hand panel. `target` is `None` for an
/// edge pointing at an external (unindexed) symbol — there is nothing to
/// navigate to, so `↵` reports that instead of jumping nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelRow {
    pub target: Option<String>,
    pub name: String,
    pub kind: String,
}

/// One reached node in the impact view. `label` is always a resolved
/// `name (path:line)`, never a bare `sym-*` id (see `data::describe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactRow {
    pub label: String,
    pub depth: u32,
}

/// Everything loaded for the symbol currently shown on the right.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detail {
    pub title: String,
    pub location: String,
    pub rels: Vec<RelRow>,
    /// Total before the relationship limit truncation.
    pub total_rels: usize,
    /// Loaded lazily, only once `i` is pressed: `query::impact` loads the
    /// project's whole adjacency list per call, far too heavy to run on
    /// every arrow key.
    pub impact: Option<Vec<ImpactRow>>,
}

/// Which panel holds keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Search,
    Results,
    Rels,
}

/// What the right panel shows: outgoing references or the impact traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Rels,
    Impact,
}

/// The whole explorer state. Every panel's content arrives through a setter,
/// so the transitions are testable without a terminal.
pub struct Explorer {
    pub query: String,
    pub results: Vec<SymbolRow>,
    pub sel: usize,
    pub focus: Focus,
    /// Symbol id the right panel describes. Follows the results selection
    /// until a relationship row is entered, after which it walks the graph
    /// independently of the list.
    pub current: Option<String>,
    pub detail: Option<Detail>,
    pub rel_sel: usize,
    /// Symbols visited before `current`, most recent last. `Esc`/`Backspace`
    /// pops one.
    pub back: Vec<String>,
    pub pane: Pane,
    pub warnings: Vec<String>,
    pub message: Option<String>,
    /// `query` changed since the last [`Explorer::set_results`]; the event
    /// loop re-runs the search before the next draw.
    pub search_dirty: bool,
    pub quit: bool,
}

impl Explorer {
    /// A fresh explorer with the search box focused and `warnings` shown
    /// above the panels.
    pub fn new(warnings: Vec<String>) -> Self {
        Self {
            query: String::new(),
            results: Vec::new(),
            sel: 0,
            focus: Focus::Search,
            current: None,
            detail: None,
            rel_sel: 0,
            back: Vec::new(),
            pane: Pane::Rels,
            warnings,
            message: None,
            search_dirty: false,
            quit: false,
        }
    }

    /// The symbol whose detail still has to be loaded, if any.
    pub fn pending_detail(&self) -> Option<&str> {
        match (&self.current, &self.detail) {
            (Some(id), None) => Some(id.as_str()),
            _ => None,
        }
    }

    /// The symbol whose impact still has to be computed, if any. Only ever
    /// `Some` while the impact pane is open.
    pub fn pending_impact(&self) -> Option<&str> {
        if self.pane != Pane::Impact {
            return None;
        }
        match (&self.current, &self.detail) {
            (Some(id), Some(d)) if d.impact.is_none() => Some(id.as_str()),
            _ => None,
        }
    }

    /// A fresh result set resets the walk: selection to the top, the right
    /// panel to the first hit, and the back-stack cleared. Its entries belong
    /// to the previous query, and `Esc` jumping into them would land on a
    /// symbol the user can no longer see.
    pub fn set_results(&mut self, rows: Vec<SymbolRow>) {
        self.current = rows.first().map(|r| r.id.clone());
        self.results = rows;
        self.sel = 0;
        self.back.clear();
        self.reset_detail();
        self.search_dirty = false;
        if self.focus == Focus::Rels {
            self.focus = Focus::Results;
        }
    }

    /// Installs the loaded detail for the current symbol.
    pub fn set_detail(&mut self, detail: Detail) {
        self.detail = Some(detail);
        self.rel_sel = 0;
    }

    /// Installs the impact rows on the loaded detail, if one is shown.
    pub fn set_impact(&mut self, rows: Vec<ImpactRow>) {
        if let Some(d) = self.detail.as_mut() {
            d.impact = Some(rows);
        }
    }

    fn reset_detail(&mut self) {
        self.detail = None;
        self.rel_sel = 0;
        self.pane = Pane::Rels;
    }

    /// Makes `id` the symbol on the right, remembering where we came from.
    pub fn navigate_to(&mut self, id: String) {
        if let Some(prev) = self.current.replace(id) {
            self.back.push(prev);
        }
        self.reset_detail();
        self.focus = Focus::Rels;
    }

    /// Undoes one [`Explorer::navigate_to`]. `false` when there is nothing to
    /// undo, so the caller can give the key a second meaning.
    pub fn go_back(&mut self) -> bool {
        let Some(prev) = self.back.pop() else {
            return false;
        };
        self.current = Some(prev);
        self.reset_detail();
        true
    }

    pub(super) fn move_result(&mut self, down: bool) {
        let next = crate::step(self.results.len(), self.sel, down);
        if next == self.sel && self.current.is_some() {
            return;
        }
        self.sel = next;
        self.current = self.results.get(next).map(|r| r.id.clone());
        self.back.clear();
        self.reset_detail();
    }

    pub(super) fn move_rel(&mut self, down: bool) {
        self.rel_sel = crate::step(self.rel_len(), self.rel_sel, down);
    }

    fn rel_len(&self) -> usize {
        match (&self.detail, self.pane) {
            (Some(d), Pane::Rels) => d.rels.len(),
            (Some(d), Pane::Impact) => d.impact.as_ref().map_or(0, Vec::len),
            (None, _) => 0,
        }
    }

    /// Moves focus to the relationship list, if there is one to focus.
    pub(super) fn focus_rels(&mut self) {
        self.focus = if self.rel_len() > 0 {
            Focus::Rels
        } else {
            Focus::Results
        };
    }

    /// Follows the selected relationship row, or explains why it cannot.
    pub(super) fn enter_rel(&mut self) {
        if self.pane == Pane::Impact {
            self.message = Some("impact rows are read-only; press i to go back".into());
            return;
        }
        let Some(row) = self
            .detail
            .as_ref()
            .and_then(|d| d.rels.get(self.rel_sel))
            .cloned()
        else {
            return;
        };
        match row.target {
            Some(id) => self.navigate_to(id),
            None => self.message = Some(format!("{} is external; not in this index", row.name)),
        }
    }

    pub(super) fn toggle_impact(&mut self) {
        self.pane = match self.pane {
            Pane::Rels => Pane::Impact,
            Pane::Impact => Pane::Rels,
        };
        self.rel_sel = 0;
    }
}

#[cfg(test)]
pub(super) mod fixtures {
    use super::{Detail, Explorer, RelRow, SymbolRow};

    /// Results named `A`, `B`, ... with ids `sym-A`, `sym-B`, ...
    pub fn rows(names: &[&str]) -> Vec<SymbolRow> {
        names
            .iter()
            .map(|n| SymbolRow {
                id: format!("sym-{n}"),
                name: (*n).to_string(),
                kind: "class".into(),
            })
            .collect()
    }

    /// A detail whose relationship rows point at `targets` (`None` = external).
    pub fn detail_with(targets: &[Option<&str>]) -> Detail {
        Detail {
            title: "T (class)".into(),
            location: "a.cs:1".into(),
            rels: targets
                .iter()
                .map(|t| RelRow {
                    target: t.map(str::to_string),
                    name: "Other".into(),
                    kind: "references".into(),
                })
                .collect(),
            total_rels: targets.len(),
            impact: None,
        }
    }

    /// An explorer whose results are `names`, with the first one selected.
    pub fn app_with_results(names: &[&str]) -> Explorer {
        let mut app = Explorer::new(Vec::new());
        app.set_results(rows(names));
        app
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{app_with_results, detail_with, rows};
    use super::*;

    #[test]
    fn results_drive_the_detail_panel_and_reset_the_selection() {
        let mut app = Explorer::new(Vec::new());
        app.set_results(rows(&["A", "B", "C"]));
        assert_eq!(app.sel, 0);
        assert_eq!(app.current.as_deref(), Some("sym-A"));
        assert_eq!(app.pending_detail(), Some("sym-A"));

        app.set_detail(detail_with(&[]));
        assert_eq!(app.pending_detail(), None);

        // A new query replaces the list and re-points the detail panel.
        app.set_results(rows(&["Z"]));
        assert_eq!(app.sel, 0);
        assert_eq!(app.current.as_deref(), Some("sym-Z"));
        assert_eq!(app.pending_detail(), Some("sym-Z"));
    }

    #[test]
    fn empty_results_leave_no_current_symbol() {
        let mut app = app_with_results(&["A"]);
        app.set_results(Vec::new());
        assert_eq!(app.current, None);
        assert_eq!(app.pending_detail(), None);
    }

    #[test]
    fn impact_is_only_requested_once_its_pane_is_open() {
        let mut app = app_with_results(&["A"]);
        app.set_detail(detail_with(&[]));
        assert_eq!(app.pending_impact(), None);

        app.focus = Focus::Results;
        app.toggle_impact();
        assert_eq!(app.pane, Pane::Impact);
        assert_eq!(app.pending_impact(), Some("sym-A"));

        app.set_impact(vec![ImpactRow {
            label: "x".into(),
            depth: 1,
        }]);
        assert_eq!(app.pending_impact(), None);

        app.toggle_impact();
        assert_eq!(app.pane, Pane::Rels);
    }

    #[test]
    fn moving_the_results_selection_drops_a_stale_back_stack() {
        let mut app = app_with_results(&["A", "B"]);
        app.set_detail(detail_with(&[Some("sym-X")]));
        app.focus = Focus::Rels;
        app.enter_rel();
        assert!(!app.back.is_empty());

        app.focus = Focus::Results;
        app.move_result(true);
        assert!(app.back.is_empty());
        assert_eq!(app.current.as_deref(), Some("sym-B"));
    }

    #[test]
    fn an_external_relationship_reports_instead_of_navigating() {
        let mut app = app_with_results(&["A"]);
        app.set_detail(detail_with(&[None]));
        app.focus = Focus::Rels;

        app.enter_rel();
        assert_eq!(app.current.as_deref(), Some("sym-A"));
        assert!(app.back.is_empty());
        assert!(app.message.is_some());
    }

    #[test]
    fn go_back_pops_one_step_and_reports_an_empty_stack() {
        let mut app = app_with_results(&["A"]);
        assert!(!app.go_back());

        app.set_detail(detail_with(&[Some("sym-X")]));
        app.focus = Focus::Rels;
        app.enter_rel();
        assert!(app.go_back());
        assert_eq!(app.current.as_deref(), Some("sym-A"));
    }
}
