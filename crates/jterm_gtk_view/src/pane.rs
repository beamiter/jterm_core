mod canvas;
#[cfg(target_os = "linux")]
mod inline_history;
mod paste;

#[cfg(target_os = "linux")]
use futures_util::StreamExt;
use gtk4::{gdk, glib, graphene, pango, prelude::*};
use jterm_engine::{
    colors::{Rgb, TerminalDefaultColors},
    frame::{CellFrame, Screen, Stamp},
    grid::{Color, UnderlineStyle},
    history_reflow::HistoryAnchor,
    hyperlink::HyperlinkPolicy,
    input::{
        KeyboardLocks, KittyEventType, KittyKeyReport, Modifiers, KITTY_REPORT_ALL_KEYS,
        KITTY_REPORT_EVENT_TYPES,
    },
    mouse::{MouseEncoding, MouseInput, MousePosition, MouseTracking},
    terminal::{Terminal, TranscriptAnchor, WindowUpdates},
};
use jterm_runtime::exit_status::PtyExit;
use jterm_runtime::terminal::{
    Pty, TerminalHandle, TerminalOutput, TerminalProfile, TerminalUpdate,
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    io,
    ops::Range,
    rc::{Rc, Weak},
};

use crate::history_search::HistorySearchView;
use crate::inline_images::{InlineImageRequest, InlineImages, PendingInlineImage};
use crate::keyboard::{self, key_modifiers, keypad_key, logical_key, NativeKeyboard, ReportState};
#[cfg(target_os = "linux")]
use crate::runtime_shell::{RuntimeShell, ViewportPoll};
#[cfg(target_os = "linux")]
use crate::runtime_timing::{preparation_budget, PresentationTiming, Stage};
use crate::text_link::{connect_links, link_modifier};
use crate::view::{PixelViewport, TerminalView};
use crate::viewport::{
    HistoricalWindow, HistoryRail, ScrollTarget, ViewportFrame, ViewportRequest,
};
use crate::{find, FindFrame, FindMatch, FindRegion, FindSnapshot};

pub(crate) const INITIAL_ROWS: usize = 24;
pub(crate) const INITIAL_COLUMNS: usize = 80;

enum Backend<P> {
    Host {
        terminal: TerminalHandle<P>,
        local_reader: Option<TerminalOutput<P>>,
    },
    #[cfg(target_os = "linux")]
    Runtime(Rc<RuntimeShell>),
}

#[derive(Clone)]
pub struct Theme {
    pub font: pango::FontDescription,
    pub foreground: gdk::RGBA,
    pub background: gdk::RGBA,
    pub palette: [gdk::RGBA; 16],
    pub cursor: Option<CursorColors>,
}

#[derive(Clone, Copy)]
pub struct CursorColors {
    pub foreground: gdk::RGBA,
    pub background: gdk::RGBA,
}

impl Theme {
    fn terminal_colors(&self) -> TerminalDefaultColors {
        fn rgb(color: gdk::RGBA) -> Rgb {
            let component = |value: f32| (value * 255.0).round() as u8;
            (
                component(color.red()),
                component(color.green()),
                component(color.blue()),
            )
        }
        TerminalDefaultColors {
            foreground: rgb(self.foreground),
            background: rgb(self.background),
            cursor: rgb(self
                .cursor
                .map_or(self.foreground, |cursor| cursor.background)),
            ansi: self.palette.map(rgb),
        }
    }
}

pub type HyperlinkOpener = Box<dyn Fn(&str)>;
/// Return a host-admitted URL range containing the indicated UTF-8 offset.
pub type PlainLinkFinder = fn(&str, usize) -> Option<std::ops::Range<usize>>;

pub struct LinkActions {
    pub admit: HyperlinkPolicy,
    pub find_plain: Option<PlainLinkFinder>,
    pub attach_opener: fn(&gtk4::Widget) -> HyperlinkOpener,
}

#[derive(Clone)]
pub enum PaneEvent {
    Output,
    TitleChanged(String),
    Bell,
    Exited(PtyExit),
}

type OnClose = Box<dyn Fn(&gtk4::Widget)>;
type OnEvent = Box<dyn Fn(PaneEvent)>;

#[derive(Clone, Copy)]
enum InputStyle {
    Terminal,
    HostedAttachment { inline_history: bool },
    InlineTask { inline_history: bool },
}

#[derive(Clone, Copy)]
enum GridSize {
    Allocation,
    #[cfg(target_os = "linux")]
    AlignedOverlay,
    Application {
        cols: u16,
        rows: u16,
    },
}

impl GridSize {
    fn dimensions(self) -> (usize, usize) {
        match self {
            Self::Allocation => (INITIAL_ROWS, INITIAL_COLUMNS),
            #[cfg(target_os = "linux")]
            Self::AlignedOverlay => (INITIAL_ROWS, INITIAL_COLUMNS),
            Self::Application { cols, rows } => (usize::from(rows), usize::from(cols)),
        }
    }

    fn automatic(self) -> bool {
        !matches!(self, Self::Application { .. })
    }
}

/// Live terminal for an application that already owns the PTY reader and
/// decides when to resize the full grid. Its widget can be clipped as the
/// application presents the same terminal at a prompt, running or fullscreen.
pub struct EmbeddedTerminal<P: Pty> {
    pane: Rc<TerminalPane<P>>,
    source_owner: Rc<()>,
}

/// Identity of the retained terminal text when selected by a document view.
#[derive(Clone)]
pub struct RetainedTextSource {
    owner: Weak<()>,
    stamp: Stamp,
    history: Range<u64>,
}

impl<P: Pty> EmbeddedTerminal<P> {
    pub(crate) fn for_find(pane: Rc<TerminalPane<P>>) -> Self {
        Self {
            pane,
            source_owner: Rc::new(()),
        }
    }

    /// Attach the presentation to the runtime's existing terminal grid.
    pub fn attach(
        terminal: TerminalHandle<P>,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        let (cols, rows) = terminal.grid_size()?;
        let grid_size = GridSize::Application { cols, rows };
        let (widget, pane) = TerminalPane::attach(
            Backend::Host {
                terminal,
                local_reader: None,
            },
            theme,
            status_text,
            links,
            None,
            InputStyle::Terminal,
            grid_size,
        )?;
        Ok((
            widget,
            Rc::new(Self {
                pane,
                source_owner: Rc::new(()),
            }),
        ))
    }

    pub fn pane(&self) -> &Rc<TerminalPane<P>> {
        &self.pane
    }

    pub fn scrollback_adjustment(&self) -> &gtk4::Adjustment {
        &self.pane.scrollback
    }

    /// The viewport-relative cursor row of the primary grid currently painted.
    pub fn painted_primary_cursor_row(&self) -> Option<usize> {
        Some(self.painted_primary_frame()?.cursor().row)
    }

    /// Observe an unmodified click on a cell of the currently published live grid.
    /// Moving across cells, replacing the frame, or selecting text cancels it.
    pub fn connect_primary_cell_click(
        self: &Rc<Self>,
        activate: impl Fn(&CellFrame, usize, usize) + 'static,
    ) {
        let pending = Rc::new(Cell::new(None));
        let point = |owner: &Self, coordinates: (f64, f64)| {
            let frame = owner.painted_primary_frame()?;
            let (column, row) =
                owner
                    .pane
                    .view
                    .cell_at(coordinates, (frame.rows().len(), frame.cols()), false)?;
            Some((frame.stamp(), column, row))
        };
        let press = gtk4::GestureClick::new();
        press.set_button(gdk::BUTTON_PRIMARY);
        press.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let owner = Rc::downgrade(self);
        let pressed = pending.clone();
        press.connect_pressed(move |gesture, count, x, y| {
            let modifiers = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::SHIFT_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK;
            pressed.set(None);
            if count == 1 && !gesture.current_event_state().intersects(modifiers) {
                pressed.set(owner.upgrade().and_then(|owner| point(&owner, (x, y))));
            }
        });
        self.pane.screen().add_controller(press);

        let motion = gtk4::EventControllerMotion::new();
        motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let owner = Rc::downgrade(self);
        let moved = pending.clone();
        motion.connect_motion(move |_, x, y| {
            if moved.get().is_some()
                && owner.upgrade().and_then(|owner| point(&owner, (x, y))) != moved.get()
            {
                moved.set(None);
            }
        });
        let left = pending.clone();
        motion.connect_leave(move |_| left.set(None));
        self.pane.screen().add_controller(motion);

        // Observe release even when the text view claimed the press for selection.
        let release = gtk4::EventControllerLegacy::new();
        release.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let owner = Rc::downgrade(self);
        release.connect_event(move |_, event| {
            let release = || {
                if event.event_type() != gdk::EventType::ButtonRelease
                    || event.downcast_ref::<gdk::ButtonEvent>()?.button() != gdk::BUTTON_PRIMARY
                {
                    return None;
                }
                let clicked = pending.take()?;
                let owner = owner.upgrade()?;
                let location = owner.pane.view.event_point(event)?;
                if point(&owner, location)? != clicked || owner.pane.has_selection() {
                    return None;
                }
                let (stamp, column, row) = clicked;
                let frame = owner.painted_primary_frame()?;
                let current = owner.inspect(|terminal| {
                    !terminal.publication_held()
                        && terminal.frame().is_ok_and(|frame| frame.stamp() == stamp)
                });
                if current {
                    activate(&frame, column, row);
                }
                Some(())
            };
            release();
            glib::Propagation::Proceed
        });
        self.pane.screen().add_controller(release);
    }

    /// Test an overlay footprint in the given widget's coordinates, with a
    /// one-cell guard. A pending paint, scrollback or the alternate screen
    /// cannot authorize placing anything over the live grid.
    pub fn painted_primary_rect_is_blank(
        &self,
        source: &impl IsA<gtk4::Widget>,
        rect: graphene::Rect,
    ) -> bool {
        let view = &self.pane.view;
        let screen = self.pane.screen();
        let Some(origin) = source.compute_point(screen, &graphene::Point::new(rect.x(), rect.y()))
        else {
            return false;
        };
        let (x, y, width, height) = (origin.x(), origin.y(), rect.width(), rect.height());
        let right = x + width;
        let bottom = y + height;
        if !x.is_finite()
            || !y.is_finite()
            || !width.is_finite()
            || !height.is_finite()
            || x < 0.0
            || y < 0.0
            || width <= 0.0
            || height <= 0.0
            || right > screen.width() as f32
            || bottom > screen.height() as f32
        {
            return false;
        }
        let Some(frame) = self.painted_primary_frame() else {
            return false;
        };
        let (_, _, cell_width, cell_height) = view.cell_metrics();
        let guarded = graphene::Rect::new(
            x - cell_width as f32,
            y - cell_height as f32,
            width + 2.0 * cell_width as f32,
            height + 2.0 * cell_height as f32,
        );
        if self.pane.inline_images.borrow().overlaps(screen, guarded) {
            return false;
        }
        let coords = gtk4::TextWindowType::Widget;
        let (left, top) =
            screen.window_to_buffer_coords(coords, x.floor() as i32, y.floor() as i32);
        let (right, bottom) =
            screen.window_to_buffer_coords(coords, right.ceil() as i32, bottom.ceil() as i32);
        let first_row = (screen.line_at_y(top).0.line() as usize).saturating_sub(1);
        let last_row = (screen.line_at_y(bottom).0.line() as usize + 1).min(frame.rows().len() - 1);
        if first_row > last_row {
            return false;
        }
        let cursor = frame.cursor();
        let buffer = screen.buffer();
        (first_row..=last_row).all(|row| {
            let Some(line) = buffer.iter_at_line(row as i32) else {
                return false;
            };
            // Use each painted row's own layout. A fallback font or a wide
            // glyph can move its pixel columns relative to the next row.
            let (line_top, line_height) = screen.line_yrange(&line);
            let last_col = frame.cols() - 1;
            let column_at = |x| {
                view.text_cell_at(x, line_top + line_height / 2)
                    .filter(|&(_, found_row)| found_row == row)
                    .map(|(col, _)| col.min(last_col))
                    .unwrap_or_else(|| {
                        if x <= screen.left_margin() {
                            0
                        } else {
                            last_col
                        }
                    })
            };
            let (left, right) = (column_at(left), column_at(right));
            if left > right {
                return false;
            }
            let columns = left.saturating_sub(1)..=(right + 1).min(last_col);
            if cursor.visible && cursor.row == row && columns.contains(&cursor.col) {
                return false;
            }
            columns.into_iter().all(|col| {
                let cell = &frame.rows()[row].cells[col];
                cell.character.is_whitespace()
                    && !cell.flags.wide_continuation()
                    && cell.background == Color::Default
                    && !cell.flags.inverse()
                    && cell.flags.underline() == UnderlineStyle::None
                    && !cell.flags.strikethrough()
                    && !cell.flags.overline()
                    && frame
                        .cluster_text(row, col)
                        .is_none_or(|cluster| cluster.chars().all(char::is_whitespace))
            })
        })
    }

    fn painted_primary_frame(&self) -> Option<CellFrame> {
        let (stamp, history_top) = self.pane.painted_source.get()?;
        if stamp.screen != Screen::Primary
            || history_top.is_some()
            || self.pane.dirty.get()
            || !self.pane.view.widget.is_mapped()
        {
            return None;
        }
        let frame = self.pane.view.painted_frame()?;
        (frame.stamp() == stamp).then_some(frame)
    }

    pub fn fit_grid(&self, width: i32, height: i32) -> (u16, u16) {
        let (rows, cols) = self.pane.view.dimensions(width, height);
        (cols as u16, rows as u16)
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        if self.pane.exited.get() {
            return Err("terminal session is closed".into());
        }
        let (rows, cols) = (usize::from(rows), usize::from(cols));
        self.pane
            .resize_grid(rows, cols, self.pane.view.grid_pixels(rows, cols))
    }

    pub fn enable_transcript_sources(&self) {
        if let Backend::Host { terminal, .. } = &self.pane.backend {
            terminal.track_transcript_rows();
        }
    }

    /// Select the entire published terminal surface, including its history.
    pub fn retained_text_source(&self) -> Option<RetainedTextSource> {
        let (stamp, _) = self.pane.painted_source.get()?;
        let source = RetainedTextSource {
            owner: Rc::downgrade(&self.source_owner),
            stamp,
            history: self.pane.history_rail.borrow().extent.clone(),
        };
        self.inspect(|terminal| {
            self.retains_text_source(terminal, &source)
                .then_some(source)
        })
    }

    /// Copy a whole-surface selection only while its screen and history agree
    /// with the selected publication. The caller provides a bounded sink.
    pub fn write_retained_text(
        &self,
        source: &RetainedTextSource,
        output: &mut impl io::Write,
    ) -> io::Result<()> {
        self.inspect(|terminal| {
            if !self.retains_text_source(terminal, source) {
                return Err(io::Error::other("terminal text selection expired"));
            }
            let mut buffered = io::BufWriter::with_capacity(4096, output);
            let result = terminal.write_retained_text(&mut buffered);
            // An error from the caller's bounded sink ends the copy. Take the
            // buffer apart before returning so its destructor cannot retry.
            let (output, pending) = buffered.into_parts();
            result?;
            io::Write::write_all(output, &pending.expect("selection writer did not panic"))
        })
    }

    fn retains_text_source(&self, terminal: &Terminal, source: &RetainedTextSource) -> bool {
        source.owner.ptr_eq(&Rc::downgrade(&self.source_owner))
            && self.pane.screen().is_mapped()
            && self
                .pane
                .painted_source
                .get()
                .is_some_and(|(stamp, _)| stamp == source.stamp)
            && !terminal.publication_held()
            && terminal.history_extent() == source.history
            && terminal
                .frame()
                .is_ok_and(|frame| frame.stamp() == source.stamp)
    }

    pub fn find_snapshot(
        &self,
        region: FindRegion,
        byte_limit: usize,
        expired: &mut dyn FnMut() -> bool,
    ) -> Option<FindSnapshot> {
        self.find_snapshot_at(region, self.pane.scroll_top.get(), byte_limit, expired)
    }

    pub(crate) fn find_origin(&self) -> Option<ScrollTarget> {
        self.pane.scroll_top.get()
    }

    pub(crate) fn find_snapshot_at(
        &self,
        region: FindRegion,
        top: Option<ScrollTarget>,
        byte_limit: usize,
        expired: &mut dyn FnMut() -> bool,
    ) -> Option<FindSnapshot> {
        self.pane
            .inspect(|terminal| {
                find::capture(
                    terminal,
                    Rc::downgrade(&self.source_owner),
                    region,
                    top,
                    byte_limit,
                    expired,
                )
            })
            .ok()
            .flatten()
    }

    pub fn find_is_current(&self, frame: &FindFrame) -> bool {
        let source = &frame.0;
        if !source.owner.ptr_eq(&Rc::downgrade(&self.source_owner)) {
            return false;
        }
        self.pane
            .inspect(|terminal| {
                !terminal.publication_held()
                    && terminal.history_extent() == (source.history_start..source.history_end)
                    && terminal
                        .frame()
                        .is_ok_and(|actual| actual.stamp() == source.stamp)
            })
            .unwrap_or(false)
    }

    /// Reveal the exact occurrence without changing GTK focus or starting a
    /// text selection, so a search does not pause the PTY or own PRIMARY.
    pub fn show_find(&self, frame: &FindFrame, hits: Rc<[FindMatch]>, current: usize) -> bool {
        let Some(found) = hits.get(current) else {
            return false;
        };
        if !self.find_is_current(frame) || !found.frame.same_snapshot(frame) {
            return false;
        }
        self.pane.paint();
        let history_rows = frame.0.history_rows;
        let rows = self.pane.dimensions.get().0;
        let visible_from = |top| (top..top + rows).contains(&found.start.row);
        let painted_top = self.pane.painted_find_top(frame);
        let is_visible = || self.pane.painted_find_top(frame).is_some_and(visible_from);
        let history_layout = || {
            if painted_top.is_some() {
                if let Some(layout) = self.pane.history_rail.borrow().layout.clone() {
                    return Some(layout);
                }
            }
            self.pane
                .inspect(|terminal| terminal.history_layout().ok())
                .ok()
                .flatten()
        };
        // The worker can still be fetching a different viewport. Preserve
        // the requested position only if that window will contain this hit.
        let requested_top = match self.pane.scroll_top.get() {
            Some(target) if frame.0.stamp.screen == Screen::Primary => {
                history_layout().map(|layout| target.row(&layout))
            }
            _ => Some(history_rows),
        };
        if !requested_top.is_some_and(visible_from) {
            // If the old frame is already showing this hit, ask for its
            // original window instead of moving the hit to the first row.
            let reveal_top = painted_top
                .filter(|top| visible_from(*top))
                .unwrap_or(found.start.row);
            let top = if reveal_top < history_rows {
                let Some(anchor) = history_layout().and_then(|layout| layout.anchor_at(reveal_top))
                else {
                    return false;
                };
                Some(ScrollTarget::Source(anchor))
            } else {
                None
            };
            self.pane.set_scroll_top(top);
            self.pane.paint();
        }
        if !self.find_is_current(frame) {
            return false;
        }
        #[cfg(target_os = "linux")]
        let pending_runtime = self.pane.runtime().is_some();
        #[cfg(not(target_os = "linux"))]
        let pending_runtime = false;
        // Runtime viewport capture is asynchronous. Keep the validated source
        // while the requested historical window arrives, then normal paint
        // installs its highlights without selecting or pausing terminal text.
        if !is_visible() && !pending_runtime {
            return false;
        }
        self.highlight_find(frame, hits, Some(current))
    }

