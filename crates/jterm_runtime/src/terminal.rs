//! Emulator ownership for a host with an existing ordered PTY reader.

use crate::exit_status::PtyExit;
use crate::viewport::{ViewportFrame, ViewportRequest};
use jterm_engine::colors::TerminalDefaultColors;
use jterm_engine::hyperlink::HyperlinkPolicy;
use jterm_engine::native_window_ops::NativeWindowPixels;
use jterm_engine::terminal::{
    FeedReplies, PlacedInlineImage, PngDecoder, PreparedInlineImage, Terminal, WindowUpdates,
    MAX_FEED_BYTES,
};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Instant;

/// The host selects this once at session setup. An escape sequence may
/// negotiate widths but cannot opt a session into archiving cleared screens.
pub(crate) fn configure_host_unicode(engine: &mut Terminal) {
    if std::env::var_os("JTERM_UNICODE_PROFILE").as_deref() == Some("vte".as_ref()) {
        engine.enable_vte_compatibility();
    } else {
        engine.enable_grapheme_clusters();
    }
}

/// Input and process operations supplied by a native host.
pub trait Pty: 'static {
    /// Finish any host-held output before encoding a user's next input.
    fn before_input(&self) {}

    /// Whether a verified Codex process owns this PTY's foreground.
    fn foreground_is_codex(&self) -> bool {
        false
    }

    /// Whether a foreground CLI uses the host's main-screen history. Keep
    /// Codex identity separate from this input policy. A host may admit other
    /// interactive agents or defer to their own mouse reporting.
    fn foreground_uses_inline_history(&self, _mouse_reporting: bool) -> bool {
        self.foreground_is_codex()
    }

    fn write(&self, bytes: &[u8]) -> Result<(), String>;

    fn write_reply(&self, bytes: &[u8]) -> Result<(), String> {
        self.write(bytes)
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), String>;

    fn resize_with_pixels(
        &self,
        cols: u16,
        rows: u16,
        _pixels: Option<(u16, u16)>,
    ) -> Result<(), String> {
        self.resize(cols, rows)
    }

    fn stop(&self);

    fn start_reader(
        &self,
        output: impl FnMut(Vec<u8>) + 'static,
        exited: impl FnOnce(PtyExit) + 'static,
    ) -> Result<(), String>;
}

#[derive(Clone, Copy)]
pub enum TerminalProfile {
    Standalone,
    Embedded,
}

pub enum TerminalUpdate {
    Output(WindowUpdates),
    Exited(PtyExit),
}

// Both the native PTY Session and the host-ordered reader enter the same
// emulator at this boundary. Only runtime code may borrow the engine mutably.
pub(crate) struct Emulator {
    pub(crate) engine: Terminal,
}

impl Emulator {
    pub(crate) fn apply(&mut self, chunk: &[u8]) -> Result<FeedReplies, String> {
        self.engine.feed_bounded_at(chunk, Instant::now())
    }
}

type Listener = Box<dyn Fn(TerminalUpdate)>;

struct State<P> {
    pty: P,
    emulator: RefCell<Emulator>,
    closed: Cell<bool>,
    listener: OnceCell<Listener>,
}

/// The sole ingress for ordered terminal output. The presentation receives a
/// separate handle, so it cannot feed bytes or publish a child exit.
pub struct TerminalOutput<P> {
    state: Rc<State<P>>,
}

/// Configuration, input and immutable publications of a live terminal.
pub struct TerminalHandle<P> {
    state: Rc<State<P>>,
}

impl<P: Pty> TerminalOutput<P> {
    pub fn new(
        pty: P,
        cols: u16,
        rows: u16,
        profile: TerminalProfile,
        links: HyperlinkPolicy,
    ) -> Result<Self, String> {
        let mut engine = Terminal::new(usize::from(rows), usize::from(cols))?;
        engine.enable_underline_colors();
        configure_host_unicode(&mut engine);
        engine.enable_hyperlinks(links);
        engine.enable_window_updates();
        engine.enable_in_band_resize();
        engine.enable_keyboard_disambiguation();
        match profile {
            TerminalProfile::Standalone => engine.enable_primary_reflow(),
            TerminalProfile::Embedded => {
                engine.enable_history_preserving_resize();
                engine.enable_hosted_device_answers();
                engine.track_printed_spaces();
            }
        }
        Ok(Self {
            state: Rc::new(State {
                pty,
                emulator: RefCell::new(Emulator { engine }),
                closed: Cell::new(false),
                listener: OnceCell::new(),
            }),
        })
    }

