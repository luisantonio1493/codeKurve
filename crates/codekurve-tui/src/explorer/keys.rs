//! Key bindings for the explorer. Each key maps onto a state transition in
//! [`super::state`]; this module decides only which transition a key means
//! in the current focus.

use crate::Key;

use super::state::{Explorer, Focus};

impl Explorer {
    /// Applies one key press. `Ctrl-C` quits from anywhere; everything else
    /// depends on which panel has focus.
    pub fn on_key(&mut self, key: Key) {
        self.message = None;
        if key == Key::Quit {
            self.quit = true;
            return;
        }
        match self.focus {
            Focus::Search => self.on_key_search(key),
            _ => self.on_key_list(key),
        }
    }

    /// While the search box has focus every printable character is text, so
    /// `q` cannot mean "quit" here. `Esc` (or `↵`) leaves the box first.
    fn on_key_search(&mut self, key: Key) {
        match key {
            Key::Char(c) => {
                self.query.push(c);
                self.search_dirty = true;
            }
            Key::Backspace => {
                self.query.pop();
                self.search_dirty = true;
            }
            Key::Up => self.move_result(false),
            Key::Down => self.move_result(true),
            Key::Enter | Key::Tab | Key::Right => self.focus_rels(),
            Key::Esc => self.focus = Focus::Results,
            _ => {}
        }
    }

    fn on_key_list(&mut self, key: Key) {
        match (self.focus, key) {
            (_, Key::Char('q')) => self.quit = true,
            (_, Key::Char('/')) => self.focus = Focus::Search,
            (_, Key::Char('i')) => self.toggle_impact(),
            (Focus::Rels, Key::Up) => self.move_rel(false),
            (Focus::Rels, Key::Down) => self.move_rel(true),
            (Focus::Rels, Key::Enter) => self.enter_rel(),
            (Focus::Rels, Key::Left | Key::Tab) => self.focus = Focus::Results,
            (Focus::Results, Key::Up) => self.move_result(false),
            (Focus::Results, Key::Down) => self.move_result(true),
            (Focus::Results, Key::Enter | Key::Tab | Key::Right) => self.focus_rels(),
            (_, Key::Esc | Key::Backspace) => self.back_or_search(),
            _ => {}
        }
    }

    /// `Esc`/`Backspace` walk the navigation stack back. Once it is empty the
    /// same key drops into the search box rather than doing nothing.
    fn back_or_search(&mut self) {
        if !self.go_back() {
            self.focus = Focus::Search;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::fixtures::{app_with_results, detail_with, rows};
    use super::super::state::{Explorer, Focus, Pane};
    use crate::Key;

    #[test]
    fn typing_marks_the_search_dirty_and_backspace_undoes_it() {
        let mut app = Explorer::new(Vec::new());
        for c in "Todo".chars() {
            app.on_key(Key::Char(c));
        }
        assert_eq!(app.query, "Todo");
        assert!(app.search_dirty);

        app.set_results(rows(&["TodoItem"]));
        assert!(!app.search_dirty, "loading results clears the dirty flag");

        app.on_key(Key::Backspace);
        assert_eq!(app.query, "Tod");
        assert!(app.search_dirty);
    }

    #[test]
    fn selection_clamps_at_both_ends_of_the_results_list() {
        let mut app = app_with_results(&["A", "B", "C"]);
        app.focus = Focus::Results;

        app.on_key(Key::Up);
        assert_eq!(app.sel, 0, "up at the top is a no-op");

        app.on_key(Key::Down);
        app.on_key(Key::Down);
        app.on_key(Key::Down);
        assert_eq!(app.sel, 2, "down at the bottom is a no-op");
        assert_eq!(app.current.as_deref(), Some("sym-C"));
    }

    #[test]
    fn arrows_move_the_results_list_while_the_search_box_is_focused() {
        let mut app = app_with_results(&["A", "B"]);
        assert_eq!(app.focus, Focus::Search);
        app.on_key(Key::Down);
        assert_eq!(app.sel, 1);
        assert_eq!(app.current.as_deref(), Some("sym-B"));
    }

    #[test]
    fn relationship_selection_clamps_within_the_panel() {
        let mut app = app_with_results(&["A"]);
        app.set_detail(detail_with(&[Some("sym-X"), Some("sym-Y")]));
        app.focus = Focus::Rels;

        app.on_key(Key::Up);
        assert_eq!(app.rel_sel, 0);
        app.on_key(Key::Down);
        app.on_key(Key::Down);
        assert_eq!(app.rel_sel, 1);
    }

    #[test]
    fn entering_a_relationship_pushes_the_back_stack_and_esc_pops_it() {
        let mut app = app_with_results(&["A"]);
        app.set_detail(detail_with(&[Some("sym-X")]));
        app.focus = Focus::Rels;

        app.on_key(Key::Enter);
        assert_eq!(app.current.as_deref(), Some("sym-X"));
        assert_eq!(app.back, vec!["sym-A".to_string()]);
        assert_eq!(app.detail, None, "the new symbol's detail must be reloaded");

        app.set_detail(detail_with(&[Some("sym-Y")]));
        app.on_key(Key::Enter);
        assert_eq!(app.current.as_deref(), Some("sym-Y"));
        assert_eq!(app.back, vec!["sym-A".to_string(), "sym-X".to_string()]);

        app.on_key(Key::Esc);
        assert_eq!(app.current.as_deref(), Some("sym-X"));
        app.on_key(Key::Backspace);
        assert_eq!(app.current.as_deref(), Some("sym-A"));
        assert!(app.back.is_empty());
    }

    #[test]
    fn esc_with_an_empty_back_stack_returns_to_the_search_box() {
        let mut app = app_with_results(&["A"]);
        app.focus = Focus::Results;
        app.on_key(Key::Esc);
        assert_eq!(app.focus, Focus::Search);
        assert_eq!(app.current.as_deref(), Some("sym-A"), "nothing was popped");
    }

    #[test]
    fn i_toggles_the_impact_pane() {
        let mut app = app_with_results(&["A"]);
        app.set_detail(detail_with(&[]));
        app.focus = Focus::Results;
        app.on_key(Key::Char('i'));
        assert_eq!(app.pane, Pane::Impact);
        app.on_key(Key::Char('i'));
        assert_eq!(app.pane, Pane::Rels);
    }

    #[test]
    fn q_quits_outside_the_search_box_but_types_inside_it() {
        let mut app = app_with_results(&["A"]);
        app.on_key(Key::Char('q'));
        assert!(!app.quit);
        assert_eq!(app.query, "q");

        app.focus = Focus::Results;
        app.on_key(Key::Char('q'));
        assert!(app.quit);
    }

    #[test]
    fn ctrl_c_quits_from_the_search_box_too() {
        let mut app = Explorer::new(Vec::new());
        app.on_key(Key::Quit);
        assert!(app.quit);
    }
}