    pub fn highlight_find(
        &self,
        frame: &FindFrame,
        hits: Rc<[FindMatch]>,
        current: Option<usize>,
    ) -> bool {
        if !self.find_is_current(frame) || hits.iter().any(|hit| !hit.frame.same_snapshot(frame)) {
            self.clear_find();
            return false;
        }
        self.pane
            .find_highlights
            .replace(Some(find::FindHighlights {
                frame: frame.clone(),
                hits,
                current,
            }));
        self.pane.paint_find();
        true
    }

    pub fn clear_find(&self) {
        self.pane.find_highlights.take();
        self.pane.view.clear_find();
    }

    pub(crate) fn reveal_transcript_source(&self, point: HistoryAnchor) -> bool {
        if self.pane.has_selection() {
            return false;
        }
        let history = self.inspect(Terminal::history_extent);
        if point.row < history.start {
            return false;
        }
        self.pane
            .set_scroll_top((point.row < history.end).then_some(ScrollTarget::Source(point)));
        self.pane.paint();
        self.pane.view.widget.grab_focus();
        true
    }

    pub(crate) fn painted_transcript_source(&self, x: f64, y: f64) -> Option<TranscriptAnchor> {
        let (stamp, top) = self.pane.painted_source.get()?;
        if stamp.screen != Screen::Primary {
            return None;
        }
        let (column, row) = self.pane.view.cell_at(
            (x, y),
            {
                let (rows, cols) = self.pane.dimensions.get();
                (rows + usize::from(top.is_some()), cols)
            },
            false,
        )?;
        self.inspect(|terminal| {
            if terminal.frame().ok()?.stamp() != stamp {
                return None;
            }
            let rail = self.pane.history_rail.borrow();
            let point = if let (Some(top), Some(layout)) = (top, rail.layout.as_ref()) {
                let index = top.checked_add(row)?;
                if index < layout.len() {
                    terminal.projected_history_source(layout, index, column)?
                } else {
                    HistoryAnchor {
                        row: rail.extent.end + (index - layout.len()) as u64,
                        column: column as u16,
                    }
                }
            } else {
                HistoryAnchor {
                    row: rail.extent.end + row as u64,
                    column: column as u16,
                }
            };
            terminal.transcript_source_at(point)
        })
    }

    pub(crate) fn when_transcript_painted(&self, observer: impl Fn() + 'static) -> bool {
        self.pane.transcript_painted.set(Box::new(observer)).is_ok()
    }

    pub(crate) fn with_painted_transcript<R>(
        &self,
        inspect: impl FnOnce(&Terminal, PaintedTranscript<'_>) -> R,
    ) -> Option<R> {
        let (stamp, top) = self.pane.painted_source.get()?;
        if stamp.screen != Screen::Primary {
            return None;
        }
        self.inspect(|terminal| {
            if terminal.frame().ok()?.stamp() != stamp {
                return None;
            }
            let rail = self.pane.history_rail.borrow();
            Some(inspect(
                terminal,
                PaintedTranscript {
                    top: top.unwrap_or_else(|| rail.len()),
                    rows: self.pane.dimensions.get().0,
                    rail: &rail,
                    view: &self.pane.view,
                },
            ))
        })
    }

    /// Current physical grid coordinates for a graphics-protocol transfer.
    pub fn inline_image_cursor(&self) -> Option<(i64, i64)> {
        self.inspect(|terminal| {
            let cursor = terminal.frame().ok()?.cursor();
            Some((cursor.col.try_into().ok()?, cursor.row.try_into().ok()?))
        })
    }

    /// Check a decoded inline image against the current cursor, grid and
    /// render budget. The adapter can queue its reply before admitting it.
    pub fn prepare_inline_image(
        &self,
        texture: gdk::Texture,
        encoded_source_bytes: usize,
        request: InlineImageRequest,
    ) -> Option<PendingInlineImage> {
        if self.pane.exited.get() {
            return None;
        }
        let (_, _, width, height) = self.pane.view.cell_metrics();
        self.inspect(|terminal| {
            self.pane.inline_images.borrow().prepare(
                terminal,
                texture,
                encoded_source_bytes,
                request,
                (width, height),
            )
        })
    }

    pub fn admit_inline_image(&self, pending: PendingInlineImage) -> bool {
        let Backend::Host { terminal, .. } = &self.pane.backend else {
            return false;
        };
        if self.pane.exited.get()
            || !self
                .pane
                .inline_images
                .borrow_mut()
                .admit(pending, |reservation| {
                    terminal.place_inline_image(reservation)
                })
        {
            return false;
        }
        self.pane.invalidate();
        true
    }

    pub fn inspect<T>(&self, read: impl FnOnce(&Terminal) -> T) -> T {
        let Backend::Host { terminal, .. } = &self.pane.backend else {
            unreachable!("an embedded terminal has its own shared engine")
        };
        terminal.inspect(read)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PointerMotion {
    position: MousePosition,
    button: Option<u8>,
    modifiers: u8,
}

#[derive(Clone, Copy)]
enum PointerTarget {
    Cell,
    Pixel(PixelViewport),
}

#[derive(Clone, Copy, Default)]
struct PointerState {
    generation: u64,
    owned_buttons: u8,
    active_buttons: u8,
    last_motion: Option<PointerMotion>,
    last_point: Option<(f64, f64)>,
    last_pixel: Option<(u32, u32)>,
}

impl PointerState {
    fn follow_generation(&mut self, generation: u64) -> bool {
        if self.generation == generation {
            return false;
        }
        self.generation = generation;
        self.retire_reports();
        true
    }

    fn retire_reports(&mut self) {
        self.active_buttons = 0;
        self.last_motion = None;
        self.last_pixel = None;
    }

    fn first_button(buttons: u8) -> Option<u8> {
        (0..3).find(|button| buttons & (1 << button) != 0)
    }

    fn release(&mut self, button: u8) -> Option<bool> {
        let mask = 1 << button;
        if self.owned_buttons & mask == 0 {
            return None;
        }
        let was_active = self.active_buttons & mask != 0;
        self.owned_buttons &= !mask;
        self.active_buttons &= !mask;
        self.last_motion = None;
        Some(was_active)
    }
}

/// Coordinates for the same primary rows installed in the GTK text buffer.
pub(crate) struct PaintedTranscript<'a> {
    pub(crate) top: usize,
    pub(crate) rows: usize,
    rail: &'a HistoryRail,
    view: &'a TerminalView,
}

impl PaintedTranscript<'_> {
    pub(crate) fn locate(&self, source: HistoryAnchor) -> Option<(usize, bool)> {
        if source.row < self.rail.extent.start {
            return None;
        }
        if self.rail.extent.contains(&source.row) {
            if let Some(layout) = &self.rail.layout {
                let row = layout.row_at(source);
                return Some((row, layout.anchor_at(row) == Some(source)));
            }
            return Some((
                (source.row - self.rail.extent.start) as usize,
                source.column == 0,
            ));
        }
        let live_row = usize::try_from(source.row - self.rail.extent.end).ok()?;
        (live_row < self.rows).then_some((self.rail.len() + live_row, source.column == 0))
    }

    pub(crate) fn blank_tail(&self, row: usize) -> Option<usize> {
        self.view.blank_tail(row)
    }
}

/// A synchronous commit that might belong to the physical press currently
/// passing through GTK's input method.
#[derive(Clone, Copy)]
struct KeyCommit {
    expected: char,
    matched: bool,
    composed: bool,
}

// Keep one early presentation opportunity per GDK frame. Output and
// viewport readiness can arrive in different worker notifications.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum InputFeedback {
    #[default]
    Idle,
    AwaitOutput,
    AwaitViewport,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct InteractivePaint {
    feedback: Cell<InputFeedback>,
    last_frame: Cell<Option<i64>>,
    host_pending: Cell<bool>,
}

#[cfg(target_os = "linux")]
impl InteractivePaint {
    fn input(&self) {
        self.feedback.set(InputFeedback::AwaitOutput);
    }

    fn output(&self) {
        if self.feedback.get() == InputFeedback::AwaitOutput {
            self.feedback.set(InputFeedback::AwaitViewport);
        }
    }

    fn eligible(&self, frame: i64) -> bool {
        self.feedback.get() == InputFeedback::AwaitViewport && self.last_frame.get() != Some(frame)
    }

    fn captured(&self, early_frame: Option<i64>, newer_output: bool) {
        if early_frame.is_some() {
            self.last_frame.set(early_frame);
        }
        if !newer_output && self.feedback.get() == InputFeedback::AwaitViewport {
            self.feedback.set(InputFeedback::Idle);
        }
    }
}

pub struct TerminalPane<P: Pty> {
    backend: Backend<P>,
    status_text: fn(&str, usize) -> String,
    view: TerminalView,
    inline_images: RefCell<InlineImages>,
    plain_links: Option<PlainLinkFinder>,
    status: gtk4::Label,
    event_handler: OnceCell<OnEvent>,
    viewport: glib::WeakRef<canvas::HistoryClip>,
    dimensions: Cell<(usize, usize)>,
    #[cfg(target_os = "linux")]
    align_overlay_rows: bool,
    window_pixels: Cell<Option<(u16, u16)>>,
    scrollback: gtk4::Adjustment,
    scroll_top: Cell<Option<ScrollTarget>>,
    history_rail: RefCell<HistoryRail>,
    painted_source: Cell<Option<(Stamp, Option<usize>)>>,
    find_highlights: RefCell<Option<find::FindHighlights>>,
    transcript_painted: OnceCell<Box<dyn Fn()>>,
    history_search: OnceCell<Rc<HistorySearchView>>,
    terminal_find: RefCell<Weak<crate::terminal_find::TerminalFind<P>>>,
    scroll_update: Cell<bool>,
    motion: RefCell<canvas::ScrollMotion>,
    ticking: Cell<bool>,
    pointer: Cell<PointerState>,
    pointer_wheel: Cell<(f64, f64)>,
    painted_history: Cell<Option<HistoricalWindow>>,
    dirty: Cell<bool>,
    #[cfg(target_os = "linux")]
    recent_paint_cost: Cell<std::time::Duration>,
    #[cfg(target_os = "linux")]
    paint_budget: Cell<std::time::Duration>,
    #[cfg(target_os = "linux")]
    presentation_timing: RefCell<PresentationTiming>,
    frame_clock: RefCell<Option<(gdk::FrameClock, [glib::SignalHandlerId; 2])>>,
    exited: Cell<bool>,
    input_focused: Cell<bool>,
    view_attached: Cell<bool>,
    input_method: gtk4::IMMulticontext,
    keys: gtk4::EventControllerKey,
    input_method_delegated: Cell<bool>,
    preedit_active: Cell<bool>,
    key_commit: Cell<Option<KeyCommit>>,
    native_keyboard: RefCell<NativeKeyboard>,
    input_style: InputStyle,
    input_cursor: Cell<Option<gdk::Rectangle>>,
    image_upload: OnceCell<paste::ImageUpload>,
    paste_revision: Cell<u64>,
    paste_queue: RefCell<std::collections::VecDeque<paste::Step<P>>>,
    input_revision: Cell<u64>,
    #[cfg(target_os = "linux")]
    interactive_paint: InteractivePaint,
}

impl<P: Pty> TerminalPane<P> {
    pub fn new(
        pty: P,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
        close: impl Fn(&gtk4::Widget) + 'static,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        let grid_size = GridSize::Allocation;
        let output = TerminalOutput::new(
            pty,
            INITIAL_COLUMNS as u16,
            INITIAL_ROWS as u16,
            TerminalProfile::Standalone,
            links.admit,
        )?;
        Self::attach(
            Backend::Host {
                terminal: output.handle(),
                local_reader: Some(output),
            },
            theme,
            status_text,
            links,
            Some(Box::new(close)),
            InputStyle::Terminal,
            grid_size,
        )
    }

    #[cfg(target_os = "linux")]
    pub fn with_runtime(
        runtime: Rc<RuntimeShell>,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
        close: impl Fn(&gtk4::Widget) + 'static,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        runtime.enable_primary_reflow()?;
        Self::attach(
            Backend::Runtime(runtime),
            theme,
            status_text,
            links,
            Some(Box::new(close)),
            InputStyle::Terminal,
            GridSize::Allocation,
        )
    }

    /// Attach a runtime for an editor with a native overlay and GTK text chrome.
    /// Both layers use the same vertical grid.
    #[cfg(target_os = "linux")]
    pub fn with_runtime_embedded(
        runtime: Rc<RuntimeShell>,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        Self::attach(
            Backend::Runtime(runtime),
            theme,
            status_text,
            links,
            None,
            InputStyle::Terminal,
            GridSize::AlignedOverlay,
        )
    }

    /// Display an attachment to a PTY owned by the Session Host.
    #[cfg(target_os = "linux")]
    pub fn with_hosted_attachment(
        runtime: Rc<RuntimeShell>,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        Self::attach(
            Backend::Runtime(runtime),
            theme,
            status_text,
            links,
            None,
            InputStyle::HostedAttachment {
                inline_history: std::env::var_os("JTERM_AGENT_SCROLLBACK")
                    .is_none_or(|value| value != "0"),
            },
            GridSize::Allocation,
        )
    }

    #[cfg(target_os = "linux")]
    pub fn with_inline_task(
        runtime: Rc<RuntimeShell>,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        Self::attach(
            Backend::Runtime(runtime),
            theme,
            status_text,
            links,
            None,
            InputStyle::InlineTask {
                inline_history: std::env::var_os("JTERM_AGENT_SCROLLBACK")
                    .is_none_or(|value| value != "0"),
            },
            GridSize::Allocation,
        )
    }

    fn attach(
        backend: Backend<P>,
        theme: Theme,
        status_text: fn(&str, usize) -> String,
        links: LinkActions,
        close: Option<OnClose>,
        input_style: InputStyle,
        grid_size: GridSize,
    ) -> Result<(gtk4::Widget, Rc<Self>), String> {
        let (rows, columns) = grid_size.dimensions();
        let automatic_grid = grid_size.automatic();
        let colors = theme.terminal_colors();
        let view = TerminalView::new(theme);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::External)
            .hexpand(true)
            .vexpand(true)
            .child(&view.widget)
            .build();
        // Value and page size count physical viewport rows. Keep the rail's
        // allocation stable so newly arriving history cannot resize the PTY.
        let scrollback =
            gtk4::Adjustment::new(0.0, 0.0, rows as f64, 1.0, rows as f64, rows as f64);
        let scrollbar = gtk4::Scrollbar::new(gtk4::Orientation::Vertical, Some(&scrollback));
        scrollbar.update_property(&[gtk4::accessible::Property::Label("Terminal scrollback")]);
        let viewport = gtk4::Overlay::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&scroll)
            .build();
        let inline_images = InlineImages::attach(&viewport);
        inline_images.enable_owner_audio();
        view.attach_preedit(&viewport);
        let body = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        body.set_vexpand(true);
        let clip = canvas::HistoryClip::new(&viewport);
        body.append(&clip);
        if automatic_grid {
            body.append(&scrollbar);
        }
        let status = gtk4::Label::new(None);
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_visible(false);
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        if let Some(close) = close {
            let close_button = gtk4::Button::from_icon_name("window-close-symbolic");
            close_button.set_tooltip_text(Some("Close shared terminal tab"));
            close_button.update_property(&[gtk4::accessible::Property::Label(
                "Close shared terminal tab",
            )]);
            let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            header.append(&gtk4::Label::new(Some("Shared terminal")));
            header.append(&status);
            close_button.set_halign(gtk4::Align::End);
            header.append(&close_button);
            column.append(&header);
            let weak_page = column.downgrade();
            close_button.connect_clicked(move |_| {
                if let Some(page) = weak_page.upgrade() {
                    close(page.upcast_ref());
                }
            });
        } else {
            column.append(&status);
        }
        column.append(&body);
        let page = column.upcast::<gtk4::Widget>();

