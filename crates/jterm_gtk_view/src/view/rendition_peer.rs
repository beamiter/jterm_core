//! Pixel checks for storage differences found by rendition-v1 peer comparison.
use super::*;
use jterm_engine::{
    frame::{Delta, Limits},
    terminal::Terminal,
};
use std::time::{Duration, Instant};

fn replace_row(frame: &CellFrame, row: Row) -> CellFrame {
    let mut next = frame.stamp();
    next.revision += 1;
    frame
        .apply(
            &Delta::new(frame.stamp(), next, frame.cursor(), vec![(0, row)]),
            Limits {
                max_rows: 2,
                max_cols: 20,
                max_cells: 40,
            },
        )
        .unwrap()
}

fn pixels(window: &gtk4::Window, frame: &CellFrame, selected: bool) -> Vec<u8> {
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("DejaVu Sans Mono 16"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    view.present(frame, 0, None, None);
    window.set_child(Some(&view.widget));
    let buffer = view.widget.buffer();
    view.widget.grab_focus();
    if selected {
        buffer.select_range(&buffer.start_iter(), &buffer.end_iter());
    }
    let clock = window.frame_clock().unwrap();
    let count = Rc::new(Cell::new(0));
    let observed = count.clone();
    let signal = clock.connect_after_paint(move |_| observed.set(observed.get() + 1));
    let deadline = Instant::now() + Duration::from_secs(3);
    view.widget.queue_draw();
    while count.get() < 2
        || (selected
            && buffer
                .selection_bounds()
                .map(|(start, end)| (start.offset(), end.offset()))
                != Some((buffer.start_iter().offset(), buffer.end_iter().offset())))
    {
        assert!(Instant::now() < deadline, "mapped GTK view did not paint");
        glib::MainContext::default().iteration(false);
        if selected && buffer.selection_bounds().is_none() {
            buffer.select_range(&buffer.start_iter(), &buffer.end_iter());
            count.set(0);
        }
        view.widget.queue_draw();
        std::thread::sleep(Duration::from_millis(1));
    }
    clock.disconnect(signal);
    let snapshot = gtk4::Snapshot::new();
    window.snapshot_child(&view.widget, &snapshot);
    let texture = window.renderer().unwrap().render_texture(
        &snapshot.to_node().unwrap(),
        Some(&graphene::Rect::new(
            0.,
            0.,
            window.width() as f32,
            window.height() as f32,
        )),
    );
    let mut bytes = vec![0; texture.width() as usize * texture.height() as usize * 4];
    texture.download(&mut bytes, texture.width() as usize * 4);
    if let Some(directory) = std::env::var_os("JTERM_RENDITION_PIXELS_DIR") {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let index = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        texture
            .save_to_png(directory.join(format!("{index:02}.png")))
            .unwrap();
        eprintln!(
            "rendition image={index:02}.png pixels={} selected={selected}",
            bytes.len() / 4
        );
    }
    bytes
}

fn inherited_wide_tail_matches_explicit_lead_rendition_pixels() {
    gtk4::init().unwrap();
    let window = gtk4::Window::builder()
        .default_width(500)
        .default_height(130)
        .build();
    window.present();
    let mut terminal = Terminal::new(2, 20).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("\x1b[?25l\x1b[1;3;4:3;38;2;9;8;7;48;2;6;5;4m界語\x1b[0mX".as_bytes())
        .unwrap();
    for reverse in [false, true] {
        if reverse {
            terminal.feed(b"\x1b[?5h").unwrap();
        }
        let inherited = terminal.frame().unwrap();
        let mut row = inherited.rows()[0].clone();
        let cells = Arc::make_mut(&mut row.cells);
        for col in [1, 3] {
            assert!(cells[col].flags.wide_continuation());
            assert!(!cells[col].flags.bold() && !cells[col].flags.italic());
            cells[col].flags.set_bold(true);
            cells[col].flags.set_italic(true);
            cells[col].flags.set_underline(UnderlineStyle::Curly);
        }
        let explicit = replace_row(&inherited, row);
        let mut control_row = inherited.rows()[0].clone();
        for col in [0, 2] {
            let cell = &mut Arc::make_mut(&mut control_row.cells)[col];
            cell.flags.set_bold(false);
            cell.flags.set_italic(false);
            cell.flags.set_underline(UnderlineStyle::None);
        }
        let control = replace_row(&inherited, control_row);
        eprintln!("wide-lead positive-control reverse={reverse}");
        assert!(
            pixels(&window, &inherited, false) != pixels(&window, &control, false),
            "removing wide lead rendition must change visible ink"
        );
        for selected in [false, true] {
            eprintln!("wide-tail reverse={reverse} selected={selected}");
            assert!(
                pixels(&window, &inherited, selected) == pixels(&window, &explicit, selected),
                "wide tail storage changed pixels reverse={reverse} selected={selected}"
            );
        }
    }
    window.close();
}

fn blank_foreground_storage_is_invisible_until_inverse_uses_it() {
    gtk4::init().unwrap();
    let window = gtk4::Window::builder()
        .default_width(500)
        .default_height(130)
        .build();
    window.present();
    let mut terminal = Terminal::new(2, 20).unwrap();
    terminal
        .feed(b"\x1b[?25lX\x1b[38;5;39;48;5;216m\x1b[10X")
        .unwrap();
    for reverse in [false, true] {
        if reverse {
            terminal.feed(b"\x1b[?5h").unwrap();
        }
        let base = terminal.frame().unwrap();
        for inverse in [false, true] {
            let mut row = base.rows()[0].clone();
            for cell in &mut Arc::make_mut(&mut row.cells)[1..11] {
                cell.flags.set_inverse(inverse);
                cell.foreground = Color::Indexed(39);
            }
            let indexed = replace_row(&base, row.clone());
            for cell in &mut Arc::make_mut(&mut row.cells)[1..11] {
                cell.foreground = Color::Default;
            }
            let default = replace_row(&base, row);
            for selected in [false, true] {
                let same =
                    pixels(&window, &indexed, selected) == pixels(&window, &default, selected);
                eprintln!("blank-foreground reverse={reverse} inverse={inverse} selected={selected} same={same}");
                if !inverse {
                    assert!(same, "unused blank foreground affected pixels reverse={reverse} selected={selected}");
                } else {
                    assert!(
                        !same,
                        "inverse positive control must expose foreground as paper"
                    );
                }
            }
        }
    }
    window.close();
}

#[test]
#[ignore = "requires a private GTK display"]
fn rendition_storage_pixels() {
    inherited_wide_tail_matches_explicit_lead_rendition_pixels();
    blank_foreground_storage_is_invisible_until_inverse_uses_it();
}