    pub fn handle(&self) -> TerminalHandle<P> {
        TerminalHandle {
            state: Rc::clone(&self.state),
        }
    }

    /// Apply one host-admitted span in order. Even a refused protocol reply
    /// must not prevent parsing later bytes, including the final exit tail.
    pub fn apply(&self, input: &[u8]) -> Result<(), String> {
        if self.state.closed.get() {
            return Err("terminal output is closed".into());
        }
        if input.is_empty() {
            return Ok(());
        }
        let mut reply_error = None;
        let parsed = input.chunks(MAX_FEED_BYTES).try_for_each(|chunk| {
            let reply = self
                .state
                .emulator
                .borrow_mut()
                .apply(chunk)
                .map_err(|error| format!("Terminal output failed: {error}"))?;
            if !reply.bytes.is_empty() {
                if let Err(error) = self.state.pty.write_reply(&reply.bytes) {
                    reply_error.get_or_insert(error);
                }
            }
            if reply.refused_bytes != 0 {
                reply_error.get_or_insert_with(|| {
                    format!(
                        "terminal feed reply budget exceeded ({} bytes refused)",
                        reply.refused_bytes
                    )
                });
            }
            Ok(())
        });
        let window = self
            .state
            .emulator
            .borrow_mut()
            .engine
            .take_window_updates();
        self.notify(TerminalUpdate::Output(window));
        parsed.and_then(|()| match reply_error {
            Some(error) => Err(format!("Terminal reply delivery failed: {error}")),
            None => Ok(()),
        })
    }

    pub fn finish(&self, status: PtyExit) {
        if !self.state.closed.replace(true) {
            self.notify(TerminalUpdate::Exited(status));
        }
    }

    fn notify(&self, update: TerminalUpdate) {
        if let Some(listener) = self.state.listener.get() {
            listener(update);
        }
    }
}

impl<P: Pty> TerminalHandle<P> {
    pub fn pty(&self) -> &P {
        &self.state.pty
    }

    pub fn inspect<T>(&self, read: impl FnOnce(&Terminal) -> T) -> T {
        read(&self.state.emulator.borrow().engine)
    }

    pub fn grid_size(&self) -> Result<(u16, u16), String> {
        let frame = self.inspect(Terminal::frame)?;
        Ok((frame.cols() as u16, frame.rows().len() as u16))
    }

    pub fn on_update(&self, listener: impl Fn(TerminalUpdate) + 'static) -> Result<(), String> {
        self.state
            .listener
            .set(Box::new(listener))
            .map_err(|_| "terminal presentation already attached".into())
    }

    pub fn viewport(&self, request: ViewportRequest) -> Result<Option<ViewportFrame>, String> {
        self.inspect(|terminal| request.capture(terminal, self.state.closed.get()))
    }

    /// Capture live and historical rows for painting without preassembling
    /// the historical page's copy text.
    pub fn viewport_for_paint(
        &self,
        request: ViewportRequest,
    ) -> Result<Option<ViewportFrame>, String> {
        self.inspect(|terminal| request.capture_for_paint(terminal, self.state.closed.get()))
    }

    pub fn resize(&self, rows: usize, cols: usize) -> Result<(), String> {
        self.resize_with_pixels(rows, cols, None)
    }

