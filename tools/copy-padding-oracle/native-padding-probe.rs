#[cfg(test)]
mod exact_native_padding_probe {
    use super::*;
    use jterm_engine::terminal::Terminal;

    #[derive(Clone, Copy)]
    enum Op { Write(&'static [u8]), Resize(usize, usize) }

    struct Case {
        id: &'static str, rows: usize, cols: usize, ops: &'static [Op],
        start: (i32, i32), end: (i32, i32),
    }

    const CASES: &[Case] = include!(env!("JTERM_PADDING_CASES"));

    struct IdlePty;
    impl Pty for IdlePty {
        fn write(&self, _: &[u8]) -> Result<(), String> { Ok(()) }
        fn resize(&self, _: u16, _: u16) -> Result<(), String> { Ok(()) }
        fn stop(&self) {}
        fn start_reader(
            &self, _: impl FnMut(Vec<u8>) + 'static,
            _: impl FnOnce(crate::PtyExit) + 'static,
        ) -> Result<(), String> { Ok(()) }
    }

    fn drain() {
        let ctx = glib::MainContext::default();
        for _ in 0..80 {
            if !ctx.iteration(false) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn record_native_clipboard() {
        gtk4::init().expect("isolated GTK X11 display");
        for mode in ["whole", "byte"] {
            for case in CASES {
                // Separate terminal instances can reuse frame stamps. The
                // pane cache assumes all published frames share one producer.
                // Use a new mounted pane so the comparison cannot borrow a
                // previous case's render or copy metadata.
                let theme = Theme {
                    font: pango::FontDescription::from_string("Monospace 12"),
                    foreground: gdk::RGBA::WHITE, background: gdk::RGBA::BLACK,
                    palette: crate::default_ansi_palette(), cursor: None,
                };
                let (widget, pane) = TerminalPane::new(
                    IdlePty, theme, |s, _| s.into(),
                    LinkActions { admit: |_, _| false, find_plain: None, attach_opener: |_| Box::new(|_| {}) },
                    |_| {},
                ).unwrap();
                let window = gtk4::Window::builder().title("JTERM Native Padding Clipboard")
                    .default_width(650).default_height(350).child(&widget).build();
                window.present();
                drain();
                let focus = std::process::Command::new("xdotool")
                    .args(["search", "--onlyvisible", "--name", "^JTERM Native Padding Clipboard$",
                           "windowfocus", "--sync"]).status().expect("isolated X11 focus helper");
                assert!(focus.success());
                pane.focus();
                drain();
                let view = pane.screen();
                assert!(view.has_focus() && view.is_mapped(), "native copy admission");
                let clipboard = view.clipboard();
                let ctx = glib::MainContext::default();
                let mut t = Terminal::new(case.rows, case.cols).unwrap();
                t.enable_grapheme_clusters();
                t.enable_primary_reflow();
                for op in case.ops {
                    match op {
                        Op::Write(bytes) if mode == "byte" => {
                            for byte in bytes.chunks(1) { t.feed(byte).unwrap(); }
                        }
                        Op::Write(bytes) => { t.feed(bytes).unwrap(); }
                        Op::Resize(rows, cols) => { t.resize(*rows, *cols).unwrap(); }
                    }
                }
                let cpr = t.feed(b"\x1b[6n").unwrap();
                let frame = t.frame().unwrap();
                let buffer = view.buffer();
                buffer.place_cursor(&buffer.end_iter());
                pane.view.present(&frame, t.live_margin_gaps(), None, None);
                let buffer = view.buffer();
                let first_row: String = frame.rows()[0].cells.iter().map(|cell| cell.character).collect();
                let rendered = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
                assert_eq!(rendered.split('\n').next(), Some(first_row.as_str()),
                           "selection must use the same case's painted row: {} {mode}", case.id);
                let iter = |(row, col): (i32, i32)| {
                    buffer.iter_at_line_offset(row, col)
                          .unwrap_or_else(|| panic!("selection outside GTK frame: {} {row}:{col}", case.id))
                };
                let a = iter(case.start);
                let b = iter(case.end);
                assert_eq!((a.line(), a.line_offset()), case.start);
                assert_eq!((b.line(), b.line_offset()), case.end);
                buffer.select_range(&a, &b);
                let selection = pane.selected_text().expect("published selection");
                clipboard.set_text("jterm-copy-sentinel");
                pane.copy();
                let copied = ctx.block_on(clipboard.read_text_future()).expect("native clipboard readback")
                     .expect("native clipboard payload");
                assert_ne!(copied.as_str(), "jterm-copy-sentinel", "copy did not run: {}", case.id);
                assert_eq!(copied.as_str(), selection);
                println!("JTERM_PADDING_NATIVE\t{}\t{mode}\t{}\t{}\t{}\t{}", case.id,
                         frame.rows().len(), frame.cols(), hex(&cpr), hex(copied.as_bytes()));
                window.close();
                drain();
            }
        }
    }
}
