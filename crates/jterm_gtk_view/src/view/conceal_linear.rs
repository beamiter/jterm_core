//! Cold ASCII geometry for a privately observed publication. Counted core
//! mutations advance authority; any extra or interrupted emission retires it.
//! Native extraction remains the fallback and the complete-mask oracle.
use super::*;
use std::collections::HashSet;

#[derive(Clone)]
pub(super) struct Gate {
    counts: Rc<[Cell<u64>; 12]>,
    baseline: Rc<Cell<Option<[u64; 6]>>>,
    active: Rc<Cell<bool>>,
    invalid: Rc<Cell<bool>>,
}
impl Gate {
    fn observed(&self) -> [u64; 6] {
        std::array::from_fn(|i| self.counts[i].get())
    }
    fn balanced(&self) -> bool {
        (0..6).all(|i| self.counts[i].get() == self.counts[i + 6].get())
    }
    /// A text-only snapshot; external styling can invalidate dense authority independently.
    pub(super) fn text_epoch(&self) -> Option<u64> {
        let before = self.counts[0].get();
        (!self.invalid.get() && before == self.counts[6].get()).then_some(before)
    }

    // Compare all native emissions since the last history publication. The
    // host may customize new tags during registration, so this cannot grant
    // authority for the private-buffer concealment shortcut.
    pub(super) fn history_epoch(&self) -> Option<[u64; 6]> {
        (!self.active.get() && !self.invalid.get() && self.balanced()).then(|| self.observed())
    }