    pub fn resize_with_pixels(
        &self,
        rows: usize,
        cols: usize,
        pixels: Option<(u16, u16)>,
    ) -> Result<(), String> {
        if self.state.closed.get() {
            return Err("terminal session is closed".into());
        }
        let report = {
            let mut emulator = self.state.emulator.borrow_mut();
            let pixels = pixels.or_else(|| {
                let geometry = emulator.engine.window_geometry()?;
                if (geometry.rows, geometry.columns) != (rows, cols) {
                    return None;
                }
                let (height, width) = geometry.text_pixels();
                Some((u16::try_from(width).ok()?, u16::try_from(height).ok()?))
            });
            emulator.engine.resize_with_window_report(
                rows,
                cols,
                pixels.map(|(width, height)| NativeWindowPixels::Viewport {
                    width: u32::from(width),
                    height: u32::from(height),
                }),
                || {
                    self.pty()
                        .resize_with_pixels(cols as u16, rows as u16, pixels)
                },
            )?
        };
        if let Some(report) = report.filter(|_| !self.state.closed.get()) {
            if let Err(error) = self.state.pty.write_reply(&report) {
                log::warn!("Terminal resize report delivery failed: {error}");
            }
        }
        Ok(())
    }

    pub fn set_color_defaults(&self, colors: TerminalDefaultColors) {
        let report = self
            .state
            .emulator
            .borrow_mut()
            .engine
            .set_color_defaults_with_report(colors);
        if let Some(report) = report.filter(|_| !self.state.closed.get()) {
            if let Err(error) = self.state.pty.write_reply(report) {
                log::warn!("Terminal color-scheme report delivery failed: {error}");
            }
        }
    }

    pub fn enable_native_keyboard_reporting(&self) {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .enable_native_keyboard_reporting();
    }

    pub fn enable_inline_graphics(&self, cell_pixels: (u16, u16), decode_png: PngDecoder) {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .enable_inline_graphics(cell_pixels, decode_png);
    }

    /// Admit inline files with a host-selected, bounded in-memory decoder.
    pub fn enable_inline_media(
        &self,
        cell_pixels: (u16, u16),
        decode: jterm_engine::terminal::MediaDecoder,
    ) {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .enable_inline_media(cell_pixels, decode);
    }

    /// Admit SIXEL on this terminal without enabling Kitty APC packets.
    pub fn enable_sixel(&self, cell_pixels: (u16, u16)) {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .enable_sixel(cell_pixels);
    }

    pub fn set_history_row_limit(&self, rows: usize) {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .set_history_row_limit(rows);
    }

    pub fn track_transcript_rows(&self) {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .track_transcript_rows();
    }

    pub fn place_inline_image(&self, image: PreparedInlineImage) -> Option<PlacedInlineImage> {
        self.state
            .emulator
            .borrow_mut()
            .engine
            .place_inline_image(image)
    }

    pub fn stop(&self) {
        self.state.closed.set(true);
        self.pty().stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maintained_profiles_answer_with_hosted_identity_and_version() {
        for profile in [TerminalProfile::Standalone, TerminalProfile::Embedded] {
            let events = Rc::new(RefCell::new(Vec::new()));
            let expected = match profile {
                TerminalProfile::Standalone => b"\x1b[?62;22c\x1b[>1;0;0c".as_slice(),
                TerminalProfile::Embedded => b"\x1b[?62;22c\x1b[>1;0;0c\x1bP>|jterm\x1b\\",
            };
            let output = TerminalOutput::new(
                ReplySink {
                    events: Rc::clone(&events),
                    expected: expected.to_vec().into(),
                    pixels: Cell::new(None),
                    refuse: false,
                },
                20,
                4,
                profile,
                |_, _| false,
            )
            .unwrap();
            output.apply(b"\x1b[c\x1b[>c\x1b[>q").unwrap();
            assert_eq!(events.borrow().as_slice(), &["reply queued"]);
        }
    }

    struct ReplySink {
        events: Rc<RefCell<Vec<&'static str>>>,
        expected: RefCell<Vec<u8>>,
        pixels: Cell<Option<(u16, u16)>>,
        refuse: bool,
    }

    impl Pty for ReplySink {
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
            assert_eq!(bytes, self.expected.borrow().as_slice());
            if self.refuse {
                self.events.borrow_mut().push("reply refused");
                Err("queue busy".into())
            } else {
                self.events.borrow_mut().push("reply queued");
                Ok(())
            }
        }

        fn resize(&self, _cols: u16, _rows: u16) -> Result<(), String> {
            Ok(())
        }

        fn resize_with_pixels(
            &self,
            _cols: u16,
            _rows: u16,
            pixels: Option<(u16, u16)>,
        ) -> Result<(), String> {
            self.pixels.set(pixels);
            self.events.borrow_mut().push("PTY resized");
            Ok(())
        }

        fn stop(&self) {}

        fn start_reader(
            &self,
            _output: impl FnMut(Vec<u8>) + 'static,
            _exited: impl FnOnce(PtyExit) + 'static,
        ) -> Result<(), String> {
            panic!("the host supplies ordered output");
        }
    }