        let session = Rc::new(Self {
            backend,
            status_text,
            view,
            inline_images: RefCell::new(inline_images),
            plain_links: links.find_plain,
            status,
            event_handler: OnceCell::new(),
            viewport: clip.downgrade(),
            dimensions: Cell::new((rows, columns)),
            #[cfg(target_os = "linux")]
            align_overlay_rows: matches!(grid_size, GridSize::AlignedOverlay),
            window_pixels: Cell::new(None),
            scrollback,
            scroll_top: Cell::new(None),
            history_rail: RefCell::default(),
            painted_source: Cell::new(None),
            find_highlights: RefCell::default(),
            transcript_painted: OnceCell::new(),
            history_search: OnceCell::new(),
            terminal_find: RefCell::new(Weak::new()),
            scroll_update: Cell::new(false),
            motion: RefCell::default(),
            ticking: Cell::new(false),
            pointer: Cell::new(PointerState::default()),
            pointer_wheel: Cell::new((0.0, 0.0)),
            painted_history: Cell::new(None),
            dirty: Cell::new(true),
            #[cfg(target_os = "linux")]
            recent_paint_cost: Cell::new(std::time::Duration::ZERO),
            #[cfg(target_os = "linux")]
            paint_budget: Cell::new(preparation_budget(0)),
            #[cfg(target_os = "linux")]
            presentation_timing: RefCell::default(),
            frame_clock: RefCell::new(None),
            exited: Cell::new(false),
            input_focused: Cell::new(false),
            view_attached: Cell::new(true),
            input_method: gtk4::IMMulticontext::new(),
            keys: gtk4::EventControllerKey::new(),
            input_method_delegated: Cell::new(false),
            preedit_active: Cell::new(false),
            key_commit: Cell::new(None),
            native_keyboard: RefCell::default(),
            input_style,
            input_cursor: Cell::new(None),
            image_upload: OnceCell::new(),
            paste_revision: Cell::new(0),
            paste_queue: RefCell::default(),
            input_revision: Cell::new(0),
            #[cfg(target_os = "linux")]
            interactive_paint: InteractivePaint::default(),
        });
        if automatic_grid && session.pty().is_some() {
            session.resize(rows, columns, None);
        }
        session.connect_input(&page, automatic_grid);
        let open_link = (links.attach_opener)(session.view.widget.upcast_ref());
        session.connect_pointer();
        #[cfg(target_os = "linux")]
        {
            // The viewport sees capture before the text view. Give its
            // existing Ctrl+click link handler priority over image copy.
            let weak = Rc::downgrade(&session);
            let viewport = viewport.downgrade();
            session.inline_images.borrow().set_link_hit(move |x, y| {
                let Some(pane) = weak.upgrade() else {
                    return false;
                };
                let point = graphene::Point::new(x as f32, y as f32);
                viewport
                    .upgrade()
                    .and_then(|v| v.compute_point(pane.screen(), &point))
                    .and_then(|p| {
                        pane.view
                            .link_at(f64::from(p.x()), f64::from(p.y()), pane.plain_links)
                    })
                    .is_some()
            });
        }
        let weak = Rc::downgrade(&session);
        session.view.connect_rectangle_changed(move || {
            if let Some(pane) = weak.upgrade() {
                #[cfg(target_os = "linux")]
                pane.update_live_viewport();
                pane.queue_paint();
            }
        });
        let weak = Rc::downgrade(&session);
        connect_links(
            session.screen(),
            move |x, y| {
                let pane = weak.upgrade()?;
                pane.view.link_at(x, y, pane.plain_links)
            },
            open_link,
        );
        session.connect_scroll(&scroll);
        if automatic_grid && matches!(input_style, InputStyle::Terminal) {
            session.install_history_search_menu();
        }
        let weak = Rc::downgrade(&session);
        session
            .view
            .widget
            .buffer()
            .connect_has_selection_notify(move |_| {
                if let Some(pane) = weak.upgrade() {
                    #[cfg(target_os = "linux")]
                    pane.update_live_viewport();
                    pane.queue_paint();
                }
            });
        match &session.backend {
            Backend::Host {
                terminal,
                local_reader,
            } => {
                let (_, _, width, height) = session.view.cell_metrics();
                let cell = (width as u16, height as u16);
                terminal.enable_inline_graphics(cell, jterm_media::decode_kitty_png);
                terminal.enable_sixel(cell);
                terminal.enable_inline_media(cell, jterm_media::decode_extended);
                terminal.enable_native_keyboard_reporting();
                terminal.set_color_defaults(colors);
                let pane = Rc::downgrade(&session);
                terminal.on_update(move |update| {
                    if let Some(pane) = pane.upgrade() {
                        pane.observe_host(update);
                    }
                })?;
                if local_reader.is_some() {
                    let for_output = Rc::downgrade(&session);
                    let for_exit = Rc::downgrade(&session);
                    terminal.pty().start_reader(
                        move |bytes| {
                            if let Some(session) = for_output.upgrade() {
                                let output = session.local_reader();
                                if let Err(error) = output.apply(&bytes) {
                                    session.report(&error);
                                    session.stop();
                                }
                            }
                        },
                        move |status| {
                            if let Some(session) = for_exit.upgrade() {
                                session.local_reader().finish(status);
                            }
                        },
                    )?;
                }
            }
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => {
                session
                    .view
                    .widget
                    .update_property(&[gtk4::accessible::Property::Description(
                        "Shared runtime session",
                    )]);
                let (_, _, width, height) = session.view.cell_metrics();
                owner.enable_inline_graphics((width as u16, height as u16))?;
                let mut updates = owner.configure_view(links.admit, colors, automatic_grid)?;
                let pane = Rc::downgrade(&session);
                glib::MainContext::default().spawn_local(async move {
                    while updates.next().await.is_some() {
                        let Some(pane) = pane.upgrade() else { break };
                        pane.observe_runtime();
                    }
                });
            }
        }
        Ok((page, session))
    }

    pub fn pty(&self) -> Option<&P> {
        match &self.backend {
            Backend::Host { terminal, .. } => Some(terminal.pty()),
            #[cfg(target_os = "linux")]
            Backend::Runtime(_) => None,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn runtime(&self) -> Option<&Rc<RuntimeShell>> {
        match &self.backend {
            Backend::Host { .. } => None,
            Backend::Runtime(owner) => Some(owner),
        }
    }

    fn inspect<T>(&self, read: impl FnOnce(&Terminal) -> T) -> Result<T, String> {
        match &self.backend {
            Backend::Host { terminal, .. } => Ok(terminal.inspect(read)),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => owner.inspect(read),
        }
    }

    fn local_reader(&self) -> &TerminalOutput<P> {
        match &self.backend {
            Backend::Host {
                local_reader: Some(output),
                ..
            } => output,
            _ => unreachable!("only a standalone host pane installs a local reader"),
        }
    }

    fn observe_host(self: &Rc<Self>, update: TerminalUpdate) {
        self.invalidate();
        match update {
            TerminalUpdate::Output(window) => {
                #[cfg(target_os = "linux")]
                {
                    self.interactive_paint.output();
                    self.schedule_host_feedback();
                }
                self.notify(PaneEvent::Output);
                self.notify_window(window);
            }
            TerminalUpdate::Exited(status) => self.report_exit(status),
        }
    }

    // Embedded terminals receive their PTY bytes on the GTK thread. Leave
    // the host's parser and block-state callbacks before touching TextView.
    // Coalesce fragments of the same response ahead of GTK's layout phase.
    // Ordinary streaming stays on the frame clock.
    #[cfg(target_os = "linux")]
    fn schedule_host_feedback(self: &Rc<Self>) {
        let feedback = &self.interactive_paint;
        if feedback.feedback.get() != InputFeedback::AwaitViewport
            || feedback.host_pending.get()
            || !self.input_focused.get()
            || !self.can_paint()
            || !self.view.widget.is_mapped()
            || self.scroll_top.get().is_some()
        {
            return;
        }
        feedback.host_pending.set(true);
        let weak = Rc::downgrade(self);
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            if let Some(pane) = weak.upgrade() {
                pane.interactive_paint.host_pending.set(false);
                if pane.can_paint()
                    && pane.input_focused.get()
                    && pane.scroll_top.get().is_none()
                    && pane.view.widget.is_mapped()
                    && !pane.exited.get()
                {
                    if let Some(clock) = pane.view.widget.frame_clock() {
                        let frame = clock.frame_counter();
                        if pane.interactive_paint.eligible(frame) {
                            pane.paint_for_frame(Some(frame));
                        }
                    }
                }
            }
            glib::ControlFlow::Break
        });
    }

    #[cfg(target_os = "linux")]
    fn observe_runtime(&self) {
        let Some(owner) = self.runtime() else { return };
        let update = match owner.take_update() {
            Ok(update) => update,
            Err(error) => {
                if !self.exited.replace(true) {
                    self.set_input_focus(false);
                    self.report(&error);
                }
                return;
            }
        };
        if update.output_changed || update.exit_status.is_some() || update.stopped {
            self.dirty.set(true);
        }
        if update.output_changed {
            self.interactive_paint.output();
            self.notify(PaneEvent::Output);
        }
        self.notify_window(update.window);
        if self.view_attached.get() && !self.exited.get() && self.view.widget.is_mapped() {
            if let Some(effect) = update.clipboard {
                owner.deliver_remote_clipboard_write(effect, |text| {
                    let clipboard = self.view.widget.clipboard();
                    if text.is_empty() {
                        if clipboard.content().is_some() {
                            clipboard
                                .set_content(None::<&gdk::ContentProvider>)
                                .unwrap_or_else(|error| {
                                    self.report(&format!("Clipboard clear failed ({error})"))
                                });
                        }
                    } else {
                        clipboard.set_text(text);
                    }
                });
            }
        }
        if let Some(error) = update.failure {
            self.report(&format!("Terminal runtime failure: {error}"));
        }
        if let Some(status) = update.exit_status {
            self.report_exit(status);
        }
        if update.stopped && !self.exited.replace(true) {
            self.set_input_focus(false);
        }
        if self.can_paint() && self.view.widget.is_mapped() {
            // A newer snapshot can require a larger GTK update. Its cost
            // must fit half the current monitor's reported refresh period.
            let budget = self.paint_budget.get();
            let refresh = (self.recent_paint_cost.get() <= budget).then_some(budget);
            owner.prepare_viewport(self.viewport_request(), refresh);
            // Apply the first available update following local input before
            // GTK's next layout pass. Sustained output remains frame paced.
            if (update.output_changed || update.viewport_ready)
                && self.input_focused.get()
                && self.scroll_top.get().is_none()
            {
                if let Some(clock) = self.view.widget.frame_clock() {
                    let frame = clock.frame_counter();
                    if self.interactive_paint.eligible(frame) {
                        self.paint_for_frame(Some(frame));
                        self.sync_input_cursor();
                    }
                }
            }
            self.queue_paint();
        }
    }

    fn report_exit(&self, status: PtyExit) {
        if !self.exited.replace(true) {
            self.set_input_focus(false);
            let mut message = format!("Shell exited ({})", status.code);
            if let Some(notice) = status.tail.notice() {
                message.push_str(". ");
                message.push_str(notice);
            }
            self.report(&message);
            self.notify(PaneEvent::Exited(status));
        }
    }

    pub fn set_event_handler(&self, handler: impl Fn(PaneEvent) + 'static) -> bool {
        self.event_handler.set(Box::new(handler)).is_ok()
    }

    fn notify(&self, event: PaneEvent) {
        if matches!(&event, PaneEvent::Output) {
            if let Some(controller) = self.terminal_find.borrow().upgrade() {
                controller.observe_output();
            }
        }
        if let Some(handler) = self.event_handler.get() {
            handler(event);
        }
    }

    fn notify_window(&self, update: WindowUpdates) {
        if let Some(title) = update.title {
            self.notify(PaneEvent::TitleChanged(title));
        }
        if update.bell {
            self.notify(PaneEvent::Bell);
        }
    }

    pub fn screen(&self) -> &gtk4::TextView {
        self.view.widget.upcast_ref()
    }

    /// Inspect the painted primary text at coordinates relative to `screen()`.
    /// The caller resolves the path and authorizes the file read. Leave
    /// application mouse reporting, explicit links and selections to their owners.
    pub fn local_reference_text_at(&self, x: f64, y: f64) -> Option<(String, usize)> {
        let (stamp, history_top) = self.painted_source.get()?;
        if stamp.screen != Screen::Primary
            || self.dirty.get()
            || !self.screen().is_mapped()
            || self.has_selection()
            || self.pointer.get().owned_buttons & 1 != 0
        {
            return None;
        }
        let history_extent = history_top.map(|_| self.history_rail.borrow().extent.clone());
        let current = self
            .inspect(|terminal| {
                terminal.mouse_report_profile().is_none()
                    && !terminal.publication_held()
                    && history_extent
                        .as_ref()
                        .is_none_or(|extent| *extent == terminal.history_extent())
                    && terminal.frame().is_ok_and(|frame| frame.stamp() == stamp)
            })
            .ok()?;
        if !current {
            return None;
        }
        self.view.reference_text_at(x, y)
    }

    pub fn window_title(&self) -> Option<String> {
        self.inspect(|terminal| terminal.window_title().map(str::to_owned))
            .ok()
            .flatten()
    }

    pub fn reported_directory_uri(&self) -> Option<String> {
        self.inspect(|terminal| terminal.reported_directory_uri().map(str::to_owned))
            .ok()
            .flatten()
    }

    pub fn set_theme(&self, theme: Theme) {
        let colors = theme.terminal_colors();
        match &self.backend {
            Backend::Host { terminal, .. } => terminal.set_color_defaults(colors),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => {
                if let Err(error) = owner.set_color_defaults(colors) {
                    self.report(&format!("Cannot update terminal colors: {error}"));
                }
            }
        }
        self.view.set_theme(theme);
        // A fully historical viewport can otherwise suppress the repaint.
        self.painted_history.set(None);
        self.invalidate();
    }

    pub fn set_font(&self, font: &pango::FontDescription) {
        self.motion.borrow_mut().cancel();
        self.view.set_font(font);
        self.painted_history.set(None);
        self.invalidate();
    }

    pub fn set_line_height_scale(&self, scale: f64) {
        self.motion.borrow_mut().cancel();
        self.view.set_line_height_scale(scale);
        self.invalidate();
    }

    pub fn set_history_row_limit(&self, rows: usize) {
        match &self.backend {
            Backend::Host { terminal, .. } => terminal.set_history_row_limit(rows),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => {
                if let Err(error) = owner.set_history_row_limit(rows) {
                    self.report(&format!("Cannot set terminal scrollback: {error}"));
                    return;
                }
            }
        }
        self.invalidate();
    }

    /// Local screen origin and cell size in GTK logical pixels. For an
    /// embedded overlay the row stride follows the backing text paragraphs.
    pub fn cell_metrics(&self) -> (i32, i32, i32, i32) {
        #[cfg(target_os = "linux")]
        if self.align_overlay_rows {
            return self.view.text_grid_metrics();
        }
        self.view.cell_metrics()
    }

    pub fn grid_matches_allocation(&self) -> bool {
        self.viewport.upgrade().is_some_and(|viewport| {
            viewport.is_mapped()
                && viewport.width() > 0
                && viewport.height() > 0
                && self.dimensions.get()
                    == self.allocated_grid(viewport.width(), viewport.height()).0
        })
    }

    pub fn has_selection(&self) -> bool {
        self.view.has_selection()
    }

    /// The text selected in the mounted frame, joining terminal soft wraps.
    pub fn selected_text(&self) -> Option<String> {
        self.view.selected_text()
    }

    /// Let an overlay place and present composition while this screen keeps
    /// ownership of keys, committed input, and the PTY.
    pub fn delegate_composition(&self, delegated: bool) {
        if self.input_method_delegated.replace(delegated) != delegated && self.input_focused.get() {
            self.set_composition_active(!delegated);
        }
    }

    pub fn write_text(&self, text: &str) -> Result<(), String> {
        self.submit_typed_input(|terminal| terminal.encode_text(text))
    }

    /// The actual actor epoch/session and the current writable view generation.
    #[cfg(target_os = "linux")]
    pub fn view_attachment(&self) -> Result<crate::Attachment, String> {
        self.runtime()
            .ok_or("view detach requires a retained runtime")?
            .view_attachment()
    }

    /// Refresh OSC52 write authorization using the host's existing text-safety predicate.
    /// Call for every pane at construction and on config changes. Reattaching a view
    /// requires a fresh authorization; stale attachment tickets cannot grant access.
    #[cfg(target_os = "linux")]
    pub fn set_remote_clipboard_write_for(
        &self,
        expected: &crate::Attachment,
        allowed: bool,
        is_visual_spoofing: fn(char) -> bool,
    ) -> Result<(), String> {
        if !self.view_attached.get() || self.exited.get() {
            return Err("terminal view is not attached".into());
        }
        self.runtime()
            .ok_or("OSC52 policy requires shared runtime")?
            .set_remote_clipboard_write_for(expected, allowed, is_visual_spoofing)
    }

    pub fn view_is_attached(&self) -> bool {
        self.view_attached.get()
    }

    /// Release only presentation/input authority, keeping the PTY actor alive.
    #[cfg(target_os = "linux")]
    pub fn switch_view_attachment(
        &self,
        expected: &crate::Attachment,
        attach: bool,
    ) -> Result<crate::Attachment, String> {
        let owner = self
            .runtime()
            .ok_or("view detach requires a retained runtime")?;
        // A rejected old generation must not even steal the current view's focus.
        if owner.view_attachment()? != *expected || self.view_attached.get() == attach {
            return Err("stale terminal view attachment".into());
        }
        if !attach {
            self.set_input_focus(false);
        }
        let ticket = owner.switch_view(expected, attach)?;
        self.view_attached.set(attach);
        if !attach {
            self.motion.borrow_mut().cancel();
            self.view.cancel_rectangle();
        }
        let mut pointer = self.pointer.get();
        pointer.retire_reports();
        pointer.last_point = None;
        self.pointer.set(pointer);
        self.pointer_wheel.set((0.0, 0.0));
        self.cancel_pastes();
        self.view.clear_preedit();
        self.set_composition_active(false);
        self.invalidate();
        if attach {
            self.paint();
        }
        Ok(ticket)
    }

    /// Submit a delayed operation only with the generation that originated it.
    #[cfg(target_os = "linux")]
    pub fn write_input_for_attachment(
        &self,
        expected: &crate::Attachment,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        let owner = self.runtime().ok_or("retained runtime unavailable")?;
        if owner.input_for(expected, bytes)? {
            self.input_admitted();
        }
        Ok(())
    }

    /// A delayed phone operation must still target the primary or alternate
    /// screen its sender saw. Reject stale input without advancing the UI.
    #[cfg(target_os = "linux")]
    pub fn write_input_for_screen(
        &self,
        expected: &crate::Attachment,
        alternate: bool,
        bytes: Vec<u8>,
    ) -> Result<bool, String> {
        let owner = self.runtime().ok_or("retained runtime unavailable")?;
        let accepted = owner.input_for_screen(expected, Some(alternate), bytes)?;
        if accepted {
            self.input_admitted();
        }
        Ok(accepted)
    }

    /// Admit a Codex action only after the owner checked its current screen.
    #[cfg(target_os = "linux")]
    pub fn write_input_for_codex(
        &self,
        expected: &crate::Attachment,
        alternate: bool,
        encode: impl FnOnce(&jterm_engine::terminal::Terminal) -> Option<Vec<u8>>,
    ) -> Result<bool, String> {
        let owner = self.runtime().ok_or("retained runtime unavailable")?;
        let accepted = owner.input_for_codex(expected, alternate, encode)?;
        if accepted {
            self.input_admitted();
        }
        Ok(accepted)
    }

    pub fn input_revision(&self) -> u64 {
        self.input_revision.get()
    }

    pub fn write_input(&self, input: Vec<u8>) -> Result<(), String> {
        if input.len() > jterm_engine::terminal::MAX_INPUT_BYTES {
            return Err("terminal input byte limit".into());
        }
        self.submit_input(|_| Ok(input)).map(|_| ())
    }

    /// Give the configured shell its usual startup interval before submitting
    /// commands through the same input queue as interactive input.
    #[cfg(target_os = "linux")]
    pub fn schedule_initial_commands(self: &Rc<Self>, commands: &[String]) {
        if commands.is_empty() {
            return;
        }
        let pane = Rc::downgrade(self);
        let attachment = self.view_attachment().ok();
        let commands = commands.to_vec();
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
            let Some(pane) = pane.upgrade() else { return };
            for command in commands {
                if pane.exited.get()
                    || !pane.view_attached.get()
                    || pane.view_attachment().ok() != attachment
                    || pane
                        .runtime()
                        .and_then(|runtime| runtime.child_pid())
                        .is_none()
                {
                    break;
                }
                let mut input = command.into_bytes();
                input.push(b'\r');
                if let Err(error) = pane.write_input(input) {
                    pane.report(&format!("Could not send a startup command ({error})"));
                    break;
                }
            }
        });
    }

    pub fn scroll(&self, lines: i64) {
        self.scroll_rows(lines);
    }

    pub fn find_controller(self: &Rc<Self>) -> Rc<crate::terminal_find::TerminalFind<P>> {
        if let Some(controller) = self.terminal_find.borrow().upgrade() {
            return controller;
        }
        let controller = Rc::new(crate::terminal_find::TerminalFind::new(self.clone()));
        self.terminal_find.replace(Rc::downgrade(&controller));
        controller
    }

    pub fn toggle_history_search(self: &Rc<Self>) {
        let Some(parent) = self.view.widget.root().and_downcast::<gtk4::Window>() else {
            return;
        };
        self.history_search
            .get_or_init(|| HistorySearchView::new(self))
            .toggle(&parent);
    }

    /// Open a genuine concurrent read-only view of this pane's existing PTY.
    /// The observer never acquires this pane's input, grid or close APIs.
    #[cfg(target_os = "linux")]
    pub fn open_observer(self: &Rc<Self>) -> Result<gtk4::Window, String> {
        let owner = self
            .runtime()
            .ok_or("This terminal has no shared runtime")?;
        let parent = self
            .view
            .widget
            .root()
            .and_downcast::<gtk4::Window>()
            .ok_or("The terminal owner has no window")?;
        let capability = owner.observe()?;
        let weak = Rc::downgrade(self);
        Ok(crate::observer::open(
            capability,
            self.view.theme(),
            &parent,
            move |images| {
                if let Some(pane) = weak.upgrade() {
                    if let Ok(source) = pane.inline_images.try_borrow() {
                        images.share_from(&source);
                    }
                }
            },
        ))
    }

    fn install_history_search_menu(self: &Rc<Self>) {
        use gtk4::gio;

        let actions = gio::SimpleActionGroup::new();
        let find = gio::SimpleAction::new("find-retained-history", None);
        let pane = Rc::downgrade(self);
        find.connect_activate(move |_, _| {
            if let Some(pane) = pane.upgrade() {
                pane.toggle_history_search();
            }
        });
        actions.add_action(&find);
        self.view
            .widget
            .insert_action_group("terminal", Some(&actions));
        let menu = gio::Menu::new();
        menu.append(
            Some("Find in retained history"),
            Some("terminal.find-retained-history"),
        );
        #[cfg(target_os = "linux")]
        if self.runtime().is_some() {
            let observe = gio::SimpleAction::new("open-observer", None);
            let pane = Rc::downgrade(self);
            observe.connect_activate(move |_, _| {
                if let Some(pane) = pane.upgrade() {
                    if let Err(error) = pane.open_observer() {
                        pane.report(&error);
                    }
                }
            });
            actions.add_action(&observe);
            menu.append(
                Some("Open read-only observer"),
                Some("terminal.open-observer"),
            );
        }
        self.view.widget.set_extra_menu(Some(&menu));
    }

    pub(crate) async fn history_search_budget_step(
        &self,
        search: crate::history_search::SearchCursor,
    ) -> crate::history_search::StepResult {
        match &self.backend {
            Backend::Host { terminal, .. } => terminal.inspect(|terminal| search.step(terminal)),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => owner.history_search_budget_step(search).await,
        }
    }

    pub fn follow_output(&self) {
        self.set_scroll_top(None);
    }

    pub fn grid_size(&self) -> (u16, u16) {
        let (rows, columns) = self.dimensions.get();
        (columns as u16, rows as u16)
    }

    pub fn focus(&self) {
        self.view.widget.grab_focus();
    }

    pub fn stop(&self) {
        self.exited.set(true);
        self.set_input_focus(false);
        match &self.backend {
            Backend::Host { terminal, .. } => terminal.stop(),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => owner.close(),
        }
    }

    pub fn copy(&self) {
        if !self.view.widget.has_focus() || !self.view.widget.is_mapped() {
            return;
        }
        if let Some(text) = self.selected_text() {
            self.view.widget.clipboard().set_text(&text);
        }
    }

    fn allocated_grid(&self, width: i32, height: i32) -> ((usize, usize), Option<(u16, u16)>) {
        match &self.backend {
            Backend::Host { .. } => {
                let (rows, cols) = self.view.dimensions(width, height);
                ((rows, cols), self.view.grid_pixels(rows, cols))
            }
            #[cfg(target_os = "linux")]
            Backend::Runtime(_) => {
                self.view
                    .measured_allocation(width, height, self.align_overlay_rows)
            }
        }
    }

    fn resize(&self, rows: usize, columns: usize, pixels: Option<(u16, u16)>) {
        if let Err(error) = self.resize_grid(rows, columns, pixels) {
            self.report(&format!("Cannot resize terminal: {error}"));
        }
    }

    fn resize_grid(
        &self,
        rows: usize,
        columns: usize,
        pixels: Option<(u16, u16)>,
    ) -> Result<(), String> {
        if !self.view_attached.get() {
            return Err("terminal view is detached".into());
        }
        match &self.backend {
            Backend::Host { terminal, .. } => terminal.resize_with_pixels(rows, columns, pixels),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => owner.resize(rows, columns, pixels),
        }?;
        if self.dimensions.replace((rows, columns)) != (rows, columns) || pixels.is_none() {
            self.motion.borrow_mut().cancel();
            self.invalidate();
        }
        self.window_pixels.set(pixels);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn update_paint_budget(&self) {
        let millihertz = self
            .view
            .widget
            .native()
            .and_then(|native| native.surface())
            .and_then(|surface| surface.display().monitor_at_surface(&surface))
            .map_or(0, |monitor| monitor.refresh_rate());
        self.paint_budget.set(preparation_budget(millihertz));
    }

    fn connect_frame_clock(self: &Rc<Self>, automatic_grid: bool) {
        let Some(clock) = self.view.widget.frame_clock() else {
            return;
        };
        #[cfg(target_os = "linux")]
        self.update_paint_budget();
        let pane = Rc::downgrade(self);
        let update = clock.connect_update(move |_| {
            if let Some(pane) = pane.upgrade() {
                pane.paint();
            }
        });
        // Read the allocation and cursor after GTK has laid out a frame.
        // Listening to the clock does not keep it running while the pane is idle.
        let pane = Rc::downgrade(self);
        let after_paint = clock.connect_after_paint(move |_clock| {
            if let Some(pane) = pane.upgrade() {
                if automatic_grid && pane.view_attached.get() && !pane.exited.get() {
                    pane.resize_to_viewport();
                }
                pane.sync_input_cursor();
                #[cfg(target_os = "linux")]
                if let Some(owner) = pane.runtime() {
                    pane.update_paint_budget();
                    if let Some(timing) = owner.timing() {
                        pane.presentation_timing
                            .borrow_mut()
                            .after_paint(_clock, timing);
                    }
                }
            }
        });
        self.frame_clock
            .replace(Some((clock, [update, after_paint])));
        self.queue_paint();
    }

    fn disconnect_frame_clock(&self) {
        #[cfg(target_os = "linux")]
        self.interactive_paint.last_frame.set(None);
        #[cfg(target_os = "linux")]
        if let Some(timing) = self.runtime().and_then(|owner| owner.timing()) {
            self.presentation_timing.borrow_mut().detach(timing);
        }
        if let Some((clock, handlers)) = self.frame_clock.take() {
            for handler in handlers {
                clock.disconnect(handler);
            }
        }
    }

    fn resize_to_viewport(&self) {
        let Some(viewport) = self.viewport.upgrade() else {
            return;
        };
        let (width, height) = (viewport.width(), viewport.height());
        if width <= 0 || height <= 0 {
            return;
        }
        let (grid, pixels) = self.allocated_grid(width, height);
        if self.dimensions.get() != grid
            || pixels.is_some_and(|size| self.window_pixels.get() != Some(size))
        {
            self.resize(grid.0, grid.1, pixels);
        }
    }

    fn invalidate(&self) {
        self.dirty.set(true);
        self.queue_paint();
    }

    fn queue_paint(&self) {
        if self.can_paint() {
            if let Some((clock, _)) = self.frame_clock.borrow().as_ref() {
                clock.request_phase(gdk::FrameClockPhase::UPDATE);
            }
        }
    }

    fn can_paint(&self) -> bool {
        self.view_attached.get() && self.dirty.get() && !self.has_selection()
    }

    fn paint(&self) {
        self.paint_for_frame(None);
    }

    fn paint_for_frame(&self, _early_frame: Option<i64>) {
        if !self.can_paint() {
            return;
        }
        let exited = self.exited.get();
        let request = self.viewport_request();
        let snapshot = match &self.backend {
            Backend::Host { terminal, .. } => terminal
                .inspect(|terminal| request.capture_for_canvas(terminal, exited))
                .map(|frame| {
                    frame.map(|frame| {
                        (
                            frame,
                            false,
                            None::<jterm_engine::retained_bytes::RetainedBytes>,
                        )
                    })
                }),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => match owner.poll_viewport(request) {
                Ok(ViewportPoll::Ready((frame, newer, delivery))) => {
                    Ok(Some((frame, newer, Some(delivery))))
                }
                Ok(ViewportPoll::Pending) => Ok(None),
                Ok(ViewportPoll::Busy) => {
                    // We could not inspect or submit a request. A viewport
                    // notification may already have been consumed.
                    self.queue_paint();
                    Ok(None)
                }
                Err(error) => Err(error),
            },
        };
        let (
            ViewportFrame {
                frame,
                live_margin_gaps,
                colors,
                extent,
                history,
                evicted_anchor,
            },
            newer_output,
            _delivery,
        ) = match snapshot {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return,
            Err(error) => {
                self.report(&format!("Cannot display terminal output: {error}"));
                return;
            }
        };
        // Busy and pending polls returned above. Claim the frame before
        // GTK callbacks can reenter or admit a new input.
        #[cfg(target_os = "linux")]
        self.interactive_paint.captured(_early_frame, newer_output);
        #[cfg(target_os = "linux")]
        let paint_started =
            matches!(&self.backend, Backend::Runtime(_)).then(std::time::Instant::now);
        let history_top = history.as_ref().map(|history| history.first);
        if frame.stamp().screen == Screen::Primary {
            let top = history
                .as_ref()
                .map(|history| ScrollTarget::Source(history.anchor));
            if self.scroll_top.replace(top) != top {
                #[cfg(target_os = "linux")]
                self.update_live_viewport();
            }
        }
        if evicted_anchor && !exited {
            self.report("Earlier scrollback is no longer retained");
        }
        let rail = HistoryRail {
            extent,
            layout: history.as_ref().map(|history| history.layout.clone()),
        };
        let total = rail.len();
        self.history_rail.replace(rail);
        if history.is_none() || evicted_anchor {
            self.motion.replace(canvas::ScrollMotion::default());
        }
        self.present_offset(history.is_some());
        self.sync_scrollback(total, history_top, frame.rows().len());
        let immediate_fit = history
            .as_ref()
            .is_some_and(|page| self.view.requires_immediate_row_fit(page));
        self.view
            .present(&frame, live_margin_gaps, history.as_ref(), colors.as_ref());
        if history
            .as_ref()
            .is_some_and(|history| history.page.is_some())
        {
            // TextView normally validates newly spliced rows on an idle turn.
            // The transformed parent can snapshot first and reuse stale
            // lines. Validate the bounded projection and invalidate its node
            // before presenting the new fractional offset in the same frame.
            let text = &self.view.widget;
            text.line_yrange(&text.buffer().end_iter());
            text.queue_draw();
        }
        self.view
            .schedule_row_fit(self.align_overlay_rows, immediate_fit);
        self.painted_history
            .set(history.as_ref().map(|history| history.window));
        self.inline_images.borrow_mut().present(
            &frame,
            history
                .as_ref()
                .map(|history| (history.window, history.page.as_ref())),
            || self.view.cell_metrics(),
        );
        self.painted_source.set(Some((frame.stamp(), history_top)));
        self.dirty.set(newer_output);
        self.paint_find();
        // Resize and projection publication can invalidate Find without new
        // child bytes. Refresh after painting, outside the runtime lock.
        if let Some(controller) = self.terminal_find.borrow().upgrade() {
            controller.observe_output();
        }
        if let Some(observer) = self.transcript_painted.get() {
            observer();
        }
        #[cfg(target_os = "linux")]
        if let Some(started) = paint_started {
            // Carry the cost of a recent heavy frame across short bursts.
            let elapsed = started.elapsed();
            self.recent_paint_cost
                .set(elapsed.max(self.recent_paint_cost.get() / 2));
            if let Some(timing) = self.runtime().and_then(|owner| owner.timing()) {
                timing.observe(Stage::PaintPreparation, elapsed);
                self.presentation_timing
                    .borrow_mut()
                    .prepared(frame.stamp(), self.input_revision.get());
            }
        }
    }

    fn painted_find_top(&self, frame: &FindFrame) -> Option<usize> {
        let (stamp, top) = self.painted_source.get()?;
        let rail = self.history_rail.borrow();
        let source = &frame.0;
        (source.stamp == stamp && rail.extent == (source.history_start..source.history_end))
            .then_some(top.unwrap_or(source.history_rows))
    }

    fn paint_find(&self) {
        let Some(find) = self.find_highlights.borrow().clone() else {
            return;
        };
        if let Some(top) = self.painted_find_top(&find.frame) {
            self.view.paint_find(top, &find.hits, find.current);
        } else {
            #[cfg(target_os = "linux")]
            let pending = self.runtime().is_some()
                && find.frame.0.owner.strong_count() > 0
                && self
                    .inspect(|terminal| {
                        !terminal.publication_held()
                            && terminal.history_extent()
                                == (find.frame.0.history_start..find.frame.0.history_end)
                            && terminal
                                .frame()
                                .is_ok_and(|frame| frame.stamp() == find.frame.0.stamp)
                    })
                    .unwrap_or(false);
            #[cfg(not(target_os = "linux"))]
            let pending = false;
            if !pending {
                self.find_highlights.take();
            }
            self.view.clear_find();
        }
    }

    fn viewport_request(&self) -> ViewportRequest {
        let top = self.scroll_top.get();
        ViewportRequest {
            top,
            painted_history: top.and(self.painted_history.get()),
        }
    }

    #[cfg(target_os = "linux")]
    fn update_live_viewport(&self) {
        if let Some(owner) = self.runtime() {
            owner.set_live_viewport(
                self.view_attached.get()
                    && self.view.widget.is_mapped()
                    && self.scroll_top.get().is_none()
                    && !self.has_selection(),
            );
        }
    }

    fn sync_scrollback(&self, total: usize, top: Option<usize>, rows: usize) {
        self.scroll_update.set(true);
        let value = top.unwrap_or(total) as f64 + self.motion.borrow().fraction();
        self.scrollback.configure(
            value,
            0.0,
            total as f64 + rows as f64,
            1.0,
            rows.saturating_sub(1).max(1) as f64,
            rows as f64,
        );
        self.scroll_update.set(false);
    }

    fn set_scroll_top(&self, top: Option<ScrollTarget>) {
        self.motion.replace(canvas::ScrollMotion::default());
        if top == self.scroll_top.get() && top.is_some() {
            self.present_offset(true);
            let row = self.history_rail.borrow().row_of(top);
            self.scroll_update.set(true);
            self.scrollback.set_value(row as f64);
            self.scroll_update.set(false);
        }
        self.request_scroll_top(top);
    }

    fn request_scroll_top(&self, top: Option<ScrollTarget>) {
        if self.scroll_top.replace(top) != top {
            if top.is_some() && self.input_focused.get() {
                self.reset_preedit();
            }
            self.clear_selection();
            self.invalidate();
            #[cfg(target_os = "linux")]
            {
                self.update_live_viewport();
                if let Some(owner) = self
                    .runtime()
                    .filter(|_| self.can_paint() && self.view.widget.is_mapped())
                {
                    // Start fetching the viewport while GTK waits for the next update.
                    owner.prepare_viewport(self.viewport_request(), None);
                }
            }
        }
    }

    fn clear_selection(&self) {
        self.view.cancel_rectangle();
        let buffer = self.view.widget.buffer();
        if buffer.has_selection() {
            buffer.place_cursor(&buffer.start_iter());
        }
    }

    fn scroll_rows(&self, rows: i64) -> bool {
        let next = {
            let history = self.history_rail.borrow();
            if history.extent.is_empty() {
                return false;
            }
            history.scroll(self.scroll_top.get(), rows)
        };
        self.set_scroll_top(next);
        true
    }

    fn inline_agent_history(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            if std::env::var_os("JTERM_AGENT_SCROLLBACK").is_some_and(|value| value == "0")
                || matches!(self.input_style, InputStyle::HostedAttachment { .. })
                || self.history_rail.borrow().extent.is_empty()
            {
                return false;
            }
            match &self.backend {
                Backend::Host { terminal, .. } => {
                    let (alternate, mouse_reporting) = terminal.inspect(|t| {
                        (
                            t.alternate_screen_active(),
                            t.mouse_report_profile().is_some(),
                        )
                    });
                    !alternate
                        && terminal
                            .pty()
                            .foreground_uses_inline_history(mouse_reporting)
                }
                Backend::Runtime(runtime) => runtime.foreground_is_inline_codex(),
            }
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    fn scroll_key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        use gdk::ModifierType;
        if modifiers.intersects(
            ModifierType::CONTROL_MASK
                | ModifierType::ALT_MASK
                | ModifierType::META_MASK
                | ModifierType::SUPER_MASK
                | ModifierType::HYPER_MASK,
        ) {
            return false;
        }
        let shifted = modifiers.contains(ModifierType::SHIFT_MASK);
        if !shifted {
            let page_key = matches!(
                key,
                gdk::Key::Page_Up
                    | gdk::Key::Page_Down
                    | gdk::Key::KP_Page_Up
                    | gdk::Key::KP_Page_Down
            );
            if !page_key {
                return false;
            }
            let fixed_inline = matches!(
                self.input_style,
                InputStyle::HostedAttachment {
                    inline_history: true
                } | InputStyle::InlineTask {
                    inline_history: true
                }
            ) && self.inspect(Terminal::alternate_screen_active) == Ok(false);
            if !fixed_inline && !self.inline_agent_history() {
                return false;
            }
        }
        let page = self.dimensions.get().0.saturating_sub(1).max(1) as i64;
        let delta = match key {
            gdk::Key::Page_Up => -page,
            gdk::Key::Page_Down => page,
            gdk::Key::KP_Page_Up if !shifted => -page,
            gdk::Key::KP_Page_Down if !shifted => page,
            gdk::Key::Home => i64::MIN,
            gdk::Key::End => i64::MAX,
            _ => return false,
        };
        self.scroll_rows(delta)
    }

    fn connect_scroll(self: &Rc<Self>, scroll: &gtk4::ScrolledWindow) {
        let weak = Rc::downgrade(self);
        self.scrollback.connect_value_changed(move |adjustment| {
            let Some(session) = weak
                .upgrade()
                .filter(|session| !session.scroll_update.get())
            else {
                return;
            };
            let value = adjustment.value();
            let target = session
                .history_rail
                .borrow()
                .target_at(value.floor() as usize);
            let fraction = if target.is_some() { value.fract() } else { 0.0 };
            session.motion.borrow_mut().seek_fraction(fraction);
            if target == session.scroll_top.get() {
                session.present_offset(target.is_some());
            } else {
                session.request_scroll_top(target);
            }
        });

        let wheel = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        wheel.connect_scroll(move |controller, dx, dy| {
            let Some(session) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if controller.current_event_state().intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::META_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::HYPER_MASK,
            ) {
                session.motion.borrow_mut().cancel();
                session.pointer_wheel.set((0.0, 0.0));
                return glib::Propagation::Proceed;
            }
            if session.inline_agent_history() {
                // The main-screen agent transcript belongs to the host when it
                // has retained rows. In alternate screen (e.g. Ctrl+T), keep
                // the application's existing mouse priority.
                session.pointer_wheel.set((0.0, 0.0));
            } else if let Some(event) = controller.current_event() {
                if session.report_wheel(&event, dx, dy, controller.unit()) {
                    return glib::Propagation::Stop;
                }
            }
            if dy == 0.0 {
                return glib::Propagation::Proceed;
            }
            if session.history_rail.borrow().extent.is_empty() {
                session.motion.borrow_mut().cancel();
                return glib::Propagation::Proceed;
            }
            session.wheel_canvas(dy, controller.unit() == gdk::ScrollUnit::Surface);
            glib::Propagation::Stop
        });
        scroll.add_controller(wheel);
    }

    fn submit_input(
        &self,
        encode: impl FnOnce(&Terminal) -> Result<Vec<u8>, String>,
    ) -> Result<bool, String> {
        if !self.exited.get() {
            if let Some(pty) = self.pty() {
                pty.before_input();
            }
        }
        let accepted = self.queue_input(encode)?;
        if accepted {
            self.input_admitted();
        }
        Ok(accepted)
    }

    fn input_admitted(&self) {
        self.view.reset_cursor_blink();
        let revision = self.input_revision.get().wrapping_add(1);
        self.input_revision.set(revision);
        #[cfg(target_os = "linux")]
        self.interactive_paint.input();
        #[cfg(target_os = "linux")]
        if let Some(timing) = self.runtime().and_then(|owner| owner.timing()) {
            timing.input_admitted(revision);
        }
        self.clear_selection();
        self.set_scroll_top(None);
    }

    fn queue_input(
        &self,
        encode: impl FnOnce(&Terminal) -> Result<Vec<u8>, String>,
    ) -> Result<bool, String> {
        if self.exited.get() || !self.view_attached.get() {
            return Err("terminal input is closed or view detached".into());
        }
        match &self.backend {
            Backend::Host { terminal, .. } => terminal.inspect(encode).and_then(|bytes| {
                if bytes.is_empty() {
                    return Ok(false);
                }
                terminal.pty().write(&bytes).map(|()| true)
            }),
            #[cfg(target_os = "linux")]
            Backend::Runtime(owner) => {
                // Only light, focused input on the visible live grid can
                // justify replacing a prefetched response before GTK polls.
                if self.input_focused.get()
                    && self.recent_paint_cost.get() <= self.paint_budget.get()
                    && self.view.widget.is_mapped()
                    && self.scroll_top.get().is_none()
                    && !self.has_selection()
                {
                    owner.input_with_refresh(encode, true)
                } else {
                    owner.input(encode)
                }
            }
        }
    }

    fn submit_typed_input(
        &self,
        encode: impl FnOnce(&Terminal) -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        if self.paste_queue.borrow().is_empty() {
            return self.submit_input(encode).map(|_| ());
        }
        // GTK's IME and keypad callbacks borrow the current event. Keep
        // only bounded, encoded bytes and their keyboard generation.
        let (state, bytes) = self.inspect(|terminal| {
            encode(terminal).map(|bytes| (terminal.keyboard_report_state(), bytes))
        })??;
        if matches!(bytes.as_slice(), [3] | [4] | [0x1d]) {
            self.reject_paste("Pending clipboard input cancelled.");
            return self.submit_input(|_| Ok(bytes)).map(|_| ());
        }
        self.keyboard_input(false, move |pane| {
            pane.submit_input(|terminal| {
                if terminal.keyboard_report_state() != state {
                    return Err("keyboard mode changed during paste".into());
                }
                Ok(bytes)
            })
            .map(|_| ())
        })
    }

    fn send_input(&self, encode: impl FnOnce(&Terminal) -> Result<Vec<u8>, String>) {
        if let Err(error) = self.submit_typed_input(encode) {
            self.report(&format!("Terminal input rejected: {error}"));
        }
    }

    fn report_focus(&self, focused: bool) {
        if !self.exited.get() {
            let _ = self.queue_input(|terminal| {
                Ok(terminal.encode_focus(focused).unwrap_or_default().to_vec())
            });
        }
    }

    fn connect_pointer(self: &Rc<Self>) {
        let events = gtk4::EventControllerLegacy::new();
        events.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        events.connect_event(move |_, event| {
            weak.upgrade()
                .is_some_and(|session| session.report_pointer(event))
                .into()
        });
        self.view.widget.add_controller(events);
    }

    fn pointer_target(
        &self,
        terminal: &Terminal,
        encoding: MouseEncoding,
    ) -> Option<PointerTarget> {
        if encoding == MouseEncoding::SgrPixels {
            let installed = terminal.mouse_pixel_extent()?;
            return self
                .view
                .pixel_viewport(self.dimensions.get(), installed)
                .map(PointerTarget::Pixel);
        }
        Some(PointerTarget::Cell)
    }

    fn mouse_position_at(
        &self,
        point: (f64, f64),
        target: PointerTarget,
        release: bool,
    ) -> Option<MousePosition> {
        match target {
            PointerTarget::Cell => self
                .view
                .cell_at(point, self.dimensions.get(), release)
                .map(|(column, row)| MousePosition::Cell { column, row }),
            PointerTarget::Pixel(viewport) => {
                // Only coordinates from the live display can produce a new
                // pixel position. A captured release may use its saved hit.
                if self.scroll_top.get().is_some()
                    || self
                        .painted_source
                        .get()
                        .is_none_or(|(_, top)| top.is_some())
                {
                    return None;
                }
                self.view
                    .pixel_at(point, viewport)
                    .map(|(x, y)| MousePosition::Pixel { x, y })
            }
        }
    }

    fn rectangle_pointer(&self, event: &gdk::Event) -> Option<bool> {
        if !matches!(self.input_style, InputStyle::Terminal) {
            return None;
        }
        let primary = event
            .downcast_ref::<gdk::ButtonEvent>()
            .is_some_and(|e| e.button() == gdk::BUTTON_PRIMARY);
        if self.view.rectangle_dragging() {
            if !self.view_attached.get() || self.exited.get() {
                self.view.cancel_rectangle();
                return Some(true);
            }
            match event.event_type() {
                gdk::EventType::MotionNotify => {
                    if let Some(point) = self.view.event_point(event) {
                        self.view.update_rectangle(point, false);
                    }
                    return Some(true);
                }
                gdk::EventType::ButtonRelease if primary => {
                    if let Some(point) = self.view.event_point(event) {
                        self.view.update_rectangle(point, true);
                    } else {
                        self.view.cancel_rectangle();
                    }
                    return Some(true);
                }
                gdk::EventType::GrabBroken => {
                    self.view.cancel_rectangle();
                    return Some(true);
                }
                _ => {}
            }
        }
        if event.event_type() != gdk::EventType::ButtonPress || !primary {
            return None;
        }
        self.view.cancel_rectangle();
        let state = event.modifier_state();
        if !state.contains(gdk::ModifierType::ALT_MASK)
            || state.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::META_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::HYPER_MASK,
            )
            || !self.view_attached.get()
            || self.exited.get()
            || self.pointer.get().owned_buttons != 0
        {
            return None;
        }
        let mouse_owned = self
            .inspect(|t| t.mouse_report_profile().is_some())
            .unwrap_or(true);
        if mouse_owned && !state.contains(gdk::ModifierType::SHIFT_MASK) {
            return None;
        }
        let point = self.view.event_point(event)?;
        self.view.widget.grab_focus();
        if let Err(error) = self.view.start_rectangle(point, self.dimensions.get().1) {
            self.report(&format!("Rectangle selection unavailable: {error}"));
        }
        Some(true)
    }

    fn report_pointer(&self, event: &gdk::Event) -> bool {
        if event.event_type() == gdk::EventType::ButtonPress {
            // Stop before GTK starts a drag, not after its threshold is crossed.
            self.motion.borrow_mut().cancel();
        }
        if let Some(handled) = self.rectangle_pointer(event) {
            return handled;
        }
        let state = event.modifier_state();
        let modifiers = mouse_modifiers(state);
        let button = || {
            let event = event.downcast_ref::<gdk::ButtonEvent>()?;
            (1..=3)
                .contains(&event.button())
                .then(|| event.button() as u8 - 1)
        };
        let mut pointer = self.pointer.get();
        let (input, release_was_active) = match event.event_type() {
            gdk::EventType::ButtonPress => {
                let Some(button) = button() else { return false };
                (MouseInput::Press(button), false)
            }
            gdk::EventType::ButtonRelease => {
                let Some(button) = button() else { return false };
                let Some(active) = pointer.release(button) else {
                    return false;
                };
                self.pointer.set(pointer);
                (MouseInput::Release(button), active)
            }
            gdk::EventType::MotionNotify => (MouseInput::Motion(None), false),
            gdk::EventType::GrabBroken => {
                self.pointer.set(PointerState::default());
                self.pointer_wheel.set((0.0, 0.0));
                return false;
            }
            gdk::EventType::LeaveNotify => {
                pointer.last_motion = None;
                pointer.last_point = None;
                self.pointer.set(pointer);
                return false;
            }
            _ => return false,
        };
        let released = matches!(input, MouseInput::Release(_));
        if self.exited.get()
            || (!released
                && (self.scroll_top.get().is_some()
                    || state.contains(gdk::ModifierType::SHIFT_MASK)))
        {
            return released;
        }
        let point = self.view.event_point(event);
        if input == MouseInput::Press(0)
            && link_modifier(state)
            && point.is_some_and(|point| {
                self.view
                    .link_at(point.0, point.1, self.plain_links)
                    .is_some()
            })
        {
            return false;
        }
        let mut reporting = false;
        let mut admitted = None;
        let sent = self
            .queue_input(|terminal| {
                let new_generation = pointer.follow_generation(terminal.mouse_report_generation());
                if new_generation {
                    self.pointer_wheel.set((0.0, 0.0));
                }
                if released && (new_generation || !release_was_active) {
                    return Ok(Vec::new());
                }
                let Some(profile) = terminal.mouse_report_profile() else {
                    // Cell hit testing can wait until an app report or an
                    // alternate-scroll event actually requires a position.
                    if point.is_some() {
                        pointer.last_point = point;
                    }
                    return Ok(Vec::new());
                };
                let Some(target) = self.pointer_target(terminal, profile.encoding) else {
                    return Ok(Vec::new());
                };
                let position =
                    point.and_then(|point| self.mouse_position_at(point, target, released));
                if let Some(MousePosition::Pixel { x, y }) = position {
                    pointer.last_pixel = Some((x, y));
                }
                if point.is_some() {
                    pointer.last_point = point.filter(|_| position.is_some());
                }
                let position = position.or_else(|| {
                    if !released {
                        return None;
                    }
                    match target {
                        PointerTarget::Cell => pointer
                            .last_point
                            .and_then(|point| self.mouse_position_at(point, target, true)),
                        PointerTarget::Pixel(_) => pointer
                            .last_pixel
                            .map(|(x, y)| MousePosition::Pixel { x, y }),
                    }
                });
                let Some(position) = position else {
                    return Ok(Vec::new());
                };
                let (input, motion) = match input {
                    MouseInput::Motion(_) => {
                        let physical = pointer_buttons(state);
                        let button = PointerState::first_button(pointer.active_buttons & physical);
                        if physical != 0 && button.is_none() {
                            pointer.last_motion = None;
                            return Ok(Vec::new());
                        }
                        let motion = PointerMotion {
                            position,
                            button,
                            modifiers,
                        };
                        if pointer.last_motion == Some(motion) {
                            // This position was sent in the current mouse generation.
                            reporting = true;
                            return Ok(Vec::new());
                        }
                        (MouseInput::Motion(button), Some(motion))
                    }
                    _ => (input, None),
                };
                let Some(bytes) = terminal.encode_mouse_at(input, position, modifiers) else {
                    pointer.last_motion = None;
                    return Ok(Vec::new());
                };
                reporting = true;
                let press = match input {
                    MouseInput::Press(button) => Some((button, profile.tracking)),
                    _ => None,
                };
                admitted = Some((motion, press, position));
                Ok(bytes)
            })
            .unwrap_or(false);
        let mut focus = false;
        if let Some((motion, press, position)) = admitted.filter(|_| sent) {
            pointer.last_motion = motion;
            if let Some((button, tracking)) = press {
                pointer.owned_buttons |= 1 << button;
                if tracking != MouseTracking::PressOnly {
                    pointer.active_buttons |= 1 << button;
                }
                if matches!(tracking, MouseTracking::Drag | MouseTracking::Any) {
                    // GTK can report the same position again when the grab starts.
                    pointer.last_motion = Some(PointerMotion {
                        position,
                        button: PointerState::first_button(pointer.active_buttons),
                        modifiers,
                    });
                }
                focus = true;
            }
        } else if !reporting {
            pointer.last_motion = None;
        }
        self.pointer.set(pointer);
        if focus {
            self.view.widget.grab_focus();
        }
        reporting || released
    }

    fn report_wheel(&self, event: &gdk::Event, dx: f64, dy: f64, unit: gdk::ScrollUnit) -> bool {
        if self.exited.get()
            || self.scroll_top.get().is_some()
            || (dx == 0.0 && dy == 0.0)
            || event
                .modifier_state()
                .contains(gdk::ModifierType::SHIFT_MASK)
        {
            self.pointer_wheel.set((0.0, 0.0));
            return false;
        }
        let point = self.view.event_point(event);
        let delta = match event
            .downcast_ref::<gdk::ScrollEvent>()
            .map(|scroll| scroll.direction())
        {
            Some(gdk::ScrollDirection::Up) => (0.0, -1.0),
            Some(gdk::ScrollDirection::Down) => (0.0, 1.0),
            Some(gdk::ScrollDirection::Left) => (-1.0, 0.0),
            Some(gdk::ScrollDirection::Right) => (1.0, 0.0),
            _ if unit == gdk::ScrollUnit::Surface => (
                dx / f64::from(self.view.cell_metrics().2),
                dy / self.view.row_height(),
            ),
            _ => (dx, dy),
        };
        let previous = self.pointer_wheel.get();
        let mut pointer = self.pointer.get();
        let mut remainder = (0.0, 0.0);
        let mut reporting = false;
        let result = self.queue_input(|terminal| {
            let new_generation = pointer.follow_generation(terminal.mouse_report_generation());
            let app_mouse = terminal.mouse_report_profile();
            let encoding = match app_mouse {
                Some(profile) => profile.encoding,
                None if terminal.alternate_scroll_active() && delta.1 != 0.0 => {
                    MouseEncoding::Legacy
                }
                None => {
                    if delta.1 == 0.0 && !new_generation {
                        remainder.1 = previous.1;
                    }
                    return Ok(Vec::new());
                }
            };
            let Some(target) = self.pointer_target(terminal, encoding) else {
                return Ok(Vec::new());
            };
            let position = point
                .and_then(|point| self.mouse_position_at(point, target, false))
                .or_else(|| {
                    if matches!(target, PointerTarget::Pixel(_))
                        && (point.is_some() || pointer.last_pixel.is_none())
                    {
                        return None;
                    }
                    pointer
                        .last_point
                        .and_then(|point| self.mouse_position_at(point, target, false))
                });
            let Some(position) = position else {
                return Ok(Vec::new());
            };
            let delta = (if app_mouse.is_some() { delta.0 } else { 0.0 }, delta.1);
            let (pending, next_remainder) = accumulate_wheel(previous, delta, new_generation);
            remainder = next_remainder;
            let mut output = Vec::new();
            // Match GTK VTE's order for simultaneous axes: vertical, then horizontal.
            for (amount, input) in [
                (
                    pending.1,
                    if pending.1 < 0.0 {
                        MouseInput::WheelUp
                    } else {
                        MouseInput::WheelDown
                    },
                ),
                (
                    pending.0,
                    if pending.0 < 0.0 {
                        MouseInput::WheelLeft
                    } else {
                        MouseInput::WheelRight
                    },
                ),
            ] {
                if amount == 0.0 {
                    continue;
                }
                let Some(bytes) = terminal.encode_mouse_at(
                    input,
                    position,
                    mouse_modifiers(event.modifier_state()),
                ) else {
                    continue;
                };
                reporting = true;
                let count = wheel_event_count(amount);
                if count == 1 && output.is_empty() {
                    output = bytes;
                } else {
                    output.reserve(bytes.len() * count);
                    for _ in 0..count {
                        output.extend_from_slice(&bytes);
                    }
                }
            }
            // A cancelled fractional gesture still belongs to the live application.
            if pending == (0.0, 0.0) {
                reporting = terminal
                    .encode_mouse_at(
                        MouseInput::WheelDown,
                        position,
                        mouse_modifiers(event.modifier_state()),
                    )
                    .is_some();
            }
            Ok(output)
        });
        self.pointer.set(pointer);
        self.pointer_wheel.set(remainder);
        reporting && result.is_ok()
    }

    fn report(&self, text: &str) {
        self.status.set_text(&(self.status_text)(text, 256));
        self.status.set_visible(true);
    }

    fn reset_preedit(&self) {
        self.input_method.reset();
        self.preedit_active.set(false);
        self.view.clear_preedit();
    }

    fn sync_input_cursor(&self) {
        if !self.accepts_ime() || self.input_method_delegated.get() {
            return;
        }
        if let Some(area) = self.view.input_cursor() {
            if self.input_cursor.replace(Some(area)) != Some(area) {
                self.input_method.set_cursor_location(&area);
            }
        }
    }

    fn accepts_ime(&self) -> bool {
        self.view_attached.get()
            && !self.exited.get()
            && self.view.widget.is_mapped()
            && self.view.widget.has_focus()
    }

    fn set_composition_active(&self, active: bool) {
        if active {
            self.input_method.focus_in();
            self.sync_input_cursor();
        } else {
            self.input_cursor.set(None);
            self.key_commit.set(None);
            self.native_keyboard.borrow_mut().clear();
            self.input_method.focus_out();
            self.reset_preedit();
        }
    }

    fn set_input_focus(&self, focused: bool) {
        let focused = focused && self.view_attached.get();
        self.view.set_cursor_input_focus(focused);
        if self.input_focused.replace(focused) == focused {
            return;
        }
        self.report_focus(focused);
        if !focused {
            self.cancel_pastes();
        }
        self.set_composition_active(focused && !self.input_method_delegated.get());
    }

    fn commit_input_method(&self, text: &str) {
        if let Some(mut pending) = self.key_commit.take() {
            if !pending.composed && !pending.matched && text.chars().eq([pending.expected]) {
                pending.matched = true;
                self.key_commit.set(Some(pending));
                return;
            }
            if pending.matched {
                self.send_input(|terminal| {
                    terminal.encode_text(pending.expected.encode_utf8(&mut [0; 4]))
                });
            }
        }
        self.send_input(|terminal| terminal.encode_text(text));
    }

    fn filter_key_press(
        &self,
        event: &gdk::KeyEvent,
        expected: Option<char>,
    ) -> (bool, Option<char>) {
        if !self.input_focused.get() || self.input_method_delegated.get() {
            return (false, None);
        }
        self.key_commit.set(expected.map(|expected| KeyCommit {
            expected,
            matched: false,
            composed: false,
        }));
        let filtered = self.input_method.filter_keypress(event);
        if let Some(pending) = self.key_commit.take().filter(|pending| pending.matched) {
            if !pending.composed {
                return (true, Some(pending.expected));
            }
            self.send_input(|terminal| {
                terminal.encode_text(pending.expected.encode_utf8(&mut [0; 4]))
            });
            return (true, None);
        }
        (filtered, None)
    }

    fn send_keyboard_report(
        &self,
        state: ReportState,
        report: KittyKeyReport,
        phase: KittyEventType,
        modifiers: Modifiers,
        locks: KeyboardLocks,
        text: Option<char>,
    ) -> Result<bool, String> {
        let mut encoded = false;
        let result = self.submit_input(|terminal| {
            let text_storage = &mut [0; 4];
            let text = text.map(|ch| &*ch.encode_utf8(text_storage));
            let current = terminal.keyboard_report_state();
            if current != state {
                // A runtime worker may have parsed a mode change while the
                // input method was handling this key.
                return match text {
                    Some(text) if current.0 & KITTY_REPORT_ALL_KEYS == 0 => {
                        terminal.encode_text(text)
                    }
                    _ => Ok(Vec::new()),
                };
            }
            let bytes = report.encode(phase, modifiers, locks, state.0, text);
            encoded = bytes.is_some();
            Ok(bytes.unwrap_or_default())
        });
        result.map(|accepted| accepted && encoded)
    }

    fn key_pressed(
        self: &Rc<Self>,
        controller: &gtk4::EventControllerKey,
        key: gdk::Key,
        keycode: u32,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        let event = controller
            .current_event()
            .and_then(|event| event.downcast::<gdk::KeyEvent>().ok());
        let context = self
            .inspect(Terminal::keyboard_report_state)
            .unwrap_or_default();
        let flags = context.0;
        let modifiers = {
            let mut keyboard = self.native_keyboard.borrow_mut();
            keyboard.sync(context);
            keyboard.modifiers(key, state, true)
        };
        let shift_space = keyboard::shift_space(key, modifiers, self.preedit_active.get());
        let direct_text = ((flags & (KITTY_REPORT_ALL_KEYS | KITTY_REPORT_EVENT_TYPES) != 0
            || shift_space)
            && !self.preedit_active.get()
            && !modifiers.alt
            && !modifiers.ctrl
            && !modifiers.super_key)
            .then(|| keyboard::printable(key))
            .flatten();
        let (filtered, commit) = event.as_ref().map_or((false, None), |event| {
            self.filter_key_press(event, direct_text)
        });
        if (filtered && commit.is_none()) || self.scroll_key(key, state) {
            return glib::Propagation::Stop;
        }
        if matches!(self.input_style, InputStyle::HostedAttachment { .. })
            && key == gdk::Key::bracketright
            && modifiers.ctrl
            && !modifiers.shift
            && !modifiers.alt
        {
            // The relay consumes this byte before writing to the provider.
            self.send_input(|_| Ok(vec![0x1d]));
            return glib::Propagation::Stop;
        }
        if modifiers.ctrl
            && !modifiers.shift
            && !modifiers.alt
            && !modifiers.super_key
            && matches!(key, gdk::Key::v | gdk::Key::V)
            && !self.preedit_active.get()
            && self.try_image_paste(true)
        {
            return glib::Propagation::Stop;
        }
        // Interrupt and EOF must also bypass stalled reads when Kitty
        // encodes these chords as reports instead of single control bytes.
        if flags != 0
            && modifiers.ctrl
            && !modifiers.shift
            && !modifiers.alt
            && !modifiers.super_key
            && matches!(key, gdk::Key::c | gdk::Key::C | gdk::Key::d | gdk::Key::D)
            && !self.paste_queue.borrow().is_empty()
        {
            self.reject_paste("Pending clipboard input cancelled.");
        }
        let display = self.view.widget.display();
        if self.accepts_ime()
            && flags != 0
            && !state.intersects(gdk::ModifierType::META_MASK | gdk::ModifierType::HYPER_MASK)
        {
            if let Some(event) = event.as_ref() {
                let locks = keyboard::locks(event, &display, flags);
                if let Some(key) = keyboard::report(event, &display, key, modifiers, locks, flags) {
                    // Track presses only after the writer accepts them. A
                    // rejected clipboard read cannot leave orphan releases.
                    self.dispatch_key(false, move |pane| {
                        let held = pane.native_keyboard.borrow().tracks(keycode);
                        let (report, phase) = held.map_or((key, KittyEventType::Press), |held| {
                            (held.with_repeat_alternate(key), KittyEventType::Repeat)
                        });
                        let sent = pane.send_keyboard_report(
                            context,
                            report,
                            phase,
                            modifiers,
                            locks,
                            commit.or(direct_text),
                        )?;
                        if sent
                            && phase == KittyEventType::Press
                            && flags & KITTY_REPORT_EVENT_TYPES != 0
                            && pane.input_focused.get()
                        {
                            pane.native_keyboard
                                .borrow_mut()
                                .admit(context, keycode, key);
                        }
                        Ok(())
                    });
                    return glib::Propagation::Stop;
                }
            }
        }
        if let Some(ch) = commit {
            let release =
                if flags & KITTY_REPORT_EVENT_TYPES != 0 && flags & KITTY_REPORT_ALL_KEYS == 0 {
                    event.as_ref().and_then(|event| {
                        keyboard::text_release_report(event, &display, key, modifiers, flags)
                    })
                } else {
                    None
                };
            self.dispatch_key(false, move |pane| {
                let accepted = pane.submit_input(|terminal| {
                    if shift_space && ch == ' ' {
                        terminal.encode_key(" ", true, false, false)
                    } else {
                        terminal.encode_text(ch.encode_utf8(&mut [0; 4]))
                    }
                })?;
                if let Some(report) =
                    release.filter(|_| accepted && pane.accepts_ime() && pane.input_focused.get())
                {
                    let mut keyboard = pane.native_keyboard.borrow_mut();
                    if keyboard.tracks(keycode).is_none() {
                        keyboard.admit(context, keycode, report);
                    }
                }
                Ok(())
            });
            return glib::Propagation::Stop;
        }
        if state.intersects(
            gdk::ModifierType::META_MASK
                | gdk::ModifierType::SUPER_MASK
                | gdk::ModifierType::HYPER_MASK,
        ) {
            return glib::Propagation::Proceed;
        }
        let Some(name) = logical_key(key) else {
            return glib::Propagation::Proceed;
        };
        let Modifiers {
            shift, alt, ctrl, ..
        } = key_modifiers(key, state);
        let base = if (alt || ctrl) && keyboard::printable(key).is_some() {
            event
                .as_ref()
                .and_then(|event| keyboard::base_character(event, &display))
        } else {
            None
        };
        let keypad = keypad_key(key).map(|keypad| {
            let num_locked = controller
                .current_event_device()
                .is_some_and(|device| device.is_num_locked());
            (keypad, num_locked)
        });
        self.send_input(|terminal| match keypad {
            Some((keypad, num_locked)) => terminal.encode_key_with_keypad(
                &name,
                base,
                key_modifiers(key, state),
                keypad,
                num_locked,
            ),
            None => terminal.encode_key_with_base(&name, base, shift, alt, ctrl),
        });
        glib::Propagation::Stop
    }

    fn key_released(
        &self,
        controller: &gtk4::EventControllerKey,
        key: gdk::Key,
        keycode: u32,
        state: gdk::ModifierType,
    ) {
        let Some(event) = controller
            .current_event()
            .and_then(|event| event.downcast::<gdk::KeyEvent>().ok())
        else {
            return;
        };
        if self.input_focused.get() && !self.input_method_delegated.get() {
            self.input_method.filter_keypress(&event);
        }
        let context = self
            .inspect(Terminal::keyboard_report_state)
            .unwrap_or_default();
        let modifiers = {
            let mut keyboard = self.native_keyboard.borrow_mut();
            keyboard.sync(context);
            keyboard.modifiers(key, state, false)
        };
        if context.0 & KITTY_REPORT_EVENT_TYPES != 0 && self.accepts_ime() {
            let locks = keyboard::locks(&event, &self.view.widget.display(), context.0);
            self.dispatch_key(true, move |pane| {
                let report = pane.native_keyboard.borrow_mut().release(keycode);
                if let Some(report) = report {
                    pane.send_keyboard_report(
                        context,
                        report,
                        KittyEventType::Release,
                        modifiers,
                        locks,
                        None,
                    )?;
                }
                Ok(())
            });
        }
    }

    fn connect_input(self: &Rc<Self>, page: &gtk4::Widget, automatic_grid: bool) {
        let keys = &self.keys;
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let im = &self.input_method;
        im.set_client_widget(Some(&self.view.widget));
        im.set_use_preedit(true);
        // Set terminal input properties before mapping. GTK can then bind the
        // Wayland text-input object ahead of the compositor's first focus.
        im.set_input_purpose(gtk4::InputPurpose::Terminal);
        let weak = Rc::downgrade(self);
        im.connect_commit(move |_, text| {
            if let Some(session) = weak
                .upgrade()
                .filter(|session| session.accepts_ime() && !session.input_method_delegated.get())
            {
                session.view.clear_preedit();
                session.commit_input_method(text);
            }
        });
        let weak = Rc::downgrade(self);
        im.connect_preedit_changed(move |im| {
            let Some(session) = weak
                .upgrade()
                .filter(|session| session.accepts_ime() && !session.input_method_delegated.get())
            else {
                return;
            };
            let (text, attributes, cursor) = im.preedit_string();
            if text.is_empty() {
                session.view.clear_preedit();
            } else {
                session.set_scroll_top(None);
                session.view.show_preedit(&text, attributes, cursor);
            }
            session.sync_input_cursor();
        });
        let weak = Rc::downgrade(self);
        im.connect_preedit_start(move |_| {
            if let Some(session) = weak.upgrade() {
                session.preedit_active.set(true);
                if let Some(mut pending) = session.key_commit.get() {
                    pending.composed = true;
                    session.key_commit.set(Some(pending));
                }
            }
        });
        let weak = Rc::downgrade(self);
        im.connect_preedit_end(move |_| {
            if let Some(session) = weak.upgrade() {
                session.preedit_active.set(false);
                session.view.clear_preedit();
                session.sync_input_cursor();
            }
        });
        let weak = Rc::downgrade(self);
        self.view.widget.connect_has_focus_notify(move |_| {
            if let Some(session) = weak.upgrade() {
                session.set_input_focus(session.accepts_ime());
            }
        });
        let weak = Rc::downgrade(self);
        self.view.widget.connect_map(move |_| {
            if let Some(session) = weak.upgrade() {
                session.set_input_focus(session.accepts_ime());
                #[cfg(target_os = "linux")]
                {
                    session.update_live_viewport();
                    if let Some(owner) = session.runtime() {
                        owner.set_clipboard_view_mapped(true);
                    }
                }
                session.connect_frame_clock(automatic_grid);
            }
        });
        let weak = Rc::downgrade(self);
        self.view.widget.connect_unmap(move |_| {
            if let Some(session) = weak.upgrade() {
                session.motion.borrow_mut().cancel();
                session.disconnect_frame_clock();
                session.set_input_focus(false);
                #[cfg(target_os = "linux")]
                if let Some(owner) = session.runtime() {
                    owner.set_live_viewport(false);
                    owner.set_clipboard_view_mapped(false);
                }
                if let Some(search) = session.history_search.get() {
                    search.hide();
                }
            }
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |controller, key, keycode, modifiers| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |session| {
                    session.key_pressed(controller, key, keycode, modifiers)
                })
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |controller, key, keycode, modifiers| {
            if let Some(session) = weak.upgrade() {
                session.key_released(controller, key, keycode, modifiers);
            }
        });
        self.view.widget.add_controller(keys.clone());

        // Capture keypad sequences that require the physical key before an
        // inactive IM context can commit only the corresponding text.
        let keypad = gtk4::EventControllerKey::new();
        keypad.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keypad.connect_key_pressed(move |controller, key, _, modifiers| {
            let Some(session) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let Some(position) = keypad_key(key) else {
                return glib::Propagation::Proceed;
            };
            let Some(name) = logical_key(key) else {
                return glib::Propagation::Proceed;
            };
            if !session.accepts_ime()
                || session.input_method_delegated.get()
                || session.preedit_active.get()
                || modifiers.intersects(
                    gdk::ModifierType::META_MASK
                        | gdk::ModifierType::SUPER_MASK
                        | gdk::ModifierType::HYPER_MASK,
                )
            {
                return glib::Propagation::Proceed;
            }
            let num_locked = controller
                .current_event_device()
                .is_some_and(|device| device.is_num_locked());
            let wire_modifiers = key_modifiers(key, modifiers);
            let encode = |terminal: &Terminal| {
                let flags = terminal.keyboard_report_state().0;
                if flags & (KITTY_REPORT_ALL_KEYS | KITTY_REPORT_EVENT_TYPES) != 0
                    || (flags != 0 && wire_modifiers != Modifiers::default())
                {
                    return None;
                }
                terminal.encode_keypad_override(&name, wire_modifiers, position, num_locked)
            };
            if !matches!(session.inspect(encode), Ok(Some(_))) {
                return glib::Propagation::Proceed;
            }
            if !session.scroll_key(key, modifiers) {
                // Re-encode at admission, after any intervening terminal mode changes.
                session.send_input(|terminal| Ok(encode(terminal).unwrap_or_default()));
            }
            glib::Propagation::Stop
        });
        page.add_controller(keypad);
    }
}