    pub(super) fn current(&self) -> bool {
        !self.active.get()
            && !self.invalid.get()
            && self.balanced()
            && self.baseline.get().is_some_and(|b| self.observed() == b)
    }
    pub(super) fn owned<T>(&self, delta: [u64; 6], operation: impl FnOnce() -> T) -> T {
        if self.active.get() {
            self.baseline.set(None);
            return operation();
        }
        let trusted = self.current();
        if trusted {
            let before = self.baseline.get().unwrap();
            let mut expected = before;
            for i in 0..6 {
                let Some(value) = before[i].checked_add(delta[i]) else {
                    self.baseline.set(None);
                    return operation();
                };
                expected[i] = value;
            }
            self.baseline.set(Some(expected));
        }
        if trusted {
            self.active.set(true);
        }
        let result = operation();
        if trusted {
            self.active.set(false);
        }
        if trusted && !self.current() {
            self.baseline.set(None);
        }
        result
    }
    pub(super) fn insert(
        &self,
        buffer: &gtk4::TextBuffer,
        iter: &mut gtk4::TextIter,
        text: &str,
        tags: &[&gtk4::TextTag],
    ) -> bool {
        let start = iter.offset();
        let expected = start.checked_add(text.chars().count() as i32);
        let changes = u64::from(!text.is_empty());
        let previous = self.counts[0].get();
        let intact = || self.counts[0].get().checked_sub(previous) == Some(changes);
        let valid = self.owned([changes, tags.len() as u64, 0, 0, 0, 0], || {
            // A changed handler may edit the buffer before insert returns.
            // Never pass a stale endpoint to the next tag operation.
            buffer.insert(iter, text);
            if !intact() || Some(iter.offset()) != expected {
                return false;
            }
            if !tags.is_empty() {
                let first = buffer.iter_at_offset(start);
                for tag in tags {
                    buffer.apply_tag(*tag, &first, iter);
                    if !intact() {
                        return false;
                    }
                }
            }
            true
        });
        if !valid {
            self.invalid.set(true);
            self.baseline.set(None);
            let count = buffer.char_count();
            *iter = buffer.iter_at_offset(expected.unwrap_or(count).min(count));
        }
        valid
    }
    pub(super) fn delete(
        &self,
        buffer: &gtk4::TextBuffer,
        start: &mut gtk4::TextIter,
        end: &mut gtk4::TextIter,
    ) -> bool {
        let expected = start.offset().min(end.offset());
        let changes = u64::from(start != end);
        let previous = self.counts[0].get();
        self.owned([changes, 0, 0, 0, 0, 0], || buffer.delete(start, end));
        // A host callback may have edited the buffer again, invalidating
        // both iterators. Check the change count before reading either.
        let valid = self.counts[0].get().checked_sub(previous) == Some(changes)
            && start.offset() == expected
            && end.offset() == expected;
        if !valid {
            self.invalid.set(true);
            self.baseline.set(None);
        }
        valid
    }
}
pub(super) struct Trust {
    pub(super) gate: Gate,
    pristine: bool,
    buffer: gtk4::TextBuffer,
    buffer_handlers: Vec<glib::SignalHandlerId>,
    tag_range_handlers: Vec<glib::SignalHandlerId>,
    table: gtk4::TextTagTable,
    table_handlers: Vec<glib::SignalHandlerId>,
    tag_add_handlers: Vec<glib::SignalHandlerId>,
    native_tag_watcher: OnceCell<glib::SignalHandlerId>,
}
impl Trust {
    pub(super) fn new(buffer: &gtk4::TextBuffer) -> Self {
        let table = buffer.tag_table();
        let pristine = buffer.char_count() == 0 && table.size() == 0;
        let counts = Rc::new(std::array::from_fn(|_| Cell::new(0u64)));
        let invalid = Rc::new(Cell::new(false));
        let advance = |index: usize| {
            let c = counts.clone();
            let invalid = invalid.clone();
            move || {
                if let Some(next) = c[index].get().checked_add(1) {
                    c[index].set(next);
                } else {
                    invalid.set(true);
                }
            }
        };
        let changed = advance(0);
        let applied = advance(1);
        let removed = advance(2);
        let property = advance(3);
        let added = advance(4);
        let retired = advance(5);
        let after_changed = advance(6);
        let buffer_handlers = vec![
            buffer.connect_changed(move |_| changed()),
            buffer.connect_local("changed", true, move |_| {
                after_changed();
                None
            }),
        ];
        let mut tag_range_handlers = vec![
            buffer.connect_apply_tag(move |_, _, _, _| applied()),
            buffer.connect_remove_tag(move |_, _, _, _| removed()),
        ];
        let mut table_handlers = vec![
            table.connect_tag_changed(move |_, _, _| property()),
            table.connect_tag_removed(move |_, _| retired()),
        ];
        for (index, name) in [(7, "apply-tag"), (8, "remove-tag")] {
            let after = advance(index);
            tag_range_handlers.push(buffer.connect_local(name, true, move |_| {
                after();
                None
            }));
        }
        let after_added = advance(10);
        let tag_add_handlers = vec![
            table.connect_tag_added(move |_, _| added()),
            table.connect_local("tag-added", true, move |_| {
                after_added();
                None
            }),
        ];
        for (index, name) in [(9, "tag-changed"), (11, "tag-removed")] {
            let after = advance(index);
            table_handlers.push(table.connect_local(name, true, move |_| {
                after();
                None
            }));
        }
        Self {
            gate: Gate {
                counts,
                baseline: Rc::new(Cell::new(None)),
                active: Rc::new(Cell::new(false)),
                invalid,
            },
            pristine,
            buffer: buffer.clone(),
            buffer_handlers,
            tag_range_handlers,
            table_handlers,
            tag_add_handlers,
            native_tag_watcher: OnceCell::new(),
            table,
        }
    }
    pub(super) fn for_view(buffer: &gtk4::TextBuffer, view: Option<&CursorTextView>) -> Rc<Self> {
        if let Some(trust) = view
            .and_then(|v| v.imp().conceal_trust.get())
            .filter(|t| t.buffer == *buffer)
        {
            return trust.clone();
        }
        let mut trust = Self::new(buffer);
        trust.pristine = false;
        Rc::new(trust)
    }
    pub(super) fn begin_empty_publication(&self) -> Option<[u64; 6]> {
        // The mounted private buffer can be rebuilt after allocation or a
        // layout change. A fully cleared buffer has no previous native ranges.
        (self.pristine
            && !self.gate.active.get()
            && !self.gate.invalid.get()
            && self.gate.balanced()
            && self.buffer.char_count() == 0
            && self.table.size() == 0)
            .then(|| self.observed())
    }

