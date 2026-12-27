//! Paging for an embedded main-screen conversation inside a clipped GTK card.

use super::{gdk, glib, EmbeddedTerminal, Pty, Rc};
use gtk4::prelude::*;

fn page_rows(rows: u16, history: f64) -> Option<u16> {
    // Each edge of a card can clip one row. Retain at least one complete
    // row from the previous page, including for a directly launched agent.
    (history >= 1.0).then_some(rows.saturating_sub(3).max(1))
}

impl<P: Pty> EmbeddedTerminal<P> {
    /// Give an inline reader priority over its containing scroller. The host
    /// supplies its preedit guard because capture runs before the pane IME.
    /// Check the foreground on each gesture, including after a shell launch.
    pub fn install_inline_paging(
        self: &Rc<Self>,
        widget: &gtk4::Widget,
        composing: impl Fn() -> bool + 'static,
    ) {
        use gdk::Key;
        use glib::Propagation;

        let weak = Rc::downgrade(self);
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let direction = match key {
                Key::Page_Up | Key::KP_Page_Up => -1,
                Key::Page_Down | Key::KP_Page_Down => 1,
                _ => return Propagation::Proceed,
            };
            let Some(terminal) = weak.upgrade() else {
                return Propagation::Proceed;
            };
            let pane = terminal.pane();
            if modifiers.intersects(gtk4::accelerator_get_default_mod_mask())
                || !pane.screen().has_focus()
                || composing()
                || terminal.inspect(|t| t.publication_held() || t.history_rows() == 0)
                || !pane.inline_agent_history()
            {
                return Propagation::Proceed;
            }
            let rail = terminal.scrollback_adjustment();
            let history = rail.upper() - rail.lower() - rail.page_size();
            let Some(rows) = page_rows(pane.grid_size().1, history) else {
                return Propagation::Proceed;
            };
            pane.scroll(direction * i64::from(rows));
            Propagation::Stop
        });
        widget.add_controller(keys);
    }
}

#[cfg(test)]
mod tests {
    use super::page_rows;

    #[test]
    fn paging_waits_for_published_history_and_keeps_context_at_clipped_edges() {
        assert_eq!(page_rows(26, 0.0), None);
        assert_eq!(page_rows(26, 0.9), None);
        assert_eq!(page_rows(26, f64::NAN), None);
        assert_eq!(page_rows(26, 100_000.0), Some(23));
        assert_eq!(page_rows(3, 1.0), Some(1));
        for rows in 4..=1024 {
            let page = page_rows(rows, 100_000.0).unwrap();
            assert!(page > 0 && rows - page >= 3);
        }
    }
}