impl<P: Pty> Drop for TerminalPane<P> {
    fn drop(&mut self) {
        self.disconnect_frame_clock();
        if let Some(search) = self.history_search.get() {
            search.hide();
        }
        self.cancel_pastes();
    }
}

const PASTE_TEXT_FORMATS: &[&str] = &["text/plain;charset=utf-8", "text/plain"];

fn can_request_clipboard_text(formats: &gdk::ContentFormats) -> bool {
    // X11 publishes an empty offer while the new owner's TARGETS reply is
    // in flight. Let GDK negotiate text in the already queued, timed read.
    // A known non-text offer still fails before opening a stream.
    PASTE_TEXT_FORMATS
        .iter()
        .any(|mime| formats.contain_mime_type(mime))
        || (formats.mime_types().is_empty() && formats.types().is_empty())
}

async fn read_native_clipboard(clipboard: &gdk::Clipboard) -> Result<Option<String>, String> {
    use jterm_engine::terminal::MAX_STREAMED_PASTE_BYTES;

    if !can_request_clipboard_text(&clipboard.formats()) {
        return Ok(None);
    }
    let bytes =
        read_clipboard_bytes(clipboard, PASTE_TEXT_FORMATS, MAX_STREAMED_PASTE_BYTES).await?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "clipboard text is not UTF-8".into())
}

