use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};

use gtk4::{gdk, glib, prelude::*};
use jterm_engine::history_search::HistorySearchLimits;

mod navigation;
use navigation::{Action, Progress, Selection};
pub(crate) use navigation::{SearchCursor, StepResult};

use crate::{Pty, TerminalPane};

const SEARCH_WINDOW_BYTES: usize = 128 * 1024;
const SEARCH_WORK_LIMITS: HistorySearchLimits = HistorySearchLimits {
    rows: 4096,
    scan_bytes: 512 * 1024,
};
const PARTIAL_STATUS: &str = "Search paused at work limit. Results are partial. Choose Continue search for older history or Find to start again.";

pub(crate) struct HistorySearchView {
    window: gtk4::Window,
    query: gtk4::Entry,
    find: gtk4::Button,
    older: gtk4::Button,
    newer: gtk4::Button,
    status: gtk4::Label,
    output: gtk4::TextView,
    displayed: RefCell<Option<Arc<str>>>,
    cursor: RefCell<Option<SearchCursor>>,
    generation: Cell<u64>,
    busy: Cell<bool>,
    limits: HistorySearchLimits,
}

impl HistorySearchView {
    pub(crate) fn new<P: Pty>(pane: &Rc<TerminalPane<P>>) -> Rc<Self> {
        Self::with_limits(pane, SEARCH_WORK_LIMITS)
    }
    fn with_limits<P: Pty>(pane: &Rc<TerminalPane<P>>, limits: HistorySearchLimits) -> Rc<Self> {
        let query = gtk4::Entry::builder()
            .placeholder_text("Find exact text")
            .max_length(1024)
            .hexpand(true)
            .build();
        query.update_property(&[gtk4::accessible::Property::Label("Find exact text")]);
        let find = gtk4::Button::with_label("Find");
        let older = gtk4::Button::with_label("Older match");
        older.set_sensitive(false);
        older.set_tooltip_text(Some("Search older history (F3)"));
        let newer = gtk4::Button::with_label("Newer match");
        newer.set_sensitive(false);
        newer.set_tooltip_text(Some("Return to a previously visited match (Shift+F3)"));
        let commands = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        commands.append(&query);
        commands.append(&find);
        commands.append(&older);
        commands.append(&newer);

        let status = gtk4::Label::new(None);
        status.set_xalign(0.0);
        status.set_wrap(true);
        let output = gtk4::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk4::WrapMode::Char)
            .buffer(&gtk4::TextBuffer::builder().enable_undo(false).build())
            .build();
        output.update_property(&[gtk4::accessible::Property::Label("Terminal history match")]);
        let scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .child(&output)
            .build();
        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(10)
            .margin_end(10)
            .build();
        content.append(&commands);
        content.append(&status);
        content.append(&scroller);

