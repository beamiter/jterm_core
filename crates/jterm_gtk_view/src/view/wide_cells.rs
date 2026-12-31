//! A fallback Han glyph can advance less than two terminal spaces. Give
//! Pango the missing advance so its own caret, hit testing and selection
//! stay on the same grid without changing the text or inserting padding.
use super::*;

pub(super) struct Metrics {
    layout: pango::Layout,
    context_serial: u32,
    font_serial: Option<u32>,
    space: i32,
    face: (bool, bool),
    gaps: HashMap<(char, bool, bool), i32>,
}

impl Metrics {
    fn new(context: &pango::Context, font: &pango::FontDescription) -> Self {
        let layout = pango::Layout::new(context);
        // Native style tags explicitly set the weight and slant.
        let mut plain = font.clone();
        plain.set_weight(pango::Weight::Normal);
        plain.set_style(pango::Style::Normal);
        layout.set_font_description(Some(&plain));
        layout.set_text(" ");
        let space = layout.size().0;
        Self {
            layout,
            context_serial: context.serial(),
            font_serial: context.font_map().map(|map| map.serial()),
            space,
            face: (false, false),
            gaps: HashMap::new(),
        }
    }

    pub(super) fn matches(&self, context: &pango::Context) -> bool {
        self.layout.context() == *context
            && self.context_serial == context.serial()
            && self.font_serial == context.font_map().map(|map| map.serial())
    }

    fn gap(&mut self, font: &pango::FontDescription, cell: &TerminalCell) -> i32 {
        let face = (cell.flags.bold(), cell.flags.italic());
        let key = (cell.character, face.0, face.1);
        if let Some(&gap) = self.gaps.get(&key) {
            return gap;
        }
        if self.face != face {
            let mut desc = font.clone();
            desc.set_weight(if face.0 {
                pango::Weight::Bold
            } else {
                pango::Weight::Normal
            });
            desc.set_style(if face.1 {
                pango::Style::Italic
            } else {
                pango::Style::Normal
            });
            self.layout.set_font_description(Some(&desc));
            self.face = face;
        }
        self.layout
            .set_text(cell.character.encode_utf8(&mut [0; 4]));
        let width = self.layout.size().0;
        // Leave missing glyphs and over-wide ink alone. Keep fractional
        // advances in Pango units so a long run never accumulates rounding.
        let gap = if width > 0 && self.layout.unknown_glyphs_count() == 0 {
            self.space.saturating_mul(2).saturating_sub(width).max(0)
        } else {
            0
        };
        if self.gaps.len() == 2048 {
            self.gaps.clear();
        }
        self.gaps.insert(key, gap);
        gap
    }
}

impl TerminalView {
    pub(super) fn wide_spacing(
        &self,
        font: &pango::FontDescription,
        cell: &TerminalCell,
        column: usize,
        columns: usize,
    ) -> i32 {
        // Only single, VT-certified double-width CJK cells come here.
        // Leave emoji, grapheme clusters and private-use symbols to Pango.
        if !matches!(cell.character as u32,
            0x2e80..=0x9fff | 0xac00..=0xd7a3 | 0xf900..=0xfaff |
            0xfe10..=0xfe19 | 0xfe30..=0xfe6f | 0xff01..=0xff60 |
            0xffe0..=0xffe6 | 0x20000..=0x323af)
        {
            return 0;
        }
        let mut cache = self.wide_cells.borrow_mut();
        let metrics = cache.get_or_insert_with(|| Metrics::new(&self.widget.pango_context(), font));
        let gap = metrics.gap(font, cell);
        // Pango suppresses a half-space on the outer edge of a paragraph.
        if column == 0 || column + 2 == columns {
            gap.saturating_mul(2)
        } else {
            gap
        }
    }
}