async fn read_clipboard_bytes(
    clipboard: &gdk::Clipboard,
    formats: &[&str],
    limit: usize,
) -> Result<Vec<u8>, String> {
    let (stream, _) = clipboard
        .read_future(formats, glib::Priority::DEFAULT)
        .await
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    loop {
        let count = 65536.min(limit + 1 - bytes.len());
        let chunk = stream
            .read_bytes_future(count, glib::Priority::DEFAULT)
            .await
            .map_err(|error| error.to_string())?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() > limit {
            return Err("clipboard paste byte limit".into());
        }
    }
    Ok(bytes)
}

fn pointer_buttons(modifiers: gdk::ModifierType) -> u8 {
    u8::from(modifiers.contains(gdk::ModifierType::BUTTON1_MASK))
        | (u8::from(modifiers.contains(gdk::ModifierType::BUTTON2_MASK)) << 1)
        | (u8::from(modifiers.contains(gdk::ModifierType::BUTTON3_MASK)) << 2)
}

fn accumulate_wheel(
    previous: (f64, f64),
    delta: (f64, f64),
    reset: bool,
) -> ((f64, f64), (f64, f64)) {
    let pending = if reset {
        delta
    } else {
        (previous.0 + delta.0, previous.1 + delta.1)
    };
    (pending, (pending.0.fract(), pending.1.fract()))
}