    pub(super) fn seal(&self, start: Option<[u64; 6]>, rows: &[PresentedRow], tags: usize) {
        let Some(mut expected) = start else {
            return;
        };
        // insert_formatted_rows performs one text insertion, one font range,
        // and one range per style run. Every tag was created privately before
        // table insertion; construction never mutates a published property.
        let additions = [
            1,
            1 + rows.iter().map(|r| r.tags.len() as u64).sum::<u64>(),
            0,
            0,
            tags as u64,
            0,
        ];
        for (counter, addition) in expected.iter_mut().zip(additions) {
            let Some(count) = counter.checked_add(addition) else {
                return;
            };
            *counter = count;
        }
        if !self.gate.active.get()
            && !self.gate.invalid.get()
            && self.gate.balanced()
            && rows.iter().all(|r| r.dense.is_none())
            && self.observed() == expected
        {
            self.gate.baseline.set(Some(expected));
        }
    }
    fn observed(&self) -> [u64; 6] {
        self.gate.observed()
    }
    pub(super) fn watch_native_tag_additions(
        &self,
        callback: impl Fn(&gtk4::TextTagTable, &gtk4::TextTag) + 'static,
    ) {
        assert!(self
            .native_tag_watcher
            .set(self.table.connect_tag_added(callback))
            .is_ok());
    }

    pub(super) fn private_tag_additions(&self) -> bool {
        if !self.current() {
            return false;
        }
        static SIGNAL: std::sync::LazyLock<glib::subclass::SignalId> =
            std::sync::LazyLock::new(|| {
                glib::subclass::SignalId::lookup("tag-added", gtk4::TextTagTable::static_type())
                    .expect("GtkTextTagTable tag-added signal")
            });
        let ours = self
            .tag_add_handlers
            .iter()
            .chain(self.native_tag_watcher.get());
        for handler in ours.clone() {
            self.table.block_signal(handler);
        }
        let foreign = glib::signal::signal_has_handler_pending(&self.table, *SIGNAL, None, false);
        for handler in ours {
            self.table.unblock_signal(handler);
        }
        !foreign
    }

    pub(super) fn private_tag_ranges(&self) -> bool {
        if !self.current() {
            return false;
        }
        static SIGNALS: std::sync::LazyLock<[glib::subclass::SignalId; 2]> =
            std::sync::LazyLock::new(|| {
                ["apply-tag", "remove-tag"].map(|name| {
                    glib::subclass::SignalId::lookup(name, gtk4::TextBuffer::static_type())
                        .expect("GtkTextBuffer range signal")
                })
            });
        // These signals run host callbacks before GTK's default handler.
        // A callback that edits text would invalidate the default handler's
        // iterators. Inspect pending handlers without dispatching a signal.
        for handler in &self.tag_range_handlers {
            self.buffer.block_signal(handler);
        }
        let foreign = SIGNALS.iter().any(|&signal| {
            glib::signal::signal_has_handler_pending(&self.buffer, signal, None, false)
        });
        for handler in &self.tag_range_handlers {
            self.buffer.unblock_signal(handler);
        }
        !foreign
    }

    fn current(&self) -> bool {
        self.gate.current()
    }
}
impl Drop for Trust {
    fn drop(&mut self) {
        for id in self
            .buffer_handlers
            .drain(..)
            .chain(self.tag_range_handlers.drain(..))
        {
            self.buffer.disconnect(id);
        }
        for id in self
            .table_handlers
            .drain(..)
            .chain(self.tag_add_handlers.drain(..))
        {
            self.table.disconnect(id);
        }
        if let Some(id) = self.native_tag_watcher.take() {
            self.table.disconnect(id);
        }
    }
}

fn color_only(style: Style) -> bool {
    !style.bold
        && !style.italic
        && style.underline == pango::Underline::None
        && style.underline_color.is_none()
        && !style.strikethrough
        && !style.overline
        && style.foreground.alpha() == 1.0
        && style.background.alpha() == 1.0
}

fn pango_pixels(units: i32) -> i32 {
    let scale = i64::from(pango::SCALE);
    (i64::from(units) + scale / 2).div_euclid(scale) as i32
}

fn character_edges(rect: &pango::Rectangle) -> (i32, i32) {
    // TextView rounds the character position and advance separately.
    // Rounding their sum can move a mask edge by one pixel.
    let start = pango_pixels(rect.x());
    let end = start + pango_pixels(rect.width());
    (start.min(end), start.max(end))
}