impl PaintTags {
    // Dense color runs are painted in one Pango layout. The invisible
    // GtkTextView text underneath must retain the very same hit geometry.
    // Coalesce equal spacing across adjacent colors into a single range.
    pub(super) fn space_dense_row(
        &mut self,
        buffer: &gtk4::TextBuffer,
        mut offset: i32,
        row: &PresentedRow,
    ) {
        let Some(dense) = row.dense.as_ref().filter(|dense| !dense.ascii) else {
            return;
        };
        let mut runs = row.tags.iter().zip(dense.run_lengths.iter()).peekable();
        while let Some((entry, &length)) = runs.next() {
            let start = offset;
            offset += length;
            let gap = entry.style.letter_spacing;
            if gap <= 0 {
                continue;
            }
            while let Some((_, &more)) = runs.next_if(|(tag, _)| tag.style.letter_spacing == gap) {
                offset += more;
            }
            let gate = &self.conceal_gate;
            let tag = self.dense_spacing.entry(gap).or_insert_with(|| {
                let tag = gtk4::TextTag::builder().letter_spacing(gap).build();
                gate.owned([0, 0, 0, 0, 1, 0], || buffer.tag_table().add(&tag));
                tag
            });
            gate.owned([0, 1, 0, 0, 0, 0], || {
                buffer.apply_tag(
                    &*tag,
                    &buffer.iter_at_offset(start),
                    &buffer.iter_at_offset(offset),
                )
            });
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn alternate_cjk_columns_follow_the_cell_grid_through_repaint_and_resize() {
    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("DejaVu Sans Mono 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .default_width(720)
        .default_height(300)
        .child(&view.widget)
        .build();
    window.present();
    let mut terminal = jterm_engine::terminal::Terminal::new(8, 32).unwrap();
    terminal.enable_grapheme_clusters();
    let present = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        while glib::MainContext::default().iteration(false) {}
    };
    terminal.feed(b"\x1b[?1049h\x1b[?25l").unwrap();
    for (i, row) in [
        "|abcdefghijkl",
        "|中文中文中文",
        "|中文  ab中文",
        "中文中文中文 ",
        "|\x1b[1m中文中文中文",
        "|\x1b[8m中文\x1b[0mabcdefgh",
    ]
    .iter()
    .enumerate()
    {
        let n = i + 1;
        terminal
            .feed(format!("\x1b[{n};1H{row}\x1b[0m\x1b[{n};14H║").as_bytes())
            .unwrap();
    }
    let check = || {
        let buffer = view.widget.buffer();
        let at = |row, offset| buffer.iter_at_line_offset(row, offset).unwrap();
        let x = |row, offset| view.widget.iter_location(&at(row, offset)).x();
        let reference = x(0, 13);
        let sample = view.widget.create_pango_layout(None);
        for row in 1..6 {
            let mut font = view.theme().font;
            if row == 4 {
                font.set_weight(pango::Weight::Bold);
            }
            sample.set_font_description(Some(&font));
            sample.set_text("  ");
            let target = sample.size().0;
            // Missing or wider fallback glyphs cannot be fitted by adding space.
            if ["中", "文"].iter().any(|ch| {
                sample.set_text(ch);
                sample.unknown_glyphs_count() > 0 || sample.size().0 > target
            }) {
                continue;
            }
            let first = buffer.iter_at_line(row).unwrap();
            let mut end = first;
            end.forward_to_line_end();
            let text = buffer.text(&first, &end, true);
            let before = text.split_once('║').unwrap().0.chars().count() as i32;
            assert!(
                (x(row, before) - reference).abs() <= 1,
                "row {row} {text:?}"
            );
        }
        let area = view.widget.iter_location(&at(1, 1));
        let y = area.y() + area.height() / 2;
        for half in 0..=1 {
            let x = area.x() + (1 + 2 * half) * area.width() / 4;
            assert_eq!(view.text_cell_at(x, y), Some(((1 + half) as usize, 1)));
        }
        assert_eq!(buffer.text(&at(1, 0), &at(1, 8), true), "|中文中文中文║");
    };
    present(&terminal);
    check();
    terminal.feed(b"\x1b[2;2H\x1b[?25h").unwrap();
    present(&terminal);
    check();
    terminal.feed(b"\x1b[2;4H").unwrap();
    present(&terminal);
    check();
    view.set_font(&pango::FontDescription::from_string("DejaVu Sans Mono 15"));
    present(&terminal);
    check();
    view.widget.pango_context().changed();
    present(&terminal);
    check();
    terminal.feed(b"\x1b[?1049l").unwrap();
    present(&terminal);
    assert!(view.wide_cells.borrow().is_none());
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn primary_cjk_prefixes_keep_ascii_columns_in_live_and_archived_rows() {
    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("DejaVu Sans Mono 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .default_width(640)
        .default_height(210)
        .child(&view.widget)
        .build();
    window.present();
    let mut terminal = jterm_engine::terminal::Terminal::new(5, 32).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("|read ./file\r\n|编译 ./file".as_bytes())
        .unwrap();
    let check = || {
        while glib::MainContext::default().iteration(false) {}
        let buffer = view.widget.buffer();
        let at = |row, offset| buffer.iter_at_line_offset(row, offset).unwrap();
        let reference = view.widget.iter_location(&at(0, 6));
        let path = view.widget.iter_location(&at(1, 4));
        let sample = view.widget.create_pango_layout(None);
        sample.set_font_description(Some(&view.theme().font));
        sample.set_text("  ");
        let target = sample.size().0;
        if ["编", "译"].iter().all(|ch| {
            sample.set_text(ch);
            sample.unknown_glyphs_count() == 0 && sample.size().0 <= target
        }) {
            assert!(
                path.x().abs_diff(reference.x()) <= 1,
                "{path:?} vs {reference:?}"
            );
        }
        assert_eq!(
            view.text_cell_at(path.x() + path.width() / 2, path.y() + path.height() / 2),
            Some((6, 1))
        );
        buffer.select_range(&at(1, 1), &at(1, 10));
        assert_eq!(view.selected_text().as_deref(), Some("编译 ./file"));
        buffer.place_cursor(&at(1, 0));
    };
    view.present(&terminal.frame().unwrap(), 0, None, None);
    check();
    terminal
        .feed(b"\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9")
        .unwrap();
    let page = capture_scrollback(&terminal, 5);
    view.present(
        &page.frame,
        page.live_margin_gaps,
        page.history.as_ref(),
        page.colors.as_ref(),
    );
    check();
    window.close();
}