fn wheel_event_count(amount: f64) -> usize {
    amount.trunc().abs().min(8.0) as usize
}

#[test]
fn wheel_axes_keep_independent_fractional_steps_and_retire_with_generation() {
    let (_, first) = accumulate_wheel((0.0, 0.0), (0.5, -0.25), false);
    let (split, remainder) = accumulate_wheel(first, (0.75, -1.0), false);
    let (whole, whole_remainder) = accumulate_wheel((0.0, 0.0), (1.25, -1.25), false);
    assert_eq!((split, remainder), (whole, whole_remainder));
    assert_eq!(remainder, (0.25, -0.25));
    assert_eq!(
        (wheel_event_count(split.0), wheel_event_count(split.1)),
        (1, 1)
    );
    assert_eq!(
        accumulate_wheel((0.75, -0.75), (0.5, 0.25), true),
        ((0.5, 0.25), (0.5, 0.25))
    );
    assert_eq!(
        accumulate_wheel((0.5, 0.0), (0.0, 0.5), false).1,
        (0.5, 0.5)
    );
    assert_eq!(
        accumulate_wheel((0.75, -0.75), (-0.75, 0.75), false).0,
        (0.0, 0.0)
    );
    assert_eq!(wheel_event_count(20.75), 8);
    assert_eq!(wheel_event_count(-20.5), 8);
}

