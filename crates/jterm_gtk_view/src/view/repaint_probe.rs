//! GTK buffer work in isolation, excluding PTY parsing and compositor time.
use super::*;

#[test]
#[ignore = "requires an isolated GTK display"]
fn measure_style_refresh() {
    use std::fmt::Write;
    gtk4::init().unwrap();
    for case in [
        "background",
        "labels",
        "wide",
        "changing",
        "bands",
        "distinct",
    ] {
        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string("Monospace 10"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        let buffer = view.widget.buffer();
        let edits = Rc::new(Cell::new(0));
        buffer.connect_changed({
            let edits = edits.clone();
            move |_| edits.set(edits.get() + 1)
        });
        let mut t = jterm_engine::terminal::Terminal::new(40, 120).unwrap();
        t.enable_grapheme_clusters();
        t.feed(b"\x1b[?25l").unwrap();
        let mut costs = Vec::new();
        for step in 0..110 {
            let mut bytes = String::new();
            for row in 1..=40 {
                let color = 31 + ((step + row) % 6);
                write!(bytes, "\x1b[{row};1H").unwrap();
                match case {
                    "background" => {
                        write!(bytes, "  \x1b[48;2;{};20;80m{}\x1b[m", step, " ".repeat(24))
                    }
                    "labels" => write!(
                        bytes,
                        "job {row:02} \x1b[{color}mready\x1b[m | queue \x1b[1;34mwaiting\x1b[m"
                    ),
                    "wide" => write!(bytes, "\x1b[{color}m编译 e\u{301} 界\x1b[0m  row {row:02}"),
                    "changing" => {
                        write!(bytes, "job {row:02} \x1b[{color}m{step:03}\x1b[m | queue")
                    }
                    "bands" | "distinct" => {
                        let group = if case == "bands" { (row - 1) / 4 } else { row };
                        for col in 0..48 {
                            let ink = 31 + ((step + col) % 6);
                            write!(
                                bytes,
                                "\x1b[{ink}m{}",
                                char::from(b'A' + ((group + col) % 26) as u8)
                            )
                            .unwrap();
                        }
                        write!(bytes, "\x1b[m")
                    }
                    _ => unreachable!(),
                }
                .unwrap();
            }
            t.feed(bytes.as_bytes()).unwrap();
            let frame = t.frame().unwrap();
            let then = std::time::Instant::now();
            view.present(&frame, t.live_margin_gaps(), None, None);
            let ns = then.elapsed().as_nanos();
            if step == 9 {
                edits.set(0);
            }
            if step >= 10 {
                costs.push(ns);
            }
            assert_eq!(buffer.line_count(), 40);
        }
        assert_eq!(t.unsupported_count(), 0);
        println!("refresh {case} {} {costs:?}", edits.get());
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn incremental_recolor_matches_rebuilt_pixels_and_shares_dense_nodes() {
    use std::time::{Duration, Instant};
    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    view.set_line_height_scale(1.2);
    let window = gtk4::Window::builder()
        .decorated(false)
        .default_width(800)
        .default_height(240)
        .child(&view.widget)
        .build();
    window.present();
    let renderer = window.renderer().unwrap();
    println!("renderer={}", renderer.type_().name());
    if std::env::var("GSK_RENDERER").as_deref() == Ok("vulkan") {
        assert_eq!(renderer.type_().name(), "GskVulkanRenderer");
    }
    let pixels = || {
        let clock = window.frame_clock().unwrap();
        let ready = Rc::new(Cell::new(false));
        let done = ready.clone();
        let id = clock.connect_after_paint(move |_| done.set(true));
        let deadline = Instant::now() + Duration::from_secs(4);
        view.widget.queue_draw();
        while !ready.get() {
            assert!(Instant::now() < deadline);
            if !glib::MainContext::default().iteration(false) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        clock.disconnect(id);
        let snapshot = gtk4::Snapshot::new();
        window.snapshot_child(&view.widget, &snapshot);
        let texture = renderer.render_texture(snapshot.to_node().unwrap(), None);
        gdk::TextureDownloader::new(&texture)
            .download_bytes()
            .0
            .to_vec()
    };
    let mut t = jterm_engine::terminal::Terminal::new(8, 64).unwrap();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    let show =
        |t: &jterm_engine::terminal::Terminal| view.present(&t.frame().unwrap(), 0, None, None);
    let content = |phase: usize| {
        use std::fmt::Write;
        let mut packet = format!(
            "\x1b[?25l\x1b[H\x1b[{}m  row A  \x1b[mend\x1b[2;1H\x1b[{};4m界 e\u{301}\x1b[m",
            41 + phase,
            31 + phase
        );
        for row in 3..=6 {
            write!(packet, "\x1b[{row};1H").unwrap();
            for col in 0..48 {
                let color = 31 + (col + phase + usize::from(row == 5)) % 6;
                let ch = if row == 6 && col == 41 { 'x' } else { 'a' };
                write!(packet, "\x1b[{color};44m{ch}").unwrap();
            }
            packet.push_str("\x1b[m");
        }
        packet
    };
    t.feed(content(0).as_bytes()).unwrap();
    show(&t);
    let before = pixels();
    for phase in [1, 2] {
        t.feed(content(phase).as_bytes()).unwrap();
        show(&t);
        {
            let presentation = view.presentation.borrow();
            let rows = &presentation.as_ref().unwrap().rows;
            let dense = |n: usize| rows[n].dense.as_ref().unwrap();
            assert!(Rc::ptr_eq(dense(2), dense(3)));
            assert!(!Rc::ptr_eq(dense(3), dense(4)));
            assert!(!Rc::ptr_eq(dense(4), dense(5)));
        }
        let actual = pixels();
        assert!(before != actual);
        view.appearance_changed.set(true);
        show(&t);
        let rebuilt = pixels();
        assert!(
            actual == rebuilt,
            "incremental pixels differ at phase {phase}"
        );
    }
    window.close();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn style_changes_keep_text_and_external_mutations_force_repair() {
    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 10"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let mut t = jterm_engine::terminal::Terminal::new(2, 32).unwrap();
    t.enable_grapheme_clusters();
    let mut paint = |color: usize, split: usize| {
        t.feed(
            format!(
                "\x1b[?25l\x1b[H\x1b[{color}m{}\x1b[0m{}\x1b[2;1H\x1b[{color}m界e\u{301}\x1b[m",
                "a".repeat(split),
                "a".repeat(12 - split)
            )
            .as_bytes(),
        )
        .unwrap();
        view.present(&t.frame().unwrap(), 0, None, None);
    };
    paint(31, 3);
    let buffer = view.widget.buffer();
    let text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let expected = text();
    let edits = Rc::new(Cell::new(0));
    buffer.connect_changed({
        let edits = edits.clone();
        move |_| edits.set(edits.get() + 1)
    });
    for (color, split) in [(32, 3), (33, 3), (35, 7), (36, 7)] {
        paint(color, split);
        assert_eq!(text(), expected);
        assert_eq!(edits.get(), 0);
    }
    buffer.insert(&mut buffer.iter_at_offset(2), "foreign");
    edits.set(0);
    paint(31, 7);
    assert_eq!(text(), expected);
    assert!(edits.get() > 0);
}

fn scroll_fixture(kind: &str, rows: usize) -> (TerminalView, jterm_engine::terminal::Terminal) {
    use std::fmt::Write;
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let mut t = jterm_engine::terminal::Terminal::new(rows, 120).unwrap();
    t.enable_grapheme_clusters();
    t.enable_primary_reflow();
    t.feed(b"\x1b[?25l").unwrap();
    let run = match kind {
        "plain" | "links" => 0,
        "color" => 96,
        "bands" => 16,
        "dense" | "wide" | "combining" => 1,
        _ => unreachable!(),
    };
    for row in 0..rows * 6 {
        let mut line = String::new();
        let columns = if kind == "wide" { 56 } else { 96 };
        for column in 0..columns {
            if run != 0 && column % run == 0 {
                let color = 31 + (column / run + row) % 6;
                write!(line, "\x1b[{color}m").unwrap();
            }
            if kind == "links" {
                match column {
                    12 => line.push_str("\x1b]8;;https://example.test/\x07"),
                    49 => line.push_str("\x1b]8;;\x07"),
                    _ => {}
                }
            }
            if kind == "wide" {
                line.push(if (row + column) % 2 == 0 {
                    '见'
                } else {
                    '文'
                });
            } else {
                line.push(char::from(b'A' + (row % 26) as u8));
                if kind == "combining" {
                    line.push('\u{301}');
                }
            }
        }
        line.push_str("\x1b[m\r\n");
        t.feed(line.as_bytes()).unwrap();
    }
    (view, t)
}

fn present_scroll(view: &TerminalView, page: &crate::viewport::ViewportFrame) {
    view.present(
        &page.frame,
        page.live_margin_gaps,
        page.history.as_ref(),
        page.colors.as_ref(),
    );
}

// Measure only synchronous GTK presentation. All viewport frames have
// already been captured. Returning to the first page must preserve its text.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "manual GTK scroll preparation benchmark, requires a private display"]
fn archive_scroll_preparation_cost() {
    gtk4::init().unwrap();
    let cpu = || {
        std::fs::read_to_string("/proc/thread-self/schedstat")
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    for kind in [
        "plain",
        "links",
        "color",
        "bands",
        "dense",
        "wide",
        "combining",
    ] {
        let (view, terminal) = scroll_fixture(kind, 30);
        let pages: Vec<_> = (65..=95)
            .map(|p| capture_scrollback(&terminal, p))
            .collect();
        let buffer = view.widget.buffer();
        let inserts = Rc::new(Cell::new(0));
        buffer.connect_insert_text({
            let count = inserts.clone();
            move |_, _, _| count.set(count.get() + 1)
        });
        present_scroll(&view, &pages[0]);
        let text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        let reference = text();
        for span in [1, 30] {
            for trial in 0..4 {
                inserts.set(0);
                let start = cpu();
                for _ in 0..180 / span {
                    for page in pages[1..=span].iter().chain(pages[..span].iter().rev()) {
                        present_scroll(&view, page);
                    }
                }
                let elapsed = cpu() - start;
                assert_eq!(text(), reference);
                println!(
                    "archive_scroll corpus={kind} span={span} trial={trial} moves=360 thread_cpu_ns={elapsed} inserts={}",
                    inserts.get()
                );
            }
        }
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn single_row_history_scroll_recovers_the_same_dense_shapes() {
    gtk4::init().unwrap();
    let (view, t) = scroll_fixture("dense", 8);
    let current = capture_scrollback(&t, 16);
    let present = |page: &crate::viewport::ViewportFrame| {
        present_scroll(&view, page);
        let buffer = view.widget.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true)
    };
    let shapes = || {
        let presentation = view.presentation.borrow();
        presentation
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.dense.as_ref().expect("dense archive row").clone())
            .collect::<Vec<_>>()
    };
    let expected = present(&current);
    let original = shapes();
    assert_eq!(original.len(), 8);
    for offset in [15, 17, 15, 17] {
        let page = capture_scrollback(&t, offset);
        assert!(Arc::ptr_eq(
            &current.history.as_ref().unwrap().layout,
            &page.history.as_ref().unwrap().layout,
        ));
        assert_ne!(present(&page), expected);
        assert_eq!(present(&current), expected);
        for (index, (before, after)) in original.iter().zip(shapes()).enumerate() {
            assert!(
                Rc::ptr_eq(before, &after),
                "reshaped row {index} via {offset}"
            );
        }
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn nonadjacent_dense_rows_share_only_matching_text_and_colors() {
    use std::fmt::Write;
    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let mut terminal = jterm_engine::terminal::Terminal::new(5, 64).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed(b"\x1b[?25l").unwrap();
    for phase in 0..4 {
        let mut packet = String::new();
        // Rows zero and two form A B A. The final two rows differ from A
        // only at the last glyph or in the foreground palette respectively.
        for row in 0..5 {
            write!(packet, "\x1b[{};1H", row + 1).unwrap();
            for column in 0..48 {
                let color = 31 + (column + phase + usize::from(row == 4)) % 6;
                let character = if row == 1 {
                    char::from(b'K' + phase as u8)
                } else if row == 3 && column == 47 {
                    'z'
                } else {
                    char::from(b'A' + phase as u8)
                };
                write!(packet, "\x1b[{color}m{character}").unwrap();
            }
            packet.push_str("\x1b[m");
        }
        terminal.feed(packet.as_bytes()).unwrap();
        view.present(&terminal.frame().unwrap(), 0, None, None);
        let presentation = view.presentation.borrow();
        let rows = &presentation.as_ref().unwrap().rows;
        let dense = |index: usize| rows[index].dense.as_ref().expect("dense color row");
        assert!(Rc::ptr_eq(dense(0), dense(2)), "A B A phase {phase}");
        for different in [1, 3, 4] {
            assert!(
                !Rc::ptr_eq(dense(0), dense(different)),
                "distinct text or color at row {different}, phase {phase}"
            );
        }
        let buffer = view.widget.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], lines[2]);
        assert_ne!(lines[0], lines[3]);
        assert_eq!(lines[0], lines[4]);
    }
    assert_eq!(terminal.unsupported_count(), 0);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn padded_ascii_backgrounds_match_individual_fills_after_a_host_tag() {
    use std::fmt::Write;
    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    view.set_line_height_scale(1.2);
    let window = gtk4::Window::builder().child(&view.widget).build();
    gtk4::prelude::WidgetExt::realize(&window);
    gtk4::prelude::WidgetExt::realize(&view.widget);
    let mut terminal = jterm_engine::terminal::Terminal::new(1, 64).unwrap();
    let mut packet = String::from("\x1b[?25l");
    for column in 0..48 {
        let paper = [41, 44, 49][column / 16];
        write!(packet, "\x1b[{};{paper}mA", 31 + column % 6).unwrap();
    }
    terminal.feed(packet.as_bytes()).unwrap();
    view.present(&terminal.frame().unwrap(), 0, None, None);
    let padding = |dense: bool| {
        view.widget.measure(gtk4::Orientation::Horizontal, -1);
        view.widget.measure(gtk4::Orientation::Vertical, 512);
        view.widget.allocate(512, 64, -1, None);
        let snapshot = gtk4::Snapshot::new();
        let presentation = view.presentation.borrow();
        let shown = presentation.as_ref().unwrap();
        assert_eq!(shown.rows[0].dense.is_some(), dense);
        shown.snapshot_line_padding(&view.widget, &snapshot);
        let node = snapshot.to_node().expect("two solid backgrounds");
        let count = node
            .downcast_ref::<gtk4::gsk::ContainerNode>()
            .unwrap()
            .n_children();
        let clip = graphene::Rect::new(0., 0., 512., 64.);
        let texture = window
            .renderer()
            .unwrap()
            .render_texture(&node, Some(&clip));
        (
            count,
            gdk::TextureDownloader::new(&texture).download_bytes().0,
        )
    };
    let (merged, pixels) = padding(true);
    assert_eq!(merged, 2);
    // Registering a host tag restores native runs. A neutral tag leaves
    // every color and glyph unchanged for the pixel comparison.
    let buffer = view.widget.buffer();
    let tag = gtk4::TextTag::new(None);
    buffer.tag_table().add(&tag);
    buffer.apply_tag(&tag, &buffer.start_iter(), &buffer.end_iter());
    let (individual, reference) = padding(false);
    assert_eq!(individual, 32);
    assert!(pixels == reference, "coalescing changed background pixels");
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn dense_recolor_retains_untouched_glyphs_and_matches_reshaping() {
    use gtk4::gsk;
    use std::fmt::Write;
    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder().child(&view.widget).build();
    gtk4::prelude::WidgetExt::realize(&window);
    gtk4::prelude::WidgetExt::realize(&view.widget);
    let renderer = window.renderer().unwrap();
    let mut terminal = jterm_engine::terminal::Terminal::new(1, 64).unwrap();
    let mut previous: Option<gsk::ContainerNode> = None;
    let mut expected = Vec::new();
    for rebuild in [false, true] {
        for phase in 0..8 {
            let mut data = String::from("\x1b[?25l\x1b[H");
            for col in 0..48 {
                let ink = match (phase, col) {
                    (1, 6) | (2, 12) => 35,
                    _ => 31 + col % 6,
                };
                let paper = match phase {
                    3 => 41,
                    4 => 44,
                    _ => 49,
                };
                let ch = match (phase, col) {
                    (6, 47) => 'X',
                    (7, 13) => 'é',
                    _ => 'A',
                };
                write!(data, "\x1b[{ink};{paper}m{ch}").unwrap();
            }
            terminal.feed(data.as_bytes()).unwrap();
            view.appearance_changed.set(rebuild);
            view.present(&terminal.frame().unwrap(), 0, None, None);
            let snapshot = gtk4::Snapshot::new();
            {
                let shown = view.presentation.borrow();
                let dense = shown.as_ref().unwrap().rows[0].dense.as_ref().unwrap();
                dense.snapshot(&snapshot, DenseRowPart::Whole);
            }
            let node = snapshot.to_node().unwrap();
            if !rebuild && phase < 3 {
                let group = node.downcast_ref::<gsk::ContainerNode>().unwrap();
                assert_eq!(group.n_children(), 48);
                if let Some(before) = previous.take() {
                    for index in 0..48 {
                        let changed = index == 6 || (phase == 2 && index == 12);
                        assert_eq!(
                            before.child(index).as_ptr() == group.child(index).as_ptr(),
                            !changed,
                            "phase {phase}, glyph {index}"
                        );
                    }
                }
                previous = Some(group.clone());
            }
            let clip = graphene::Rect::new(0., 0., 512., 48.);
            let pixels = |node: &gsk::RenderNode| {
                let texture = renderer.render_texture(node, Some(&clip));
                gdk::TextureDownloader::new(&texture).download_bytes().0
            };
            let actual = pixels(&node);
            if rebuild {
                assert!(
                    expected[phase] == actual,
                    "different pixels in phase {phase}"
                );
            } else {
                if phase == 2 {
                    // A new Pango serial must rebuild with the current colors.
                    view.widget.pango_context().changed();
                    let snapshot = gtk4::Snapshot::new();
                    let shown = view.presentation.borrow();
                    let dense = shown.as_ref().unwrap().rows[0].dense.as_ref().unwrap();
                    dense.snapshot(&snapshot, DenseRowPart::Whole);
                    assert!(actual == pixels(&snapshot.to_node().unwrap()));
                }
                expected.push(actual);
            }
        }
    }
    assert_eq!(terminal.unsupported_count(), 0);
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn prompt_edits_move_the_block_without_replacing_the_row() {
    gtk4::init().unwrap();
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let live = TerminalView::new(theme.clone());
    let fresh = TerminalView::new(theme);
    let buffer = live.widget.buffer();
    let deleted = Rc::new(Cell::new(0));
    buffer.connect_delete_range({
        let deleted = deleted.clone();
        move |_, start, end| deleted.set(deleted.get() + end.offset() - start.offset())
    });
    let verify = |view: &TerminalView| {
        let shown = view.presentation.borrow();
        let shown = shown.as_ref().unwrap();
        let row = &shown.rows[0];
        let buffer = &shown.buffer;
        let styles: Vec<_> = (0..64)
            .map(|column| {
                let at = buffer.iter_at_line_offset(0, column).unwrap();
                let tags = at.tags();
                assert_eq!(tags.len(), 2, "column {column}");
                assert!(tags.contains(&shown.tags.font));
                let entry = row
                    .tags
                    .iter()
                    .find(|entry| tags.contains(entry.tag.get().unwrap()))
                    .unwrap();
                entry.style
            })
            .collect();
        (
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
            styles,
            row.cursor,
            row.blank_tail,
            row.copy.suffix_start,
        )
    };
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
    terminal.enable_grapheme_clusters();
    let mut update = |packet: &str, width: Option<i32>| {
        terminal.feed(packet.as_bytes()).unwrap();
        let frame = terminal.frame().unwrap();
        deleted.set(0);
        live.present(&frame, terminal.live_margin_gaps(), None, None);
        fresh.appearance_changed.set(true);
        fresh.present(&frame, terminal.live_margin_gaps(), None, None);
        assert!(
            verify(&live) == verify(&fresh),
            "stale edit after {packet:?}"
        );
        if let Some(width) = width {
            assert_eq!(deleted.get(), width, "unexpected edit after {packet:?}");
        }
    };
    update("\x1b[2 qprompt ", None);
    update("a", Some(1));
    update("bc ", Some(3));
    update("\x08\x08\x1b[K", Some(2));
    update("\x08\x1b[K", Some(1));
    update("\x1b[6 q", None);
    update("\x1b[1;3HX", Some(1));
    update("\x1b[1;9Htail", Some(4));
    update("\x1b[1;9H\x1b[K", Some(4));
    update("\x1b[1;1HZ", Some(1));
    update("\x1b[1;64HX", Some(1));
    // A foreign edit may leave the same width. A partial edit must
    // restore the published contents before relying on private ranges.
    buffer.delete(&mut buffer.iter_at_offset(1), &mut buffer.iter_at_offset(2));
    buffer.insert(&mut buffer.iter_at_offset(1), "!");
    update("\x1b[1;5HQ", Some(64));
    update("\x1b[2 q\x1b[1;6H\x1b[32mtest", None);
    assert_eq!(terminal.unsupported_count(), 0);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn reentrant_delete_during_prompt_edit_rebuilds_the_buffer() {
    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let mut t = jterm_engine::terminal::Terminal::new(2, 32).unwrap();
    let buffer = view.widget.buffer();
    t.feed(b"\x1b[6 qabcde").unwrap();
    view.present(&t.frame().unwrap(), 0, None, None);
    let changed = Rc::new(Cell::new(false));
    buffer.connect_local("delete-range", true, {
        let changed = changed.clone();
        move |values| {
            if !changed.replace(true) {
                let buffer = values[0].get::<gtk4::TextBuffer>().unwrap();
                buffer.insert(&mut buffer.end_iter(), "foreign");
            }
            None
        }
    });
    t.feed(b"\x1b[1;3HX").unwrap();
    view.present(&t.frame().unwrap(), 0, None, None);
    assert!(changed.get());
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    assert_eq!(text.as_str(), format!("{:<32}\n{:32}", "abXde", ""));
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn mixed_block_edit_rebuilds_after_foreign_delete() {
    gtk4::init().unwrap();
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let state = |view: &TerminalView| {
        let shown = view.presentation.borrow();
        let shown = shown.as_ref().unwrap();
        let buffer = &shown.buffer;
        let row = &shown.rows[0];
        let mut end = buffer.start_iter();
        end.forward_to_line_end();
        let styles: Vec<_> = (0..end.offset())
            .map(|offset| {
                let tags = buffer.iter_at_offset(offset).tags();
                assert_eq!(tags.len(), 2);
                assert!(tags.contains(&shown.tags.font));
                row.tags
                    .iter()
                    .find(|entry| tags.contains(entry.tag.get().unwrap()))
                    .unwrap()
                    .style
            })
            .collect();
        (
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
            styles,
            row.cursor,
            row.copy.suffix_start,
            row.blank_tail,
            (0..64).map(|c| row.character_range(c)).collect::<Vec<_>>(),
        )
    };
    // Use independent trusted buffers: the injected foreign edit retires
    // each native mutation gate instead of silently recertifying it.
    for (initial, packet, expected) in [
        ("\x1b[2 q\x1b[32muser\x1b[m $ 界终", "端A", 3),
        ("\x1b[2 q\x1b[32muser\x1b[m $ 界终端A", "\x08\x1b[K", 1),
        ("\x1b[6 q\x1b[32mname\x1b[m> abc界", "中", 2),
    ] {
        let view = TerminalView::new(theme.clone());
        let reference = TerminalView::new(theme.clone());
        let mut t = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
        t.enable_grapheme_clusters();
        t.feed(initial.as_bytes()).unwrap();
        view.present(&t.frame().unwrap(), 0, None, None);
        let buffer = view.widget.buffer();
        let first_delete = Rc::new(Cell::new(None));
        buffer.connect_delete_range({
            let first_delete = first_delete.clone();
            move |_, a, b| {
                if first_delete.get().is_none() {
                    first_delete.set(Some(b.offset() - a.offset()));
                }
            }
        });
        let changed = Rc::new(Cell::new(false));
        buffer.connect_local("delete-range", true, {
            let changed = changed.clone();
            move |values| {
                if !changed.replace(true) {
                    let buffer = values[0].get::<gtk4::TextBuffer>().unwrap();
                    buffer.insert(&mut buffer.end_iter(), "foreign");
                }
                None
            }
        });
        t.feed(packet.as_bytes()).unwrap();
        let frame = t.frame().unwrap();
        view.present(&frame, 0, None, None);
        reference.present(&frame, 0, None, None);
        assert_eq!(first_delete.get(), Some(expected));
        assert!(changed.get());
        assert!(state(&view) == state(&reference), "repair after {packet:?}");
    }
}

thread_local! {
    static TRACE_PROMPT_EDIT: Cell<bool> = const { Cell::new(false) };
}

// Distinguish a declined edit from a row which never reached edit_prompt.
// Only synthetic fixture packets enable this bounded test-only witness.
pub(super) fn record_prompt_route(
    index: usize,
    native: bool,
    cursor_only: bool,
    style_only: bool,
    dense_view: bool,
) {
    if TRACE_PROMPT_EDIT.get() {
        eprintln!(
            "PROMPT_EDIT_ROUTE row={index} native={native} cursor_only={cursor_only} style_only={style_only} dense_view={dense_view}"
        );
    }
}

// Inspect the proposed row before the actual edit admission. Only the
// fixed synthetic packets below enable this witness; no additional GTK
// signals, tag materialization, text capture, or tag reference retention.
pub(super) fn record_prompt_attempt(
    previous: &PresentedRow,
    next: &PresentedRow,
    scratch: &RowPaintScratch,
    block_cursor: bool,
    gate: &conceal_linear::Gate,
) {
    if !TRACE_PROMPT_EDIT.get() {
        return;
    }
    if previous.tags.len() > 64 || next.tags.len() > 64 {
        eprintln!("PROMPT_EDIT_ATTEMPT oversized style witness");
        return;
    }
    let styles = |row: &PresentedRow| {
        row.tags
            .iter()
            .map(|entry| {
                (
                    entry.style.fixed_space,
                    entry.style.letter_spacing,
                    entry.tag.get().is_some(),
                )
            })
            .collect::<Vec<_>>()
    };
    let identity: Vec<Vec<bool>> = previous
        .tags
        .iter()
        .map(|old| next.tags.iter().map(|new| Rc::ptr_eq(old, new)).collect())
        .collect();
    eprintln!(
        "PROMPT_EDIT_ATTEMPT block={block_cursor} trusted={} cursor={:?}->{:?} prompt_runs={}->{} \
         lengths={:?}->{:?} styles={:?}->{:?} same_style_tag={identity:?}",
        gate.current(),
        previous.cursor,
        next.cursor,
        previous.has_prompt_runs(),
        next.has_prompt_runs(),
        previous.native_run_lengths,
        scratch.run_lengths,
        styles(previous),
        styles(next),
    );
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn styled_prompt_preserves_prefix_tags_copy_and_cursor_geometry() {
    gtk4::init().unwrap();
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let live = TerminalView::new(theme.clone());
    let reference = TerminalView::new(theme);
    let buffer = live.widget.buffer();
    let deleted = Rc::new(Cell::new(0));
    buffer.connect_delete_range({
        let deleted = deleted.clone();
        move |_, a, b| deleted.set(deleted.get() + b.offset() - a.offset())
    });
    let state = |view: &TerminalView| {
        let shown = view.presentation.borrow();
        let shown = shown.as_ref().unwrap();
        let row = &shown.rows[0];
        let buffer = &shown.buffer;
        let mut end = buffer.start_iter();
        end.forward_to_line_end();
        let styles: Vec<_> = (0..end.offset())
            .map(|offset| {
                let tags = buffer.iter_at_offset(offset).tags();
                assert_eq!(tags.len(), 2, "extra tag at {offset}");
                assert!(tags.contains(&shown.tags.font));
                row.tags
                    .iter()
                    .find(|entry| tags.contains(entry.tag.get().unwrap()))
                    .unwrap()
                    .style
            })
            .collect();
        let offsets: Vec<_> = (0..64).map(|c| row.character_range(c)).collect();
        (
            buffer.text(&buffer.start_iter(), &end, true),
            styles,
            row.cursor,
            row.copy.suffix_start,
            row.blank_tail,
            offsets,
        )
    };
    let mut t = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
    t.enable_grapheme_clusters();
    let mut apply = |packet: &str, changed: Option<i32>| {
        t.feed(packet.as_bytes()).unwrap();
        let frame = t.frame().unwrap();
        deleted.set(0);
        let trace = matches!(
            packet,
            "终" | "端A" | "\x08\x1b[K" | "界" | "中" | "a\u{301}"
        );
        if trace {
            eprintln!("PROMPT_EDIT_PACKET {packet:?}");
        }
        TRACE_PROMPT_EDIT.set(trace);
        live.present(&frame, t.live_margin_gaps(), None, None);
        TRACE_PROMPT_EDIT.set(false);
        if trace {
            eprintln!("PROMPT_EDIT_DELETED {}", deleted.get());
        }
        reference.appearance_changed.set(true);
        reference.present(&frame, t.live_margin_gaps(), None, None);
        assert!(
            state(&live) == state(&reference),
            "stale text or geometry after {packet:?}"
        );
        if let Some(count) = changed {
            assert_eq!(deleted.get(), count, "wrong edit range after {packet:?}");
        }
    };
    apply("\x1b[2 q\x1b[32muser\x1b[34m@host\x1b[m $ abc", None);
    apply("d", Some(1));
    apply("ef", Some(2));
    apply("\x08\x08\x1b[K", Some(2));
    apply("\x1b[6 q", None);
    apply("\x1b[1;14HX", Some(1));
    apply("\x1b[1;64HZ", Some(1));
    // The same tag sequence with shifted boundaries cannot reuse the old prefix.
    apply("\r\x1b[2K\x1b[32mus\x1b[34mer@host\x1b[m $ abc", Some(64));
    apply(
        "\x1b[2 q\r\x1b[2K\x1b[32m终端\x1b[34m e\u{301}\x1b[m $ abc",
        None,
    );
    apply("def", Some(3));
    apply("\x08\x1b[K", Some(1));
    apply("\x1b[6 q", None);
    apply("\x1b[1;11HQ", Some(1));
    apply("\x1b[1;2H界", None);
    // The GTK removal count is in Unicode scalars, not display columns.
    // A wide glyph takes two spaces on entry and returns both on deletion.
    apply("\r\x1b[2K\x1b[2 q\x1b[32muser\x1b[m $ 界", None);
    apply("终", Some(2));
    apply("端A", Some(3));
    apply("\x08\x1b[K", Some(1));
    apply("\x1b[2D\x1b[K", Some(1));
    apply("\x1b[2D\x1b[K", Some(1));
    // Extending the last grapheme does not consume another blank.
    apply("\r\x1b[2K\x1b[34mpath\x1b[m $ e", None);
    apply("\u{301}", Some(0));
    apply("o\u{308}", Some(1));
    apply("\x08\x1b[K", Some(2));
    apply("\x08\x1b[K", Some(2));
    // The color to restore after deleting is the tail's, not the command's.
    apply("\x1b[36mcmd", None);
    apply("Z", Some(1));
    apply("\x1b[m\x08\x1b[K", Some(1));
    // An erase with an active pen may change the tail's style.
    apply("\x1b[36mQ", None);
    apply("\x08\x1b[K", None);
    apply("\x1b[6 q\x1b[m", None);
    apply("\r\x1b[2K\x1b[32mname\x1b[m> abc", None);
    apply("界", None);
    apply("中", Some(2));
    apply("a\u{301}", Some(1));
    apply("\x08\x1b[K", Some(2));
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn unicode_edits_reconstruct_exact_scalar_ranges() {
    let cases = [
        "",
        "a",
        "路径",
        "e\u{301}",
        "👩\u{200d}💻",
        "a𠀀b",
        "e\u{301}字",
    ];
    let chars = |s: &str| s.chars().count() as i32;
    let check = |edit: PromptEdit<'_>, old: &str, new: &str| {
        let mut text: Vec<_> = old.chars().collect();
        text.drain(edit.remove.start as usize..edit.remove.end as usize);
        let at = edit.insert as usize;
        text.splice(at..at, edit.text.chars());
        assert_eq!(text.into_iter().collect::<String>(), new);
    };
    for prefix in cases {
        for left in cases {
            let old = format!("{prefix}{left}");
            for right in cases {
                let next = format!("{prefix}{right}");
                check(
                    PromptEdit::in_tail(&old, &next, chars(prefix)).unwrap(),
                    &old,
                    &next,
                );
            }
            if left.is_empty() {
                continue;
            }
            for consumed in 0..=4 {
                let before = format!("{prefix}_{}", " ".repeat(consumed));
                let after = format!("{prefix}{left}_");
                let (from, to) = (chars(prefix), chars(prefix) + chars(left));
                check(
                    PromptEdit::at_block(&before, &after, from, to).unwrap(),
                    &before,
                    &after,
                );
                check(
                    PromptEdit::at_block(&after, &before, to, from).unwrap(),
                    &after,
                    &before,
                );
            }
        }
    }
    assert!(PromptEdit::at_block("a_ ", "a界X", 1, 2).is_none());
    assert!(PromptEdit::in_tail("x界", "y界", 1).is_none());
    assert!(PromptEdit::split("字", -1).is_none());
    assert!(PromptEdit::split("字", 2).is_none());
}