        let window = gtk4::Window::builder()
            .title("Find terminal history")
            .modal(true)
            .hide_on_close(true)
            .default_width(660)
            .default_height(400)
            .child(&content)
            .build();
        let view = Rc::new(Self {
            window,
            query,
            find,
            older,
            newer,
            status,
            output,
            displayed: RefCell::new(None),
            cursor: RefCell::new(None),
            generation: Cell::new(0),
            busy: Cell::new(false),
            limits,
        });
        let weak = Rc::downgrade(&view);
        view.output.buffer().connect_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.displayed.borrow_mut().take();
            }
        });
        for (button, action) in [
            (&view.find, Action::Find),
            (&view.older, Action::Older),
            (&view.newer, Action::Newer),
        ] {
            let (view, pane) = (Rc::downgrade(&view), Rc::downgrade(pane));
            button.connect_clicked(move |_| {
                if let Some(view) = view.upgrade() {
                    view.search(pane.clone(), action);
                }
            });
        }
        let (weak, pane) = (Rc::downgrade(&view), Rc::downgrade(pane));
        view.query.connect_activate(move |_| {
            if let Some(view) = weak.upgrade() {
                view.search(pane.clone(), Action::Find);
            }
        });
        let weak = Rc::downgrade(&view);
        view.query.connect_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.clear();
            }
        });
        let weak = Rc::downgrade(&view);
        view.window.connect_hide(move |_| {
            if let Some(view) = weak.upgrade() {
                if view.query.text_length() == 0 {
                    view.clear();
                } else {
                    // Clearing the entry triggers the same cancellation as editing it.
                    view.query.set_text("");
                }
            }
        });
        let weak = Rc::downgrade(&view);
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, state| {
            weak.upgrade().map_or(glib::Propagation::Proceed, |view| {
                view.key_pressed(key, state)
            })
        });
        view.window.add_controller(keys);
        view
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        if key == gdk::Key::Escape {
            self.hide();
            return glib::Propagation::Stop;
        }
        if key != gdk::Key::F3 {
            return glib::Propagation::Proceed;
        }
        let modifiers = state & gtk4::accelerator_get_default_mod_mask();
        let button = if modifiers == gdk::ModifierType::SHIFT_MASK {
            &self.newer
        } else if !modifiers.is_empty() {
            return glib::Propagation::Proceed;
        } else if !self.busy.get() && self.cursor.borrow().is_none() {
            &self.find
        } else {
            &self.older
        };
        if button.is_sensitive() {
            button.emit_clicked();
        }
        glib::Propagation::Stop
    }

    pub(crate) fn toggle(&self, parent: &gtk4::Window) {
        if self.window.is_visible() {
            self.hide();
        } else {
            self.window.set_transient_for(Some(parent));
            self.window.present();
            self.query.grab_focus();
        }
    }

    pub(crate) fn hide(&self) {
        self.window.set_visible(false);
    }

    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.cursor.borrow_mut().take();
        self.set_busy(false);
        self.status.set_text("");
        let buffer = self.output.buffer();
        if buffer.char_count() != 0 {
            buffer.set_text("");
        }
        // A rapid series of matches may still have an animated scroll
        // targeting the previous buffer when the window is unmapped.
        if let Some(adjustment) = self.output.vadjustment() {
            adjustment.set_value(adjustment.lower());
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        // Leave the query and Find enabled so they can cancel a scan.
        let (older, newer, paused) =
            self.cursor
                .borrow()
                .as_ref()
                .map_or((false, false, false), |cursor| {
                    (
                        cursor.can_go_older(),
                        cursor.can_go_newer(),
                        cursor.paused(),
                    )
                });
        self.older.set_sensitive(!busy && older);
        self.newer.set_sensitive(!busy && newer);
        if !busy {
            self.older.set_label(if paused {
                "Continue search"
            } else {
                "Older match"
            });
        }
    }

    fn search<P: Pty>(self: &Rc<Self>, pane: Weak<TerminalPane<P>>, action: Action) {
        if self.busy.get() && action != Action::Find {
            return;
        }
        let mut cursor = if action == Action::Find {
            self.clear();
            match SearchCursor::new(self.query.text().to_string(), self.limits) {
                Ok(cursor) => cursor,
                Err(error) => {
                    self.status.set_text(&error);
                    return;
                }
            }
        } else {
            let Some(mut cursor) = self.cursor.borrow_mut().take() else {
                return;
            };
            if !cursor.resume(action) {
                self.cursor.replace(Some(cursor));
                return;
            }
            cursor
        };
        self.set_busy(true);
        self.status.set_text("Searching retained history…");
        let weak = Rc::downgrade(self);
        let generation = self.generation.get();
        glib::MainContext::default().spawn_local(async move {
            loop {
                if weak
                    .upgrade()
                    .is_none_or(|view| view.generation.get() != generation)
                {
                    return;
                }
                let response = match pane.upgrade() {
                    Some(pane) => pane.history_search_budget_step(cursor).await,
                    None => Err("terminal pane is closed".into()),
                };
                let Some(view) = weak.upgrade() else { return };
                if view.generation.get() != generation {
                    return;
                }
                let (next, progress) = match response {
                    Ok(result) => result,
                    Err(error) => {
                        // The source may have been cleared or evicted while
                        // paused. Retire its text and PRIMARY selection too.
                        view.clear();
                        view.status.set_text(&error);
                        // A failed Continue disables its trigger. If focus
                        // moved nowhere, let Enter restart the same query.
                        if view.window.is_visible()
                            && gtk4::prelude::RootExt::focus(&view.window).is_none()
                        {
                            view.query.grab_focus_without_selecting();
                        }
                        return;
                    }
                };
                match progress {
                    Progress::More => {
                        cursor = next;
                        drop(view);
                        // Give input, painting and cancellation priority at every
                        // window boundary without charging an idle terminal 1 ms
                        // per 64 rows. No pane or terminal lock survives this yield.
                        glib::timeout_future_with_priority(
                            glib::Priority::DEFAULT_IDLE,
                            Duration::ZERO,
                        )
                        .await;
                        continue;
                    }
                    Progress::Match(found) => view.select(found),
                    Progress::Limited => {}
                    Progress::End => view.status.set_text(if next.has_match() {
                        "No older match in retained history."
                    } else {
                        "No matches in retained history."
                    }),
                }
                if next.paused() {
                    view.status.set_text(PARTIAL_STATUS);
                }
                if view.generation.get() == generation {
                    view.cursor.replace(Some(next));
                    view.set_busy(false);
                }
                return;
            }
        });
    }

    fn select(&self, found: Selection) {
        let start = found.text[..found.range.start].chars().count() as i32;
        let end = start + found.text[found.range].chars().count() as i32;
        let buffer = self.output.buffer();
        // The engine shares an immutable window across consecutive matches.
        // Moving the selection within it needs no GTK text or layout edits.
        let same_window = self
            .displayed
            .borrow()
            .as_ref()
            .is_some_and(|text| Arc::ptr_eq(text, &found.text));
        let previous_len = if same_window {
            0
        } else {
            // Keep PRIMARY owned while swapping results. Clearing the buffer
            // first can enqueue an X11 ownership loss for the new selection.
            let len = buffer.char_count();
            buffer.insert(&mut buffer.end_iter(), &found.text);
            len
        };
        self.output.grab_focus();
        buffer.select_range(
            &buffer.iter_at_offset(previous_len + start),
            &buffer.iter_at_offset(previous_len + end),
        );
        if !same_window {
            if previous_len != 0 {
                buffer.delete(
                    &mut buffer.start_iter(),
                    &mut buffer.iter_at_offset(previous_len),
                );
            }
            self.displayed.replace(Some(found.text));
        }
        self.output
            .scroll_to_mark(&buffer.get_insert(), 0.1, true, 0.0, 0.3);
        self.status.set_text("Match selected in retained history.");
    }
}