    #[test]
    fn refused_reply_does_not_hide_later_output_or_the_exit() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = TerminalOutput::new(
            ReplySink {
                events: Rc::clone(&events),
                expected: b"\x1b[0n".to_vec().into(),
                pixels: Cell::new(None),
                refuse: true,
            },
            20,
            4,
            TerminalProfile::Embedded,
            |_, _| false,
        )
        .unwrap();
        let view = output.handle();
        let observed = Rc::clone(&events);
        view.on_update(move |update| {
            observed.borrow_mut().push(match update {
                TerminalUpdate::Output(_) => "output",
                TerminalUpdate::Exited(status) => {
                    assert_eq!(status.code, 17);
                    "exit"
                }
            });
        })
        .unwrap();

        let mut batch = b"\x1b[5n".to_vec();
        batch.resize(MAX_FEED_BYTES, b'\r');
        batch.extend_from_slice(b"exit-tail");
        assert_eq!(
            output.apply(&batch).unwrap_err(),
            "Terminal reply delivery failed: queue busy",
        );
        output.finish(17.into());
        output.finish(99.into());
        assert!(output.apply(b"late output").is_err());
        assert!(view.inspect(|terminal| terminal.visible_text().contains("exit-tail")));
        assert_eq!(*events.borrow(), ["reply refused", "output", "exit"]);
    }

    #[test]
    fn paint_viewport_respects_a_held_publication_until_exit() {
        let output = TerminalOutput::new(
            ReplySink {
                events: Rc::new(RefCell::new(Vec::new())),
                expected: RefCell::new(Vec::new()),
                pixels: Cell::new(None),
                refuse: false,
            },
            12,
            2,
            TerminalProfile::Embedded,
            |_, _| false,
        )
        .unwrap();
        let handle = output.handle();
        let request = ViewportRequest {
            top: Some(crate::viewport::ScrollTarget::FromTail(1)),
            painted_history: None,
        };
        output.apply(b"archived\r\nlive\r\n").unwrap();
        let before = handle.viewport_for_paint(request).unwrap().unwrap();
        let history = before.history.as_ref().unwrap();
        assert_eq!(history.page.as_ref().unwrap().text.capacity(), 0);
        let repaint = ViewportRequest {
            painted_history: Some(history.window),
            ..request
        };
        let copy = handle
            .viewport(repaint)
            .unwrap()
            .unwrap()
            .history
            .unwrap()
            .page
            .unwrap();
        assert_eq!(copy.text, "archived");

        output.apply(b"\x1b[?2026hheld").unwrap();
        assert!(handle.inspect(Terminal::publication_held));
        assert!(handle.viewport_for_paint(repaint).unwrap().is_none());
        assert!(handle.viewport(repaint).unwrap().is_none());

        output.finish(0.into());
        let final_frame = handle.viewport_for_paint(repaint).unwrap().unwrap();
        assert_eq!(
            final_frame.frame.rows()[1].cells[..4]
                .iter()
                .map(|cell| cell.character)
                .collect::<String>(),
            "held",
        );
        let final_history = final_frame.history.unwrap();
        let final_page = final_history.page.unwrap();
        assert_eq!(final_page.text.capacity(), 0);
        assert_eq!(final_page.selection_text(0, 0, 1, 0).unwrap(), "archived");
        assert!(std::sync::Arc::ptr_eq(
            &history.page.as_ref().unwrap().row(0).unwrap().cells,
            &final_page.row(0).unwrap().cells,
        ));
    }

    #[test]
    fn host_theme_changes_use_the_reply_transport() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = TerminalOutput::new(
            ReplySink {
                events: Rc::clone(&events),
                expected: b"\x1b[?997;2n".to_vec().into(),
                pixels: Cell::new(None),
                refuse: false,
            },
            20,
            4,
            TerminalProfile::Embedded,
            |_, _| false,
        )
        .unwrap();
        let view = output.handle();
        let dark = TerminalDefaultColors::default();
        let light = TerminalDefaultColors {
            background: (255, 255, 255),
            ..dark
        };
        view.set_color_defaults(dark);
        output.apply(b"\x1b[?2031h").unwrap();
        view.set_color_defaults(light);
        view.set_color_defaults(light);
        output.finish(0.into());
        view.set_color_defaults(dark);
        assert_eq!(*events.borrow(), ["reply queued"]);
    }

    #[test]
    fn host_resize_reports_follow_the_pty_commit_and_keep_same_grid_pixels() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = TerminalOutput::new(
            ReplySink {
                events: Rc::clone(&events),
                expected: b"\x1b[48;4;20;0;0t".to_vec().into(),
                pixels: Cell::new(None),
                refuse: false,
            },
            20,
            4,
            TerminalProfile::Embedded,
            |_, _| false,
        )
        .unwrap();
        let view = output.handle();
        output.apply(b"\x1b[?2048h").unwrap();
        view.pty()
            .expected
            .replace(b"\x1b[48;5;24;100;240t".to_vec());
        view.resize_with_pixels(5, 24, Some((240, 100))).unwrap();
        view.resize(5, 24).unwrap();
        assert_eq!(view.pty().pixels.get(), Some((240, 100)));
        assert_eq!(
            *events.borrow(),
            ["reply queued", "PTY resized", "reply queued", "PTY resized"]
        );
    }

    #[test]
    fn overflowing_replies_do_not_hide_output_in_the_same_read() {
        const REPLY: &[u8] = b"\x1bP0+r\x1b\\";
        let admitted = MAX_FEED_BYTES / REPLY.len();
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = TerminalOutput::new(
            ReplySink {
                events: Rc::clone(&events),
                expected: REPLY.repeat(admitted).into(),
                pixels: Cell::new(None),
                refuse: false,
            },
            20,
            4,
            TerminalProfile::Embedded,
            |_, _| false,
        )
        .unwrap();
        let mut batch = b"\x1bP+q\x1b\\".repeat(admitted + 1);
        batch.extend_from_slice(b"exit-tail");
        assert_eq!(
            output.apply(&batch).unwrap_err(),
            "Terminal reply delivery failed: terminal feed reply budget exceeded (7 bytes refused)",
        );
        assert!(output
            .handle()
            .inspect(|terminal| terminal.visible_text().contains("exit-tail")));
        assert_eq!(*events.borrow(), ["reply queued"]);
    }

    #[test]
    fn c1_host_handle_reports_use_the_width_at_each_committed_change() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = TerminalOutput::new(
            ReplySink {
                events: Rc::clone(&events),
                expected: b"\x9b48;4;20;0;0t".to_vec().into(),
                pixels: Cell::new(None),
                refuse: false,
            },
            20,
            4,
            TerminalProfile::Embedded,
            |_, _| false,
        )
        .unwrap();
        let view = output.handle();
        let dark = TerminalDefaultColors::default();
        let light = TerminalDefaultColors {
            background: (255, 255, 255),
            ..dark
        };
        view.set_color_defaults(dark);
        output.apply(b"\x1b G\x1b[?2048h\x1b[?2031h").unwrap();
        view.pty()
            .expected
            .replace(b"\x9b48;5;24;100;240t".to_vec());
        view.resize_with_pixels(5, 24, Some((240, 100))).unwrap();
        view.resize(5, 24).unwrap();
        view.pty().expected.replace(b"\x9b?997;2n".to_vec());
        view.set_color_defaults(light);
        view.set_color_defaults(light);
        output.apply(b"\x1b F").unwrap();
        view.pty().expected.replace(b"\x1b[?997;1n".to_vec());
        view.set_color_defaults(dark);
        assert_eq!(view.pty().pixels.get(), Some((240, 100)));
        assert_eq!(
            *events.borrow(),
            [
                "reply queued",
                "PTY resized",
                "reply queued",
                "PTY resized",
                "reply queued",
                "reply queued"
            ]
        );
    }
}