fn mouse_modifiers(modifiers: gdk::ModifierType) -> u8 {
    (u8::from(modifiers.contains(gdk::ModifierType::SHIFT_MASK)) << 2)
        | (u8::from(modifiers.contains(gdk::ModifierType::ALT_MASK)) << 3)
        | (u8::from(modifiers.contains(gdk::ModifierType::CONTROL_MASK)) << 4)
}

#[cfg(test)]
mod transcript_tests {
    #[cfg(target_os = "linux")]
    mod mapped;
    use super::*;
    use crate::{TranscriptView, TranscriptZoneOrigin};

    #[cfg(target_os = "linux")]
    #[test]
    fn early_paint_waits_for_output_and_spends_a_frame_only_on_capture() {
        let paint = InteractivePaint::default();
        paint.input();
        // A resize or other pending capture predates the key response.
        paint.captured(None, false);
        assert!(!paint.eligible(7));
        paint.output();
        assert!(paint.eligible(7));
        // A busy or pending poll leaves the same frame available on wake.
        assert!(paint.eligible(7));
        paint.captured(Some(7), true);
        paint.output();
        assert!(!paint.eligible(7));
        assert!(paint.eligible(8));
        paint.captured(None, false);
        assert!(!paint.eligible(8));
        paint.output();
        assert!(!paint.eligible(9));
        paint.input();
        paint.output();
        paint.captured(Some(9), false);
        paint.input();
        assert!(!paint.eligible(10));
        paint.output();
        assert!(!paint.eligible(9));
        assert!(paint.eligible(10));
    }

    #[test]
    fn pointer_generation_expires_reports_but_consumes_the_old_physical_release() {
        let mut pointer = PointerState {
            generation: 3,
            owned_buttons: 1,
            active_buttons: 1,
            last_point: Some((20.0, 10.0)),
            last_pixel: Some((28, 14)),
            last_motion: Some(PointerMotion {
                position: MousePosition::Pixel { x: 28, y: 14 },
                button: Some(0),
                modifiers: 0,
            }),
        };
        assert!(!pointer.follow_generation(3));
        assert!(pointer.last_motion.is_some());
        assert!(pointer.follow_generation(4));
        assert_eq!(pointer.active_buttons, 0);
        assert!(pointer.last_motion.is_none());
        assert_eq!(pointer.last_pixel, None);
        assert_eq!(pointer.last_point, Some((20.0, 10.0)));
        assert_eq!(pointer.release(0), Some(false));
        assert_eq!(pointer.release(0), None);
    }

    struct TestPty;

    impl Pty for TestPty {
        fn write(&self, _bytes: &[u8]) -> Result<(), String> {
            Ok(())
        }

        fn resize(&self, _cols: u16, _rows: u16) -> Result<(), String> {
            Ok(())
        }

        fn stop(&self) {}

        fn start_reader(
            &self,
            _output: impl FnMut(Vec<u8>) + 'static,
            _exited: impl FnOnce(PtyExit) + 'static,
        ) -> Result<(), String> {
            panic!("the application owns the embedded reader")
        }
    }

    fn attach_test(
        cols: u16,
        rows: u16,
        theme: Theme,
        links: LinkActions,
    ) -> (
        gtk4::Widget,
        Rc<EmbeddedTerminal<TestPty>>,
        TerminalOutput<TestPty>,
    ) {
        let output =
            TerminalOutput::new(TestPty, cols, rows, TerminalProfile::Embedded, links.admit)
                .unwrap();
        let (widget, terminal) =
            EmbeddedTerminal::attach(output.handle(), theme, |s, _| s.to_owned(), links).unwrap();
        (widget, terminal, output)
    }