impl Drop for HistorySearchView {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EmbeddedTerminal, LinkActions, PtyExit, TerminalOutput, TerminalProfile, Theme};

    struct TestPty;

    impl Pty for TestPty {
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn resize(&self, _: u16, _: u16) -> Result<(), String> {
            Ok(())
        }

        fn stop(&self) {}

        fn start_reader(
            &self,
            _: impl FnMut(Vec<u8>) + 'static,
            _: impl FnOnce(PtyExit) + 'static,
        ) -> Result<(), String> {
            panic!("the test owns the output")
        }
    }

    fn attach() -> (TerminalOutput<TestPty>, Rc<EmbeddedTerminal<TestPty>>) {
        let output =
            TerminalOutput::new(TestPty, 20, 3, TerminalProfile::Embedded, |_, _| true).unwrap();
        let (_, terminal) = EmbeddedTerminal::attach(
            output.handle(),
            Theme {
                font: gtk4::pango::FontDescription::from_string("Monospace 12"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: crate::default_ansi_palette(),
                cursor: None,
            },
            |text, _| text.to_owned(),
            LinkActions {
                admit: |_, _| true,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
        )
        .unwrap();
        (output, terminal)
    }

    fn settle(view: &HistorySearchView) {
        let context = glib::MainContext::default();
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while view.busy.get() && std::time::Instant::now() < end {
            context.iteration(false);
        }
        assert!(!view.busy.get());
    }

    #[test]
    #[ignore = "requires a private GTK display and clipboard"]
    fn repeated_matches_on_one_page_only_move_the_selection() {
        gtk4::init().unwrap();
        let (output, terminal) = attach();
        let pane = terminal.pane();
        let view = HistorySearchView::new(pane);
        view.window.present();
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        assert!(view.output.is_mapped());
        let text = (0..130)
            .map(|row| format!("{row:03} 中e\u{301}界 🎉\r\n"))
            .collect::<String>();
        output.apply(text.as_bytes()).unwrap();
        let buffer = view.output.buffer();
        let changes = Rc::new(Cell::new(0));
        let changed = Rc::clone(&changes);
        buffer.connect_changed(move |_| changed.set(changed.get() + 1));
        let needle = "e\u{301}界";
        let check_primary = || {
            let clipboard = view.output.primary_clipboard();
            assert_eq!(
                context
                    .block_on(clipboard.read_text_future())
                    .unwrap()
                    .as_deref(),
                Some(needle)
            );
        };
        view.query.set_text(needle);
        view.search(Rc::downgrade(pane), Action::Find);
        settle(&view);
        assert!(!view.newer.is_sensitive());
        let first = changes.get();
        let clock = std::time::Instant::now();
        for row in (64..128).rev() {
            if row != 127 {
                view.older.emit_clicked();
                settle(&view);
            }
            let (start, end) = buffer.selection_bounds().unwrap();
            assert_eq!(start.line(), row - 64);
            assert_eq!(start.line_offset(), 5);
            assert_eq!(buffer.text(&start, &end, true), needle);
        }
        eprintln!(
            "same_page_older_matches=63 elapsed_us={} buffer_changes={}",
            clock.elapsed().as_micros(),
            changes.get() - first
        );
        assert!(view.newer.is_sensitive());
        assert_eq!(
            view.key_pressed(gdk::Key::F3, gdk::ModifierType::CONTROL_MASK),
            glib::Propagation::Proceed
        );
        assert_eq!(
            view.key_pressed(gdk::Key::F3, gdk::ModifierType::SHIFT_MASK),
            glib::Propagation::Stop
        );
        settle(&view);
        assert_eq!(buffer.selection_bounds().unwrap().0.line(), 1);
        assert_eq!(
            view.key_pressed(gdk::Key::F3, gdk::ModifierType::empty()),
            glib::Propagation::Stop
        );
        settle(&view);
        assert_eq!(buffer.selection_bounds().unwrap().0.line(), 0);
        assert_eq!(changes.get(), first);
        check_primary();
        view.older.emit_clicked();
        settle(&view);
        assert!(changes.get() > first);
        check_primary();
        assert!(buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .starts_with("000 "));
        view.newer.emit_clicked();
        settle(&view);
        check_primary();
        assert!(buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .starts_with("064 "));
        view.older.emit_clicked();
        settle(&view);
        // A host edit must invalidate any shortcut for the same window.
        buffer.set_text("replacement");
        view.older.emit_clicked();
        settle(&view);
        let (start, end) = buffer.selection_bounds().unwrap();
        assert_eq!(start.line(), 62);
        assert_eq!(buffer.text(&start, &end, true), needle);
        // A reset revokes the selection, even with a match still displayed.
        output.apply(b"\x1b[3J").unwrap();
        view.newer.emit_clicked();
        settle(&view);
        assert_eq!(view.status.text(), "History changed. Start a new search.");
        assert!(view.displayed.borrow().is_none());
        assert!(!view.newer.is_sensitive());
        assert!(!view.older.is_sensitive());
        assert_eq!(buffer.char_count(), 0);
        view.hide();
    }

    #[test]
    #[ignore = "requires a private GTK display"]
    fn missing_literal_yields_and_scans_the_entire_allowance() {
        gtk4::init().unwrap();
        let (output, terminal) = attach();
        let pane = terminal.pane();
        pane.set_history_row_limit(4096);
        output.apply(&b"history row\r\n".repeat(4098)).unwrap();
        assert_eq!(output.handle().inspect(|t| t.history_rows()), 4096);
        let view = HistorySearchView::new(pane);
        let context = glib::MainContext::default();
        view.query.set_text("absent");
        for trial in 0..7 {
            let clock = std::time::Instant::now();
            view.search(Rc::downgrade(pane), Action::Find);
            assert!(context.iteration(false));
            assert!(
                view.busy.get(),
                "a large search must return to the main loop"
            );
            settle(&view);
            eprintln!(
                "miss_rows=4096 trial={trial} elapsed_us={}",
                clock.elapsed().as_micros()
            );
            assert_eq!(view.status.text(), "No matches in retained history.");
            assert!(!view.older.is_sensitive());
        }
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn replacement_query_cancels_pending_scan_and_keeps_latest_result() {
        gtk4::init().expect("GTK display");
        let context = glib::MainContext::default();
        let (output, terminal) = attach();
        for _ in 0..160 {
            output.apply(b"B\r\n").unwrap();
        }
        let pane = terminal.pane();
        let view = HistorySearchView::new(pane);
        view.query.set_text("A");
        view.search(Rc::downgrade(pane), Action::Find);
        assert!(view.busy.get());
        assert!(view.query.is_sensitive(), "a running search can be edited");
        // Run the first bounded scan so its continuation is queued for later.
        assert!(context.iteration(false));
        assert!(
            view.busy.get(),
            "the missing query has more archive to scan"
        );
        let original = view.generation.get();
        view.query.set_text("B");
        assert_ne!(view.generation.get(), original);
        assert!(!view.busy.get());
        view.search(Rc::downgrade(pane), Action::Find);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while (view.busy.get() || context.pending()) && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        assert!(!view.busy.get());
        assert_eq!(view.status.text(), "Match selected in retained history.");
        assert_eq!(view.cursor.borrow().as_ref().unwrap().query(), "B");
        // Let the cancelled timer fire and verify it cannot replace B's result.
        std::thread::sleep(Duration::from_millis(5));
        while context.pending() {
            context.iteration(false);
        }
        assert_eq!(view.status.text(), "Match selected in retained history.");
        assert_eq!(view.cursor.borrow().as_ref().unwrap().query(), "B");
        view.clear();
        assert!(view.cursor.borrow().is_none());
        assert!(view
            .output
            .buffer()
            .text(
                &view.output.buffer().start_iter(),
                &view.output.buffer().end_iter(),
                false,
            )
            .is_empty());
    }
    #[test]
    #[ignore = "requires a GTK display and fresh process"]
    fn finite_work_pause_continue_query_replace_and_source_revocation() {
        gtk4::init().unwrap();
        let (output, terminal) = attach();
        output.apply(b"A original\r\n").unwrap();
        for _ in 0..400 {
            output.apply(b"filler\r\n").unwrap();
        }
        let pane = terminal.pane();
        let view = HistorySearchView::with_limits(
            pane,
            HistorySearchLimits {
                rows: 128,
                scan_bytes: SEARCH_WINDOW_BYTES,
            },
        );
        view.query.set_text("A");
        view.search(Rc::downgrade(pane), Action::Find);
        settle(&view);
        assert_eq!(view.status.text(), PARTIAL_STATUS);
        assert_eq!(view.older.label().as_deref(), Some("Continue search"));
        assert!(view.older.is_sensitive());
        let scope = view.cursor.borrow().as_ref().unwrap().saved_extent();
        output.apply(b"A appended\r\nx\r\n").unwrap();
        let mut count = 0;
        while view.status.text() == PARTIAL_STATUS {
            view.older.emit_clicked();
            settle(&view);
            count += 1;
            assert!(count < 30);
        }
        assert_eq!(view.status.text(), "Match selected in retained history.");
        assert_eq!(view.cursor.borrow().as_ref().unwrap().saved_extent(), scope);
        let text = view.output.buffer().text(
            &view.output.buffer().start_iter(),
            &view.output.buffer().end_iter(),
            true,
        );
        assert!(text.contains("A original"));
        assert!(!text.contains("appended"));
        view.query.set_text("absent");
        view.search(Rc::downgrade(pane), Action::Find);
        settle(&view);
        assert_eq!(view.status.text(), PARTIAL_STATUS);
        output.apply(b"B current\r\nx\r\ny\r\nz\r\n").unwrap();
        view.query.set_text("B");
        view.search(Rc::downgrade(pane), Action::Find);
        settle(&view);
        assert_eq!(view.cursor.borrow().as_ref().unwrap().query(), "B");
        assert_eq!(view.status.text(), "Match selected in retained history.");
        view.query.set_text("absent");
        view.search(Rc::downgrade(pane), Action::Find);
        settle(&view);
        assert_eq!(view.status.text(), PARTIAL_STATUS);
        output.apply(b"\x1b[3J").unwrap();
        view.older.emit_clicked();
        settle(&view);
        assert_eq!(view.status.text(), "History changed. Start a new search.");
        assert!(view.cursor.borrow().is_none());
        assert!(!view.older.is_sensitive());
        view.clear();
    }
}