fn row(view: &gtk4::TextView, shown: &Presentation, index: usize) -> Option<Vec<graphene::Rect>> {
    let painted = shown.rows.get(index)?;
    if painted.cursor.is_some()
        && view.downcast_ref::<CursorTextView>().is_some_and(|v| {
            v.imp()
                .animation
                .borrow()
                .as_ref()
                .is_some_and(|a| a.normal.is_some())
        })
    {
        return None;
    }
    if painted.dense.is_some()
        || painted.tags.len() < 32
        || painted.tags.iter().any(|t| !color_only(t.style))
    {
        return None;
    }
    let buffer = &shown.buffer;
    let start = buffer.iter_at_line(index as i32)?;
    let mut stop = start;
    stop.forward_to_line_end();
    let text = buffer.text(&start, &stop, true);
    if text.is_empty() || !text.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return None;
    }
    let attrs = pango::AttrList::new();
    let mut hidden = Vec::new();
    let lengths = painted.conceal_lengths.as_ref()?;
    if lengths.len() != painted.tags.len()
        || lengths.iter().any(|&n| n <= 0)
        || lengths.iter().map(|&n| n as usize).sum::<usize>() != text.len()
    {
        return None;
    }
    let mut first = 0usize;
    for (entry, &length) in painted.tags.iter().zip(lengths) {
        let last = first + length as usize;
        let color = entry.style.foreground;
        let mut foreground: pango::Attribute = pango::AttrColor::new_foreground(
            (color.red() * 65535.).round() as u16,
            (color.green() * 65535.).round() as u16,
            (color.blue() * 65535.).round() as u16,
        )
        .into();
        foreground.set_start_index(first as u32);
        foreground.set_end_index(last as u32);
        attrs.insert(foreground);
        if shown.tags.opaque_paper != Some(entry.style.background) {
            let color = entry.style.background;
            let mut background: pango::Attribute = pango::AttrColor::new_background(
                (color.red() * 65535.).round() as u16,
                (color.green() * 65535.).round() as u16,
                (color.blue() * 65535.).round() as u16,
            )
            .into();
            background.set_start_index(first as u32);
            background.set_end_index(last as u32);
            attrs.insert(background);
        }
        if entry.style.concealed {
            hidden.push(first..last);
        }
        first = last;
    }
    if hidden.len() < 16 {
        return None;
    }
    let mut font = shown.tags.font.font_desc()?;
    // Every native style tag explicitly sets normal weight/style.
    font.set_weight(pango::Weight::Normal);
    font.set_style(pango::Style::Normal);
    let layout = pango::Layout::new(&view.pango_context());
    layout.set_font_description(Some(&font));
    layout.set_text(&text);
    layout.set_single_paragraph_mode(true);
    layout.set_attributes(Some(&attrs));
    let native = view.iter_location(&start);
    let origin = native.x() - pango_pixels(layout.index_to_pos(0).x());
    let (y, height) = view.line_yrange(&start);
    let (widget_x, widget_y) = view.buffer_to_window_coords(gtk4::TextWindowType::Widget, 0, y);
    let mut iter = layout.iter();
    let mut span = 0;
    let mut initial = None;
    let mut masks = Vec::new();
    while let Some(range) = hidden.get(span) {
        let offset = iter.index() as usize;
        if offset == range.start {
            initial = Some(iter.char_extents());
        }
        if offset + 1 == range.end {
            let (left, _) = character_edges(&initial.take()?);
            let (_, right) = character_edges(&iter.char_extents());
            if right > left {
                masks.push(graphene::Rect::new(
                    (widget_x + origin + left) as f32,
                    widget_y as f32,
                    (right - left) as f32,
                    height as f32,
                ));
            }
            span += 1;
        }
        if !iter.next_char() {
            break;
        }
    }
    (span == hidden.len()).then_some(masks)
}