    #[test]
    #[ignore = "requires a private GTK display and clipboard"]
    fn paste_orders_ime_and_cancels_pending_input_on_focus_loss() {
        gtk4::init().unwrap();
        let request = |types: &[&str]| can_request_clipboard_text(&gdk::ContentFormats::new(types));
        assert!(request(&[]));
        assert!(request(&["text/plain"]));
        assert!(request(&["image/png", "text/plain;charset=utf-8"]));
        assert!(!request(&["image/png"]));
        assert!(!can_request_clipboard_text(&gdk::ContentFormats::for_type(
            gdk::Texture::static_type(),
        )));
        let (widget, terminal, output) = attach_test(
            16,
            5,
            Theme {
                font: pango::FontDescription::from_string("Monospace 12"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: crate::default_ansi_palette(),
                cursor: None,
            },
            LinkActions {
                admit: |_, _| false,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
        );
        let pane = terminal.pane();
        let window = gtk4::Window::builder().child(&widget).build();
        window.present();
        pane.focus();
        let wait = |ready: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while !ready() {
                assert!(std::time::Instant::now() < deadline);
                glib::MainContext::default().iteration(false);
            }
        };
        wait(&|| pane.input_focused.get());
        let revision = pane.input_revision();
        pane.screen().clipboard().set_text("first");
        pane.paste();
        pane.write_text("中文").unwrap();
        pane.paste();
        assert_eq!(pane.input_revision(), revision);
        wait(&|| pane.paste_queue.borrow().is_empty());
        assert_eq!(pane.input_revision(), revision + 3);

        pane.paste();
        pane.write_text("retired").unwrap();
        pane.set_input_focus(false);
        assert!(pane.paste_queue.borrow().is_empty());
        pane.set_input_focus(true);
        pane.paste();
        pane.send_input(|_| Ok(vec![3]));
        assert!(pane.paste_queue.borrow().is_empty());
        assert_eq!(pane.input_revision(), revision + 4);

        output.apply(b"\x1b[?2004h").unwrap();
        for rejected in ["", "\x01"] {
            pane.screen().clipboard().set_text(rejected);
            pane.paste();
            pane.send_input(|_| Ok(vec![b'\r']));
            wait(&|| pane.paste_queue.borrow().is_empty());
            assert_eq!(pane.input_revision(), revision + 4);
        }
        let clipboard = pane.screen().clipboard();
        let image = gdk::MemoryTexture::new(
            1,
            1,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[255; 4]),
            4,
        );
        clipboard.set_texture(&image);
        assert!(!pane.paste_image_if_available());
        output
            .apply(b"\x1b[?1049h\x1b]7501;state=idle:app=codex\x07")
            .unwrap();
        pane.paste();
        assert_eq!(pane.input_revision(), revision + 5);
        clipboard.set_text("ordinary text");
        assert!(!pane.paste_image_if_available());
        pane.paste();
        clipboard.set_texture(&image);
        assert!(pane.paste_image_if_available());
        assert_eq!(
            pane.input_revision(),
            revision + 5,
            "earlier read has priority"
        );
        output.apply(b"\x1b[?1049l").unwrap();
        wait(&|| pane.paste_queue.borrow().is_empty());
        assert!(!pane.paste_image_if_available());
        assert_eq!(
            pane.input_revision(),
            revision + 5,
            "retired paste rejected"
        );
        // A remote image occupies the original key's FIFO slot. A later
        // Return must be cancelled if the original SSH process disappears.
        let target = Rc::new(Cell::new(1_u32));
        let observed = target.clone();
        pane.set_image_upload(
            move || Some(observed.get()),
            |_, bytes| {
                assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
                Ok("/tmp/test/image.png".into())
            },
        );
        assert!(!pane.try_image_paste(true));
        output
            .apply(b"\x1b[?1049h\x1b[?2004h\x1b]7501;state=idle:app=codex\x07")
            .unwrap();
        assert!(pane.try_image_paste(true));
        pane.send_input(|_| Ok(vec![b'\r']));
        assert_eq!(pane.input_revision(), revision + 5);
        target.set(2);
        wait(&|| pane.paste_queue.borrow().is_empty());
        assert_eq!(pane.input_revision(), revision + 5);
        assert!(pane.try_image_paste(true));
        pane.write_text("caption").unwrap();
        assert_eq!(pane.input_revision(), revision + 5);
        wait(&|| pane.paste_queue.borrow().is_empty());
        assert_eq!(pane.input_revision(), revision + 7);
        window.close();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn local_reference_hit_uses_painted_text_and_respects_pointer_ownership() {
        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = LinkActions {
            admit: |_, _| true,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let (widget, terminal, output) = attach_test(16, 5, theme, links);
        let pane = terminal.pane();
        let screen = pane.screen();
        let window = gtk4::Window::builder()
            .default_width(400)
            .default_height(240)
            .child(&widget)
            .build();
        window.present();
        let main = glib::MainContext::default();
        while main.pending() {
            main.iteration(false);
        }
        let hit = |line, offset| {
            let iter = screen.buffer().iter_at_line_offset(line, offset).unwrap();
            let rect = screen.iter_location(&iter);
            let (x, y) = screen.buffer_to_window_coords(
                gtk4::TextWindowType::Widget,
                rect.x() + rect.width() / 4,
                rect.y() + rect.height() / 2,
            );
            pane.local_reference_text_at(x.into(), y.into())
        };
        let source = "files ./source/长文件.md:12:3";
        output.apply(source.as_bytes()).unwrap();
        assert!(
            hit(0, 0).is_none(),
            "unpainted output does not authorize clicks"
        );
        pane.paint();
        let (text, byte) = hit(1, 0).expect("painted primary reference");
        assert!(text.starts_with(source), "{text:?}");
        assert!(text[byte..].starts_with("长文件.md:12:3"));

        output.apply(b"\x1b[?1000h").unwrap();
        pane.paint();
        assert!(hit(1, 0).is_none(), "the application owns pointer reports");
        output.apply(b"\x1b[?1000l").unwrap();
        pane.paint();
        assert!(hit(1, 0).is_some());

        output
            .apply(b"\x1b[3;1H\x1b]8;;https://example.test\x1b\\./readme.md\x1b]8;;\x1b\\")
            .unwrap();
        pane.paint();
        assert!(
            hit(2, 1).is_none(),
            "the explicit OSC 8 target owns its label"
        );
        output.apply(b"\x1b[?1049h./other.md").unwrap();
        pane.paint();
        assert!(hit(0, 1).is_none(), "the alternate screen owns its UI");
        window.close();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn embedded_input_feedback_coalesces_and_yields_to_a_reader() {
        gtk4::init().unwrap();
        let (widget, terminal, output) = attach_test(
            24,
            4,
            Theme {
                font: pango::FontDescription::from_string("Monospace 12"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: crate::default_ansi_palette(),
                cursor: None,
            },
            LinkActions {
                admit: |_, _| false,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
        );
        let pane = terminal.pane();
        let window = gtk4::Window::builder().child(&widget).build();
        window.present();
        let drain = || {
            let loop_ = glib::MainLoop::new(None, false);
            let quit = loop_.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || quit.quit());
            loop_.run();
        };
        drain();
        pane.set_input_focus(true);
        let feedback = &pane.interactive_paint;
        let buffer = pane.screen().buffer();
        let text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        output
            .apply(b"one\r\ntwo\r\nthree\r\nfour\r\nfive")
            .unwrap();
        assert!(!feedback.host_pending.get(), "streaming without input");
        drain();
        pane.write_input(vec![b'x']).unwrap();
        output.apply(b"-res").unwrap();
        output.apply(b"ponse").unwrap();
        assert!(feedback.host_pending.get());
        assert!(!text().contains("response"), "no host reentry");
        drain();
        assert!(!feedback.host_pending.get());
        assert!(text().contains("five-response"));
        assert!(feedback.feedback.get() == InputFeedback::Idle);

        pane.write_input(vec![b'y']).unwrap();
        output.apply(b"-tail").unwrap();
        assert!(feedback.host_pending.get());
        pane.scroll_rows(-1);
        drain();
        assert!(!feedback.host_pending.get());
        assert!(pane.scroll_top.get().is_some());
        assert!(text().starts_with("one"));

        pane.set_scroll_top(None);
        drain();
        pane.write_input(vec![b'z']).unwrap();
        window.set_visible(false);
        output.apply(b"-hidden").unwrap();
        assert!(!feedback.host_pending.get());
        assert!(!text().contains("hidden"));
        window.close();
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn fractional_history_keeps_grid_selection_and_source_anchor() {
        gtk4::init().unwrap();
        let (widget, terminal, output) = attach_test(
            16,
            4,
            Theme {
                font: pango::FontDescription::from_string("Monospace 12"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: crate::default_ansi_palette(),
                cursor: None,
            },
            LinkActions {
                admit: |_, _| false,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
        );
        let pane = terminal.pane();
        let window = gtk4::Window::builder()
            .default_width(280)
            .default_height(96)
            .child(&widget)
            .build();
        let drain = || {
            let loop_ = glib::MainLoop::new(None, false);
            let quit = loop_.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(90), move || quit.quit());
            loop_.run();
        };
        output
            .apply(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\neight")
            .unwrap();
        window.present();
        drain();
        let grid = pane.dimensions.get();
        let clip = pane.viewport.upgrade().unwrap();
        let stride = f64::from(pane.view.text_grid_metrics().3);
        let origin = || {
            pane.screen()
                .compute_point(&clip, &graphene::Point::new(0.0, 0.0))
                .unwrap()
                .y()
        };
        let baseline = origin();
        pane.wheel_canvas(-0.375, true);
        drain();
        assert_eq!(pane.dimensions.get(), grid);
        let buffer = pane.screen().buffer();
        assert_eq!(buffer.line_count(), 5, "overscan without a PTY resize");
        let y = origin();
        assert!((f64::from(baseline - y) - (stride - 0.375)).abs() < 0.001);
        assert!(buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .starts_with("four"));
        output.apply(b"\r\nnine").unwrap();
        drain();
        assert_eq!(origin(), y);
        assert!(buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .starts_with("four"));
        pane.scrollback.set_value(1.25);
        drain();
        assert!((f64::from(baseline - origin()) - 0.25 * stride).abs() < 0.001);
        let start = buffer.iter_at_line(1).unwrap();
        buffer.select_range(&start, &buffer.iter_at_line_offset(1, 5).unwrap());
        assert_eq!(pane.selected_text().as_deref(), Some("three"));
        pane.set_scroll_top(None);
        drain();
        assert_eq!(buffer.line_count(), 4);
        assert_eq!(origin(), baseline);
        assert!(!pane.ticking.get());
        window.close();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn terminal_frames_follow_output_and_resize_then_go_idle() {
        use std::time::{Duration, Instant};

        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let output = TerminalOutput::new(
            TestPty,
            INITIAL_COLUMNS as u16,
            INITIAL_ROWS as u16,
            TerminalProfile::Standalone,
            links.admit,
        )
        .unwrap();
        let (page, pane) = TerminalPane::attach(
            Backend::Host {
                terminal: output.handle(),
                local_reader: None,
            },
            theme,
            |text, _| text.to_owned(),
            links,
            None,
            InputStyle::Terminal,
            GridSize::Allocation,
        )
        .unwrap();
        let window = gtk4::Window::builder()
            .default_width(700)
            .default_height(400)
            .child(&page)
            .build();
        // A GTK frame clock also ticks for theme transitions. Isolate
        // terminal scheduling and count actual preparations as well.
        let settings = gtk4::prelude::WidgetExt::settings(&window);
        settings.set_gtk_enable_animations(false);
        settings.set_gtk_cursor_blink(false);
        let paints = Rc::new(Cell::new(0));
        let observed = paints.clone();
        assert!(pane
            .transcript_painted
            .set(Box::new(move || observed.set(observed.get() + 1)))
            .is_ok());
        let buffer = pane.screen().buffer();
        let visible_text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        let run_for = |duration| {
            let loop_ = glib::MainLoop::new(None, false);
            let quit = loop_.clone();
            glib::timeout_add_local_once(duration, move || quit.quit());
            loop_.run();
        };
        let wait_for = |reason, ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready() {
                assert!(Instant::now() < deadline, "{reason}");
                run_for(Duration::from_millis(20));
            }
        };

        output.apply(b"\x1b[?25lbefore map").unwrap();
        window.present();
        wait_for("initial frame", &|| {
            visible_text().contains("before map") && pane.grid_matches_allocation()
        });

        let original_grid = pane.dimensions.get();
        window.set_default_size(870, 510);
        wait_for("PTY grid after resize", &|| {
            pane.dimensions.get() != original_grid && pane.grid_matches_allocation()
        });

        run_for(Duration::from_millis(250));
        let clock = pane.screen().frame_clock().unwrap();
        let idle_frame = clock.frame_counter();
        let idle_paints = paints.get();
        assert!(idle_paints > 0);
        run_for(Duration::from_millis(300));
        assert_eq!(paints.get(), idle_paints, "idle terminal preparations");
        let frames = clock.frame_counter() - idle_frame;
        assert!(frames <= 2, "{frames} idle frames");

        buffer.select_range(&buffer.start_iter(), &buffer.iter_at_offset(4));
        output.apply(b"\r\nafter idle").unwrap();
        run_for(Duration::from_millis(100));
        assert!(!visible_text().contains("after idle"));
        buffer.place_cursor(&buffer.start_iter());
        wait_for("output after selection ends", &|| {
            visible_text().contains("after idle")
        });

        window.set_visible(false);
        assert!(pane.frame_clock.borrow().is_none());
        output.apply(b"\r\nafter unmap").unwrap();
        assert!(!visible_text().contains("after unmap"));
        window.present();
        wait_for("output after remap", &|| {
            visible_text().contains("after unmap")
        });
        window.close();
    }

    #[cfg(target_os = "linux")]
    mod media;

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a GTK display"]
    fn runtime_frame_preparation_tracks_real_pty_output_and_goes_idle() {
        use std::time::{Duration, Instant};

        gtk4::init().unwrap();
        let owner = RuntimeShell::spawn_pane_command(
            &[
                "/bin/sh".into(),
                "-c".into(),
                "printf 'timing witness'; read done; printf '\n%s acknowledged\n' \"$done\"".into(),
            ],
            None,
            None,
            Vec::new(),
        )
        .unwrap();
        let (page, pane) = TerminalPane::<TestPty>::with_runtime_embedded(
            owner,
            Theme {
                font: pango::FontDescription::from_string("Monospace 12"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: crate::default_ansi_palette(),
                cursor: None,
            },
            |text, _| text.to_owned(),
            LinkActions {
                admit: |_, _| false,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
        )
        .unwrap();
        let window = gtk4::Window::builder()
            .default_width(700)
            .default_height(400)
            .child(&page)
            .build();
        let settings = gtk4::prelude::WidgetExt::settings(&window);
        settings.set_gtk_cursor_blink(false);
        let preparations = Rc::new(Cell::new(0));
        let observed = preparations.clone();
        assert!(pane
            .transcript_painted
            .set(Box::new(move || observed.set(observed.get() + 1)))
            .is_ok());
        window.present();
        let tick = || {
            let main = glib::MainLoop::new(None, false);
            let quit = main.clone();
            glib::timeout_add_local_once(Duration::from_millis(20), move || quit.quit());
            main.run();
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let buffer = pane.screen().buffer();
        while !buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .contains("timing witness")
            || pane.dirty.get()
        {
            assert!(
                Instant::now() < deadline,
                "PTY output did not become a prepared frame"
            );
            tick();
        }
        assert!(pane.recent_paint_cost.get() > Duration::ZERO);
        // Let startup allocation settle before measuring terminal preparations.
        for _ in 0..12 {
            tick();
        }
        let prepared = preparations.get();
        assert!(prepared > 0);
        for _ in 0..8 {
            tick();
        }
        assert_eq!(
            preparations.get(),
            prepared,
            "inactive pane prepared another frame"
        );
        pane.write_input(b"trace-key\n".to_vec()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .contains("trace-key acknowledged")
        {
            assert!(
                Instant::now() < deadline,
                "real PTY did not acknowledge input"
            );
            tick();
        }
        // Keep the actual surface live while the display backend returns
        // feedback for the controlled PTY response.
        for _ in 0..6 {
            tick();
        }
        window.close();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn painted_primary_footprint_tracks_the_visible_grid() {
        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let (widget, terminal, output) = attach_test(40, 12, theme, links);
        let window = gtk4::Window::builder()
            .default_width(700)
            .default_height(400)
            .child(&widget)
            .build();
        window.present();
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while terminal.pane.screen().height() < 300 && std::time::Instant::now() < deadline {
            while context.iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let screen = terminal.pane.screen();
        let (left, top, cell_width, cell_height) = terminal.pane.cell_metrics();
        let blank = |col, row| {
            terminal.painted_primary_rect_is_blank(
                screen,
                graphene::Rect::new(
                    (left + col * cell_width + 1) as f32,
                    (top + row * cell_height + 1) as f32,
                    (cell_width - 2) as f32,
                    (cell_height - 2) as f32,
                ),
            )
        };
        let painted_blank = |line, offset, far_half| {
            let iter = screen.buffer().iter_at_line_offset(line, offset).unwrap();
            let area = screen.iter_location(&iter);
            let (x, y) = screen.buffer_to_window_coords(
                gtk4::TextWindowType::Widget,
                area.x() + if far_half { area.width() / 2 } else { 0 },
                area.y(),
            );
            terminal.painted_primary_rect_is_blank(
                screen,
                graphene::Rect::new(x as f32 + 1.0, y as f32 + 1.0, 3.0, 3.0),
            )
        };
        terminal.pane.paint();
        assert!(blank(12, 5));
        output
            .apply("\x1b[6;12H界\x1b[6;22H\x1b[41m \x1b[0m\x1b[9;1H".as_bytes())
            .unwrap();
        assert!(!blank(29, 5), "pending output cannot authorize a seat");
        terminal.pane.paint();
        assert_eq!(terminal.painted_primary_cursor_row(), Some(8));
        assert!(
            !painted_blank(5, 11, true),
            "a wide glyph occupies both cells"
        );
        assert!(
            !painted_blank(5, 20, false),
            "a colored space occupies a cell"
        );
        assert!(blank(29, 5));

        output.apply(b"\x1b[7;11H").unwrap();
        let texture = gdk::MemoryTexture::new(
            2,
            2,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[255; 16]),
            8,
        )
        .upcast();
        let image = terminal
            .prepare_inline_image(
                texture,
                0,
                InlineImageRequest {
                    columns: Some(8),
                    rows: 1,
                    move_cursor: false,
                    cursor: terminal.inline_image_cursor().unwrap(),
                },
            )
            .unwrap();
        assert!(terminal.admit_inline_image(image));
        terminal.pane.paint();
        assert!(
            !blank(17, 6),
            "the far edge of an inline image occupies pixels"
        );

        output.apply(b"\x1b[?1049h").unwrap();
        terminal.pane.paint();
        assert_eq!(terminal.painted_primary_cursor_row(), None);
        assert!(!blank(29, 5));
        output.apply(b"\x1b[?1049l").unwrap();
        terminal.pane.paint();
        assert!(blank(29, 5));

        output.apply(b"\x1b[12;1H\r\n\r\n").unwrap();
        terminal.pane.paint();
        terminal.pane.scroll(-2);
        terminal.pane.paint();
        assert_eq!(terminal.painted_primary_cursor_row(), None);
        assert!(!blank(29, 5));
        window.close();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn find_replaces_pending_viewport_when_reversing_direction() {
        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let (widget, terminal, output) = attach_test(16, 4, theme, links);
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let entry = gtk4::Entry::new();
        content.append(&entry);
        content.append(&widget);
        let window = gtk4::Window::builder().child(&content).build();
        window.present();
        entry.grab_focus();
        let focus = gtk4::prelude::RootExt::focus(&window);
        output
            .apply(b"before\r\nfind-archived\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\nfind-live")
            .unwrap();
        terminal.pane.paint();

        let snapshot = terminal
            .find_snapshot(FindRegion::Transcript, 8192, &mut || false)
            .unwrap();
        let hits: Rc<[FindMatch]> = snapshot
            .windows
            .iter()
            .flat_map(|window| {
                window
                    .text()
                    .match_indices("find-")
                    .map(|(offset, text)| window.match_at(offset..offset + text.len()).unwrap())
            })
            .collect();
        assert_eq!(hits.len(), 2);
        let frame = &snapshot.frame;
        let archive = hits
            .iter()
            .position(|hit| hit.start.row < frame.0.history_rows)
            .unwrap();
        let live = 1 - archive;
        let archived_top = terminal
            .pane
            .inspect(|state| state.history_layout().unwrap().anchor_at(0).unwrap())
            .map(ScrollTarget::Source)
            .unwrap();
        let assert_screen = |expected| {
            let buffer = terminal.pane.screen().buffer();
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
            assert!(text.contains(expected), "visible terminal: {text:?}");
            let tag = buffer
                .tag_table()
                .lookup("jterm-screen-find-current")
                .unwrap();
            let mut iter = buffer.start_iter();
            while !iter.is_end() && !iter.has_tag(&tag) {
                iter.forward_char();
            }
            assert_eq!(iter.char(), 'f');
            assert!(!buffer.has_selection());
            assert_eq!(gtk4::prelude::RootExt::focus(&window), focus);
        };

        // Hold the mounted frame still while the intended viewport changes,
        // as when the runtime has yet to deliver a requested frame.
        terminal.pane.view_attached.set(false);
        terminal.pane.set_scroll_top(Some(archived_top));
        assert!(terminal.show_find(frame, hits.clone(), live));
        assert!(terminal.pane.scroll_top.get().is_none());
        terminal.pane.view_attached.set(true);
        terminal.pane.paint();
        assert_screen("find-live");

        terminal.pane.set_scroll_top(Some(archived_top));
        assert!(terminal.show_find(frame, hits.clone(), archive));
        assert_screen("find-archived");
        terminal.pane.view_attached.set(false);
        terminal.pane.set_scroll_top(None);
        assert!(terminal.show_find(frame, hits, archive));
        assert!(terminal.pane.scroll_top.get() == Some(archived_top));
        terminal.pane.view_attached.set(true);
        terminal.pane.paint();
        assert_screen("before");
        window.close();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn find_paints_archived_unicode_without_stealing_focus_or_selection() {
        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = || LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let (widget, terminal, output) = attach_test(9, 4, theme.clone(), links());
        let (_, other_terminal, other_output) = attach_test(9, 4, theme, links());
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let entry = gtk4::Entry::new();
        content.append(&entry);
        content.append(&widget);
        let window = gtk4::Window::builder().child(&content).build();
        window.present();
        entry.grab_focus();
        let focus_before = gtk4::prelude::RootExt::focus(&window).expect("find entry focus");
        output
            .apply("prefix界e\u{301}target\r\n1\r\n2\r\n3\r\n4\r\ncurrent".as_bytes())
            .unwrap();
        terminal.pane.paint();

        let query = "界e\u{301}target";
        let find = || {
            let snapshot = terminal
                .find_snapshot(FindRegion::Transcript, 8192, &mut || false)
                .unwrap();
            assert!(!snapshot.incomplete);
            let hits: Rc<[FindMatch]> = snapshot
                .windows
                .iter()
                .flat_map(|window| {
                    window
                        .text()
                        .match_indices(query)
                        .filter_map(|(offset, _)| window.match_at(offset..offset + query.len()))
                })
                .collect();
            assert_eq!(hits.len(), 1);
            (snapshot.frame, hits)
        };
        let (frame, hits) = find();
        other_output
            .apply("prefix界e\u{301}target\r\n1\r\n2\r\n3\r\n4\r\ncurrent".as_bytes())
            .unwrap();
        assert_eq!(
            terminal.inspect(|t| t.frame().unwrap().stamp()),
            other_terminal.inspect(|t| t.frame().unwrap().stamp())
        );
        assert!(!other_terminal.find_is_current(&frame));
        let other_frame = other_terminal
            .find_snapshot(FindRegion::Transcript, 8192, &mut || false)
            .unwrap()
            .frame;
        assert!(!other_terminal.highlight_find(&other_frame, hits.clone(), Some(0)));
        let starts_with_highlight = |character| {
            let screen = terminal.pane.screen();
            let buffer = screen.buffer();
            let tag = buffer
                .tag_table()
                .lookup("jterm-screen-find-current")
                .unwrap();
            let mut iter = buffer.start_iter();
            while !iter.is_end() && !iter.has_tag(&tag) {
                iter.forward_char();
            }
            assert_eq!(iter.char(), character);
            assert!(!buffer.has_selection());
            assert_eq!(
                gtk4::prelude::RootExt::focus(&window),
                Some(focus_before.clone())
            );
        };
        assert!(terminal.show_find(&frame, hits.clone(), 0));
        starts_with_highlight('界');
        terminal.resize(7, 4).unwrap();
        assert!(!terminal.show_find(&frame, hits, 0));
        // Return to the live grid so the search owns the complete retained prefix.
        terminal.pane.set_scroll_top(None);
        let (frame, hits) = find();
        assert!(terminal.show_find(&frame, hits, 0));
        starts_with_highlight('界');
        terminal.pane.set_history_row_limit(0);
        terminal.pane.paint();
        assert!(!terminal.find_is_current(&frame));
        assert!(terminal
            .pane
            .screen()
            .buffer()
            .tag_table()
            .lookup("jterm-screen-find-current")
            .is_none());
        window.close();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn inline_image_paint_obeys_sync_and_screen_transitions() {
        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let (_, terminal, output) = attach_test(8, 4, theme, links);
        let texture = gdk::MemoryTexture::new(
            2,
            2,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[255; 16]),
            8,
        )
        .upcast();
        let images = || terminal.pane.inline_images.borrow().painted_slices();

        // Load the fonts before starting the engine's real 250 ms hold.
        terminal.pane.view.cell_metrics();
        output.apply(b"\x1b[2;2H\x1b[?2026h").unwrap();
        let image = terminal
            .prepare_inline_image(
                texture,
                0,
                InlineImageRequest {
                    columns: Some(3),
                    rows: 2,
                    move_cursor: false,
                    cursor: terminal.inline_image_cursor().unwrap(),
                },
            )
            .unwrap();
        assert!(terminal.admit_inline_image(image));
        assert!(terminal.inspect(Terminal::publication_held));
        terminal.pane.paint();
        assert_eq!(images(), 0);

        output.apply(b"\x1b[?2026l").unwrap();
        terminal.pane.paint();
        assert_eq!(images(), 2);
        output.apply(b"\x1b[?1049h").unwrap();
        terminal.pane.paint();
        assert_eq!(images(), 0);
        output.apply(b"\x1b[?1049l").unwrap();
        terminal.pane.paint();
        assert_eq!(images(), 2);
        output.apply(b"\x1b[2J").unwrap();
        terminal.pane.paint();
        assert_eq!(images(), 0);
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn transcript_jump_and_hit_share_the_reflowed_row_source() {
        gtk4::init().unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("Monospace 12"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        };
        let links = LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        };
        let (widget, terminal, output) = attach_test(12, 4, theme, links);
        let window = gtk4::Window::new();
        window.set_default_size(400, 240);
        window.set_child(Some(&widget));
        window.present();

        let view = TranscriptView::new(terminal.clone());
        view.begin_prompt(7);
        output.apply(b"context\r\nprompt> ").unwrap();
        view.end_prompt();
        output
            .apply(b"\x1b[1G\x1b[1A\x1b[Jcontext\r\nprompt> echo\r\n")
            .unwrap();
        view.begin_output(Some(7));
        output.apply(b"witness-old\r\n").unwrap();
        view.end_output(Some(7), 64);
        output
            .apply(b"filler\r\nnext\r\nmore\r\nagain\r\n")
            .unwrap();
        let zone = view.source_zone(7).unwrap();
        assert_eq!(zone.origin, TranscriptZoneOrigin::Live);
        assert_eq!(view.output_text(7).unwrap(), "witness-old\n");
        assert!(view.reveal_zone(7));

        let next_frames = || {
            let context = glib::MainContext::default();
            for _ in 0..8 {
                while context.iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        };
        let hit_first_cell = || {
            let screen = terminal.pane.screen();
            let buffer = screen.buffer();
            let iter = buffer.start_iter();
            let area = screen.iter_location(&iter);
            let (x, y) = screen.buffer_to_window_coords(
                gtk4::TextWindowType::Widget,
                area.x() + area.width() / 4,
                area.y() + area.height() / 2,
            );
            view.source_at(f64::from(x), f64::from(y))
        };
        next_frames();
        assert_eq!(hit_first_cell(), Some(zone.prompt.start));
        let painted_heading = |id| {
            view.painted_zone_rows()
                .into_iter()
                .find(|row| row.id == id && row.heading && row.completed)
        };
        let heading = painted_heading(7).unwrap();
        assert_eq!(heading.row, 0);
        assert_eq!(heading.blank_tail, Some(7));

        terminal.resize(6, 4).unwrap();
        assert!(hit_first_cell().is_none());
        assert!(painted_heading(7).is_none());
        assert!(view.reveal_zone(7));
        next_frames();
        assert_eq!(hit_first_cell(), Some(zone.prompt.start));
        let heading = painted_heading(7).unwrap();
        assert_eq!(heading.row, 0);
        assert_eq!(heading.blank_tail, Some(6));
        output.apply(b"\x1b[3J").unwrap();
        assert!(view.source_zone(7).is_none());
        assert!(!view.reveal_zone(7));
        assert!(painted_heading(7).is_none());

        terminal.resize(12, 4).unwrap();
        output.apply(b"\r\n").unwrap();
        view.begin_restored_prompt(8);
        output.apply(b"prompt> ").unwrap();
        view.end_prompt();
        output.apply(b"yes\r\n").unwrap();
        view.begin_output(Some(8));
        output
            .apply(b"one\r\ntwo\r\nthree\r\nfour\r\nclipped row")
            .unwrap();
        view.end_output(Some(8), 64);
        let restored = view.source_zone(8).unwrap();
        assert_eq!(restored.origin, TranscriptZoneOrigin::Restored);
        terminal.resize(6, 4).unwrap();
        assert!(view.source_zone(8).is_none());
        assert!(view.output_text(8).is_none());
        assert!(view.reveal_zone(8));
        next_frames();
        assert_eq!(hit_first_cell(), Some(restored.prompt.start));
        assert_eq!(painted_heading(8).unwrap().row, 0);
        window.close();
    }
}