pub(super) fn rectangles(view: &gtk4::TextView, shown: &Presentation) -> Vec<graphene::Rect> {
    if !shown.conceal_trust.current()
        || shown.buffer != view.buffer()
        || view.wrap_mode() != gtk4::WrapMode::None
        || view.justification() != gtk4::Justification::Left
        || view.direction() != gtk4::TextDirection::Ltr
    {
        return conceal::rectangles(view);
    }
    let mut skipped = HashSet::new();
    let mut masks = Vec::new();
    for index in 0..shown.rows.len() {
        if let Some(row) = row(view, shown, index) {
            skipped.insert(index as i32);
            masks.extend(row);
        }
    }
    masks.extend(conceal::rectangles_excluding(view, &skipped));
    conceal::merge_adjacent(masks)
}

#[cfg(test)]
#[test]
fn fractional_character_edges_match_text_view_rounding() {
    let scale = pango::SCALE;
    let x = 38 * scale + scale / 2;
    let advance = 9 * scale + 5 * scale / 8;
    assert_eq!(
        character_edges(&pango::Rectangle::new(x, 0, advance, 0)),
        (39, 49)
    );
    assert_eq!(
        character_edges(&pango::Rectangle::new(-x, 0, -advance, 0)),
        (-48, -38)
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a fresh private GTK display"]
fn published_ascii_masks_match_native_and_mutations_revoke_admission() {
    use std::time::{Duration, Instant};
    gtk4::init().unwrap();
    for (name, rows, cols, checker) in [
        ("spacing", 4, 64, true),
        ("checker", 32, 240, true),
        ("hidden", 24, 120, false),
        ("ligature", 16, 120, true),
        ("color", 8, 120, true),
        ("multibyte", 4, 64, true),
        ("mixed", 8, 120, true),
    ] {
        let mut terminal = jterm_engine::terminal::Terminal::new(rows, cols).unwrap();
        let mut input = String::from("\x1b[?25l");
        for y in 0..rows {
            input.push_str(&format!("\x1b[{};1H", y + 1));
            for x in 0..cols {
                let hidden = if name == "ligature" {
                    x % 6 == 1
                } else {
                    !checker || x % 2 == 0
                };
                input.push_str(if name == "color" {
                    if hidden {
                        "\x1b[8;31;44m"
                    } else {
                        "\x1b[28;32;45m"
                    }
                } else if hidden {
                    "\x1b[8m"
                } else {
                    "\x1b[28m"
                });
                input.push(if name == "ligature" {
                    b"office"[x % 6] as char
                } else if name == "multibyte" || (name == "mixed" && y == 0) {
                    'é'
                } else {
                    'M'
                });
            }
        }
        let initial = terminal.frame().unwrap();

        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string(if name == "ligature" {
                "DejaVu Sans 16"
            } else {
                "Monospace 12"
            }),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        let css = (name == "spacing").then(|| {
            let css = gtk4::CssProvider::new();
            css.load_from_string("textview text { letter-spacing: 2px; }");
            gtk4::style_context_add_provider_for_display(
                &gdk::Display::default().unwrap(),
                &css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
            css
        });
        view.present(&initial, 0, None, None);
        let window = gtk4::Window::builder()
            .default_width((cols * 11 + 20) as i32)
            .default_height((rows * 22 + 20) as i32)
            .child(&view.widget)
            .build();
        window.present();
        let painted = Rc::new(Cell::new(false));
        let ready = painted.clone();
        let clock = window.frame_clock().unwrap();
        let id = clock.connect_after_paint(move |_| ready.set(true));
        view.widget.queue_draw();
        let until = Instant::now() + Duration::from_secs(10);
        while !painted.get() {
            assert!(Instant::now() < until);
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        clock.disconnect(id);
        terminal.feed(input.as_bytes()).unwrap();
        let publication_started = Instant::now();
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        let publication_us = publication_started.elapsed().as_micros();
        let ready = Rc::new(Cell::new(false));
        let painted = ready.clone();
        let id = clock.connect_after_paint(move |_| painted.set(true));
        view.widget.queue_draw();
        let until = Instant::now() + Duration::from_secs(10);
        while !ready.get() {
            assert!(Instant::now() < until);
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        clock.disconnect(id);
        if let Some(css) = css.as_ref() {
            let advance = || {
                view.widget
                    .iter_location(&view.widget.buffer().iter_at_offset(1))
                    .x()
                    - view
                        .widget
                        .iter_location(&view.widget.buffer().start_iter())
                        .x()
            };
            let styled = advance();
            gtk4::style_context_remove_provider_for_display(&gdk::Display::default().unwrap(), css);
            let ready = Rc::new(Cell::new(false));
            let done = ready.clone();
            let id = clock.connect_after_paint(move |_| done.set(true));
            view.widget.queue_draw();
            let until = Instant::now() + Duration::from_secs(10);
            while !ready.get() {
                assert!(Instant::now() < until);
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            clock.disconnect(id);
            let plain = advance();
            eprintln!("JTERM_CONCEAL_CSS requested_letter_spacing_px=2 native_plain_advance={plain} native_styled_advance={styled}");
            gtk4::style_context_add_provider_for_display(
                &gdk::Display::default().unwrap(),
                css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
            let ready = Rc::new(Cell::new(false));
            let done = ready.clone();
            let id = clock.connect_after_paint(move |_| done.set(true));
            view.widget.queue_draw();
            let until = Instant::now() + Duration::from_secs(10);
            while !ready.get() {
                assert!(Instant::now() < until);
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            clock.disconnect(id);
        }
        let presentation = view.presentation.borrow();
        let shown = presentation.as_ref().unwrap();
        assert!(
            shown.conceal_trust.current(),
            "fresh publication {name}: {:?}",
            shown.conceal_trust.observed()
        );
        let admitted = (0..rows)
            .filter(|&n| row(view.widget.upcast_ref(), shown, n).is_some())
            .count();
        assert_eq!(
            admitted,
            if name == "mixed" {
                rows - 1
            } else if checker && name != "multibyte" {
                rows
            } else {
                0
            },
            "exact route {name}"
        );
        let mut native_time = Vec::new();
        let mut linear_time = Vec::new();
        for _ in 0..3 {
            let now = Instant::now();
            let native = conceal::rectangles(view.widget.upcast_ref());
            native_time.push(now.elapsed().as_micros());
            let now = Instant::now();
            let linear = rectangles(view.widget.upcast_ref(), shown);
            linear_time.push(now.elapsed().as_micros());
            assert_eq!(native, linear, "exact complete masks {name}");
        }
        eprintln!("JTERM_CONCEAL_PREP name={name} rows={rows} cols={cols} admitted={admitted} publication_us={publication_us} native_us={native_time:?} linear_us={linear_time:?}");
        drop(presentation);
        if checker && name != "multibyte" {
            let snapshot = || {
                let s = gtk4::Snapshot::new();
                window.snapshot_child(&view.widget, &s);
                s.to_node().unwrap()
            };
            let optimized = snapshot();
            let count = view
                .presentation
                .borrow()
                .as_ref()
                .unwrap()
                .tags
                .concealed_style_count;
            view.presentation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .tags
                .concealed_style_count = 0;
            let ready = Rc::new(Cell::new(false));
            let painted = ready.clone();
            let id = clock.connect_after_paint(move |_| painted.set(true));
            view.widget.queue_draw();
            let until = Instant::now() + Duration::from_secs(10);
            while !ready.get() {
                assert!(Instant::now() < until);
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            clock.disconnect(id);
            let original = snapshot();
            let masks = conceal::rectangles(view.widget.upcast_ref());
            let native =
                conceal::rewrite(&original, &masks, &graphene::Matrix::new_identity()).unwrap();
            let pixels = |node: &gtk4::gsk::RenderNode| {
                let texture = window.renderer().unwrap().render_texture(
                    node,
                    Some(&graphene::Rect::new(
                        0.,
                        0.,
                        window.width() as f32,
                        window.height() as f32,
                    )),
                );
                let mut data = vec![0; texture.width() as usize * texture.height() as usize * 4];
                texture.download(&mut data, texture.width() as usize * 4);
                data
            };
            assert_eq!(
                pixels(&optimized),
                pixels(&native),
                "full published checker pixels"
            );
            view.presentation
                .borrow_mut()
                .as_mut()
                .unwrap()
                .tags
                .concealed_style_count = count;
        }
        if name == "spacing" {
            let font = view
                .presentation
                .borrow()
                .as_ref()
                .unwrap()
                .tags
                .font
                .clone();
            let before = view
                .widget
                .iter_location(&view.widget.buffer().iter_at_offset(2))
                .x()
                - view
                    .widget
                    .iter_location(&view.widget.buffer().iter_at_offset(1))
                    .x();
            font.set_property("letter-spacing", 2 * pango::SCALE);
            let ready = Rc::new(Cell::new(false));
            let done = ready.clone();
            let id = clock.connect_after_paint(move |_| done.set(true));
            view.widget.queue_draw();
            let until = Instant::now() + Duration::from_secs(10);
            while !ready.get() {
                assert!(Instant::now() < until);
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            clock.disconnect(id);
            let after = view
                .widget
                .iter_location(&view.widget.buffer().iter_at_offset(2))
                .x()
                - view
                    .widget
                    .iter_location(&view.widget.buffer().iter_at_offset(1))
                    .x();
            assert_eq!(
                after,
                before + 2,
                "real native letter spacing must change advances"
            );
            let presentation = view.presentation.borrow();
            let shown = presentation.as_ref().unwrap();
            assert!(!shown.conceal_trust.current());
            assert_eq!(
                rectangles(view.widget.upcast_ref(), shown),
                conceal::rectangles(view.widget.upcast_ref())
            );
            eprintln!("JTERM_CONCEAL_TAG_SPACING native_before={before} native_after={after} route=native");
        }
        // Both a direct range edit and an owned-tag property mutation revoke
        // authority. No refresh or optimistic recertification is performed.
        let buffer = view.widget.buffer();
        buffer.insert(&mut buffer.start_iter(), "Z");
        let presentation = view.presentation.borrow();
        let shown = presentation.as_ref().unwrap();
        assert!(!shown.conceal_trust.current());
        assert_eq!(
            rectangles(view.widget.upcast_ref(), shown),
            conceal::rectangles(view.widget.upcast_ref())
        );
        drop(presentation);
        window.close();
        if let Some(css) = css {
            gtk4::style_context_remove_provider_for_display(
                &gdk::Display::default().unwrap(),
                &css,
            );
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a fresh private GTK display"]
fn synchronous_publication_reentry_and_later_mutations_fail_closed() {
    gtk4::init().unwrap();
    for kind in ["text", "property", "range", "stop_replace", "preexisting"] {
        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        let buffer = view.widget.buffer();
        let once = Rc::new(Cell::new(false));
        match kind {
            "text" => {
                let once = once.clone();
                // Let the mounted TextView finish its own insert handler
                // before the host invalidates the insertion iterator. The
                // publication is still inside the synchronous insert call.
                buffer.connect_local("insert-text", true, move |values| {
                    if !once.replace(true) {
                        let b = values[0].get::<gtk4::TextBuffer>().unwrap();
                        b.insert(&mut b.end_iter(), "Z");
                    }
                    None
                });
            }
            "property" => {
                let once = once.clone();
                buffer.tag_table().connect_tag_added(move |_, tag| {
                    if !once.replace(true) {
                        tag.set_weight(700);
                    }
                });
            }
            "range" => {
                let once = once.clone();
                buffer.connect_apply_tag(move |b, tag, start, end| {
                    if !once.replace(true) {
                        b.apply_tag(tag, start, end);
                    }
                });
            }
            "stop_replace" => {
                let once = once.clone();
                buffer.connect_apply_tag(move |b, tag, start, end| {
                    if !once.replace(true) {
                        b.stop_signal_emission_by_name("apply-tag");
                        b.apply_tag(tag, start, end);
                    }
                });
            }
            "preexisting" => {
                buffer.tag_table().add(&gtk4::TextTag::new(None));
            }
            _ => unreachable!(),
        }
        let mut terminal = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
        terminal
            .feed(("\x1b[?25l".to_string() + &"\x1b[8mM\x1b[28mM".repeat(64)).as_bytes())
            .unwrap();
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        let shown = view.presentation.borrow();
        let shown = shown.as_ref().unwrap();
        assert!(
            !shown.conceal_trust.current(),
            "reentry must revoke {kind}: {:?}",
            shown.conceal_trust.observed()
        );
    }
    for kind in ["property", "apply", "remove", "text", "add", "retire"] {
        let buffer = gtk4::TextBuffer::new(None::<&gtk4::TextTagTable>);
        let trust = Trust::new(&buffer);
        let tag = gtk4::TextTag::new(None);
        buffer.tag_table().add(&tag);
        buffer.insert_with_tags(&mut buffer.end_iter(), "M", &[&tag]);
        trust.gate.baseline.set(Some(trust.observed()));
        assert!(trust.current());
        match kind {
            "property" => tag.set_weight(700),
            "apply" => buffer.apply_tag(&tag, &buffer.start_iter(), &buffer.end_iter()),
            "remove" => buffer.remove_tag(&tag, &buffer.start_iter(), &buffer.end_iter()),
            "text" => buffer.insert(&mut buffer.end_iter(), "Z"),
            "add" => {
                buffer.tag_table().add(&gtk4::TextTag::new(None));
            }
            "retire" => buffer.tag_table().remove(&tag),
            _ => unreachable!(),
        }
        assert!(!trust.current(), "later mutation {kind}");
    }
    // Exercise reentry inside the default handler as well. A standalone
    // buffer avoids invalidating GTK's own pending TextView iterator.
    let buffer = gtk4::TextBuffer::new(None::<&gtk4::TextTagTable>);
    let trust = Trust::new(&buffer);
    let tag = gtk4::TextTag::new(None);
    buffer.tag_table().add(&tag);
    trust.gate.baseline.set(Some(trust.observed()));
    let once = Cell::new(false);
    buffer.connect_changed(move |buffer| {
        if !once.replace(true) {
            buffer.insert(&mut buffer.end_iter(), "Z");
        }
    });
    let mut end = buffer.end_iter();
    assert!(!trust.gate.insert(&buffer, &mut end, "A", &[&tag]));
    assert_eq!(end.offset(), 1);
    assert!(!trust.current());
    assert!(!buffer.start_iter().has_tag(&tag));

    // The signal can complete normally yet a host insert handler can move the
    // mutable iterator. Verify the core operation's actual postcondition too.
    let buffer = gtk4::TextBuffer::new(None::<&gtk4::TextTagTable>);
    let trust = Trust::new(&buffer);
    buffer.set_text("A\nB");
    trust.gate.baseline.set(Some(trust.observed()));
    // gtk-rs exposes a copied iterator here; editing it is a harmless host
    // callback and must not retire otherwise unchanged native authority.
    buffer.connect_insert_text(|_, iter, _| iter.set_offset(0));
    let mut at = buffer.iter_at_offset(2);
    trust.gate.insert(&buffer, &mut at, "Z", &[]);
    assert!(
        trust.current(),
        "copied signal iterator leaves native operation unchanged"
    );
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
        "A\nZB"
    );
    let buffer = gtk4::TextBuffer::new(None::<&gtk4::TextTagTable>);
    let trust = Trust::new(&buffer);
    trust.gate.baseline.set(Some(trust.observed()));
    trust.gate.owned([0; 6], || {
        assert!(
            !trust.current(),
            "reentrant snapshot cannot use pending metadata"
        )
    });
    assert!(trust.current());
    trust.gate.owned([0; 6], || trust.gate.owned([0; 6], || ()));
    assert!(
        !trust.current(),
        "nested core mutation is never a recertification"
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn full_rebuild_reestablishes_trust_in_the_cleared_private_buffer() {
    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let buffer = view.widget.buffer();
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 28).unwrap();
    let present = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        assert_eq!(view.widget.buffer(), buffer);
        view.presentation
            .borrow()
            .as_ref()
            .unwrap()
            .conceal_trust
            .current()
    };

    terminal.feed(b"private terminal text").unwrap();
    assert!(present(&terminal));
    terminal.resize(3, 32).unwrap();
    assert!(
        present(&terminal),
        "clean rebuild can certify fresh native ranges"
    );
    assert_eq!(buffer.line_count(), 3);

    let host = gtk4::TextTag::new(Some("cursor-test-host"));
    assert!(buffer.tag_table().add(&host));
    terminal.resize(4, 32).unwrap();
    assert!(
        !present(&terminal),
        "foreign native tags prevent certification"
    );
    assert_eq!(buffer.line_count(), 4);
    assert_eq!(buffer.tag_table().lookup("cursor-test-host"), Some(host));
}
