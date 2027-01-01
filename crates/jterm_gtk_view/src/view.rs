#[cfg(target_os = "linux")]
use gdk4_wayland::{wayland_client::Proxy, WaylandDisplay};
use gtk4::{gdk, glib, graphene, pango, prelude::*, subclass::prelude::*};
use jterm_engine::{
    colors::ColorState,
    frame::{CellFrame, Cursor, Row},
    grid::{Color, CursorShape, TerminalCell, UnderlineStyle, WrapMargin},
    history_reflow::{HistoryAnchor, HistoryLayout},
    hyperlink::HyperlinkId,
    terminal::HistoryPage,
    UnderlineColorRun,
};
use jterm_runtime::viewport::HistoryViewport;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, HashMap, VecDeque},
    ops::Range,
    rc::{Rc, Weak},
    sync::Arc,
};

use crate::pane::{PlainLinkFinder, Theme};

mod conceal;
mod conceal_linear;
mod dense_rows;
mod preedit;
mod prompt_mixed;
mod wide_cells;
use dense_rows::{DenseReuse, DenseRow, DenseRowPart};

const MARGIN: i32 = 6;

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DenseLayerControl {
    Original,
    WholeBelow,
    AboveSuffix,
}

#[cfg(test)]
thread_local! {
    static DENSE_LAYER_CONTROL: Cell<DenseLayerControl> = const { Cell::new(DenseLayerControl::Original) };
    static DENSE_LAYER_WITNESS: Cell<u8> = const { Cell::new(0) };
    static DENSE_SHORT_NATIVE_DRAWS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
fn with_dense_layer_control<T>(mode: DenseLayerControl, operation: impl FnOnce() -> T) -> (T, u8) {
    struct Reset(DenseLayerControl, u8);
    impl Drop for Reset {
        fn drop(&mut self) {
            DENSE_LAYER_CONTROL.set(self.0);
            DENSE_LAYER_WITNESS.set(self.1);
        }
    }
    let _reset = Reset(
        DENSE_LAYER_CONTROL.replace(mode),
        DENSE_LAYER_WITNESS.replace(0),
    );
    let result = operation();
    (result, DENSE_LAYER_WITNESS.get())
}

#[derive(Clone, Copy, PartialEq)]
struct CursorStroke {
    offset: i32,
    shape: CursorShape,
    color: gdk::RGBA,
}

struct CursorAnimation {
    buffer: gtk4::TextBuffer,
    offset: i32,
    characters: i32,
    normal: Option<gtk4::TextTag>,
}

type FindTags = [gtk4::TextTag; 2];

struct FindPaint {
    buffer: gtk4::TextBuffer,
    top: usize,
    hits: Rc<[crate::FindMatch]>,
    current: Option<Range<i32>>,
    tags: FindTags,
    guard_handlers: Option<[glib::SignalHandlerId; 5]>,
}

impl Drop for FindPaint {
    fn drop(&mut self) {
        if let Some(handlers) = self.guard_handlers.take() {
            for id in handlers {
                self.buffer.disconnect(id);
            }
        }
    }
}

mod imp {
    use super::*;
    use gtk4::gsk;

    #[derive(Default)]
    pub struct CursorTextView {
        pub(super) conceal_trust: OnceCell<Rc<conceal_linear::Trust>>,
        pub(super) stroke: Cell<Option<CursorStroke>>,
        pub(super) animation: RefCell<Option<CursorAnimation>>,
        pub(super) timer: RefCell<Option<glib::SourceId>>,
        pub(super) dark: Cell<bool>,
        pub(super) input_focused: Cell<bool>,
        pub(super) suspended: Cell<bool>,
        pub(super) find_highlight: Cell<bool>,
        pub(super) rectangle: RefCell<Option<RectangleSelection>>,
        pub(super) rectangle_active: Cell<bool>,
        pub(super) rectangle_dragging: Cell<bool>,
        #[cfg(all(test, target_os = "linux"))]
        pub(crate) on_snapshot: OnceCell<Box<dyn Fn()>>,
        pub(super) rectangle_changed: RefCell<Option<Rc<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CursorTextView {
        const NAME: &'static str = "JtermCursorTextView";
        type Type = super::CursorTextView;
        type ParentType = gtk4::TextView;
    }

    impl ObjectImpl for CursorTextView {}
    impl WidgetImpl for CursorTextView {
        fn snapshot(&self, output: &gtk4::Snapshot) {
            #[cfg(all(test, target_os = "linux"))]
            if let Some(observe) = self.on_snapshot.get() {
                observe();
            }
            let view = self.obj();
            let concealed = live_selection(view.upcast_ref()).is_some_and(|shown| {
                shown
                    .borrow()
                    .as_ref()
                    .is_some_and(|shown| shown.tags.concealed_style_count != 0)
            });
            let minor = gtk4::minor_version();
            let preserve_paper = gtk4::major_version() == 4
                && matches!(minor, 18 | 20)
                && view
                    .native()
                    .and_then(|native| native.renderer())
                    .is_some_and(|renderer| {
                        // Vulkan is optional at GTK build time. Check the actual
                        // renderer without requiring Vulkan symbols at link time.
                        (minor == 18 && renderer.is::<gsk::GLRenderer>())
                            || (minor == 20 && renderer.type_().name() == "GskVulkanRenderer")
                    });
            if !concealed && !preserve_paper {
                self.parent_snapshot(output);
                return;
            }
            let native = gtk4::Snapshot::new();
            self.parent_snapshot(&native);
            let Some(mut node) = native.to_node() else {
                return;
            };
            if concealed {
                // TextView can validate line positions during its native paint.
                // Read the rectangles from that same, now-validated layout.
                let rectangles = live_selection(view.upcast_ref())
                    .and_then(|shown| {
                        shown
                            .borrow()
                            .as_ref()
                            .map(|p| conceal_linear::rectangles(view.upcast_ref(), p))
                    })
                    .unwrap_or_else(|| conceal::rectangles(view.upcast_ref()));
                if !rectangles.is_empty() {
                    let Some(rewritten) =
                        conceal::rewrite(&node, &rectangles, &graphene::Matrix::new_identity())
                    else {
                        return;
                    };
                    node = rewritten;
                }
            }
            if preserve_paper {
                // GTK 4.18 GL and 4.20 Vulkan can cull the paper behind
                // adjacent fractional fills. Keep their antialiased edges
                // opaque by isolating the complete scene at full opacity.
                node = gsk::OpacityNode::new(&node, 1.0).upcast();
            }
            output.append_node(&node);
        }
    }

    impl TextViewImpl for CursorTextView {
        fn extend_selection(
            &self,
            granularity: gtk4::TextExtendSelection,
            location: &gtk4::TextIter,
            start: &mut gtk4::TextIter,
            end: &mut gtk4::TextIter,
        ) -> glib::ControlFlow {
            if granularity == gtk4::TextExtendSelection::Word {
                if let Some((first, last)) = wrapped_word_at(self.obj().upcast_ref(), location) {
                    *start = first;
                    *end = last;
                    return glib::ControlFlow::Continue;
                }
            }
            if crate::selection::extend_word(granularity, location, start, end) {
                glib::ControlFlow::Continue
            } else {
                self.parent_extend_selection(granularity, location, start, end)
            }
        }

        fn snapshot_layer(&self, layer: gtk4::TextViewLayer, snapshot: gtk4::Snapshot) {
            self.parent_snapshot_layer(layer, snapshot.clone());
            let view = self.obj();
            if let Some(shown) = live_selection(view.upcast_ref()) {
                if let Some(presentation) = shown.borrow().as_ref() {
                    if layer == gtk4::TextViewLayer::BelowText {
                        presentation.snapshot_line_padding(&view, &snapshot);
                    }
                    presentation.snapshot_dense_rows(&view, &snapshot, layer);
                }
            }
            let Some(stroke) = self
                .stroke
                .get()
                .filter(|_| layer == gtk4::TextViewLayer::AboveText && !view.imp().dark.get())
            else {
                return;
            };
            let iter = view.buffer().iter_at_offset(stroke.offset);
            let area = view.iter_location(&iter);
            let (x, y) = (area.x() as f32, area.y() as f32);
            let (width, height) = (area.width().max(1) as f32, area.height().max(1) as f32);
            let bounds = match stroke.shape {
                CursorShape::Beam => graphene::Rect::new(x, y, width.min(2.0), height),
                CursorShape::Underline => {
                    let thickness = height.min(2.0);
                    graphene::Rect::new(x, y + height - thickness, width, thickness)
                }
                CursorShape::Block => return,
            };
            snapshot.append_color(&stroke.color, &bounds);
        }
    }
}

glib::wrapper! {
    pub struct CursorTextView(ObjectSubclass<imp::CursorTextView>)
        @extends gtk4::TextView, gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget, gtk4::Scrollable;
}

fn owned_cursor_effect<T>(
    view: &CursorTextView,
    delta: [u64; 6],
    operation: impl FnOnce() -> T,
) -> T {
    let gate = live_selection(view.upcast_ref())
        .and_then(|shown| shown.borrow().as_ref().map(|p| p.tags.conceal_gate.clone()));
    match gate {
        Some(gate) => gate.owned(delta, operation),
        None => operation(),
    }
}

impl CursorTextView {
    fn blink_allowed(&self) -> bool {
        self.imp().input_focused.get()
            && !self.imp().suspended.get()
            && !self.imp().find_highlight.get()
            && self
                .imp()
                .animation
                .borrow()
                .as_ref()
                .is_some_and(|cursor| {
                    self.is_mapped()
                        && self.has_focus()
                        && cursor.buffer == self.buffer()
                        && !self.imp().rectangle_active.get()
                        && !cursor.buffer.has_selection()
                })
    }

    fn set_blink_dark(&self, dark: bool) {
        if self.imp().dark.replace(dark) == dark {
            return;
        }
        if let Some(cursor) = self.imp().animation.borrow().as_ref() {
            if let Some(tag) = &cursor.normal {
                let start = cursor.buffer.iter_at_offset(cursor.offset);
                let mut end = start;
                end.forward_chars(cursor.characters);
                if dark {
                    owned_cursor_effect(self, [0, 1, 0, 0, 0, 0], || {
                        cursor.buffer.apply_tag(tag, &start, &end)
                    });
                } else {
                    owned_cursor_effect(self, [0, 0, 1, 0, 0, 0], || {
                        cursor.buffer.remove_tag(tag, &start, &end)
                    });
                }
            }
        }
        self.queue_draw();
    }

    fn cancel_cursor_blink(&self) {
        if let Some(timer) = self.imp().timer.take() {
            timer.remove();
        }
        self.set_blink_dark(false);
    }

    fn sync_cursor_blink(&self) {
        self.cancel_cursor_blink();
        if !self.blink_allowed() {
            return;
        }
        let weak = self.downgrade();
        let timer = glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !view.blink_allowed() {
                view.imp().timer.take();
                view.set_blink_dark(false);
                return glib::ControlFlow::Break;
            }
            view.set_blink_dark(!view.imp().dark.get());
            glib::ControlFlow::Continue
        });
        self.imp().timer.replace(Some(timer));
    }

    fn clear_cursor_animation(&self) {
        self.cancel_cursor_blink();
        if let Some(cursor) = self.imp().animation.take() {
            if let Some(tag) = cursor.normal {
                owned_cursor_effect(self, [0, 0, 0, 0, 0, 1], || {
                    cursor.buffer.tag_table().remove(&tag)
                });
            }
        }
    }

    fn set_blink_find_active(&self, active: bool) {
        if self.imp().find_highlight.replace(active) != active {
            self.sync_cursor_blink();
        }
    }

    fn set_cursor_stroke(&self, stroke: Option<CursorStroke>) {
        if self.imp().stroke.replace(stroke) != stroke {
            self.queue_draw();
        }
    }
}

/// GTK presentation of an immutable live or historical viewport. The widget owns selection
/// and clipboard state; the session owns the grid and every terminal mode.
pub(crate) struct TerminalView {
    pub(crate) widget: CursorTextView,
    screen_buffer: gtk4::TextBuffer,
    preedit: preedit::Composition,
    cursor_offset: Cell<Option<i32>>,
    presentation: Rc<RefCell<Option<Presentation>>>,
    find_paint: RefCell<Option<FindPaint>>,
    find_dirty: Rc<Cell<bool>>,
    registering_find_tags: Rc<RefCell<Option<FindTags>>>,
    theme: RefCell<Theme>,
    background_style: gtk4::CssProvider,
    background: Cell<Option<gdk::RGBA>>,
    line_height_scale: Cell<f64>,
    font_geometry: RefCell<Option<CachedFontGeometry>>,
    wide_cells: RefCell<Option<wide_cells::Metrics>>,
    row_fit_timer: Rc<RefCell<Option<glib::SourceId>>>,
    row_fit_context: RefCell<Option<(pango::Context, u32, i32)>>,
    row_fit_screen: Cell<Option<jterm_engine::frame::Screen>>,
    registering_row_fit_tag: Rc<RefCell<Option<gtk4::TextTag>>>,
    #[cfg(target_os = "linux")]
    display_scale: RefCell<Option<DisplayScale>>,
    appearance_changed: Cell<bool>,
    palette_revision: Cell<u64>,
    reverse_video: Cell<bool>,
}

#[derive(Clone, Copy)]
struct FontGeometry {
    cell_width: i32,
    cell_height: i32,
    space_advance: f64,
    text_height: i32,
}

impl FontGeometry {
    fn fitted_column_width(self, aligned_overlay: bool) -> f64 {
        // Embedded editors follow the actual GTK advance. Charging a rounded
        // pixel for every column leaves a strip of unused space on the right.
        if aligned_overlay {
            self.space_advance
        } else {
            self.space_advance.max(f64::from(self.cell_width))
        }
    }

    fn text_height(self, cell_height: i32) -> i32 {
        self.text_height
            .saturating_add(cell_height - self.cell_height)
    }

    fn fitted_row_height(self, cell_height: i32, align_overlay_rows: bool) -> i32 {
        let text_height = self.text_height(cell_height);
        if align_overlay_rows {
            text_height
        } else {
            text_height.max(cell_height)
        }
    }
}

struct CachedFontGeometry {
    context: pango::Context,
    serial: u32,
    dimensions: FontGeometry,
}

#[cfg(target_os = "linux")]
struct DisplayScale {
    display: gdk::Display,
    use_output_scale: bool,
}

#[cfg(target_os = "linux")]
impl DisplayScale {
    fn new(display: gdk::Display) -> Self {
        // wl_surface gained preferred_buffer_scale in version 6. On older
        // compositors without fractional-scale, GTK may keep its initial
        // surface scale even after the window enters a different output.
        let use_output_scale = display
            .downcast_ref::<WaylandDisplay>()
            .is_some_and(|wayland| {
                !wayland.query_registry("wp_fractional_scale_manager_v1")
                    && wayland
                        .wl_compositor()
                        .is_some_and(|compositor| compositor.version() < 6)
            });
        Self {
            display,
            use_output_scale,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PixelViewport {
    logical: (f64, f64),
    size: (u16, u16),
    scale: f64,
}

impl PixelViewport {
    fn measure(logical: (f64, f64), scale: f64) -> Option<Self> {
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let physical = |points: f64| {
            let pixels = (points * scale).round();
            (1.0..=f64::from(u16::MAX))
                .contains(&pixels)
                .then_some(pixels as u16)
        };
        Some(Self {
            logical,
            size: (physical(logical.0)?, physical(logical.1)?),
            scale,
        })
    }

    fn position(self, (x, y): (f64, f64)) -> Option<(u32, u32)> {
        if !(0.0..self.logical.0).contains(&x) || !(0.0..self.logical.1).contains(&y) {
            return None;
        }
        // A fractional final pixel can round the installed size down.
        let x = ((x * self.scale).floor() as u32).min(u32::from(self.size.0) - 1);
        let y = ((y * self.scale).floor() as u32).min(u32::from(self.size.1) - 1);
        Some((x, y))
    }
}

/// Invert GTK's forward 2D transform in double precision. Inverting the
/// f32 matrix and casting the event point to f32 can move an exact native
/// pixel just below its boundary before hit testing floors the coordinate.
fn inverse_affine_point(
    point: (f64, f64),
    (xx, yx, xy, yy, x0, y0): (f64, f64, f64, f64, f64, f64),
) -> Option<(f64, f64)> {
    let inverse = gtk4::cairo::Matrix::new(xx, yx, xy, yy, x0, y0)
        .try_invert()
        .ok()?;
    let local = inverse.transform_point(point.0, point.1);
    (local.0.is_finite() && local.1.is_finite()).then_some(local)
}

#[cfg(test)]
#[test]
fn pointer_pixels_keep_fractional_offsets_and_clip_to_the_measured_grid() {
    let viewport = PixelViewport::measure((17.65, 34.0), 1.5).unwrap();
    assert_eq!(viewport.size, (26, 51));
    assert_eq!(viewport.position((3.2, 4.0)), Some((4, 6)));
    assert_eq!(viewport.position((4.2, 4.0)), Some((6, 6)));
    assert_eq!(viewport.position((17.649, 33.999)), Some((25, 50)));
    for outside in [(-0.01, 0.0), (17.65, 4.0), (0.0, 34.0), (f64::NAN, 1.0)] {
        assert_eq!(viewport.position(outside), None);
    }
}

#[cfg(test)]
#[test]
fn pointer_affine_preserves_recorded_integer_native_pixels() {
    let forward = gtk4::graphene::Matrix::from_2d(1.0, 0.0, 0.0, 1.0, 341.0, 125.0);
    let local = inverse_affine_point((378.0, 153.0), forward.to_2d().unwrap()).unwrap();
    assert_eq!(local, (37.0, 28.0));
    let viewport = PixelViewport::measure((826.0, 750.0), 1.0).unwrap();
    assert_eq!(
        viewport.position((local.0 - 6.0, local.1 - 6.0)),
        Some((31, 22))
    );
}

#[cfg(test)]
#[test]
fn pointer_affine_keeps_true_subpixel_offsets_below_boundaries() {
    let forward = (1.0, 0.0, 0.0, 1.0, 341.0, 125.0);
    let fraction = 1.0 / 1_048_576.0;
    let local = inverse_affine_point((378.0 - fraction, 153.0 - fraction), forward).unwrap();
    assert_eq!(local, (37.0 - fraction, 28.0 - fraction));
    let viewport = PixelViewport::measure((826.0, 750.0), 1.0).unwrap();
    assert_eq!(
        viewport.position((local.0 - 6.0, local.1 - 6.0)),
        Some((30, 21))
    );
}

#[cfg(test)]
#[test]
fn pointer_affine_handles_fractional_scale_shear_and_rotation() {
    let local =
        inverse_affine_point((355.5, 143.5625), (1.5, 0.25, -0.5, 2.0, 341.0, 125.0)).unwrap();
    assert!((local.0 - 12.25).abs() < 1e-12);
    assert!((local.1 - 7.75).abs() < 1e-12);
    assert_eq!(
        inverse_affine_point((387.25, 23.5), (0.0, 1.0, -1.0, 0.0, 400.0, 0.0)),
        Some((23.5, 12.75))
    );
}

#[cfg(test)]
#[test]
fn pointer_affine_keeps_scaled_viewport_clipping() {
    let viewport = PixelViewport::measure((100.0, 60.0), 1.5).unwrap();
    let forward = (1.0, 0.0, 0.0, 1.0, 341.0, 125.0);
    let inside = inverse_affine_point((440.999_999, 184.999_999), forward).unwrap();
    assert_eq!(viewport.position(inside), Some((149, 89)));
    for native in [(340.999_999, 130.0), (441.0, 130.0), (350.0, 185.0)] {
        assert_eq!(
            viewport.position(inverse_affine_point(native, forward).unwrap()),
            None
        );
    }
    assert_eq!(
        inverse_affine_point((1.0, 2.0), (1.0, 0.0, 2.0, 0.0, 0.0, 0.0)),
        None
    );
    assert_eq!(inverse_affine_point((f64::NAN, 2.0), forward), None);
}

struct Presentation {
    conceal_trust: Rc<conceal_linear::Trust>,
    buffer: gtk4::TextBuffer,
    tags: PaintTags,
    rows: Vec<PresentedRow>,
    live: Option<(CellFrame, u128)>,
    history: Option<HistoryPosition>,
    archive_shapes: Option<ArchiveShapes>,
    scratch: RowPaintScratch,
}

// Shapes for rows that have just left the immutable archive viewport.
struct ArchiveShapes {
    context: pango::Context,
    serial: u32,
    font_serial: Option<u32>,
    rows: VecDeque<(usize, Rc<DenseRow>)>,
}

impl ArchiveShapes {
    const MAX_ROWS: usize = 8;

    fn new(context: &pango::Context) -> Self {
        Self {
            context: context.clone(),
            serial: context.serial(),
            font_serial: context.font_map().map(|map| map.serial()),
            rows: VecDeque::new(),
        }
    }

    fn matches(&self, context: &pango::Context) -> bool {
        self.context == *context
            && self.serial == context.serial()
            && self.font_serial == context.font_map().map(|map| map.serial())
    }

    fn take(&mut self, row: usize, context: &pango::Context) -> Option<Rc<DenseRow>> {
        if !self.matches(context) {
            self.rows.clear();
            return None;
        }
        let index = self.rows.iter().position(|(cached, _)| *cached == row)?;
        self.rows.remove(index).map(|(_, dense)| dense)
    }

    fn remember(&mut self, row: usize, dense: Rc<DenseRow>) {
        if let Some(index) = self.rows.iter().position(|(cached, _)| *cached == row) {
            self.rows.remove(index);
        } else if self.rows.len() == Self::MAX_ROWS {
            self.rows.pop_front();
        }
        self.rows.push_back((row, dense));
    }
}

struct HistoryPosition {
    anchor: HistoryAnchor,
    layout: std::sync::Weak<HistoryLayout>,
    first: usize,
    reference_start_complete: bool,
}

#[derive(Clone, Copy)]
struct ViewportRows<'a> {
    frame: &'a CellFrame,
    margin_gaps: u128,
    history: Option<(&'a HistoryViewport, &'a HistoryPage)>,
}

impl<'a> ViewportRows<'a> {
    fn height(self) -> usize {
        self.history
            .map_or(self.frame.rows().len(), |(history, _)| {
                history.window.paint_rows()
            })
    }

    fn archived_rows(self) -> usize {
        self.history.map_or(0, |(_, page)| page.row_count)
    }

    fn row(self, index: usize) -> RowSource<'a> {
        if let Some((_, page)) = self.history.filter(|(_, page)| index < page.row_count) {
            RowSource::History(page, index)
        } else {
            RowSource::Live(self.frame, index - self.archived_rows(), self.margin_gaps)
        }
    }

    fn caret(self, index: usize) -> Option<Cursor> {
        let cursor = self.frame.cursor();
        (self.history.is_none() && cursor.paint_position().0 == index).then_some(cursor)
    }

    fn live_snapshot(self) -> Option<(CellFrame, u128)> {
        (self.archived_rows() < self.height()).then(|| (self.frame.clone(), self.margin_gaps))
    }

    fn history_position(self) -> Option<HistoryPosition> {
        self.history.map(|(history, page)| HistoryPosition {
            anchor: history.anchor,
            layout: Arc::downgrade(&history.layout),
            first: history.first,
            reference_start_complete: page.reference_start_complete(),
        })
    }
}

type LiveSelection = Weak<RefCell<Option<Presentation>>>;

thread_local! {
    // The adapter stays associated with this GTK object even when the host
    // renames its widget. The entry neither owns the widget nor keeps frames alive.
    static LIVE_SELECTIONS: RefCell<HashMap<*mut gtk4::ffi::GtkTextView, LiveSelection>> =
        RefCell::default();
}

fn live_selection(view: &gtk4::TextView) -> Option<Rc<RefCell<Option<Presentation>>>> {
    LIVE_SELECTIONS.with(|entries| entries.borrow().get(&view.as_ptr())?.upgrade())
}

/// Identify a live terminal or a finished command or output text surface.
pub fn is_terminal_text_view(widget: &gtk4::Widget) -> bool {
    widget.downcast_ref::<gtk4::TextView>().is_some_and(|view| {
        !view.is_editable()
            && (live_selection(view).is_some() || crate::command::is_finished_text_view(view))
    })
}

/// Read an explicit selection with the same logical line breaks as terminal copy.
pub fn terminal_view_selection(widget: &gtk4::Widget) -> Option<String> {
    let view = widget.downcast_ref::<gtk4::TextView>()?;
    if view.is_editable() {
        return None;
    }
    if let Some(live) = live_selection(view) {
        let shown = live.borrow();
        let current = shown
            .as_ref()
            .filter(|shown| shown.buffer == view.buffer())?;
        return selected_text(view, Some(current));
    }
    if !crate::command::is_finished_text_view(view) {
        return None;
    }
    let buffer = view.buffer();
    let (start, end) = buffer.selection_bounds()?;
    Some(buffer.text(&start, &end, true).to_string())
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        if let Some(source) = self.row_fit_timer.borrow_mut().take() {
            source.remove();
        }
        self.widget.clear_rectangle(true);
        self.widget.clear_cursor_animation();
        let _ = LIVE_SELECTIONS.try_with(|entries| {
            entries
                .borrow_mut()
                .remove(&self.widget.upcast_ref::<gtk4::TextView>().as_ptr());
        });
    }
}

#[derive(Clone)]
struct RectangleRow {
    text: Vec<char>,
    spans: Vec<ColumnSpan>,
    copy: CopyRow,
    separators: Vec<(usize, char)>,
}
impl RectangleRow {
    fn offsets(&self, left: usize, right: usize) -> (usize, usize) {
        let mut left = left as i32;
        let mut right = right as i32;
        for span in &self.spans {
            if span.width == 2 {
                if span.column < left && left < span.column + 2 {
                    left = span.column;
                }
                if span.column < right && right < span.column + 2 {
                    right = span.column + 2;
                }
            }
        }
        let offset = |column: i32| {
            let mut adjustment = 0;
            for span in &self.spans {
                if column < span.column {
                    break;
                }
                if column < span.column + span.width {
                    return span.start.max(0) as usize;
                }
                adjustment = span.end - span.column - span.width;
            }
            (column + adjustment).max(0) as usize
        };
        (
            offset(left).min(self.text.len()),
            offset(right).min(self.text.len()),
        )
    }
    fn copy_columns(&self, left: usize, right: usize) -> String {
        let (start, end) = self.offsets(left, right);
        (start..end)
            .filter_map(|offset| {
                let ch = self
                    .separators
                    .iter()
                    .find(|(at, _)| *at == offset)
                    .map_or(self.text[offset], |(_, ch)| *ch);
                (!self.copy.omits(offset) || ch != ' ').then_some(ch)
            })
            .collect()
    }
}
fn rectangle_budget() -> &'static Arc<jterm_engine::retained_bytes::RetainedBytesBudget> {
    static BUDGET: std::sync::OnceLock<Arc<jterm_engine::retained_bytes::RetainedBytesBudget>> =
        std::sync::OnceLock::new();
    BUDGET.get_or_init(|| {
        Arc::new(jterm_engine::retained_bytes::RetainedBytesBudget::new(
            32 * 1024 * 1024,
        ))
    })
}
struct RectangleSelection {
    buffer: gtk4::TextBuffer,
    rows: Vec<RectangleRow>,
    anchor: (usize, usize),
    active: (usize, usize),
    columns: usize,
    tag: gtk4::TextTag,
    changed: Option<glib::SignalHandlerId>,
    _lease: jterm_engine::retained_bytes::RetainedBytes,
}
impl RectangleSelection {
    fn text(&self) -> Option<String> {
        let left = self.anchor.1.min(self.active.1);
        let right = self.anchor.1.max(self.active.1);
        if left == right {
            return None;
        }
        let mut out = String::new();
        for row in self.anchor.0.min(self.active.0)..=self.anchor.0.max(self.active.0) {
            if row > self.anchor.0.min(self.active.0) {
                out.push('\n');
            }
            out.push_str(&self.rows.get(row)?.copy_columns(left, right));
        }
        Some(out)
    }
    fn highlight(&self) {
        self.buffer.remove_tag(
            &self.tag,
            &self.buffer.start_iter(),
            &self.buffer.end_iter(),
        );
        let left = self.anchor.1.min(self.active.1);
        let right = self.anchor.1.max(self.active.1);
        if left == right {
            return;
        }
        for row in self.anchor.0.min(self.active.0)..=self.anchor.0.max(self.active.0) {
            let Some(source) = self.rows.get(row) else {
                continue;
            };
            let (start, mut end) = source.offsets(left, right);
            while end > start && source.copy.omits(end - 1) && source.text[end - 1] == ' ' {
                end -= 1;
            }
            if let (Some(start), Some(end)) = (
                self.buffer.iter_at_line_offset(row as i32, start as i32),
                self.buffer.iter_at_line_offset(row as i32, end as i32),
            ) {
                self.buffer.apply_tag(&self.tag, &start, &end);
            }
        }
    }
}
impl Drop for RectangleSelection {
    fn drop(&mut self) {
        if let Some(id) = self.changed.take() {
            self.buffer.disconnect(id);
        }
        self.buffer.tag_table().remove(&self.tag);
    }
}
impl CursorTextView {
    fn rectangle_text(&self) -> Option<String> {
        self.imp()
            .rectangle
            .borrow()
            .as_ref()
            .filter(|s| s.buffer == self.buffer())?
            .text()
    }
    fn clear_rectangle(&self, cancel_gesture: bool) {
        if cancel_gesture {
            self.imp().rectangle_dragging.set(false);
        }
        let old = self.imp().rectangle.borrow_mut().take();
        drop(old);
        if self.imp().rectangle_active.replace(false) {
            self.sync_cursor_blink();
            let callback = self.imp().rectangle_changed.borrow().clone();
            if let Some(callback) = callback {
                callback();
            }
            self.queue_draw();
        }
    }
}

struct PresentedRow {
    conceal_lengths: Option<Vec<i32>>,
    native_run_lengths: Box<[i32]>,
    tags: Vec<Rc<StyleTag>>,
    dense: Option<Rc<DenseRow>>,
    links: Vec<PresentedLink>,
    column_spans: Vec<ColumnSpan>,
    copy: CopyRow,
    uncertain_reference_boundary: bool,
    unproven_reference_margin: bool,
    line_separators: Vec<(usize, char)>,
    cursor: Option<i32>,
    blank_tail: Option<usize>,
}

impl PresentedRow {
    // Only the live caret row needs this extra record of style boundaries.
    fn has_prompt_runs(&self) -> bool {
        self.cursor.is_some()
            && self.tags.len() > 1
            && self.tags.len() + 4 < dense_rows::MIN_STYLE_RUNS
            && self.conceal_lengths.is_none()
            && self.blank_tail.is_some()
    }

    fn character_offset(&self, column: usize) -> i32 {
        self.character_range(column).start
    }

    fn character_range(&self, column: usize) -> Range<i32> {
        let column = column as i32;
        let mut adjustment = 0;
        for span in &self.column_spans {
            if column < span.column {
                break;
            }
            if column < span.column + span.width {
                return span.start..span.end;
            }
            adjustment = span.end - span.column - span.width;
        }
        let start = column + adjustment;
        start..start + 1
    }
}

#[derive(Clone, Copy, Default)]
struct CopyRow {
    wrapped: bool,
    margin_gap: Option<usize>,
    suffix_start: Option<usize>,
}

impl CopyRow {
    fn omits(self, offset: usize) -> bool {
        self.suffix_start.is_some_and(|start| offset >= start) || self.margin_gap == Some(offset)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RowSource<'a> {
    Live(&'a CellFrame, usize, u128),
    History(&'a HistoryPage, usize),
}

impl<'a> RowSource<'a> {
    pub(crate) fn row(self) -> Option<&'a Row> {
        match self {
            Self::Live(frame, index, _) => frame.rows().get(index),
            Self::History(page, index) => page.row(index),
        }
    }

    fn has_image(self) -> bool {
        match self {
            Self::Live(frame, index, _) => frame.inline_image_rows(index).next().is_some(),
            Self::History(page, index) => page.inline_image_rows(index).next().is_some(),
        }
    }

    fn blank_tail(self, cursor: Option<Cursor>) -> Option<usize> {
        (!self.has_image()).then(|| {
            let trailing = self
                .row()
                .expect("admitted row")
                .cells
                .iter()
                .rposition(|cell| {
                    !cell.is_reflow_trimmable_blank() || !cell.flags.is_default_style()
                })
                .map_or(0, |column| column + 1);
            let caret = cursor
                .filter(|cursor| cursor.visible)
                .map_or(0, |cursor| cursor.paint_position().1 + 1);
            trailing.max(caret)
        })
    }

    pub(crate) fn margin_gap(self) -> Option<usize> {
        match self {
            Self::Live(frame, index, gaps) => (gaps & (1 << index) != 0).then(|| frame.cols() - 1),
            Self::History(page, index) => page.synthetic_margin_gap(index),
        }
    }

    pub(crate) fn synthetic_copy_suffix_start(self) -> Option<usize> {
        match self {
            Self::Live(frame, index, _) => frame.synthetic_copy_suffix_start(index),
            Self::History(page, index) => page.synthetic_copy_suffix_start(index),
        }
    }

    /// Copy evidence belongs to this immutable row publication. Ordinary
    /// hard-line grid allocation is not authored text; only an exactly default
    /// cell without annotations or decoration can certify its trailing suffix.
    fn copy_suffix_start(self) -> Option<usize> {
        if let Some(start) = self.synthetic_copy_suffix_start() {
            return Some(start);
        }
        let Self::Live(..) = self else {
            return None;
        };
        let row = self.row()?;
        if row.wrapped || self.has_image() {
            return None;
        }
        let blank = jterm_engine::TerminalCell::default();
        if row.cells.last() != Some(&blank) {
            return None;
        }
        // Row annotations and underline ranges are already ordered by
        // physical column. Only raw cells past their last endpoint matter.
        let clusters_end = self.clusters().last().map_or(0, |(column, _)| column + 1);
        let underline_end = self
            .underline_colors()
            .last()
            .map_or(0, |run| usize::from(run.end));
        let decoration_end = clusters_end.max(underline_end);
        let end = row
            .cells
            .get(decoration_end..)?
            .iter()
            .rposition(|cell| *cell != blank)
            .map_or(decoration_end, |column| decoration_end + column + 1);
        (end < row.cells.len()).then_some(end)
    }

    /// Linear copy that crosses a live hard-line break can omit an unwritten
    /// background-only erase tail. Ordinary copy metadata used by rectangular
    /// selection and links stays unchanged.
    fn linear_colored_erase_end(self) -> Option<usize> {
        let Self::Live(..) = self else {
            return None;
        };
        let row = self.row()?;
        if row.wrapped
            || self.has_image()
            || self.clusters().next().is_some()
            || !self.underline_colors().is_empty()
        {
            return None;
        }
        let blank = jterm_engine::TerminalCell::default();
        let mut end = row.cells.len();
        let mut colored = false;
        for cell in row.cells.iter().rev() {
            if cell.character != ' '
                || cell.is_written_space()
                || !cell.flags.is_default_style()
                || cell.foreground != blank.foreground
                || !cell.hyperlink_id.is_none()
            {
                break;
            }
            colored |= cell.background != blank.background;
            end -= 1;
        }
        (colored
            && row.cells[..end].iter().any(|cell| {
                !cell.flags.wide_continuation()
                    && (cell.character != ' ' || cell.is_written_space())
            }))
        .then_some(end)
    }

    fn underline_colors(self) -> &'a [UnderlineColorRun] {
        match self {
            Self::Live(frame, index, _) => frame.underline_color_runs(index),
            Self::History(page, index) => page.underline_color_runs(index),
        }
    }

    fn cluster(self, column: usize) -> Option<&'a str> {
        match self {
            Self::Live(frame, index, _) => frame.cluster_text(index, column),
            Self::History(page, index) => page.cluster_text(index, column),
        }
    }

    fn blinking_block(self, cursor: Option<Cursor>) -> bool {
        cursor.is_some_and(|cursor| cursor.visible && cursor.shape == CursorShape::Block)
            && matches!(self, Self::Live(frame, _, _) if frame.cursor_blink())
    }

    pub(crate) fn clusters(self) -> jterm_engine::RowClusters<'a> {
        match self {
            Self::Live(frame, index, _) => frame.row_clusters(index),
            Self::History(page, index) => page.row_clusters(index),
        }
    }

    fn target(self, id: HyperlinkId) -> Option<&'a str> {
        match self {
            Self::Live(frame, _, _) => frame.hyperlink_target(id),
            Self::History(page, _) => page.hyperlink_target(id),
        }
    }
}

#[derive(Clone, Copy)]
struct ColumnSpan {
    start: i32,
    end: i32,
    column: i32,
    width: i32,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PresentedLink {
    id: HyperlinkId,
    start: i32,
    end: i32,
    pub(crate) target: Rc<str>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Style {
    concealed: bool,
    foreground: gdk::RGBA,
    background: gdk::RGBA,
    bold: bool,
    italic: bool,
    fixed_space: bool,
    letter_spacing: i32,
    underline: pango::Underline,
    underline_color: Option<gdk::RGBA>,
    strikethrough: bool,
    overline: bool,
}

impl Style {
    fn plain_paper(self, paper: Option<gdk::RGBA>) -> bool {
        paper == Some(self.background)
            && !self.concealed
            && !self.bold
            && !self.italic
            && !self.fixed_space
            && self.letter_spacing == 0
            && self.underline == pango::Underline::None
            && self.underline_color.is_none()
            && !self.strikethrough
            && !self.overline
    }
}

// This witness is local to a rendering tag, not the concealment/mutation
// authority. Start before registration (a host can change a tag in the
// add callback), and never re-arm a changed tag.
fn observe_render_tag(tag: &gtk4::TextTag) -> Rc<Cell<bool>> {
    let pristine = Rc::new(Cell::new(true));
    let observed = pristine.clone();
    let _ = tag.connect_notify_local(None, move |_, _| observed.set(false));
    pristine
}

struct StyleTag {
    style: Style,
    tag: OnceCell<gtk4::TextTag>,
    render_pristine: OnceCell<Rc<Cell<bool>>>,
}

struct PaintTags {
    conceal_gate: conceal_linear::Gate,
    history_epoch: Cell<Option<[u64; 6]>>,
    row_fit_tags: Rc<RefCell<BTreeMap<(i32, i32), gtk4::TextTag>>>,
    font: gtk4::TextTag,
    font_render_pristine: Rc<Cell<bool>>,
    hidden_ink: Option<gtk4::TextTag>,
    dense_spacing: BTreeMap<i32, gtk4::TextTag>,
    opaque_paper: Option<gdk::RGBA>,
    native_style_count: usize,
    concealed_style_count: usize,
    styles: HashMap<Style, Rc<StyleTag>>,
}

#[derive(Default)]
struct RowPaintScratch {
    text: String,
    run_lengths: Vec<i32>,
    targets: HashMap<HyperlinkId, Option<Rc<str>>>,
}

struct PaintTheme<'a> {
    configured: &'a Theme,
    dynamic: Option<&'a ColorState>,
    reverse_video: bool,
    wide_grid: Option<&'a TerminalView>,
}

impl PaintTheme<'_> {
    fn foreground(&self) -> gdk::RGBA {
        self.dynamic
            .and_then(ColorState::foreground_override)
            .map_or(
                if self.reverse_video {
                    self.configured.background
                } else {
                    self.configured.foreground
                },
                |(r, g, b)| rgba(r, g, b),
            )
    }

    fn background(&self) -> gdk::RGBA {
        self.dynamic
            .and_then(ColorState::background_override)
            .map_or(
                if self.reverse_video {
                    self.configured.foreground
                } else {
                    self.configured.background
                },
                |(r, g, b)| rgba(r, g, b),
            )
    }

    fn cursor(&self) -> Option<gdk::RGBA> {
        self.dynamic
            .and_then(ColorState::cursor_override)
            .map(|(r, g, b)| rgba(r, g, b))
            .or_else(|| {
                self.configured.cursor.map(|cursor| {
                    if self.reverse_video && cursor.background == self.background() {
                        self.foreground()
                    } else {
                        cursor.background
                    }
                })
            })
    }

    fn color(&self, color: Color, default: gdk::RGBA) -> gdk::RGBA {
        resolve_terminal_color(
            color,
            default,
            &self.configured.palette,
            self.dynamic,
            self.reverse_video,
        )
    }
}

impl PresentedLink {
    pub(crate) fn text_span(start: i32, end: i32, target: &str) -> Self {
        Self {
            id: HyperlinkId::NONE,
            start,
            end,
            target: Rc::from(target),
        }
    }
}

impl TerminalView {
    pub(crate) fn new(theme: Theme) -> Self {
        let buffer = gtk4::TextBuffer::builder().enable_undo(false).build();
        let conceal_trust = Rc::new(conceal_linear::Trust::new(&buffer));
        let widget = glib::Object::builder::<CursorTextView>()
            .property("buffer", &buffer)
            .property("editable", false)
            .property("cursor-visible", false)
            .property("monospace", true)
            .property("wrap-mode", gtk4::WrapMode::None)
            .property("left-margin", MARGIN)
            .property("right-margin", MARGIN)
            .property("top-margin", MARGIN)
            .property("bottom-margin", MARGIN)
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        assert!(widget.imp().conceal_trust.set(conceal_trust).is_ok());
        widget.set_widget_name("shared-terminal-screen");
        widget.connect_buffer_notify(|view| view.clear_rectangle(false));
        let background_style = gtk4::CssProvider::new();
        #[allow(deprecated)]
        widget
            .style_context()
            .add_provider(&background_style, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
        widget.update_property(&[gtk4::accessible::Property::Label("Shared terminal screen")]);
        let preedit = preedit::Composition::new();
        let background = theme.background;
        let view = Self {
            widget,
            screen_buffer: buffer,
            preedit,
            cursor_offset: Cell::new(None),
            presentation: Rc::default(),
            find_paint: RefCell::default(),
            find_dirty: Rc::default(),
            registering_find_tags: Rc::default(),
            theme: RefCell::new(theme),
            background_style,
            background: Cell::new(None),
            line_height_scale: Cell::new(1.0),
            font_geometry: RefCell::new(None),
            wide_cells: RefCell::new(None),
            row_fit_timer: Rc::new(RefCell::new(None)),
            row_fit_context: RefCell::new(None),
            row_fit_screen: Cell::new(None),
            registering_row_fit_tag: Rc::new(RefCell::new(None)),
            #[cfg(target_os = "linux")]
            display_scale: RefCell::new(None),
            appearance_changed: Cell::new(false),
            palette_revision: Cell::new(0),
            reverse_video: Cell::new(false),
        };
        LIVE_SELECTIONS.with(|entries| {
            entries.borrow_mut().insert(
                view.widget.upcast_ref::<gtk4::TextView>().as_ptr(),
                Rc::downgrade(&view.presentation),
            );
        });
        view.watch_native_styles();
        view.paint_background(background);
        view
    }

    fn watch_native_styles(&self) {
        let dirty = self.find_dirty.clone();
        self.screen_buffer.connect_changed(move |_| dirty.set(true));
        self.widget.connect_map(|view| view.sync_cursor_blink());
        self.widget.connect_unmap(|view| view.cancel_cursor_blink());
        self.widget
            .connect_has_focus_notify(|view| view.sync_cursor_blink());
        let weak = self.widget.downgrade();
        self.screen_buffer.connect_has_selection_notify(move |_| {
            if let Some(view) = weak.upgrade() {
                view.sync_cursor_blink();
            }
        });
        let presentation = Rc::downgrade(&self.presentation);
        self.screen_buffer.connect_mark_set(move |buffer, _, mark| {
            if mark != &buffer.get_insert() && mark != &buffer.selection_bound() {
                return;
            }
            if let Some((first, last)) = buffer.selection_bounds() {
                restore_dense_styles(
                    &presentation,
                    first.line() as usize..last.line() as usize + 1,
                );
            }
        });

        // Host-applied tags share the buffer's priority and geometry.
        let presentation = Rc::downgrade(&self.presentation);
        let find_tags = self.registering_find_tags.clone();
        let fit_tag = self.registering_row_fit_tag.clone();
        self.widget
            .imp()
            .conceal_trust
            .get()
            .expect("private screen buffer observer")
            .watch_native_tag_additions(move |_, tag| {
                let find_tag = find_tags
                    .borrow()
                    .as_ref()
                    .is_some_and(|tags| tags.contains(tag));
                let in_flight_layout_tag = fit_tag.borrow().as_ref() == Some(tag);
                if !find_tag && !in_flight_layout_tag {
                    restore_dense_styles(&presentation, 0..usize::MAX);
                }
            });

        let presentation = Rc::downgrade(&self.presentation);
        self.widget.connect_wrap_mode_notify(move |_| {
            restore_dense_styles(&presentation, 0..usize::MAX);
        });
        let presentation = Rc::downgrade(&self.presentation);
        self.widget.connect_justification_notify(move |_| {
            restore_dense_styles(&presentation, 0..usize::MAX);
        });
        let presentation = Rc::downgrade(&self.presentation);
        self.widget.connect_direction_changed(move |_, _| {
            restore_dense_styles(&presentation, 0..usize::MAX);
        });
    }

    fn paint_background(&self, background: gdk::RGBA) {
        if self.background.replace(Some(background)) != Some(background) {
            // Text tags color cells. The view also owns the paper around
            // them, including the margins and the area below the last row.
            self.background_style.load_from_string(&format!(
                "textview {{ background-color: {background}; }} text {{ background-color: transparent; }}"
            ));
        }
    }

    pub(crate) fn clear(&self) {
        self.reset_row_fit();
        self.widget.clear_cursor_animation();
        let previous = self.presentation.take();
        self.cursor_offset.set(None);
        self.widget.set_cursor_stroke(None);
        self.widget.buffer().set_text("");
        self.clear_find();
        if let Some(previous) = previous {
            previous.remove_tags();
        }
    }

    pub(crate) fn theme(&self) -> Theme {
        self.theme.borrow().clone()
    }

    pub(crate) fn set_theme(&self, theme: Theme) {
        if self.theme.borrow().font != theme.font {
            self.reset_row_fit();
            self.font_geometry.take();
            self.wide_cells.take();
        }
        self.theme.replace(theme);
        self.appearance_changed.set(true);
        self.update_line_spacing();
    }

    fn reset_row_fit(&self) {
        self.row_fit_context.take();
        let pending = self.row_fit_timer.borrow_mut().take();
        if let Some(source) = pending {
            source.remove();
        }
        let retire = self.presentation.borrow().as_ref().map(|shown| {
            (
                shown.buffer.tag_table(),
                shown.tags.conceal_gate.clone(),
                std::mem::take(&mut *shown.tags.row_fit_tags.borrow_mut()),
            )
        });
        if let Some((table, gate, tags)) = retire {
            for (_, tag) in tags {
                gate.owned([0, 0, 0, 0, 0, 1], || table.remove(&tag));
            }
        }
    }

    pub(crate) fn set_font(&self, font: &pango::FontDescription) {
        if &self.theme.borrow().font != font {
            self.reset_row_fit();
        }
        self.theme.borrow_mut().font = font.clone();
        self.font_geometry.take();
        self.wide_cells.take();
        self.appearance_changed.set(true);
        self.update_line_spacing();
    }

    pub(crate) fn set_line_height_scale(&self, scale: f64) {
        if scale.is_finite() {
            let scale = scale.clamp(1.0, 2.0);
            if scale != self.line_height_scale.get() {
                self.reset_row_fit();
            }
            self.line_height_scale.set(scale);
            self.update_line_spacing();
        }
    }

    fn update_line_spacing(&self) {
        let (_, _, padding) = self.cell_geometry();
        self.widget.set_pixels_above_lines(padding / 2);
        self.widget.set_pixels_below_lines(padding - padding / 2);
    }

    pub(crate) fn dimensions(&self, width: i32, height: i32) -> (usize, usize) {
        let (cell_width, cell_height, _) = self.cell_geometry();
        fitted_grid(width, height, f64::from(cell_width), cell_height)
    }

    pub(crate) fn measured_allocation(
        &self,
        width: i32,
        height: i32,
        align_overlay_rows: bool,
    ) -> ((usize, usize), Option<(u16, u16)>) {
        let font = self.font_geometry();
        let cell_height = self.scaled_cell_height(font.cell_height);
        let (rows, columns) = fitted_grid(
            width,
            height,
            font.fitted_column_width(align_overlay_rows),
            font.fitted_row_height(cell_height, align_overlay_rows),
        );
        let pixels = self.grid_pixels(rows, columns);
        ((rows, columns), pixels)
    }

    pub(crate) fn grid_pixels(&self, rows: usize, columns: usize) -> Option<(u16, u16)> {
        let font = self.font_geometry();
        let cell_height = self.scaled_cell_height(font.cell_height);
        self.physical_viewport(
            columns as f64 * font.space_advance,
            rows as f64 * f64::from(font.text_height(cell_height)),
        )
        .map(|viewport| viewport.size)
    }

    fn physical_viewport(&self, width: f64, height: f64) -> Option<PixelViewport> {
        let surface = self.widget.native()?.surface()?;
        #[cfg(target_os = "linux")]
        let scale = self.surface_scale(&surface)?;
        #[cfg(not(target_os = "linux"))]
        let scale = surface.scale();
        PixelViewport::measure((width, height), scale)
    }

    #[cfg(target_os = "linux")]
    fn surface_scale(&self, surface: &gdk::Surface) -> Option<f64> {
        let display = surface.display();
        let mut policy = self.display_scale.borrow_mut();
        if policy
            .as_ref()
            .is_none_or(|cached| cached.display != display)
        {
            *policy = Some(DisplayScale::new(display.clone()));
        }
        let use_output_scale = policy
            .as_ref()
            .is_some_and(|cached| cached.use_output_scale);
        drop(policy);
        if !use_output_scale {
            return Some(surface.scale());
        }
        // Wait for the current output if the surface is between enter
        // events. GTK 4.12 only exposes its integer monitor factor.
        let output = display.monitor_at_surface(surface)?;
        Some(if output.find_property("scale").is_some() {
            output.property::<f64>("scale")
        } else {
            f64::from(output.scale_factor())
        })
    }

    fn cell_geometry(&self) -> (i32, i32, i32) {
        let font = self.font_geometry();
        let cell_height = self.scaled_cell_height(font.cell_height);
        (font.cell_width, cell_height, cell_height - font.cell_height)
    }

    fn scaled_cell_height(&self, height: i32) -> i32 {
        (f64::from(height) * self.line_height_scale.get()).round() as i32
    }

    fn font_geometry(&self) -> FontGeometry {
        let context = self.widget.pango_context();
        let serial = context.serial();
        if let Some(cached) = self
            .font_geometry
            .borrow()
            .as_ref()
            .filter(|cached| cached.context == context && cached.serial == serial)
        {
            return cached.dimensions;
        }
        let theme = self.theme.borrow();
        let metrics = context.metrics(Some(&theme.font), None);
        let cell_width = font_row_height(metrics.approximate_digit_width());
        let cell_height = font_row_height(metrics.height());
        // GTK draws blank cells with the configured font's space advance
        // and rounds each line's height. The integer grid estimates can
        // differ from those measurements, especially for fractional advances.
        let (space_advance, text_height) = {
            let layout = pango::Layout::new(&context);
            layout.set_font_description(Some(&theme.font));
            layout.set_text(" ");
            let (advance, height) = layout.size();
            (
                if advance > 0 {
                    f64::from(advance) / f64::from(pango::SCALE)
                } else {
                    f64::from(cell_width)
                },
                (f64::from(height) / f64::from(pango::SCALE))
                    .round()
                    .max(1.0) as i32,
            )
        };
        let dimensions = FontGeometry {
            cell_width,
            cell_height,
            space_advance,
            text_height,
        };
        self.font_geometry.replace(Some(CachedFontGeometry {
            serial: context.serial(),
            context,
            dimensions,
        }));
        dimensions
    }

    // Fit before GTK measures the card. Wheel steps splice in new rows,
    // and an append can replace the live tail of a stationary history
    // page with archived paragraphs. In both cases a delayed fit can let
    // fallback fonts expand the card and move the reader's anchor.
    pub(crate) fn requires_immediate_row_fit(&self, next: &HistoryViewport) -> bool {
        next.page.is_some()
            && self.presentation.borrow().as_ref().is_some_and(|shown| {
                !shown.tags.row_fit_tags.borrow().is_empty()
                    && shown.history.as_ref().is_some_and(|before| {
                        if before.layout.ptr_eq(&Arc::downgrade(&next.layout)) {
                            (1..=3).contains(&before.first.abs_diff(next.first))
                        } else {
                            // Once scrollback is full, each new row evicts one
                            // from the front. The layout index changes even
                            // though the source anchor stays on the same text.
                            shown.live.is_some()
                                && before.anchor == next.anchor
                                && shown.rows.len() == next.window.paint_rows()
                        }
                    })
            })
    }

    // Pango fallback scripts can increase a paragraph beyond the terminal's logical
    // row height. Even when all text fits, an embedded editor needs its
    // uncovered separators and status rows to line up with the native grid.
    pub(crate) fn schedule_row_fit(&self, align_overlay_rows: bool, immediate: bool) {
        if !self.widget.is_mapped() || self.widget.buffer().has_selection() {
            return;
        }
        let context = self.widget.pango_context();
        let serial = context.serial();
        let scale = self.widget.scale_factor();
        let same_layout = self
            .row_fit_context
            .borrow()
            .as_ref()
            .is_some_and(|key| key.0 == context && key.1 == serial && key.2 == scale);
        if !same_layout {
            self.reset_row_fit();
            self.row_fit_context
                .replace(Some((context.clone(), serial, scale)));
        }
        if immediate {
            if let Some(source) = self.row_fit_timer.borrow_mut().take() {
                source.remove();
            }
        } else if self.row_fit_timer.borrow().is_some() {
            return;
        }
        // In a frame-clock update even a high-priority idle can run after
        // snapshot. Measure incoming paragraphs synchronously on fitted pages.
        let force = immediate
            && self.presentation.borrow().as_ref().is_some_and(|shown| {
                shown.history.is_some() && shown.buffer == self.widget.buffer()
            });
        let view = self.widget.downgrade();
        let timer = self.row_fit_timer.clone();
        let presentation = Rc::downgrade(&self.presentation);
        let registering_fit = self.registering_row_fit_tag.clone();
        let font = self.font_geometry();
        let cell_height = self.scaled_cell_height(font.cell_height);
        let target = font.fitted_row_height(cell_height, align_overlay_rows);
        // GTK applies the paragraph line-height factor before adding padding.
        let padding = if align_overlay_rows {
            cell_height - font.cell_height
        } else {
            0
        };
        let fit = move || {
            timer.borrow_mut().take();
            let Some(view) = view.upgrade() else { return };
            let current = view.pango_context();
            if current != context || current.serial() != serial || view.scale_factor() != scale {
                return;
            }
            let buffer = view.buffer();
            if buffer.line_count() > 128
                || buffer.has_selection()
                || !view.is_mapped()
                || target <= 0
            {
                return;
            }
            let last = buffer.end_iter();
            let (y, height) = view.line_yrange(&last);
            let viewport = view.visible_rect();
            let bottom = viewport.y().saturating_add(viewport.height());
            if !needs_row_fit(
                align_overlay_rows,
                force,
                y.saturating_add(height),
                target.saturating_mul(buffer.line_count()),
                bottom,
            ) {
                return;
            }
            let Some(present) = presentation.upgrade() else {
                return;
            };
            let table = buffer.tag_table();
            let (gate, row_fit, history_epoch, dense) = {
                let shown = present.borrow();
                let Some(shown) = shown.as_ref().filter(|p| p.buffer == buffer) else {
                    return;
                };
                if table.size() as usize
                    != shown.tags.owned_count() + cursor_animation_tag_count(&buffer, Some(&view))
                {
                    return;
                }
                let history_epoch = if shown.history.is_some() {
                    let Some(epoch) = shown.tags.history_epoch.get() else {
                        return;
                    };
                    if shown.tags.conceal_gate.history_epoch() != Some(epoch) {
                        return;
                    }
                    Some(epoch)
                } else {
                    None
                };
                (
                    shown.tags.conceal_gate.clone(),
                    shown.tags.row_fit_tags.clone(),
                    history_epoch,
                    shown
                        .rows
                        .iter()
                        .map(|row| row.dense.is_some())
                        .collect::<Vec<_>>(),
                )
            };
            let Some(epoch) = gate.text_epoch() else {
                return;
            };
            let still_current = |applied, added| {
                view.buffer() == buffer
                    && view.is_mapped()
                    && !buffer.has_selection()
                    && gate.text_epoch() == Some(epoch)
                    && history_epoch.is_none_or(|before| {
                        PaintTags::after_fits(before, applied, added)
                            .is_some_and(|expected| gate.history_epoch() == Some(expected))
                    })
                    && present.borrow().as_ref().is_some_and(|shown| {
                        shown.buffer == buffer && Rc::ptr_eq(&shown.tags.row_fit_tags, &row_fit)
                    })
            };
            let measure_history =
                history_epoch.is_some() && view.wrap_mode() == gtk4::WrapMode::None;
            let mut changes = Vec::new();
            for n in 0..buffer.line_count() {
                if dense.get(n as usize) == Some(&true) {
                    continue;
                }
                let Some(from) = buffer.iter_at_line(n) else {
                    continue;
                };
                let mut to = from;
                to.forward_to_line_end();
                if to.line() != n || from == to {
                    continue;
                }
                // Retained paragraphs already carry their fitted stride.
                if measure_history && row_fit.borrow().values().any(|tag| from.has_tag(tag)) {
                    continue;
                }
                let text = buffer.text(&from, &to, true);
                if text.is_ascii() {
                    continue;
                }
                // Even on the first, delayed fit, overscan paragraphs can
                // still have no metrics. They become visible as rows above
                // them shrink. Fit them in the same pass as visible text.
                let height = if measure_history {
                    let shown = present.borrow();
                    let Some(height) = shown
                        .as_ref()
                        .and_then(|shown| shown.history_row_height(&view, &text, from, to))
                    else {
                        continue;
                    };
                    height
                } else {
                    view.line_yrange(&from).1
                };
                if height > target && height <= target * 2 {
                    changes.push((height, from.offset(), to.offset()));
                }
            }
            if changes.is_empty() {
                return;
            }
            let mut applied = 0;
            let mut added_tags = 0;
            for (height, start, end) in changes {
                if !still_current(applied, added_tags) {
                    return;
                }
                let existing = row_fit.borrow().get(&(target, height)).cloned();
                let tag = if let Some(tag) = existing {
                    tag
                } else {
                    let tag = gtk4::TextTag::new(None);
                    let factor = (target - padding) as f32 / (height - padding) as f32;
                    tag.set_property("line-height", factor);
                    registering_fit.replace(Some(tag.clone()));
                    let added = gate.owned([0, 0, 0, 0, 1, 0], || table.add(&tag));
                    registering_fit.take();
                    if !added {
                        return;
                    }
                    let same_presentation = present.borrow().as_ref().is_some_and(|shown| {
                        shown.buffer == buffer && Rc::ptr_eq(&shown.tags.row_fit_tags, &row_fit)
                    });
                    if !same_presentation {
                        gate.owned([0, 0, 0, 0, 0, 1], || table.remove(&tag));
                        return;
                    }
                    added_tags += 1;
                    row_fit.borrow_mut().insert((target, height), tag.clone());
                    tag
                };
                // Tag signals may synchronously edit text or replace the shown buffer.
                // Never carry an iterator across an earlier tag signal.
                if !still_current(applied, added_tags) {
                    return;
                }
                let from = buffer.iter_at_offset(start);
                let to = buffer.iter_at_offset(end);
                gate.owned([0, 1, 0, 0, 0, 0], || buffer.apply_tag(&tag, &from, &to));
                applied += 1;
            }
            if let Some(shown) = present.borrow().as_ref().filter(|shown| {
                shown.buffer == buffer && Rc::ptr_eq(&shown.tags.row_fit_tags, &row_fit)
            }) {
                shown.tags.record_fits(applied, added_tags);
            };
        };
        if force {
            fit();
        } else {
            let source = glib::timeout_add_local_once(std::time::Duration::from_millis(45), fit);
            *self.row_fit_timer.borrow_mut() = Some(source);
        }
    }

    pub(crate) fn cell_metrics(&self) -> (i32, i32, i32, i32) {
        let (width, height, _) = self.cell_geometry();
        (MARGIN, MARGIN, width, height)
    }

    /// The GTK text paragraph stride, including the actual configured padding.
    /// Embedded Vim draws a native editing overlay but leaves its status line,
    /// command line and other chrome in the backing GtkTextView.
    pub(crate) fn text_grid_metrics(&self) -> (i32, i32, i32, i32) {
        let font = self.font_geometry();
        let cell_height = self.scaled_cell_height(font.cell_height);
        (
            MARGIN,
            MARGIN,
            font.cell_width,
            font.text_height(cell_height),
        )
    }

    pub(crate) fn row_height(&self) -> f64 {
        f64::from(self.cell_geometry().1)
    }

    pub(crate) fn event_point(&self, event: &gdk::Event) -> Option<(f64, f64)> {
        let (x, y) = event.position()?;
        let native = self.widget.native()?;
        if event.surface() != native.surface() {
            return None;
        }
        let (dx, dy) = native.surface_transform();
        // Match GTK event dispatch for client-side window decorations.
        let native = native.dynamic_cast::<gtk4::Widget>().ok()?;
        let point = (x - dx, y - dy);
        if let Some(affine) = self.widget.compute_transform(&native)?.to_2d() {
            return inverse_affine_point(point, affine);
        }
        // Keep GTK's projection semantics for non-affine 3D transforms.
        native
            .compute_point(
                &self.widget,
                &gtk4::graphene::Point::new(point.0 as f32, point.1 as f32),
            )
            .map(|point| (f64::from(point.x()), f64::from(point.y())))
    }

    pub(crate) fn pixel_viewport(
        &self,
        (rows, columns): (usize, usize),
        installed: (u32, u32),
    ) -> Option<PixelViewport> {
        let font = self.font_geometry();
        let text_height = font.text_height(self.scaled_cell_height(font.cell_height));
        let viewport = self.physical_viewport(
            columns as f64 * font.space_advance,
            rows as f64 * f64::from(text_height),
        )?;
        let (width, height) = viewport.size;
        (installed == (u32::from(width), u32::from(height))).then_some(viewport)
    }

    pub(crate) fn pixel_at(
        &self,
        (x, y): (f64, f64),
        viewport: PixelViewport,
    ) -> Option<(u32, u32)> {
        if !(0.0..f64::from(self.widget.width())).contains(&x)
            || !(0.0..f64::from(self.widget.height())).contains(&y)
        {
            return None;
        }
        let (buffer_x, buffer_y) = self.widget.window_to_buffer_coords(
            gtk4::TextWindowType::Widget,
            x.floor() as i32,
            y.floor() as i32,
        );
        // GTK's buffer y origin already accounts for the top margin.
        viewport.position((
            f64::from(buffer_x) - f64::from(MARGIN) + x.fract(),
            f64::from(buffer_y) + y.fract(),
        ))
    }

    pub(crate) fn cell_at(
        &self,
        (x, y): (f64, f64),
        (rows, columns): (usize, usize),
        clamp: bool,
    ) -> Option<(usize, usize)> {
        let (x, y) = self.widget.window_to_buffer_coords(
            gtk4::TextWindowType::Widget,
            x.floor() as i32,
            y.floor() as i32,
        );
        if let Some((col, row)) = self.text_cell_at(x, y) {
            if row < rows && col < columns {
                return Some((col, row));
            }
        }
        let (width, height, _) = self.cell_geometry();
        let col = (x - MARGIN).div_euclid(width);
        let row = (y - MARGIN).div_euclid(height);
        if clamp {
            Some((
                col.clamp(0, columns as i32 - 1) as usize,
                row.clamp(0, rows as i32 - 1) as usize,
            ))
        } else if (0..columns as i32).contains(&col) && (0..rows as i32).contains(&row) {
            Some((col as usize, row as usize))
        } else {
            None
        }
    }

    pub(crate) fn text_cell_at(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let (iter, _) = self.widget.iter_at_position(x, y)?;
        let row = iter.line() as usize;
        let offset = iter.line_offset();
        let presented = self.presentation.borrow();
        let spans = &presented.as_ref()?.rows.get(row)?.column_spans;
        let mut adjustment = 0;
        for span in spans {
            if offset < span.start {
                break;
            }
            if offset < span.end {
                let area = self.widget.iter_location(&iter);
                let second_half = span.width == 2 && x >= area.x() + area.width() / 2;
                return Some(((span.column + i32::from(second_half)) as usize, row));
            }
            adjustment = span.column + span.width - span.end;
        }
        Some(((offset + adjustment) as usize, row))
    }

    pub(crate) fn attach_preedit(&self, viewport: &gtk4::Overlay) {
        self.preedit.attach(viewport);
    }

    pub(crate) fn present(
        &self,
        frame: &CellFrame,
        margin_gaps: u128,
        history: Option<&HistoryViewport>,
        colors: Option<&(u64, Arc<ColorState>)>,
    ) {
        let previous_screen = self.row_fit_screen.replace(Some(frame.stamp().screen));
        if self.wide_cells.borrow().as_ref().is_some_and(|metrics| {
            previous_screen != Some(frame.stamp().screen)
                || !metrics.matches(&self.widget.pango_context())
        }) {
            // A retained row includes its spacing, so even an otherwise
            // identical publication must be laid out again after a font change.
            self.wide_cells.take();
            self.appearance_changed.set(true);
        }
        let cached_fit = self
            .presentation
            .borrow()
            .as_ref()
            .is_some_and(|shown| !shown.tags.row_fit_tags.borrow().is_empty());
        // Inspect published cells only while we have owned fit tags to retire. A
        // base ASCII cell can still carry a non-ASCII grapheme sidecar.
        let live_ascii = cached_fit
            && history.is_none()
            && frame.rows().iter().enumerate().all(|(row, data)| {
                frame.row_clusters(row).next().is_none()
                    && data.cells.iter().all(|cell| cell.character.is_ascii())
            });
        if previous_screen != Some(frame.stamp().screen) || live_ascii {
            self.reset_row_fit();
        }
        self.widget.clear_rectangle(false);
        if history.is_none()
            && self.presentation.borrow().as_ref().is_some_and(|shown| {
                shown.history.is_none()
                    && shown.buffer == self.screen_buffer
                    && shown.live.as_ref().is_some_and(|(before, gaps)| {
                        before.stamp() == frame.stamp()
                            && before.cursor() == frame.cursor()
                            && before.cursor_blink() == frame.cursor_blink()
                            && *gaps == margin_gaps
                    })
            })
            && self.reverse_video.get() == frame.reverse_video()
            && !self.appearance_changed.get()
            && self.palette_revision.get() == colors.map_or(0, |(revision, _)| *revision)
            && self.find_paint.borrow().is_none()
            && !self.widget.imp().find_highlight.get()
            && !self.find_dirty.get()
            && self.widget.imp().animation.borrow().is_some()
                == (frame.cursor().visible
                    && frame.cursor_blink()
                    && self.cursor_offset.get().is_some())
        {
            let buffer = self.widget.buffer();
            if buffer == self.screen_buffer
                && buffer.line_count() as usize == frame.rows().len()
                && !buffer.has_selection()
                && self
                    .cursor_offset
                    .get()
                    .is_none_or(|offset| buffer.cursor_position() == offset)
            {
                // An identical publication does not restart the cursor's phase.
                return;
            }
        }
        // Output below a stationary cursor does not change its buffer offset.
        // Keep the running timeout and its elapsed phase across such updates.
        let mut keep_animation = history.is_none()
            && !self.find_dirty.get()
            && self.widget.imp().animation.borrow().is_some()
            && self.reverse_video.get() == frame.reverse_video()
            && !self.appearance_changed.get()
            && self.palette_revision.get() == colors.map_or(0, |(revision, _)| *revision)
            && self.find_paint.borrow().is_none()
            && !self.widget.imp().find_highlight.get()
            && self.widget.blink_allowed()
            && self.presentation.borrow().as_ref().is_some_and(|shown| {
                let buffer = self.widget.buffer();
                let row = frame.cursor().paint_position().0;
                shown.history.is_none()
                    && shown.buffer == self.screen_buffer
                    && buffer == shown.buffer
                    && buffer.line_count() as usize == frame.rows().len()
                    && self.cursor_offset.get() == Some(buffer.cursor_position())
                    && shown.live.as_ref().is_some_and(|(before, gaps)| {
                        before.rows().len() == frame.rows().len()
                            && before.cursor() == frame.cursor()
                            && before.cursor_blink() == frame.cursor_blink()
                            && (0..=row).all(|index| {
                                (gaps ^ margin_gaps) & (1 << index) == 0
                                    && before.synthetic_copy_suffix_start(index)
                                        == frame.synthetic_copy_suffix_start(index)
                                    && before.shares_row_paint_with(index, frame, index)
                            })
                    })
                    && buffer.tag_table().size() as usize
                        == shown.tags.owned_count()
                            + usize::from(
                                self.widget
                                    .imp()
                                    .animation
                                    .borrow()
                                    .as_ref()
                                    .is_some_and(|animation| animation.normal.is_some()),
                            )
            });
        if !keep_animation {
            self.widget.clear_cursor_animation();
        }
        let history = match history {
            Some(history) => {
                let Some(page) = &history.page else { return };
                Some((history, page))
            }
            None => None,
        };
        let viewport = ViewportRows {
            frame,
            margin_gaps,
            history,
        };
        self.clear_find();
        let revision = colors.map_or(0, |(revision, _)| *revision);
        let same_palette = self.palette_revision.replace(revision) == revision;
        let configured = self.theme.borrow().clone();
        let theme = PaintTheme {
            configured: &configured,
            dynamic: colors.map(|(_, palette)| palette.as_ref()),
            reverse_video: frame.reverse_video(),
            // Paths and separators following a wide prefix must keep the
            // same column on the primary screen and in scrollback too.
            wide_grid: Some(self),
        };
        self.paint_background(theme.background());
        let mut previous = self.presentation.take();
        let same_reverse =
            self.reverse_video.replace(frame.reverse_video()) == frame.reverse_video();
        let same_configuration = !self.appearance_changed.replace(false) && same_reverse;
        let same_appearance = same_configuration && same_palette;
        let buffer = self.widget.buffer();
        let dense_view =
            (buffer == self.screen_buffer && !buffer.has_selection()).then_some(&self.widget);
        let current = previous
            .take_if(|previous| {
                previous.buffer == buffer
                    && buffer.line_count() as usize == viewport.height()
                    && ((same_appearance && previous.update(viewport, &theme, dense_view))
                        || (same_configuration
                            && !same_palette
                            && self.preedit.is_empty()
                            && previous.recolor(viewport, &theme, dense_view)))
            })
            .unwrap_or_else(|| {
                // GTK's input-method callback can retain line layout across a
                // paint. Editing the mounted buffer lets GTK invalidate it.
                if keep_animation {
                    self.widget.clear_cursor_animation();
                    keep_animation = false;
                }
                buffer.set_text("");
                if let Some(previous) = previous {
                    previous.remove_tags();
                }
                Presentation::new(buffer, viewport, &theme, dense_view)
            });
        let caret = current.rows.iter().enumerate().find_map(|(row, painted)| {
            current
                .buffer
                .iter_at_line_offset(row as i32, painted.cursor?)
        });
        self.cursor_offset
            .set(caret.as_ref().map(gtk4::TextIter::offset));
        let cursor = frame.cursor();
        let stroke = caret.as_ref().and_then(|iter| {
            if history.is_some() || !cursor.visible || cursor.shape == CursorShape::Block {
                return None;
            }
            let (row, column) = cursor.paint_position();
            let cells = &frame.rows()[row].cells;
            // The text iterator and cursor both anchor at the lead of a wide glyph.
            let column = column - usize::from(cells[column].flags.wide_continuation());
            let color = theme
                .cursor()
                .unwrap_or_else(|| Self::style(&theme, &cells[column], None, false).foreground);
            Some(CursorStroke {
                offset: iter.offset(),
                shape: cursor.shape,
                color,
            })
        });
        self.widget.set_cursor_stroke(stroke);
        if let Some(caret) = caret {
            if current.buffer.iter_at_mark(&current.buffer.get_insert()) != caret {
                current.buffer.place_cursor(&caret);
            }
        }
        if keep_animation
            && self
                .widget
                .imp()
                .animation
                .borrow()
                .as_ref()
                .is_none_or(|animation| {
                    Some(animation.offset) != caret.as_ref().map(gtk4::TextIter::offset)
                })
        {
            self.widget.clear_cursor_animation();
            keep_animation = false;
        }
        if !keep_animation && history.is_none() && cursor.visible && frame.cursor_blink() {
            if let Some(iter) = caret {
                let (row, column) = cursor.paint_position();
                let cells = &frame.rows()[row].cells;
                let column = column - usize::from(cells[column].flags.wide_continuation());
                let normal = (cursor.shape == CursorShape::Block).then(|| {
                    let underline = frame
                        .underline_color_runs(row)
                        .iter()
                        .find(|run| {
                            usize::from(run.start) <= column && column < usize::from(run.end)
                        })
                        .map(|run| run.color);
                    let style = Self::style(&theme, &cells[column], underline, false);
                    let tag = native_style_tag(style, None);
                    current
                        .tags
                        .conceal_gate
                        .owned([0, 0, 0, 0, 1, 0], || current.buffer.tag_table().add(&tag));
                    tag
                });
                self.widget.imp().animation.replace(Some(CursorAnimation {
                    buffer: current.buffer.clone(),
                    offset: iter.offset(),
                    characters: frame
                        .cluster_text(row, column)
                        .map_or(1, |text| text.chars().count() as i32),
                    normal,
                }));
            }
        }
        if history.is_some() {
            current
                .tags
                .history_epoch
                .set(current.tags.conceal_gate.history_epoch());
        }
        self.presentation.replace(Some(current));
        // The shared changed-signal flag also rejects animation retention after
        // host text edits between presentations. Owned painting is now complete.
        self.find_dirty.set(false);
        if keep_animation {
            let normal = self
                .widget
                .imp()
                .animation
                .borrow()
                .as_ref()
                .and_then(|animation| animation.normal.clone());
            if let Some(tag) = normal {
                // Newly registered styles below the cursor must not cover its
                // normal glyph during the existing dark phase.
                tag.set_priority(self.screen_buffer.tag_table().size() - 1);
            }
        } else {
            self.widget.sync_cursor_blink();
        }
    }

    pub(crate) fn painted_frame(&self) -> Option<CellFrame> {
        let presentation = self.presentation.borrow();
        let presentation = presentation.as_ref()?;
        if presentation.history.is_some() {
            return None;
        }
        let (frame, _) = presentation.live.as_ref()?;
        Some(frame.clone())
    }

    pub(crate) fn link_at(
        &self,
        x: f64,
        y: f64,
        find_plain: Option<PlainLinkFinder>,
    ) -> Option<PresentedLink> {
        let widget = self.widget.upcast_ref();
        let iter = text_at_point(widget, x, y)?;
        let shown = self.presentation.borrow();
        let shown = shown.as_ref()?;
        let row = shown.rows.get(iter.line() as usize)?;
        link_for_offset(&row.links, iter.line_offset()).or_else(|| {
            plain_link_at(widget, &iter, find_plain?, |line| {
                shown
                    .rows
                    .get(line)
                    .map_or_else(CopyRow::default, |row| row.copy)
            })
        })
    }

    pub(crate) fn reference_text_at(&self, x: f64, y: f64) -> Option<(String, usize)> {
        let widget = self.widget.upcast_ref();
        let click = text_at_point(widget, x, y)?;
        let shown = self.presentation.borrow();
        let buffer = widget.buffer();
        let shown = shown.as_ref().filter(|shown| shown.buffer == buffer)?;
        let line = usize::try_from(click.line()).ok()?;
        if let Some(history) = &shown.history {
            if !retained_reference_line_allowed(&shown.rows, line, history.reference_start_complete)
            {
                return None;
            }
        } else {
            let (frame, _) = shown.live.as_ref()?;
            frame.rows().get(line)?;
            if ambiguous_file_wrap(frame, line) {
                return None;
            }
        }
        reference_text(&buffer, &click, &shown.rows)
    }

    pub(crate) fn blank_tail(&self, row: usize) -> Option<usize> {
        self.presentation
            .borrow()
            .as_ref()?
            .rows
            .get(row)?
            .blank_tail
    }

    pub(crate) fn clear_find(&self) {
        self.clear_find_tags();
        self.widget.set_blink_find_active(false);
    }

    fn clear_find_tags(&self) {
        self.find_dirty.set(true);
        if let Some(painted) = self.find_paint.take() {
            let table = painted.buffer.tag_table();
            for tag in painted.tags.iter().rev() {
                table.remove(tag);
            }
        }
    }

    pub(crate) fn paint_find(
        &self,
        top: usize,
        hits: &Rc<[crate::FindMatch]>,
        current: Option<usize>,
    ) {
        let buffer = self.widget.buffer();
        let bottom = top + buffer.line_count() as usize;
        if let Some(mut painted) = self.find_paint.take() {
            let table = buffer.tag_table();
            let tags = &painted.tags;
            if buffer == self.screen_buffer
                && painted.buffer == buffer
                && painted.top == top
                && Rc::ptr_eq(&painted.hits, hits)
                && !self.find_dirty.get()
                && tags[0].priority() == table.size() - 2
                && tags[1].priority() == table.size() - 1
                && table.lookup("jterm-screen-find-match").as_ref() == Some(&tags[0])
                && table.lookup("jterm-screen-find-current").as_ref() == Some(&tags[1])
            {
                let next = current
                    .and_then(|index| hits.get(index))
                    .and_then(|hit| find_iters(&buffer, top, bottom, hit));
                let range = next
                    .as_ref()
                    .map(|(start, end)| start.offset()..end.offset());
                if range != painted.current {
                    if let Some(old) = painted.current.take() {
                        buffer.remove_tag(
                            &tags[1],
                            &buffer.iter_at_offset(old.start),
                            &buffer.iter_at_offset(old.end),
                        );
                    }
                    // A host can edit text from a synchronous tag signal.
                    // Such an edit invalidates the iterators and the cache.
                    if !self.find_dirty.get() {
                        if let Some((start, end)) = next {
                            buffer.apply_tag(&tags[1], &start, &end);
                        }
                        painted.current = range;
                    }
                }
                self.find_paint.replace(Some(painted));
                return;
            }
            self.find_paint.replace(Some(painted));
        }
        self.clear_find_tags();
        let mut visible = hits
            .iter()
            .enumerate()
            .filter(|(_, hit)| hit.end.row >= top && hit.start.row < bottom)
            .peekable();
        if visible.peek().is_none() {
            self.widget.set_blink_find_active(false);
            return;
        }
        self.widget.set_blink_find_active(true);
        self.find_dirty.set(false);
        let table = buffer.tag_table();
        let tags = [
            gtk4::TextTag::builder()
                .name("jterm-screen-find-match")
                .background("#e5ca75")
                .foreground("#201a00")
                .build(),
            gtk4::TextTag::builder()
                .name("jterm-screen-find-current")
                // Request line-range invalidation. GTK multiplies font scales,
                // so unity preserves the underlying metrics and host scaling.
                .scale(1.0)
                .background("#ffa842")
                .foreground("#201a00")
                .build(),
        ];
        let mut shown = self.presentation.take();
        let mut dense_rows_remain = false;
        if let Some(shown) = shown.as_mut().filter(|shown| shown.buffer == buffer) {
            // Materialize the styles below Find. Later selections can restore
            // their rows while keeping Find and host tags above native ink.
            for row in shown.rows.iter().filter(|row| row.dense.is_some()) {
                for style in &row.tags {
                    shown.tags.materialize(&buffer, style);
                }
            }
            let owned =
                shown.tags.owned_count() + cursor_animation_tag_count(&buffer, Some(&self.widget));
            if table.size() as usize != owned || self.find_dirty.get() {
                shown.restore_dense_styles(0..usize::MAX);
            } else {
                for (_, hit) in visible.clone() {
                    let first = hit.start.row.max(top) - top;
                    let last = hit.end.row.min(bottom - 1) - top;
                    shown.restore_dense_styles(first..last + 1);
                }
                dense_rows_remain = shown.rows.iter().any(|row| row.dense.is_some());
            }
        }
        self.presentation.replace(shown);
        let guard_handlers = dense_rows_remain.then(|| {
            let presentation = Rc::downgrade(&self.presentation);
            let edit_presentation = presentation.clone();
            let tags = tags.clone();
            // The buffer owner can apply either Find tag to additional rows.
            let apply = buffer.connect_apply_tag(move |_, tag, first, last| {
                if tags.contains(tag) {
                    restore_dense_styles(
                        &presentation,
                        first.line() as usize..last.line() as usize + 1,
                    );
                }
            });
            // Expose the native tags before external edits move the ranges.
            let restore_before_edit =
                move || restore_dense_styles(&edit_presentation, 0..usize::MAX);
            let before_insert = restore_before_edit.clone();
            let before_delete = restore_before_edit.clone();
            let before_anchor = restore_before_edit.clone();
            [
                apply,
                buffer.connect_insert_text(move |_, _, _| before_insert()),
                buffer.connect_delete_range(move |_, _, _| before_delete()),
                buffer.connect_insert_child_anchor(move |_, _, _| before_anchor()),
                buffer.connect_insert_paintable(move |_, _, _| restore_before_edit()),
            ]
        });
        let previous = self.registering_find_tags.replace(Some(tags.clone()));
        for tag in &tags {
            table.add(tag);
        }
        self.registering_find_tags.replace(previous);
        tags[0].set_priority(table.size() - 2);
        tags[1].set_priority(table.size() - 1);
        let mut selected = None;
        let watched_buffer = buffer == self.screen_buffer;
        let mut line_cursor: Option<FindLineCursor> = None;
        while let Some((index, hit)) = visible.next() {
            if self.find_dirty.get() {
                break;
            }
            let range = line_cursor
                .as_mut()
                .and_then(|cursor| cursor.advance(hit))
                .or_else(|| find_iters(&buffer, top, bottom, hit));
            let Some((start, mut end)) = range else {
                continue;
            };
            let is_current = Some(index) == current;
            let same_line = hit.start.row == hit.end.row;
            let mut last = hit.end;
            let mut line_end = line_cursor
                .as_ref()
                .filter(|cursor| same_line && cursor.point.row == hit.end.row)
                .and_then(|cursor| cursor.line_end);
            // Touching regular matches on the same line have one GTK tag
            // range. Keep the current match and multiline ranges separate.
            if !is_current && same_line {
                while let Some(&(next_index, next)) = visible.peek() {
                    if Some(next_index) == current
                        || last != next.start
                        || next.start.row != next.end.row
                        || next.end.offset <= next.start.offset
                    {
                        break;
                    }
                    let limit = *line_end.get_or_insert_with(|| find_line_end(end));
                    if next.end.offset > limit {
                        break;
                    }
                    last = next.end;
                    visible.next();
                }
                if last != hit.end {
                    end.forward_chars(last.offset - hit.end.offset);
                }
            }
            // Tag toggles preserve iterator positions. The changed signal
            // stops the next iteration if a host edits text during apply-tag.
            line_cursor = (watched_buffer && same_line).then_some(FindLineCursor {
                point: last,
                iter: end,
                line_end,
            });
            buffer.apply_tag(&tags[0], &start, &end);
            if is_current && !self.find_dirty.get() {
                selected = Some(start.offset()..end.offset());
                buffer.apply_tag(&tags[1], &start, &end);
            }
        }
        self.find_paint.replace(Some(FindPaint {
            buffer,
            top,
            hits: hits.clone(),
            current: selected,
            tags,
            guard_handlers,
        }));
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.widget.imp().rectangle_active.get() || self.widget.buffer().has_selection()
    }
    pub(crate) fn connect_rectangle_changed(&self, callback: impl Fn() + 'static) {
        self.widget
            .imp()
            .rectangle_changed
            .replace(Some(Rc::new(callback)));
    }
    pub(crate) fn cancel_rectangle(&self) {
        self.widget.clear_rectangle(true);
    }
    pub(crate) fn rectangle_dragging(&self) -> bool {
        self.widget.imp().rectangle_dragging.get()
    }
    fn rectangle_point(
        &self,
        (x, y): (f64, f64),
        (rows, columns): (usize, usize),
        clamp: bool,
    ) -> Option<(usize, usize)> {
        let (x, y) = self.widget.window_to_buffer_coords(
            gtk4::TextWindowType::Widget,
            x.floor() as i32,
            y.floor() as i32,
        );
        if let Some((mut column, row)) = self.text_cell_at(x, y) {
            if row < rows {
                if let Some(mut end) = self.widget.buffer().iter_at_line(row as i32) {
                    end.forward_to_line_end();
                    let area = self.widget.iter_location(&end);
                    if x > area.x() {
                        let physical_end = self
                            .presentation
                            .borrow()
                            .as_ref()?
                            .rows
                            .get(row)?
                            .column_spans
                            .last()
                            .map_or(end.line_offset(), |span| {
                                end.line_offset() + span.column + span.width - span.end
                            })
                            .max(0) as usize;
                        let extra = (f64::from(x - area.x())
                            / self.font_geometry().space_advance.max(1.0))
                        .floor() as usize;
                        column = physical_end.saturating_add(extra);
                    }
                }
                if clamp {
                    return Some((column.min(columns), row));
                }
                return (column < columns).then_some((column, row));
            }
        }
        if !clamp {
            return None;
        }
        let (width, height, _) = self.cell_geometry();
        Some((
            (x - MARGIN).div_euclid(width).clamp(0, columns as i32) as usize,
            (y - MARGIN).div_euclid(height).clamp(0, rows as i32 - 1) as usize,
        ))
    }

    pub(crate) fn start_rectangle(&self, point: (f64, f64), columns: usize) -> Result<(), String> {
        self.widget.clear_rectangle(true);
        if self.find_dirty.get() {
            return Err("rectangle presentation was externally edited".into());
        }
        restore_dense_styles(&Rc::downgrade(&self.presentation), 0..usize::MAX);
        let (rows, buffer, lease) = {
            let shown = self.presentation.borrow();
            let shown = shown
                .as_ref()
                .filter(|s| s.buffer == self.widget.buffer())
                .ok_or("rectangle requires a current presentation")?;
            if columns == 0
                || shown.rows.is_empty()
                || shown.rows.iter().any(|r| r.blank_tail.is_none())
            {
                return Err("rectangle source geometry unavailable".into());
            }
            let text =
                shown
                    .buffer
                    .text(&shown.buffer.start_iter(), &shown.buffer.end_iter(), true);
            let original_bytes = text.len().saturating_add(
                shown
                    .rows
                    .iter()
                    .flat_map(|row| row.line_separators.iter())
                    .map(|(_, ch)| ch.len_utf8().saturating_sub(1))
                    .sum::<usize>(),
            );
            if original_bytes > 1024 * 1024 {
                return Err("rectangle snapshot budget exceeded".into());
            }
            let cost = text
                .len()
                .saturating_mul(4)
                .saturating_add(
                    shown
                        .rows
                        .iter()
                        .map(|row| {
                            std::mem::size_of::<RectangleRow>()
                                + row.column_spans.len() * std::mem::size_of::<ColumnSpan>()
                                + row.line_separators.len() * std::mem::size_of::<(usize, char)>()
                        })
                        .sum::<usize>(),
                )
                .saturating_add(4096);
            let lease = rectangle_budget()
                .reserve(cost)
                .ok_or("rectangle process snapshot budget exceeded")?;
            let mut rows = Vec::with_capacity(shown.rows.len());
            for (row, text) in shown.rows.iter().zip(text.split('\n')) {
                let mut characters = Vec::with_capacity(text.chars().count());
                characters.extend(text.chars());
                rows.push(RectangleRow {
                    text: characters,
                    spans: row.column_spans.clone(),
                    copy: row.copy,
                    separators: row.line_separators.clone(),
                });
            }
            if rows.len() != shown.rows.len() {
                return Err("rectangle source rows changed".into());
            }
            (rows, shown.buffer.clone(), lease)
        };
        let (column, row) = self
            .rectangle_point(point, (rows.len(), columns), false)
            .ok_or("rectangle point outside presentation")?;
        let tag = gtk4::TextTag::builder()
            .background_rgba(&gdk::RGBA::new(0.18, 0.4, 0.85, 0.55))
            .build();
        buffer.tag_table().add(&tag);
        let weak = self.widget.downgrade();
        let changed = buffer.connect_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.clear_rectangle(false)
            }
        });
        self.widget
            .imp()
            .rectangle
            .replace(Some(RectangleSelection {
                buffer: buffer.clone(),
                rows,
                anchor: (row, column),
                active: (row, column),
                columns,
                tag,
                changed: Some(changed),
                _lease: lease,
            }));
        self.widget.imp().rectangle_active.set(true);
        self.widget.imp().rectangle_dragging.set(true);
        self.widget.sync_cursor_blink();
        buffer.place_cursor(&buffer.start_iter());
        let callback = self.widget.imp().rectangle_changed.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
        Ok(())
    }
    pub(crate) fn update_rectangle(&self, point: (f64, f64), finish: bool) {
        let bounds = self
            .widget
            .imp()
            .rectangle
            .borrow()
            .as_ref()
            .map(|s| (s.rows.len(), s.columns));
        if let Some(bounds) = bounds {
            if let Some((column, row)) = self.rectangle_point(point, bounds, true) {
                if let Some(selection) = self.widget.imp().rectangle.borrow_mut().as_mut() {
                    selection.active = (row, column);
                    selection.highlight();
                }
            }
        }
        if finish {
            self.widget.imp().rectangle_dragging.set(false);
            if self.widget.rectangle_text().is_none() {
                self.widget.clear_rectangle(false);
            }
        }
        self.widget.queue_draw();
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        selected_text(
            self.widget.upcast_ref(),
            self.presentation.borrow().as_ref(),
        )
    }

    pub(crate) fn show_preedit(&self, text: &str, attributes: pango::AttrList, cursor: i32) {
        if !self.widget.imp().suspended.replace(true) {
            self.widget.sync_cursor_blink();
        }
        let theme = self.theme.borrow();
        attributes.insert_before(pango::AttrFontDesc::new(&theme.font));
        attributes.insert_before(pango::AttrInt::new_underline(pango::Underline::Single));
        let [red, green, blue] = rgb16(theme.background);
        attributes.insert_before(pango::AttrColor::new_background(red, green, blue));
        let [red, green, blue] = rgb16(theme.foreground);
        attributes.insert_before(pango::AttrColor::new_foreground(red, green, blue));
        let ink = theme.foreground;
        drop(theme);
        self.preedit.set(text, &attributes, cursor, ink);
    }

    pub(crate) fn clear_preedit(&self) {
        self.preedit.clear();
        if self.widget.imp().suspended.replace(false) {
            self.widget.sync_cursor_blink();
        }
    }

    pub(crate) fn set_cursor_input_focus(&self, focused: bool) {
        if self.widget.imp().input_focused.replace(focused) != focused {
            self.widget.sync_cursor_blink();
        }
    }

    pub(crate) fn reset_cursor_blink(&self) {
        self.widget.sync_cursor_blink();
    }

    pub(crate) fn input_cursor(&self) -> Option<gdk::Rectangle> {
        let Some(offset) = self.cursor_offset.get() else {
            self.preedit.hide();
            return None;
        };
        let iter = self.widget.buffer().iter_at_offset(offset);
        let area = self.widget.iter_location(&iter);
        let (x, y) =
            self.widget
                .buffer_to_window_coords(gtk4::TextWindowType::Widget, area.x(), area.y());
        let cell = gdk::Rectangle::new(x, y, area.width().max(1), area.height().max(1));
        Some(self.preedit.anchor(&self.widget, cell))
    }

    fn style(
        theme: &PaintTheme<'_>,
        cell: &TerminalCell,
        underline_color: Option<Color>,
        block_cursor: bool,
    ) -> Style {
        let mut foreground = theme.color(cell.foreground, theme.foreground());
        let mut background = theme.color(cell.background, theme.background());
        if cell.flags.dim() && !matches!(cell.foreground, Color::Rgb(..)) {
            foreground = faint_palette_color(foreground);
        }
        if cell.flags.inverse() {
            std::mem::swap(&mut foreground, &mut background);
            foreground.set_alpha(1.0);
        }
        if block_cursor {
            std::mem::swap(&mut foreground, &mut background);
            if let Some(cursor) = theme.configured.cursor {
                foreground = if theme.reverse_video
                    && cursor.background == theme.background()
                    && cursor.foreground == theme.foreground()
                {
                    theme.background()
                } else {
                    cursor.foreground
                };
            } else {
                foreground.set_alpha(1.0);
            }
            if let Some(cursor_color) = theme.cursor() {
                background = cursor_color;
            }
        }
        let concealed = cell.flags.concealed();
        let underline = match (concealed, cell.flags.underline()) {
            (true, _) | (_, UnderlineStyle::None) => pango::Underline::None,
            (false, UnderlineStyle::Double) => pango::Underline::Double,
            (false, UnderlineStyle::Curly) => pango::Underline::Error,
            _ => pango::Underline::Single,
        };
        Style {
            concealed,
            foreground,
            background,
            bold: cell.flags.bold(),
            italic: cell.flags.italic(),
            fixed_space: false,
            letter_spacing: 0,
            underline,
            underline_color: underline_color
                .filter(|_| underline != pango::Underline::None)
                .map(|color| theme.color(color, foreground)),
            strikethrough: !concealed && cell.flags.strikethrough(),
            overline: !concealed && cell.flags.overline(),
        }
    }
}

pub(crate) fn text_at_point(view: &gtk4::TextView, x: f64, y: f64) -> Option<gtk4::TextIter> {
    let (x, y) = view.window_to_buffer_coords(
        gtk4::TextWindowType::Widget,
        x.floor() as i32,
        y.floor() as i32,
    );
    let (iter, _) = view.iter_at_position(x, y)?;
    let area = view.iter_location(&iter);
    (x >= area.x() && y >= area.y() && x < area.x() + area.width() && y < area.y() + area.height())
        .then_some(iter)
}

pub(crate) fn link_for_offset(links: &[PresentedLink], offset: i32) -> Option<PresentedLink> {
    let index = links.partition_point(|link| link.end <= offset);
    links
        .get(index)
        .filter(|link| link.start <= offset)
        .cloned()
}

fn ambiguous_file_wrap(frame: &CellFrame, line: usize) -> bool {
    let rows = frame.rows();
    let first = rows
        .iter()
        .take(line)
        .rposition(|row| !row.wrapped)
        .map_or(0, |row| row + 1);
    // The file parser must not treat either side of an uncertain wrap as a
    // separate candidate. Copying and ordinary link handling keep their own policy.
    rows[first..]
        .windows(2)
        .take_while(|pair| pair[0].wrapped)
        .enumerate()
        .any(|(offset, pair)| {
            let previous = &pair[0];
            let row = first + offset;
            match frame.wrap_margin(row) {
                WrapMargin::Resized => true,
                WrapMargin::Unknown => {
                    previous.cells.last().is_some_and(|cell| {
                        cell.character == ' ' && !cell.flags.wide_continuation()
                    }) && pair[1].cells.first().is_some_and(|cell| cell.flags.wide())
                        && frame.cluster_text(row, previous.cells.len() - 1).is_none()
                }
                WrapMargin::SyntheticGap | WrapMargin::WrittenSpace => false,
            }
        })
}

fn retained_reference_line_allowed(
    rows: &[PresentedRow],
    line: usize,
    reference_start_complete: bool,
) -> bool {
    let first = rows
        .iter()
        .take(line)
        .rposition(|row| !row.copy.wrapped)
        .map_or(0, |row| row + 1);
    if first == 0 && !reference_start_complete {
        return false;
    }
    let Some(tail) = rows
        .get(line..)
        .and_then(|rows| rows.iter().position(|row| !row.copy.wrapped))
    else {
        return false;
    };
    let group = &rows[first..=line + tail];
    !group.iter().any(|row| row.uncertain_reference_boundary)
        && !group.windows(2).any(|pair| {
            pair[0].unproven_reference_margin
                && pair[1]
                    .column_spans
                    .first()
                    .is_some_and(|span| span.column == 0 && span.width == 2)
        })
}

#[cfg(test)]
#[test]
fn retained_file_reference_needs_a_complete_certain_logical_line() {
    let row =
        |wrapped, uncertain_reference_boundary, unproven_reference_margin, wide| PresentedRow {
            conceal_lengths: None,
            native_run_lengths: Box::default(),
            tags: Vec::new(),
            dense: None,
            links: Vec::new(),
            column_spans: if wide {
                vec![ColumnSpan {
                    start: 0,
                    end: 1,
                    column: 0,
                    width: 2,
                }]
            } else {
                Vec::new()
            },
            copy: CopyRow {
                wrapped,
                margin_gap: None,
                suffix_start: None,
            },
            uncertain_reference_boundary,
            unproven_reference_margin,
            line_separators: Vec::new(),
            cursor: None,
            blank_tail: None,
        };
    let rows = [
        row(true, false, false, false),
        row(false, false, false, true),
        row(false, false, false, false),
    ];
    assert!(retained_reference_line_allowed(&rows, 0, true));
    assert!(retained_reference_line_allowed(&rows, 1, true));
    assert!(!retained_reference_line_allowed(&rows, 0, false));
    assert!(!retained_reference_line_allowed(&rows, 1, false));
    assert!(retained_reference_line_allowed(&rows, 2, false));
    assert!(!retained_reference_line_allowed(&rows[..1], 0, true));

    for left in [row(true, true, false, false), row(true, false, true, false)] {
        let group = [left, row(false, false, false, true)];
        assert!(!retained_reference_line_allowed(&group, 0, true));
        assert!(!retained_reference_line_allowed(&group, 1, true));
    }
}

fn reference_text(
    buffer: &gtk4::TextBuffer,
    click: &gtk4::TextIter,
    rows: &[PresentedRow],
) -> Option<(String, usize)> {
    // The document reference parser uses up to eight logical lines for a
    // delimited target. Include that context on both sides of the click.
    const NEIGHBOR_LINES: usize = 7;
    const MAX_CONTEXT_CHARS: i32 = 8192;
    let line = usize::try_from(click.line()).ok()?;
    let row = rows.get(line)?;
    if link_for_offset(&row.links, click.line_offset()).is_some()
        || row.copy.omits(click.line_offset() as usize)
        || click.ends_line()
    {
        return None;
    }
    let first = (0..line)
        .rev()
        .filter(|&index| !rows[index].copy.wrapped)
        .nth(NEIGHBOR_LINES)
        .map_or(0, |boundary| boundary + 1);
    let last = (line..rows.len())
        .filter(|&index| !rows[index].copy.wrapped)
        .nth(NEIGHBOR_LINES)
        .map_or(rows.len(), |boundary| boundary + 1);
    let start = buffer.iter_at_line(first as i32)?;
    let end = buffer
        .iter_at_line(last as i32)
        .unwrap_or_else(|| buffer.end_iter());
    if end.offset() - start.offset() > MAX_CONTEXT_CHARS {
        return None;
    }
    let logical = |raw: &glib::GString| {
        logical_selection(raw, first, 0, |index| {
            let row = &rows[index];
            (row.copy, row.line_separators.as_slice())
        })
    };
    let offset = logical(&buffer.text(&start, click, false)).len();
    let text = logical(&buffer.text(&start, &end, false));
    (offset < text.len()).then_some((text, offset))
}

#[cfg(test)]
#[test]
fn file_reference_rejects_a_wrap_with_unknown_margin_provenance() {
    use jterm_engine::terminal::Terminal;

    for (setup, reference, expected) in [
        ("", "   [x](<./docs/中文手册.md>)", false),
        ("", "   [x](<./docs/中文 手册.md>)", false),
        ("", "  [x](<./docs/中文手册.md>)", false),
        (
            "\x1b[1;20H\x1b[X\x1b[H",
            "   [x](<./docs/中文手册.md>)",
            true,
        ),
        (
            "\x1b[1;20H\x1b[X\x1b[H",
            "   [x](<./docs/中文\r\n手册.md>)",
            false,
        ),
    ] {
        let mut terminal = Terminal::new(4, 20).unwrap();
        terminal.feed(setup.as_bytes()).unwrap();
        terminal.feed(reference.as_bytes()).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(ambiguous_file_wrap(&frame, 0), expected, "{reference:?}");
        assert_eq!(ambiguous_file_wrap(&frame, 1), expected, "{reference:?}");
        assert!(!ambiguous_file_wrap(&frame, 2), "{reference:?}");
    }
}

#[cfg(test)]
#[test]
fn file_reference_requires_a_verified_wrap_after_physical_resize() {
    use jterm_engine::terminal::Terminal;

    for columns in [14, 10] {
        let mut terminal = Terminal::new(4, 12).unwrap();
        terminal.feed(b"`./docs/ABCDef.md`\r\nokay.md").unwrap();
        let original = terminal.frame().unwrap();
        assert!(!ambiguous_file_wrap(&original, 0));
        assert!(!ambiguous_file_wrap(&original, 1));

        terminal.resize(4, columns).unwrap();
        let resized = terminal.frame().unwrap();
        assert_eq!(resized.wrap_margin(0), WrapMargin::Resized);
        assert!(ambiguous_file_wrap(&resized, 0));
        assert!(ambiguous_file_wrap(&resized, 1));
        assert!(!ambiguous_file_wrap(&resized, 2));
    }
}

struct FindLineCursor {
    point: crate::find::FindPoint,
    iter: gtk4::TextIter,
    line_end: Option<i32>,
}

impl FindLineCursor {
    fn advance(&mut self, hit: &crate::FindMatch) -> Option<(gtk4::TextIter, gtk4::TextIter)> {
        let start = hit.start;
        let end = hit.end;
        if self.point.row != start.row
            || start.row != end.row
            || start.offset < self.point.offset
            || end.offset < start.offset
        {
            return None;
        }
        let line_end = *self
            .line_end
            .get_or_insert_with(|| find_line_end(self.iter));
        if end.offset > line_end {
            return None;
        }
        let mut first = self.iter;
        first.forward_chars(start.offset - self.point.offset);
        let mut last = first;
        last.forward_chars(end.offset - start.offset);
        Some((first, last))
    }
}

fn find_line_end(mut position: gtk4::TextIter) -> i32 {
    if !position.ends_line() {
        position.forward_to_line_end();
    }
    position.line_offset()
}

fn find_iters(
    buffer: &gtk4::TextBuffer,
    top: usize,
    bottom: usize,
    hit: &crate::FindMatch,
) -> Option<(gtk4::TextIter, gtk4::TextIter)> {
    if hit.end.row < top || hit.start.row >= bottom {
        return None;
    }
    let start = if hit.start.row < top {
        buffer.start_iter()
    } else {
        buffer.iter_at_line_offset((hit.start.row - top) as i32, hit.start.offset)?
    };
    let end = if hit.end.row >= bottom {
        buffer.end_iter()
    } else {
        buffer.iter_at_line_offset((hit.end.row - top) as i32, hit.end.offset)?
    };
    Some((start, end))
}

fn plain_link_at(
    view: &gtk4::TextView,
    click: &gtk4::TextIter,
    find_plain: PlainLinkFinder,
    copy_row: impl Fn(usize) -> CopyRow,
) -> Option<PresentedLink> {
    logical_span_at(view, click, find_plain, copy_row, PresentedLink::text_span)
}

fn wrapped_word_at(
    view: &gtk4::TextView,
    location: &gtk4::TextIter,
) -> Option<(gtk4::TextIter, gtk4::TextIter)> {
    let live = live_selection(view)?;
    let borrowed = live.try_borrow().ok()?;
    let shown = borrowed.as_ref()?;
    let buffer = view.buffer();
    if shown.buffer != buffer || location.buffer() != buffer {
        return None;
    }
    let line = usize::try_from(location.line()).ok()?;
    let rows = &shown.rows;
    if !rows.get(line)?.copy.wrapped && (line == 0 || !rows[line - 1].copy.wrapped) {
        return None;
    }
    logical_span_at(
        view,
        location,
        |text, byte| {
            jterm_engine::selection::word_byte_range(text.strip_suffix('\n').unwrap_or(text), byte)
        },
        |row| rows.get(row).map_or_else(CopyRow::default, |row| row.copy),
        |start, end, _| (buffer.iter_at_offset(start), buffer.iter_at_offset(end)),
    )
}

/// Map a UTF-8 range on a logical line back to GTK's physical character
/// offsets. Link detection and word selection share the exact wrap evidence.
fn logical_span_at<T>(
    view: &gtk4::TextView,
    click: &gtk4::TextIter,
    find_plain: fn(&str, usize) -> Option<Range<usize>>,
    copy_row: impl Fn(usize) -> CopyRow,
    finish: impl FnOnce(i32, i32, &str) -> T,
) -> Option<T> {
    let buffer = view.buffer();
    let mut first = click.line();
    let mut last = first;
    while first > 0 && copy_row((first - 1) as usize).wrapped {
        first -= 1;
    }
    while last + 1 < buffer.line_count() && copy_row(last as usize).wrapped {
        last += 1;
    }
    let start = buffer.iter_at_line(first)?;
    let end = buffer
        .iter_at_line(last + 1)
        .unwrap_or_else(|| buffer.end_iter());
    // Bound work on a long wrapped logical line before copying its text.
    if end.offset() - start.offset() > 8192 {
        return None;
    }
    let raw = buffer.text(&start, &end, false);
    if first == last
        && copy_row(first as usize).margin_gap.is_none()
        && copy_row(first as usize).suffix_start.is_none()
        && raw.is_ascii()
        && raw.len() == (end.offset() - start.offset()) as usize
    {
        let click = usize::try_from(click.offset() - start.offset()).ok()?;
        if click >= raw.len() {
            return None;
        }
        let target = find_plain(&raw, click)?;
        if !target.contains(&click) {
            return None;
        }
        let text = raw.get(target.clone())?;
        return Some(finish(
            start.offset() + target.start as i32,
            start.offset() + target.end as i32,
            text,
        ));
    }
    let mut text = String::with_capacity(raw.len());
    let mut positions = Vec::new();
    let mut logical_click = None;
    let mut row = first as usize;
    let mut metadata = copy_row(row);
    let mut offset = 0;
    for (index, character) in raw.chars().enumerate() {
        let absolute = start.offset() + index as i32;
        let omit = if character == '\n' {
            let wrapped = metadata.wrapped;
            row += 1;
            metadata = copy_row(row);
            offset = 0;
            wrapped
        } else {
            let gap = metadata.omits(offset);
            offset += 1;
            gap
        };
        if omit {
            continue;
        }
        if absolute == click.offset() {
            logical_click = Some(text.len());
        }
        positions.push((text.len(), absolute));
        text.push(character);
    }
    positions.push((text.len(), end.offset()));
    let click = logical_click?;
    let target = find_plain(&text, click)?;
    if !target.contains(&click) {
        return None;
    }
    let position = |byte| {
        let index = positions
            .binary_search_by_key(&byte, |&(byte, _)| byte)
            .ok()?;
        Some(positions[index].1)
    };
    Some(finish(
        position(target.start)?,
        position(target.end)?,
        text.get(target)?,
    ))
}

fn selected_text(view: &gtk4::TextView, shown: Option<&Presentation>) -> Option<String> {
    let buffer = view.buffer();
    if shown.is_some_and(|shown| shown.buffer == buffer) {
        if let Some(rectangle) = view
            .downcast_ref::<CursorTextView>()
            .and_then(CursorTextView::rectangle_text)
        {
            return Some(rectangle);
        }
    }
    let (start, end) = buffer.selection_bounds()?;
    let selected = buffer.text(&start, &end, true);
    let shown = shown.filter(|shown| shown.buffer == buffer);
    let rows = shown.map_or(&[][..], |shown| shown.rows.as_slice());
    let live = shown
        .filter(|shown| shown.history.is_none())
        .and_then(|shown| shown.live.as_ref());
    let first_row = start.line() as usize;
    let first_offset = start.line_offset() as usize;
    let last_row = end.line() as usize;
    // xterm's selection at the first certified alternate resize pad owns
    // one leading space. Starting before or deeper in that suffix does not.
    // Keep the rule in the live linear copy entry, not in row/rectangle
    // metadata shared by link extraction and other copy consumers.
    let starts_at_alternate_boundary = selected.starts_with(' ')
        && live
            .filter(|(frame, _)| frame.stamp().screen == jterm_engine::frame::Screen::Alternate)
            .and_then(|(frame, _)| frame.synthetic_copy_suffix_start(first_row))
            .zip(rows.get(first_row))
            .is_some_and(|(column, row)| {
                row.copy.wrapped
                    && row.copy.suffix_start == Some(first_offset)
                    && row.character_offset(column) as usize == first_offset
            });
    let mut copied = logical_selection(&selected, first_row, first_offset, |index| {
        let Some(row) = rows.get(index) else {
            return (CopyRow::default(), &[][..]);
        };
        let mut copy = row.copy;
        if let Some(cutoff) = live
            .filter(|_| index < last_row)
            .and_then(|(frame, gaps)| {
                RowSource::Live(frame, index, *gaps).linear_colored_erase_end()
            })
            .map(|column| row.character_offset(column) as usize)
            .filter(|&cutoff| index != first_row || first_offset < cutoff)
        {
            copy.suffix_start = Some(copy.suffix_start.map_or(cutoff, |old| old.min(cutoff)));
        }
        (copy, row.line_separators.as_slice())
    });
    if starts_at_alternate_boundary {
        copied.insert(0, ' ');
    }
    Some(copied)
}

fn logical_selection<'a>(
    selected: &str,
    first_row: usize,
    first_offset: usize,
    copy_row: impl Fn(usize) -> (CopyRow, &'a [(usize, char)]),
) -> String {
    let mut text = String::with_capacity(selected.len());
    for (index, physical_row) in selected.split_inclusive('\n').enumerate() {
        let (row, separators) = copy_row(first_row + index);
        let physical_row = if row.wrapped {
            physical_row.strip_suffix('\n').unwrap_or(physical_row)
        } else {
            physical_row
        };
        let start = if index == 0 { first_offset } else { 0 };
        if !separators.is_empty() || row.suffix_start.is_some() {
            let first = separators.partition_point(|&(column, _)| column < start);
            let mut separators = separators[first..].iter().peekable();
            for (index, displayed) in physical_row.chars().enumerate() {
                let column = start + index;
                let character = separators
                    .next_if(|&&(offset, _)| offset == column)
                    .map_or(displayed, |&(_, character)| character);
                if !row.omits(column) || character != ' ' {
                    text.push(character);
                }
            }
            continue;
        }
        let gap = row
            .margin_gap
            .and_then(|column| column.checked_sub(start))
            .and_then(|offset| physical_row.char_indices().nth(offset))
            .filter(|&(_, character)| character == ' ');
        if let Some((offset, _)) = gap {
            text.push_str(&physical_row[..offset]);
            text.push_str(&physical_row[offset + 1..]);
        } else {
            text.push_str(physical_row);
        }
    }
    text
}

#[cfg(test)]
#[test]
fn copy_omits_only_proven_resized_suffix_with_display_offsets() {
    let metadata = |row| {
        (
            CopyRow {
                wrapped: row == 0,
                margin_gap: None,
                suffix_start: (row == 0).then_some(4),
            },
            &[][..],
        )
    };
    assert_eq!(
        logical_selection("中abc     \nde", 0, 0, metadata),
        "中abcde"
    );
    assert_eq!(logical_selection("c     \nde", 0, 3, metadata), "cde");
    assert_eq!(logical_selection("    ", 0, 5, metadata), "");
    assert_eq!(
        logical_selection("中abc     \nde", 0, 0, |_| (
            CopyRow {
                wrapped: true,
                ..CopyRow::default()
            },
            &[]
        )),
        "中abc     de"
    );
    // GTK substitutes these two separators with spaces for physical layout.
    // Their restored characters are retained before the known padding suffix.
    assert_eq!(
        logical_selection("x      \ny", 0, 0, |row| (
            CopyRow {
                wrapped: row == 0,
                margin_gap: None,
                suffix_start: (row == 0).then_some(2)
            },
            if row == 0 {
                &[(1, '\u{2028}')][..]
            } else {
                &[][..]
            },
        )),
        "x\u{2028}y"
    );
}

#[cfg(test)]
#[test]
fn copy_joins_soft_wraps_and_keeps_explicit_newlines_and_spaces() {
    let selected = "👩‍💻- \n  continuation\nnext";
    assert_eq!(
        logical_selection(selected, 1, 4, |row| {
            (
                CopyRow {
                    wrapped: row == 1,
                    margin_gap: None,
                    suffix_start: None,
                },
                &[],
            )
        }),
        "👩‍💻-   continuation\nnext"
    );
    assert_eq!(
        logical_selection(selected, 1, 4, |row| {
            (
                CopyRow {
                    wrapped: row == 1,
                    margin_gap: (row == 1).then_some(8),
                    suffix_start: None,
                },
                &[],
            )
        }),
        "👩‍💻-  continuation\nnext"
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn mixed_width_rows_keep_terminal_font_for_column_padding() {
    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("DejaVu Sans Mono 11"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .default_width(700)
        .default_height(200)
        .child(&view.widget)
        .build();
    window.present();

    let gap = " ".repeat(24);
    let reference = format!("50 Hz AB{gap}SONIC");
    let mixed = format!("50 Hz 回放{gap}SONIC");
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 60).unwrap();
    terminal
        .feed(format!("\x1b[?25l\x1b[1m{reference}\r\n{mixed}\x1b[0m").as_bytes())
        .unwrap();
    let present = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        while glib::MainContext::default().iteration(false) {}
    };
    let assert_padding = |reference_row, mixed_row| {
        let buffer = view.widget.buffer();
        let first_space = "50 Hz 回放".chars().count() as i32;
        let after_gap = first_space + gap.len() as i32;
        let gap_width = |row| {
            let x = |offset| {
                let at = buffer.iter_at_line_offset(row, offset).unwrap();
                view.widget.iter_location(&at).x()
            };
            x(after_gap) - x(first_space)
        };
        assert!((gap_width(mixed_row) - gap_width(reference_row)).abs() <= 1);
        let start = buffer.iter_at_line(mixed_row).unwrap();
        let mut end = start;
        end.forward_to_line_end();
        assert_eq!(buffer.text(&start, &end, true).trim_end(), mixed);
    };

    present(&terminal);
    assert_padding(0, 1);
    terminal
        .feed(format!("\x1b[1;1H\x1b[2K\x1b[1m{mixed}\x1b[0m").as_bytes())
        .unwrap();
    terminal
        .feed(format!("\x1b[2;1H\x1b[2K\x1b[1m{reference}\x1b[0m").as_bytes())
        .unwrap();
    present(&terminal);
    assert_padding(1, 0);
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn live_update_preserves_unchanged_buffer_rows_and_moves_the_caret() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 18).unwrap();
    terminal.enable_grapheme_clusters();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    terminal
        .feed(b"stable\x1b[2;1Hbefore\x1b[3;1Hcaret")
        .unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    let first = view.widget.buffer();
    let window = gtk4::Window::builder()
        .default_width(420)
        .default_height(260)
        .child(&view.widget)
        .build();
    window.present();
    view.widget.grab_focus();
    let context = gtk4::glib::MainContext::default();
    while context.iteration(false) {}
    let viewport = view.physical_viewport(60.0, 80.0).unwrap();
    let first_cell = view.widget.iter_location(&first.start_iter());
    let (x, y) = view.widget.buffer_to_window_coords(
        gtk4::TextWindowType::Widget,
        first_cell.x(),
        first_cell.y(),
    );
    let origin = (f64::from(x), f64::from(y));
    assert_eq!(view.pixel_at(origin, viewport), Some((0, 0)));
    assert_eq!(view.pixel_at((origin.0, origin.1 - 1.0), viewport), None);
    let unchanged_tags = first.start_iter().tags();
    let initial = first.text(&first.start_iter(), &first.end_iter(), true);
    assert_eq!(initial.lines().next().unwrap().trim_end(), "stable");
    assert!(initial.lines().nth(1).unwrap().starts_with("before"));

    terminal
        .feed("\x1b[2;1H\x1b[2Ke\u{301} 👩‍💻".as_bytes())
        .unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    let edited = view.widget.buffer();
    let text = edited.text(&edited.start_iter(), &edited.end_iter(), true);
    assert_eq!(edited, first);
    assert_eq!(edited.start_iter().tags(), unchanged_tags);
    assert!(text.lines().nth(1).unwrap().starts_with("e\u{301} 👩‍💻"));
    assert!(text.lines().nth(2).unwrap().starts_with("caret"));
    let caret = edited.iter_at_mark(&edited.get_insert());
    assert_eq!((caret.line(), caret.line_offset()), (1, 6));

    let scratch_storage = || {
        let shown = view.presentation.borrow();
        let scratch = &shown.as_ref().unwrap().scratch;
        assert!(scratch.targets.is_empty());
        (
            scratch.text.as_ptr(),
            scratch.text.capacity(),
            scratch.run_lengths.as_ptr(),
            scratch.run_lengths.capacity(),
        )
    };
    let warmed = scratch_storage();
    assert!(warmed.1 > 0 && warmed.3 > 0);
    terminal
        .feed("\x1b[2;1H\x1b[2Ka\u{301} 👩‍💻".as_bytes())
        .unwrap();
    let frame = terminal.frame().unwrap();
    view.present(&frame, terminal.live_margin_gaps(), None, None);
    assert_eq!(scratch_storage(), warmed);
    assert!(edited
        .text(&edited.start_iter(), &edited.end_iter(), true)
        .lines()
        .nth(1)
        .unwrap()
        .starts_with("a\u{301} 👩‍💻"));
    view.present(&frame, terminal.live_margin_gaps(), None, None);
    assert_eq!(scratch_storage(), warmed);

    terminal
        .feed(b"\x1b[6 q\x1b[4;1Habcdefghijklmnopqr\x1b[4;1H")
        .unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    let inserted_chars = Rc::new(Cell::new(0));
    let deleted_chars = Rc::new(Cell::new(0));
    first.connect_insert_text({
        let count = inserted_chars.clone();
        move |_, _, text| count.set(count.get() + text.chars().count())
    });
    first.connect_delete_range({
        let count = deleted_chars.clone();
        move |_, start, end| count.set(count.get() + (end.offset() - start.offset()) as usize)
    });
    let edits = || (inserted_chars.get(), deleted_chars.get());
    let reset_edits = || {
        inserted_chars.set(0);
        deleted_chars.set(0);
    };
    terminal.feed(b"\x1b[4;10HX").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert_eq!(edits(), (1, 1));
    assert_eq!(view.blank_tail(3), Some(18));
    let caret = first.iter_at_mark(&first.get_insert());
    assert_eq!((caret.line(), caret.line_offset()), (3, 10));
    reset_edits();
    terminal.feed(b"\x1b[4;11H\x1b[31mY\x1b[0m").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert_eq!(edits(), (18, 18), "a style edit repaints the complete row");
    reset_edits();
    terminal.feed("\x1b[4;12He\u{301}".as_bytes()).unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    // The red Y still precedes the edited cell. Only the old scalar
    // is replaced, and both new scalars inherit the trailing style.
    assert_eq!(edits(), (2, 1));
    let at = |offset| first.iter_at_line_offset(3, offset).unwrap();
    assert_eq!(
        first.text(&at(0), &first.end_iter(), true).as_str(),
        "abcdefghiXYe\u{301}mnopqr"
    );
    assert_ne!(at(10).tags(), at(11).tags());
    assert_eq!(at(11).tags(), at(12).tags());
    assert_eq!(at(12).tags(), at(13).tags());
    let caret = first.iter_at_mark(&first.get_insert());
    assert_eq!((caret.line(), caret.line_offset()), (3, 13));
    terminal
        .feed(b"\x1b[4;1Habcdefghijklmnopqr\x1b[4;1H")
        .unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    let mut changed = first.iter_at_line(3).unwrap();
    let mut changed_end = changed;
    changed_end.forward_char();
    first.delete(&mut changed, &mut changed_end);
    first.insert(&mut changed, "Z");
    reset_edits();
    terminal.feed(b"\x1b[4;10HW").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert_eq!(
        edits(),
        (18, 18),
        "host-edited text needs a full-row repair"
    );
    assert!(first
        .text(&first.iter_at_line(3).unwrap(), &first.end_iter(), true)
        .starts_with("abcdefghiWklmnopqr"));

    // Place the marker explicitly. The alternate-screen switch preserves the row.
    terminal.feed(b"\x1b[?1049h\x1b[Hother").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    while context.iteration(false) {}
    assert_eq!(view.widget.buffer(), first);
    let alternate = first.text(&first.start_iter(), &first.end_iter(), true);
    assert!(alternate.lines().next().unwrap().starts_with("other"));

    terminal.feed(b"\x1b[?1049l").unwrap();
    terminal.resize(6, 16).unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    while context.iteration(false) {}
    assert_eq!(view.widget.buffer(), first);
    assert_eq!(first.line_count(), 6);
    let primary = first.text(&first.start_iter(), &first.end_iter(), true);
    assert!(primary.lines().next().unwrap().starts_with("stable"));
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn literal_unicode_separators_preserve_terminal_rows_and_copy_text() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 12).unwrap();
    terminal.enable_grapheme_clusters();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let paint = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
    };
    terminal
        .feed("A\u{2029}B\u{2028}C\r\nkeep\r\nthird".as_bytes())
        .unwrap();
    paint(&terminal);
    let buffer = view.widget.buffer();
    assert_eq!(buffer.line_count(), 4);
    assert!(buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .starts_with("A B C"));
    let select = |line, start, expected| {
        buffer.select_range(
            &buffer.iter_at_line_offset(line, start).unwrap(),
            &buffer.iter_at_line_offset(line, 5).unwrap(),
        );
        let text = terminal_view_selection(view.widget.upcast_ref());
        buffer.place_cursor(&buffer.start_iter());
        assert_eq!(text.as_deref(), Some(expected));
    };
    select(0, 1, "\u{2029}B\u{2028}C");
    select(0, 3, "\u{2028}C");
    terminal.feed(b"\x1b[2;1H!").unwrap();
    paint(&terminal);
    assert_eq!(buffer.iter_at_line(1).unwrap().char(), '!');
    assert_eq!(buffer.line_count(), 4);
    terminal.feed(b"\x1b[T").unwrap();
    paint(&terminal);
    assert_eq!(buffer.line_count(), 4);
    select(1, 1, "\u{2029}B\u{2028}C");
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn live_styles_share_tags_and_release_unused_colors() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 20).unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let paint = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
    };
    terminal
        .feed(b"\x1b[?25l\x1b[31mfirst\r\nsecond\x1b[0m")
        .unwrap();
    paint(&terminal);
    let buffer = view.widget.buffer();
    let table = buffer.tag_table();
    let foreground_tag = |row| {
        buffer
            .iter_at_line(row)
            .unwrap()
            .tags()
            .into_iter()
            .find(|tag| tag.foreground_rgba().is_some())
            .unwrap()
    };
    let red = foreground_tag(0);
    assert_eq!(red, foreground_tag(1));
    let initial_count = table.size();
    let added = Rc::new(Cell::new(0));
    let removed = Rc::new(Cell::new(0));
    table.connect_tag_added({
        let count = added.clone();
        move |_, _| count.set(count.get() + 1)
    });
    table.connect_tag_removed({
        let count = removed.clone();
        move |_, _| count.set(count.get() + 1)
    });
    terminal.feed(b"\x1b[1;1H\x1b[31mX\x1b[0m").unwrap();
    paint(&terminal);
    assert_eq!(red, foreground_tag(0));
    assert_eq!((added.get(), removed.get()), (0, 0));

    terminal
        .feed(b"\x1b[2;1H\x1b[2K\x1b[34mblue before swap\x1b[0m")
        .unwrap();
    paint(&terminal);
    let blue = foreground_tag(1);
    added.set(0);
    removed.set(0);
    terminal
        .feed(b"\x1b[1;1H\x1b[2K\x1b[34mblue after swap\x1b[0m\x1b[2;1H\x1b[2K\x1b[31mred after swap\x1b[0m")
        .unwrap();
    paint(&terminal);
    assert_eq!(foreground_tag(0), blue);
    assert_eq!(foreground_tag(1), red);
    assert_eq!((added.get(), removed.get()), (0, 0));

    terminal
        .feed(b"\x1b[1;1H\x1b[2K\x1b[34mblue\x1b[0m")
        .unwrap();
    paint(&terminal);
    assert_eq!(red, foreground_tag(1));
    assert_eq!(table.size(), initial_count + 1);
    terminal
        .feed(b"\x1b[2;1H\x1b[2K\x1b[34malso blue\x1b[0m")
        .unwrap();
    paint(&terminal);
    assert_eq!(foreground_tag(0), foreground_tag(1));
    assert_eq!(table.size(), initial_count);
    assert_eq!(removed.get(), 1);

    for red_component in 0..64 {
        terminal
            .feed(format!("\x1b[1;1H\x1b[2K\x1b[38;2;{red_component};12;17mX\x1b[0m").as_bytes())
            .unwrap();
        paint(&terminal);
        assert_eq!(table.size(), initial_count + 1);
    }
    view.clear();
    assert_eq!(table.size(), 0);
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn opaque_terminal_paper_supplies_matching_cell_backgrounds() {
    gtk4::init().expect("GTK display");
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let view = TerminalView::new(theme.clone());
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 8).unwrap();
    terminal
        .feed(b"\x1b[?25la\x1b[48;2;18;22;22mb\x1b[0;7mc\x1b[0;48;2;0;0;0md")
        .unwrap();
    let frame = terminal.frame().unwrap();
    let paint = || view.present(&frame, terminal.live_margin_gaps(), None, None);
    let backgrounds = || {
        std::array::from_fn(|offset| {
            view.widget
                .buffer()
                .iter_at_offset(offset as i32)
                .tags()
                .iter()
                .find(|tag| tag.is_background_set())
                .and_then(TextTagExt::background_rgba)
        })
    };

    let styled = Some(rgba(18, 22, 22));
    let inverse = Some(gdk::RGBA::WHITE);
    let black = Some(gdk::RGBA::BLACK);
    paint();
    assert_eq!(backgrounds(), [None, styled, inverse, None]);

    let mut theme = theme;
    theme.background.set_alpha(0.5);
    let translucent = Some(theme.background);
    view.set_theme(theme);
    paint();
    assert_eq!(backgrounds(), [translucent, styled, inverse, black]);
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn scrolling_keeps_existing_text_tags_and_moves_copy_and_caret_metadata() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(7, 12).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal.enable_hyperlinks(|_, _| true);
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let view = TerminalView::new(theme.clone());
    let window = gtk4::Window::builder().child(&view.widget).build();
    window.present();
    terminal
        .feed(
            concat!(
                "discard\r\n12345678901界Z\r\n",
                "\x1b]8;;https://example.test/moved\x07\x1b[4;58;5;33me\u{301}界link",
                "\x1b[0m\x1b]8;;\x07\r\nfour\r\nfive\r\nsix",
            )
            .as_bytes(),
        )
        .unwrap();
    let present = |view: &TerminalView, terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
    };
    present(&view, &terminal);
    let buffer = view.widget.buffer();
    let stable = buffer.iter_at_line(1).unwrap().tags();
    let link_tags = buffer.iter_at_line(3).unwrap().tags();
    terminal.feed(b"\x1b[S\x1b[7;1H\x1b[31mnew\x1b[0m").unwrap();
    present(&view, &terminal);
    assert_eq!(view.widget.buffer(), buffer);
    assert_eq!(buffer.line_count(), 7);
    assert_eq!(buffer.start_iter().tags(), stable);
    assert_eq!(buffer.iter_at_line(2).unwrap().tags(), link_tags);
    let caret = buffer.iter_at_mark(&buffer.get_insert());
    assert_eq!((caret.line(), caret.line_offset()), (6, 3));
    let retained = view.presentation.borrow();
    let moved = &retained.as_ref().unwrap().rows[2];
    assert_eq!(moved.column_spans.len(), 2);
    assert_eq!(moved.links[0].target.as_ref(), "https://example.test/moved");
    drop(retained);
    while glib::MainContext::default().iteration(false) {}
    fn explicit_link_precedes_detector(_: &str, _: usize) -> Option<Range<usize>> {
        panic!("OSC 8 labels must not invoke the plain-text detector");
    }
    let link = view.widget.iter_location(&buffer.iter_at_line(2).unwrap());
    let (x, y) = view.widget.buffer_to_window_coords(
        gtk4::TextWindowType::Widget,
        link.x() + 1,
        link.y() + link.height() / 2,
    );
    assert_eq!(
        view.link_at(
            f64::from(x),
            f64::from(y),
            Some(explicit_link_precedes_detector)
        )
        .unwrap()
        .target
        .as_ref(),
        "https://example.test/moved"
    );

    buffer.select_range(
        &buffer.iter_at_line_offset(0, 2).unwrap(),
        &buffer.iter_at_line_offset(1, 2).unwrap(),
    );
    assert_eq!(view.selected_text().as_deref(), Some("345678901界Z"));
    buffer.place_cursor(&caret);

    // Keep rows above and below an edited region while moving its survivors.
    terminal
        .feed(b"\x1b[3;6r\x1b[T\x1b[3;1H\x1b[34mreplacement\x1b[0m")
        .unwrap();
    present(&view, &terminal);
    let reference = TerminalView::new(theme);
    let expected = reference.widget.buffer();
    let rebuild_insertions = Rc::new(Cell::new(0));
    expected.connect_insert_text({
        let count = rebuild_insertions.clone();
        move |_, _, _| count.set(count.get() + 1)
    });
    present(&reference, &terminal);
    assert_eq!(rebuild_insertions.get(), 1);
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
        expected.text(&expected.start_iter(), &expected.end_iter(), true)
    );
    let styles = |tags: Vec<gtk4::TextTag>| {
        tags.iter()
            .map(|tag| {
                (
                    tag.foreground_rgba(),
                    tag.background_rgba(),
                    tag.underline(),
                    tag.underline_rgba(),
                    tag.weight(),
                    tag.style(),
                    tag.is_strikethrough(),
                )
            })
            .collect::<Vec<_>>()
    };
    for offset in 0..buffer.char_count() {
        assert_eq!(
            styles(buffer.iter_at_offset(offset).tags()),
            styles(expected.iter_at_offset(offset).tags()),
            "character {offset}"
        );
    }

    let insertions = Rc::new(Cell::new(0));
    buffer.connect_insert_text({
        let count = insertions.clone();
        move |_, _, _| count.set(count.get() + 1)
    });
    // Each gap, including its boundary newline, needs a single insertion.
    // Scrolling up also repaints the non-adjacent cursor row.
    for (direction, expected_insertions, first_new) in [(b'S', 2, 5), (b'T', 1, 0)] {
        let mut seed = String::from("\x1b[r\x1b[?25h\x1b[2 q");
        for row in 0..7 {
            use std::fmt::Write;
            write!(seed, "\x1b[{};1H\x1b[0m\x1b[2Kretained-{row}", row + 1).unwrap();
        }
        seed.push_str("\x1b[1;1H");
        terminal.feed(seed.as_bytes()).unwrap();
        present(&view, &terminal);
        insertions.set(0);
        let mut scroll = format!("\x1b[2{}", char::from(direction));
        for row in first_new..first_new + 2 {
            use std::fmt::Write;
            write!(scroll, "\x1b[{};1H\x1b[0;35m\x1b[2K猫e\u{301}", row + 1).unwrap();
        }
        scroll.push_str("\x1b[0m\x1b[1;1H");
        terminal.feed(scroll.as_bytes()).unwrap();
        present(&view, &terminal);
        assert_eq!(
            insertions.get(),
            expected_insertions,
            "multirow direction {}",
            char::from(direction)
        );
        let rebuilt = TerminalView::new(reference.theme());
        present(&rebuilt, &terminal);
        let expected = rebuilt.widget.buffer();
        assert_eq!(buffer.line_count(), 7);
        assert_eq!(
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
            expected.text(&expected.start_iter(), &expected.end_iter(), true)
        );
        for offset in 0..buffer.char_count() {
            if buffer.iter_at_offset(offset).char() == '\n' {
                continue;
            }
            assert_eq!(
                styles(buffer.iter_at_offset(offset).tags()),
                styles(expected.iter_at_offset(offset).tags()),
                "batched character {offset}"
            );
        }
        let rebuilt_window = gtk4::Window::builder()
            .decorated(false)
            .default_width(view.widget.width())
            .default_height(view.widget.height())
            .child(&rebuilt.widget)
            .build();
        rebuilt_window.present();
        let left_painted = Rc::new(Cell::new(false));
        let right_painted = Rc::new(Cell::new(false));
        let left_clock = view.widget.frame_clock().unwrap();
        let right_clock = rebuilt.widget.frame_clock().unwrap();
        let left_tick = left_clock.connect_after_paint({
            let done = left_painted.clone();
            move |_| done.set(true)
        });
        let right_tick = right_clock.connect_after_paint({
            let done = right_painted.clone();
            move |_| done.set(true)
        });
        view.widget.queue_draw();
        rebuilt.widget.queue_draw();
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !left_painted.get() || !right_painted.get() {
            assert!(
                std::time::Instant::now() < deadline,
                "scroll paint did not finish"
            );
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_micros(250));
        }
        left_clock.disconnect(left_tick);
        right_clock.disconnect(right_tick);
        assert_eq!(
            (view.widget.width(), view.widget.height()),
            (rebuilt.widget.width(), rebuilt.widget.height())
        );
        let pixels = |window: &gtk4::Window, widget: &CursorTextView| {
            let snapshot = gtk4::Snapshot::new();
            window.snapshot_child(widget, &snapshot);
            let node = snapshot.to_node().unwrap();
            let clip = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let texture = window
                .renderer()
                .unwrap()
                .render_texture(&node, Some(&clip));
            gdk::TextureDownloader::new(&texture)
                .download_bytes()
                .0
                .to_vec()
        };
        assert!(
            pixels(&window, &view.widget) == pixels(&rebuilt_window, &rebuilt.widget),
            "scroll direction {} must match the full GTK render",
            char::from(direction)
        );
        rebuilt_window.close();
        let caret = buffer.iter_at_mark(&buffer.get_insert());
        assert_eq!((caret.line(), caret.line_offset()), (0, 0));
        buffer.select_range(
            &buffer.iter_at_line(first_new).unwrap(),
            &buffer.iter_at_line_offset(first_new + 1, 3).unwrap(),
        );
        expected.select_range(
            &expected.iter_at_line(first_new).unwrap(),
            &expected.iter_at_line_offset(first_new + 1, 3).unwrap(),
        );
        assert_eq!(view.selected_text(), rebuilt.selected_text());
        assert_eq!(
            view.selected_text().as_deref(),
            Some("猫e\u{301}         \n猫e\u{301}")
        );
        buffer.place_cursor(&buffer.start_iter());
    }

    let table = buffer.tag_table();
    let foreign = gtk4::TextTag::builder().name("host-owned-tag").build();
    table.add(&foreign);
    view.clear();
    assert_eq!(table.lookup("host-owned-tag"), Some(foreign));
    assert_eq!(table.size(), 1);
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn plain_link_lookup_preserves_ascii_ranges_and_wrapped_unicode_offsets() {
    gtk4::init().expect("GTK display");
    fn detect_url(text: &str, _: usize) -> Option<Range<usize>> {
        let start = text.find("https://")?;
        let end = text[start..]
            .find(char::is_whitespace)
            .map_or(text.len(), |end| start + end);
        Some(start..end)
    }
    fn detect_exact_ascii(text: &str, click: usize) -> Option<Range<usize>> {
        assert_eq!(text, "prefix https://example.test/path suffix\n");
        assert_eq!(click, 10);
        detect_url(text, click)
    }
    let plain = gtk4::TextView::new();
    let plain_buffer = plain.buffer();
    plain_buffer.set_text("before\nprefix https://example.test/path suffix\nafter");
    let click = plain_buffer.iter_at_line_offset(1, 10).unwrap();
    let matched =
        plain_link_at(&plain, &click, detect_exact_ascii, |_| CopyRow::default()).unwrap();
    assert_eq!(matched.target.as_ref(), "https://example.test/path");
    assert_eq!(matched.start, "before\nprefix ".len() as i32);
    assert_eq!(matched.end, matched.start + matched.target.len() as i32);
    assert!(plain_link_at(
        &plain,
        &plain_buffer.iter_at_line(1).unwrap(),
        detect_url,
        |_| CopyRow::default()
    )
    .is_none());
    assert!(plain_link_at(
        &plain,
        &click,
        |_, _| Some(0..usize::MAX),
        |_| CopyRow::default()
    )
    .is_none());
    assert!(
        plain_link_at(&plain, &plain_buffer.end_iter(), detect_url, |_| {
            CopyRow::default()
        })
        .is_none()
    );
    plain_buffer.set_text("字 https://example.test/path suffix");
    let click = plain_buffer.iter_at_offset(5);
    let matched = plain_link_at(&plain, &click, detect_url, |_| CopyRow::default()).unwrap();
    assert_eq!(
        (matched.start, matched.end),
        (2, 2 + matched.target.len() as i32)
    );
    for gap in [false, true] {
        plain_buffer.set_text(if gap {
            "https://example. \ntest/path"
        } else {
            "https://example.\ntest/path"
        });
        let matched = plain_link_at(
            &plain,
            &plain_buffer.iter_at_line_offset(1, 3).unwrap(),
            detect_url,
            |row| CopyRow {
                wrapped: row == 0,
                margin_gap: (gap && row == 0).then_some("https://example.".len()),
                suffix_start: None,
            },
        )
        .unwrap();
        assert_eq!(matched.target.as_ref(), "https://example.test/path");
        assert_eq!(matched.start, 0);
        assert_eq!(matched.end, plain_buffer.char_count());
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn scrolling_history_keeps_projected_rows_and_refreshes_changed_live_rows() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(5, 12).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(
            concat!(
                "old0\r\n\r\n",
                "\x1b]8;;https://example.test/archive\x07\x1b[4:3;58;5;33me\u{301}\u{2029}B界",
                "\x1b[0m\x1b]8;;\x07\r\nold3\r\nold4\r\nold5\r\nold6\r\nold7\r\n",
                "live0\r\nlive1\r\nlive2\r\nlive3\r\nlive4",
            )
            .as_bytes(),
        )
        .unwrap();
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let view = TerminalView::new(theme.clone());
    let buffer = view.widget.buffer();
    // Keep the layout between captures as the pane's history rail does.
    let _layout = terminal.history_layout().unwrap();
    let paint = |view: &TerminalView, viewport: &crate::viewport::ViewportFrame| {
        view.present(
            &viewport.frame,
            viewport.live_margin_gaps,
            viewport.history.as_ref(),
            viewport.colors.as_ref(),
        );
    };
    let show = |terminal: &jterm_engine::terminal::Terminal, from_tail| {
        let viewport = capture_scrollback(terminal, from_tail);
        paint(&view, &viewport);
        let reference = TerminalView::new(theme.clone());
        paint(&reference, &viewport);
        let reference = reference.widget.buffer();
        let text =
            |buffer: &gtk4::TextBuffer| buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        assert_eq!(text(&buffer), text(&reference));
        assert_eq!(buffer.line_count(), 5);
        assert!(view.painted_frame().is_none());
        assert!(view
            .presentation
            .borrow()
            .as_ref()
            .unwrap()
            .scratch
            .targets
            .is_empty());
    };
    let tags = |line| buffer.iter_at_line(line).unwrap().tags();
    show(&terminal, 8);
    let decorated = tags(2);
    assert!(!decorated.is_empty());
    show(&terminal, 7);
    assert!(buffer.start_iter().ends_line());
    assert_eq!(tags(1), decorated);
    buffer.select_range(
        &buffer.iter_at_line(1).unwrap(),
        &buffer.iter_at_line_offset(1, 5).unwrap(),
    );
    assert_eq!(view.selected_text().as_deref(), Some("e\u{301}\u{2029}B界"));
    buffer.place_cursor(&buffer.start_iter());
    let presentation = view.presentation.borrow();
    let link = &presentation.as_ref().unwrap().rows[1].links[0];
    assert_eq!(link.target.as_ref(), "https://example.test/archive");
    drop(presentation);
    show(&terminal, 8);
    assert_eq!(tags(2), decorated);

    show(&terminal, 2);
    let mixed = tags(1);
    show(&terminal, 1);
    assert_eq!(tags(0), mixed);
    terminal.feed(b"\x1b[2;1H\x1b[31mnew\x1b[0m").unwrap();
    show(&terminal, 1);
    assert_eq!(tags(0), mixed);
    assert_eq!(buffer.iter_at_line(2).unwrap().char(), 'n');
    assert!(view.cursor_offset.get().is_none());

    terminal.feed(b"\x1b[5;1H\r\nlast").unwrap();
    show(&terminal, 1);
    assert_ne!(tags(0), mixed);
    view.present(&terminal.frame().unwrap(), 0, None, None);
    assert!(view.painted_frame().is_some());
    assert!(view.cursor_offset.get().is_some());
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn fitted_history_keeps_unchanged_paragraphs_across_archive_publications() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(5, 16).unwrap();
    terminal.set_history_row_limit(4);
    terminal.enable_grapheme_clusters();
    terminal
        .feed("old\r\n\x1b[31m日志\x1b[0m\r\nA\r\nB\r\nC\r\nD\r\nE".as_bytes())
        .unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let paint = |terminal: &jterm_engine::terminal::Terminal, from_tail| {
        let p = capture_scrollback(terminal, from_tail);
        view.present(
            &p.frame,
            p.live_margin_gaps,
            p.history.as_ref(),
            p.colors.as_ref(),
        );
    };
    paint(&terminal, 1);
    let buffer = view.widget.buffer();
    let tag = gtk4::TextTag::new(None);
    tag.set_property("line-height", 0.8f32);
    {
        // Supply the result of a row fit independent of installed fonts.
        let (gate, fit) = {
            let shown = view.presentation.borrow();
            let tags = &shown.as_ref().unwrap().tags;
            (tags.conceal_gate.clone(), tags.row_fit_tags.clone())
        };
        view.registering_row_fit_tag.replace(Some(tag.clone()));
        gate.owned([0, 0, 0, 0, 1, 0], || buffer.tag_table().add(&tag));
        view.registering_row_fit_tag.take();
        fit.borrow_mut().insert((20, 25), tag.clone());
        let start = buffer.start_iter();
        let mut end = start;
        end.forward_to_line_end();
        gate.owned([0, 1, 0, 0, 0, 0], || buffer.apply_tag(&tag, &start, &end));
        view.presentation
            .borrow()
            .as_ref()
            .unwrap()
            .tags
            .record_fits(1, 1);
    }
    assert!(buffer.start_iter().has_tag(&tag));
    terminal.feed(b"\r\nF").unwrap();
    let appended = capture_scrollback(&terminal, 2);
    assert!(view.requires_immediate_row_fit(appended.history.as_ref().unwrap()));
    let jumped = capture_scrollback(&terminal, 1);
    assert!(!view.requires_immediate_row_fit(jumped.history.as_ref().unwrap()));
    paint(&terminal, 2);
    assert!(buffer.start_iter().has_tag(&tag));
    assert_eq!(buffer.start_iter().char(), '日');
    // The first visible row is still fixed, but changed live paint
    // must propagate even where the text itself stays identical.
    let previous = buffer.iter_at_line(3).unwrap().tags();
    terminal
        .feed(b"\x1b[2;1H\x1b[32mC\x1b[0m\x1b[5;1H\r\nG")
        .unwrap();
    // The pane retains the history rail while scrolling. The view itself
    // only keeps a weak reference and must not keep an old layout alive.
    let _rail = terminal.history_layout().unwrap();
    paint(&terminal, 3);
    assert!(buffer.start_iter().has_tag(&tag));
    assert_eq!(buffer.iter_at_line(3).unwrap().char(), 'C');
    assert_ne!(previous, buffer.iter_at_line(3).unwrap().tags());

    let shifted = capture_scrollback(&terminal, 2);
    assert!(view.requires_immediate_row_fit(shifted.history.as_ref().unwrap()));
    let stationary = capture_scrollback(&terminal, 3);
    assert!(!view.requires_immediate_row_fit(stationary.history.as_ref().unwrap()));

    terminal.feed(b"\r\nH").unwrap();
    let evicted = capture_scrollback(&terminal, 4);
    let after = evicted.history.as_ref().unwrap();
    let before = stationary.history.as_ref().unwrap();
    assert_ne!(before.first, after.first);
    assert_eq!(before.anchor, after.anchor);
    assert!(view.requires_immediate_row_fit(after));

    let font = view
        .presentation
        .borrow()
        .as_ref()
        .unwrap()
        .tags
        .font
        .clone();
    font.set_letter_spacing(123);
    paint(&terminal, 4);
    assert!(!buffer.start_iter().has_tag(&tag));
    assert!(!buffer.start_iter().has_tag(&font));
    assert_eq!(buffer.start_iter().char(), '日');
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn history_fit_precedes_the_first_paint_of_spliced_paragraphs() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(5, 16).unwrap();
    terminal.feed("日志\r\n".repeat(18).as_bytes()).unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .default_width(360)
        .default_height(320)
        .child(&view.widget)
        .build();
    window.present();
    // Make paragraphs taller than the target without relying on a particular
    // installed fallback font. Leave ample space so normal fitting is skipped.
    view.widget.set_pixels_above_lines(6);
    let _rail = terminal.history_layout().unwrap();
    let paint = |distance| {
        let p = capture_scrollback(&terminal, distance);
        view.present(
            &p.frame,
            p.live_margin_gaps,
            p.history.as_ref(),
            p.colors.as_ref(),
        );
    };
    let drain = || {
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while view.row_fit_timer.borrow().is_some() || view.widget.width() == 0 {
            assert!(std::time::Instant::now() < deadline, "pending row fit");
            context.iteration(false);
        }
    };
    paint(7);
    drain();
    paint(8);
    view.schedule_row_fit(false, true);
    // A second wheel step may arrive before GTK validates the first.
    paint(9);
    view.schedule_row_fit(false, true);
    assert!(view.row_fit_timer.borrow().is_none());
    drain();
    let shown = view.presentation.borrow();
    let shown = shown.as_ref().unwrap();
    let tags = shown.tags.row_fit_tags.borrow();
    assert!(!tags.is_empty());
    for n in 0..shown.buffer.line_count() {
        let iter = shown.buffer.iter_at_line(n).unwrap();
        assert!(tags.values().any(|tag| iter.has_tag(tag)), "line {n}");
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "requires a GTK display and taller CJK fallback, e.g. Noto Sans CJK"]
fn mapped_history_scroll_preserves_stride_on_the_first_snapshot() {
    use std::time::{Duration, Instant};

    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(6, 16).unwrap();
    terminal.set_history_row_limit(32);
    for n in 0..24 {
        terminal
            .feed(format!("{n:02} é\x1b[1m日\x1b[0m志\r\n").as_bytes())
            .unwrap();
    }
    // Keep the same layout alive across the scrolls, as the pane's rail does.
    let rail = terminal.history_layout().unwrap();
    let view = Rc::new(TerminalView::new(Theme {
        font: pango::FontDescription::from_string("DejaVu Sans Mono 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    }));
    let window = gtk4::Window::builder()
        .default_width(360)
        .default_height(320)
        .child(&view.widget)
        .build();
    window.present();

    // Capture coordinates after the first actual snapshot, without
    // triggering any extra layout or paint beforehand.
    let snap = Rc::new(Cell::new(false));
    let seen = snap.clone();
    assert!(view
        .widget
        .imp()
        .on_snapshot
        .set(Box::new(move || seen.set(true)))
        .is_ok());
    let first = Rc::new(RefCell::new(None));
    let sample = first.clone();
    let text = view.widget.downgrade();
    let clock = window.frame_clock().unwrap();
    let signal = clock.connect_after_paint(move |_| {
        if !snap.take() || sample.borrow().is_some() {
            return;
        }
        let Some(text) = text.upgrade() else { return };
        let buffer = text.buffer();
        let top = text.visible_rect().y();
        let lines = (0..buffer.line_count())
            .filter_map(|n| buffer.iter_at_line(n))
            .map(|it| {
                let (y, h) = text.line_yrange(&it);
                (y - top, h)
            })
            .collect::<Vec<_>>();
        sample.replace(Some(lines));
    });
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(Instant::now() < deadline, "mapped history frame timed out");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let next_frame = || {
        wait(&|| first.borrow().is_some());
        first.take().unwrap()
    };

    let initial = capture_scrollback(&terminal, 8);
    view.present(
        &initial.frame,
        initial.live_margin_gaps,
        initial.history.as_ref(),
        initial.colors.as_ref(),
    );
    view.widget.queue_draw();
    let raw = next_frame();
    assert!(view.widget.is_mapped());
    assert_eq!(raw.len(), 6);
    let font = view.font_geometry();
    let target = font.fitted_row_height(view.scaled_cell_height(font.cell_height), false);
    assert!(
        raw[0].1 > target,
        "fixture needs taller fallback paragraphs: {raw:?}, target {target}"
    );

    // Seed a known good fitted page after GTK has validated the natural rows.
    view.schedule_row_fit(false, true);
    wait(&|| view.row_fit_timer.borrow().is_none());
    first.take();
    view.widget.queue_draw();
    let fitted = next_frame();
    let (y, stride) = fitted[0];
    assert!(
        stride < raw[0].1 && stride.abs_diff(target) <= 1,
        "{fitted:?}, target {target}"
    );
    let expected: Vec<_> = (0..6).map(|n| (y + n * stride, stride)).collect();
    assert_eq!(fitted, expected);
    let buffer = view.widget.buffer();
    // A mark inside a retained paragraph distinguishes splicing from rebuilding.
    let anchor = buffer.create_mark(None, &buffer.iter_at_line_offset(1, 1).unwrap(), false);

    for (distance, late) in [
        (9u64, false),
        (11, true),
        (8, true),
        (11, true),
        (10, false),
    ] {
        let page = capture_scrollback(&terminal, distance);
        assert!(view.requires_immediate_row_fit(page.history.as_ref().unwrap()));
        let owner = view.clone();
        let publish = move || {
            owner.present(
                &page.frame,
                page.live_margin_gaps,
                page.history.as_ref(),
                page.colors.as_ref(),
            );
            // Same validation and invalidation order as the pane's paint path.
            let text = &owner.widget;
            text.line_yrange(&text.buffer().end_iter());
            text.queue_draw();
            owner.schedule_row_fit(false, true);
        };
        if late {
            view.widget.add_tick_callback(move |_, _| {
                publish();
                glib::ControlFlow::Break
            });
        } else {
            publish();
        }
        // No timer drain before this assertion, including for tick-time splices.
        let painted = next_frame();
        assert_eq!(view.widget.buffer(), buffer);
        let row = buffer.iter_at_mark(&anchor).line();
        assert_eq!(row, distance as i32 - 7, "retained paragraph");
        let top = rail.len() - distance as usize;
        let body = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        assert!(
            body.starts_with(&format!("{top:02} ")),
            "wrong page: {body:?}"
        );
        assert_eq!(
            painted, expected,
            "first paint, distance {distance}, tick {late}"
        );
        wait(&|| view.row_fit_timer.borrow().is_none());
        first.take();
        view.widget.queue_draw();
        assert_eq!(next_frame(), expected, "settled page at {distance}");
    }
    clock.disconnect(signal);
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn history_fit_stops_if_a_tag_callback_changes_the_font() {
    gtk4::init().unwrap();
    let mut terminal = jterm_engine::terminal::Terminal::new(5, 16).unwrap();
    terminal.feed("日志\r\n".repeat(18).as_bytes()).unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder().child(&view.widget).build();
    window.present();
    view.widget.set_pixels_above_lines(6);
    let page = capture_scrollback(&terminal, 8);
    view.present(
        &page.frame,
        page.live_margin_gaps,
        page.history.as_ref(),
        page.colors.as_ref(),
    );
    let font = view
        .presentation
        .borrow()
        .as_ref()
        .unwrap()
        .tags
        .font
        .clone();
    let buffer = view.widget.buffer();
    let calls = Rc::new(Cell::new(0usize));
    let applied = calls.clone();
    let handler = buffer.connect_apply_tag(move |_, _, _, _| {
        applied.set(applied.get() + 1);
        font.set_letter_spacing(23);
    });
    view.schedule_row_fit(false, true);
    buffer.disconnect(handler);
    assert_eq!(calls.get(), 1);
    window.close();
}

#[cfg(test)]
fn capture_scrollback(
    terminal: &jterm_engine::terminal::Terminal,
    from_tail: u64,
) -> crate::viewport::ViewportFrame {
    crate::viewport::ViewportRequest {
        top: Some(crate::viewport::ScrollTarget::FromTail(from_tail)),
        painted_history: None,
    }
    .capture(terminal, false)
    .unwrap()
    .unwrap()
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn conceal_keeps_terminal_text_and_suppresses_glyphs_and_decorations() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 12).unwrap();
    terminal.enable_grapheme_clusters();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .default_width(320)
        .default_height(130)
        .child(&view.widget)
        .build();
    window.present();
    let context = glib::MainContext::default();
    let present = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        // GTK schedules allocation and text layout on a future frame-clock
        // iteration. Draining ready sources alone can snapshot an unallocated
        // widget, especially on a fresh headless display.
        let painted = Rc::new(Cell::new(false));
        let ready = painted.clone();
        let clock = window.frame_clock().expect("mapped window frame clock");
        let signal = clock.connect_after_paint(move |_| ready.set(true));
        view.widget.queue_draw();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !painted.get() || view.widget.width() <= 0 || view.widget.height() <= 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "allocated terminal paint"
            );
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        clock.disconnect(signal);
    };
    let ink_pixels = || {
        let snapshot = gtk4::Snapshot::new();
        window.snapshot_child(&view.widget, &snapshot);
        let node = snapshot.to_node().expect("painted terminal");
        let mut surface = gtk4::cairo::ImageSurface::create(
            gtk4::cairo::Format::ARgb32,
            window.width(),
            window.height(),
        )
        .unwrap();
        {
            let context = gtk4::cairo::Context::new(&surface).unwrap();
            node.draw(&context);
        }
        let pixels = surface.data().unwrap();
        pixels
            .chunks_exact(4)
            .filter(|pixel| pixel[..3].iter().any(|&value| value != 0))
            .count()
    };

    for sample in [
        "M🧪",
        "e\u{301}o\u{308}",
        "👩‍🔬",
        "👩‍👩‍👧‍👦",
        "🇺🇳",
        "❤️",
        "سَلام",
        "कर्म",
        "कर्म سَلام",
        "سَلام कर्म",
    ] {
        terminal.feed(b"\x1b[0m\x1b[2J\x1b[H\x1b[?25l").unwrap();
        present(&terminal);
        let blank_ink = ink_pixels();
        terminal
            .feed(format!("\x1b[8;53;4;9m{sample}").as_bytes())
            .unwrap();
        present(&terminal);
        let buffer = view.widget.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        assert!(text.starts_with(sample), "sample {sample:?}, text {text:?}");
        assert!(buffer.start_iter().tags().iter().any(|tag| {
            tag.name()
                .is_some_and(|name| name.starts_with("jterm-concealed-"))
                && tag
                    .foreground_rgba()
                    .is_some_and(|color| color.alpha() == 1.0)
                && tag.underline() == pango::Underline::None
                && tag.overline() == pango::Overline::None
                && !tag.is_strikethrough()
        }));
        assert_eq!(ink_pixels(), blank_ink, "conceal sample {sample:?}");

        terminal
            .feed(format!("\x1b[H\x1b[28m{sample}").as_bytes())
            .unwrap();
        present(&terminal);
        assert!(ink_pixels() > blank_ink);
        assert!(buffer
            .start_iter()
            .tags()
            .iter()
            .any(|tag| tag.overline() == pango::Overline::Single));
        eprintln!("conceal sample {sample:?} passed");
    }
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn cursor_animation_repaints_three_shapes_and_stops_at_view_boundaries() {
    use std::time::{Duration, Instant};

    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .decorated(false)
        .default_width(560)
        .default_height(100)
        .child(&view.widget)
        .build();
    window.present();
    let context = glib::MainContext::default();
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "cursor animation did not reach its phase: mapped={} focus={} input={} suspended={} dark={} timer={} animation={}",
                view.widget.is_mapped(), view.widget.has_focus(),
                view.widget.imp().input_focused.get(), view.widget.imp().suspended.get(),
                view.widget.imp().dark.get(), view.widget.imp().timer.borrow().is_some(),
                view.widget.imp().animation.borrow().is_some(),
            );
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    wait(&|| view.widget.is_mapped());
    assert!(view.widget.grab_focus());
    wait(&|| view.widget.has_focus());
    view.set_cursor_input_focus(true);
    let paint = || {
        let clock = view.widget.frame_clock().unwrap();
        let counter = clock.frame_counter();
        view.widget.queue_draw();
        wait(&|| clock.frame_counter() > counter);
        let snapshot = gtk4::Snapshot::new();
        window.snapshot_child(&view.widget, &snapshot);
        let node = snapshot.to_node().unwrap();
        let clip = graphene::Rect::new(
            0.0,
            0.0,
            view.widget.width() as f32,
            view.widget.height() as f32,
        );
        let texture = window
            .renderer()
            .unwrap()
            .render_texture(&node, Some(&clip));
        gdk::TextureDownloader::new(&texture)
            .download_bytes()
            .0
            .to_vec()
    };
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed(b"\x1b[?25h").unwrap();
    let mut colors = String::new();
    for column in 0..48 {
        colors.push_str(match column {
            1 => "\x1b[33;45me\u{301}",
            even if even % 2 == 0 => "\x1b[37;44mM",
            _ => "\x1b[33;45mN",
        });
    }
    terminal.feed(colors.as_bytes()).unwrap();
    terminal.feed(b"\x1b[1;2H").unwrap();
    for parameter in [1, 3, 5] {
        terminal
            .feed(format!("\x1b[?25h\x1b[{parameter} q").as_bytes())
            .unwrap();
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        assert!(
            view.widget.imp().timer.borrow().is_some(),
            "style {parameter}: mapped={} focus={} input={} frame_blink={} animation={}",
            view.widget.is_mapped(),
            view.widget.has_focus(),
            view.widget.imp().input_focused.get(),
            terminal.frame().unwrap().cursor_blink(),
            view.widget.imp().animation.borrow().is_some()
        );
        assert!(!view.widget.imp().dark.get());
        if parameter == 1 {
            assert!(view.presentation.borrow().as_ref().unwrap().rows[0]
                .dense
                .is_none());
        }
        let text = view.widget.buffer().text(
            &view.widget.buffer().start_iter(),
            &view.widget.buffer().end_iter(),
            true,
        );
        let bright = paint();
        wait(&|| view.widget.imp().dark.get());
        let dark = paint();
        let timer = view.widget.imp().timer.borrow().as_ref().unwrap().as_raw();
        let normal = view
            .widget
            .imp()
            .animation
            .borrow()
            .as_ref()
            .unwrap()
            .normal
            .clone();
        let frame = terminal.frame().unwrap();
        for _ in 0..8 {
            view.present(&frame, terminal.live_margin_gaps(), None, None);
        }
        assert!(view.widget.imp().dark.get());
        assert_eq!(
            view.widget.imp().timer.borrow().as_ref().unwrap().as_raw(),
            timer
        );
        assert_eq!(
            view.widget
                .imp()
                .animation
                .borrow()
                .as_ref()
                .unwrap()
                .normal,
            normal
        );
        // Real background output changes the publication while leaving the
        // saved cursor and all text through its row untouched.
        for packet in [
            b"\x1b7\x1b[2;1H\x1b[31mX\x1b8".as_slice(),
            b"\x1b7\x1b[2;1H\x1b[0m\x1b[2K\x1b8".as_slice(),
        ] {
            terminal.feed(packet).unwrap();
            view.present(
                &terminal.frame().unwrap(),
                terminal.live_margin_gaps(),
                None,
                None,
            );
            assert!(
                view.widget.imp().dark.get(),
                "output must preserve dark phase"
            );
            assert_eq!(
                view.widget.imp().timer.borrow().as_ref().unwrap().as_raw(),
                timer
            );
            assert_eq!(
                view.widget
                    .imp()
                    .animation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .normal,
                normal
            );
        }
        assert_eq!(
            dark,
            paint(),
            "background output restored; cursor phase must remain dark"
        );
        assert!(bright != dark, "cursor style {parameter} must disappear");
        wait(&|| !view.widget.imp().dark.get());
        assert!(
            bright == paint(),
            "cursor style {parameter} must restore its original pixels"
        );
        assert_eq!(
            text,
            view.widget.buffer().text(
                &view.widget.buffer().start_iter(),
                &view.widget.buffer().end_iter(),
                true
            )
        );
        // A dark phase must reproduce the same terminal with a steady, hidden cursor.
        terminal
            .feed(format!("\x1b[{} q\x1b[?25l", parameter + 1).as_bytes())
            .unwrap();
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        assert!(view.widget.imp().timer.borrow().is_none());
        assert!(
            dark == paint(),
            "style {parameter}: dark pixels must match the hidden steady cursor"
        );
    }
    terminal.feed(b"\x1b[?25h\x1b[5 q").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    wait(&|| view.widget.imp().dark.get());
    terminal.feed(b"\x1b[6 q").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert!(view.widget.imp().animation.borrow().is_none());
    assert!(view.widget.imp().timer.borrow().is_none());
    assert!(!view.widget.imp().dark.get());

    terminal.feed(b"\x1b[1 q").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    wait(&|| view.widget.imp().dark.get());
    let buffer = view.widget.buffer();
    buffer.select_range(&buffer.start_iter(), &buffer.iter_at_offset(3));
    assert!(!view.widget.imp().dark.get());
    assert!(view.widget.imp().timer.borrow().is_none());
    buffer.place_cursor(&buffer.start_iter());
    assert!(view.widget.imp().timer.borrow().is_some());
    wait(&|| view.widget.imp().dark.get());
    view.reset_cursor_blink();
    assert!(!view.widget.imp().dark.get());
    assert!(view.widget.imp().timer.borrow().is_some());
    let frame = crate::FindFrame(Rc::new(crate::find::FindSource {
        owner: Weak::new(),
        stamp: terminal.frame().unwrap().stamp(),
        history_rows: 0,
        history_start: 0,
        history_end: 0,
    }));
    let hits: Rc<[crate::FindMatch]> = Rc::from([crate::FindMatch {
        frame,
        start: crate::find::FindPoint { row: 0, offset: 1 },
        end: crate::find::FindPoint { row: 0, offset: 3 },
    }]);
    view.paint_find(12, &hits, Some(0));
    assert!(view.widget.imp().timer.borrow().is_some());
    view.paint_find(0, &hits, Some(0));
    assert!(view.widget.imp().timer.borrow().is_none());
    view.show_preedit("ni", pango::AttrList::new(), 2);
    assert!(view.widget.imp().timer.borrow().is_none());
    view.clear_find();
    assert!(view.widget.imp().timer.borrow().is_none());
    view.clear_preedit();
    assert!(view.widget.imp().timer.borrow().is_some());
    view.set_cursor_input_focus(false);
    assert!(view.widget.imp().timer.borrow().is_none());
    assert!(!view.widget.imp().dark.get());
    view.set_cursor_input_focus(true);
    assert!(view.widget.imp().timer.borrow().is_some());
    let frame = terminal.frame().unwrap();
    let buffer = view.widget.buffer();
    let expected_offset = view.cursor_offset.get().unwrap();
    buffer.place_cursor(&buffer.start_iter());
    assert_ne!(buffer.cursor_position(), expected_offset);
    view.present(&frame, terminal.live_margin_gaps(), None, None);
    assert_eq!(buffer.cursor_position(), expected_offset);
    wait(&|| view.widget.imp().dark.get());
    view.set_font(&pango::FontDescription::from_string("Monospace 13px"));
    view.present(&frame, terminal.live_margin_gaps(), None, None);
    assert!(!view.widget.imp().dark.get());
    wait(&|| view.widget.imp().dark.get());
    let colors = (1, Arc::new(ColorState::default()));
    view.present(&frame, terminal.live_margin_gaps(), None, Some(&colors));
    assert_eq!(view.palette_revision.get(), 1);
    assert!(!view.widget.imp().dark.get());
    view.paint_find(0, &hits, Some(0));
    assert!(view.find_paint.borrow().is_some());
    view.present(&frame, terminal.live_margin_gaps(), None, Some(&colors));
    assert!(view.find_paint.borrow().is_none());
    assert!(view.widget.imp().timer.borrow().is_some());

    // A pending history page clears the live cursor animation before returning.
    // Returning to that same live frame must restore its animation.
    let mut history_terminal = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
    history_terminal.feed(b"one\r\ntwo\r\nthree").unwrap();
    let mut history = capture_scrollback(&history_terminal, 1).history.unwrap();
    history.page = None;
    view.present(
        &frame,
        terminal.live_margin_gaps(),
        Some(&history),
        Some(&colors),
    );
    assert!(view.widget.imp().animation.borrow().is_none());
    view.present(&frame, terminal.live_margin_gaps(), None, Some(&colors));
    assert!(view.widget.imp().animation.borrow().is_some());
    assert!(view.widget.imp().timer.borrow().is_some());
    // DECSCNM changes physical defaults/palette even without dynamic colors.
    terminal
        .feed(
            b"\x1b[0m\x1b[2J\x1b[H\x1b[2 qA\x1b[7mB\x1b[0;31mC\x1b[30mD\x1b[38;2;12;34;56mE\x1b[0m",
        )
        .unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    let ordinary = paint();
    terminal.feed(b"\x1b[?5h").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert_eq!(view.background.get(), Some(gdk::RGBA::WHITE));
    assert_ne!(
        ordinary,
        paint(),
        "reverse screen must change rendered colors"
    );
    terminal.feed(b"\x1b[?5l").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert_eq!(ordinary, paint(), "reverse reset must restore exact pixels");
    window.set_visible(false);
    assert!(view.widget.imp().timer.borrow().is_none());
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn cursor_strokes_use_text_geometry_and_leave_the_caret_available() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(3, 8).unwrap();
    terminal.enable_grapheme_clusters();
    let color = gdk::RGBA::new(0.1, 0.9, 0.4, 1.0);
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: Some(crate::pane::CursorColors {
            foreground: gdk::RGBA::BLACK,
            background: color,
        }),
    });
    let window = gtk4::Window::builder().child(&view.widget).build();
    window.present();
    let context = glib::MainContext::default();
    let present = |terminal: &jterm_engine::terminal::Terminal,
                   history: Option<&HistoryViewport>| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            history,
            None,
        );
        while context.iteration(false) {}
    };
    let stroke = || {
        let snapshot = gtk4::Snapshot::new();
        view.widget
            .imp()
            .snapshot_layer(gtk4::TextViewLayer::AboveText, snapshot.clone());
        snapshot
            .to_node()
            .map(|node| node.downcast::<gtk4::gsk::ColorNode>().unwrap())
    };

    terminal
        .feed("\x1b[4:3m界e\u{301}z\x1b[1;2H\x1b[6 q".as_bytes())
        .unwrap();
    present(&terminal, None);
    let buffer = view.widget.buffer();
    let area = view.widget.iter_location(&buffer.start_iter());
    assert_eq!(view.cursor_offset.get(), Some(0));
    let beam = stroke().unwrap();
    assert_eq!(beam.color(), color);
    assert_eq!(beam.bounds().x(), area.x() as f32);
    assert_eq!(beam.bounds().width(), 2.0);
    assert_eq!(beam.bounds().height(), area.height() as f32);

    let inserted = Rc::new(Cell::new(0));
    let deleted = Rc::new(Cell::new(0));
    buffer.connect_insert_text({
        let count = inserted.clone();
        move |_, _, _| count.set(count.get() + 1)
    });
    buffer.connect_delete_range({
        let count = deleted.clone();
        move |_, _, _| count.set(count.get() + 1)
    });
    terminal.feed(b"\x1b[4 q").unwrap();
    present(&terminal, None);
    let underline = stroke().unwrap();
    assert_eq!(underline.color(), color);
    assert_eq!(underline.bounds().width(), area.width() as f32);
    assert_eq!(underline.bounds().height(), 2.0);
    assert_eq!(
        underline.bounds().y() + 2.0,
        (area.y() + area.height()) as f32
    );

    for (packet, line, offset) in [
        (b"\x1b[1;3H".as_slice(), 0, 1),
        (b"\x1b[1;4H\x1b[6 q", 0, 3),
        (b"\x1b[2;7H", 1, 6),
        (b"\x1b[1;2H\x1b[4 q", 0, 0),
    ] {
        terminal.feed(packet).unwrap();
        present(&terminal, None);
        let caret = buffer.iter_at_mark(&buffer.get_insert());
        assert_eq!((caret.line(), caret.line_offset()), (line, offset));
        assert_eq!((inserted.get(), deleted.get()), (0, 0));
        if line == 1 {
            assert_eq!(view.blank_tail(1), Some(7));
        }
    }
    assert_eq!(view.blank_tail(1), Some(0));
    terminal.feed(b"\x1b[?25l").unwrap();
    present(&terminal, None);
    assert!(stroke().is_none());
    assert_eq!(view.cursor_offset.get(), Some(0));
    assert_eq!((inserted.get(), deleted.get()), (0, 0));
    terminal.feed(b"\x1b[?25h\x1b[2 q").unwrap();
    present(&terminal, None);
    // A block cursor changes the head's paint without replacing the
    // wide character. The next glyph must keep its own background.
    let block_color = |offset| {
        buffer
            .iter_at_offset(offset)
            .tags()
            .into_iter()
            .any(|tag| tag.background_rgba() == Some(color))
    };
    assert!(stroke().is_none());
    assert!(block_color(0));
    assert!(!block_color(1));
    assert_eq!((inserted.get(), deleted.get()), (0, 0));
    let before_edit = (inserted.get(), deleted.get());
    terminal.feed(b"\x1b[6 q\x1b[1;5HA").unwrap();
    present(&terminal, None);
    assert!(!block_color(0));
    assert!(
        inserted.get() > before_edit.0 && deleted.get() > before_edit.1,
        "cell edits must repaint"
    );
    terminal.feed(b"\x1b[?25h\r\nX\r\nX\r\nX").unwrap();
    let viewport = capture_scrollback(&terminal, 1);
    assert!(viewport.history.is_some());
    present(&terminal, viewport.history.as_ref());
    assert!(stroke().is_none());
    assert_eq!(view.cursor_offset.get(), None);
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn wrapped_word_maps_both_sides_of_a_wide_gap_in_live_and_history() {
    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let check = |first, second| {
        let text: &gtk4::TextView = view.widget.upcast_ref();
        let buffer = text.buffer();
        for (row, column, expected) in [(0, 4, first), (1, 1, second)] {
            let click = buffer.iter_at_line_offset(row, column).unwrap();
            let (start, end) = wrapped_word_at(text, &click).expect("wrapped projection");
            buffer.select_range(&start, &end);
            assert_eq!(view.selected_text().as_deref(), Some(expected));
        }
        buffer.place_cursor(&buffer.start_iter());
    };
    for (input, first, second) in [
        ("   src/目录.rs", "src/目录.rs", "src/目录.rs"),
        ("   src/ 目录.rs", "src/", "目录.rs"),
    ] {
        let mut terminal = jterm_engine::terminal::Terminal::new(3, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.feed(input.as_bytes()).unwrap();
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        check(first, second);
        terminal.feed(b"\r\nx\r\ny\r\n").unwrap();
        let viewport = capture_scrollback(&terminal, 2);
        view.present(
            &viewport.frame,
            viewport.live_margin_gaps,
            viewport.history.as_ref(),
            viewport.colors.as_ref(),
        );
        check(first, second);
        view.clear();
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn selection_joins_wide_wraps_in_live_and_archived_rows() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(3, 6).unwrap();
    terminal.enable_grapheme_clusters();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    view.widget.set_widget_name("host-renamed-editor");
    assert!(is_terminal_text_view(view.widget.upcast_ref()));
    assert_eq!(terminal_view_selection(view.widget.upcast_ref()), None);
    let select = || {
        let buffer = view.widget.buffer();
        buffer.select_range(
            &buffer.iter_at_line_offset(0, 1).unwrap(),
            &buffer.iter_at_line_offset(1, 2).unwrap(),
        );
        let selected = view.selected_text().unwrap();
        assert_eq!(
            terminal_view_selection(view.widget.upcast_ref()).as_deref(),
            Some(selected.as_str())
        );
        selected
    };
    terminal.feed("ae\u{301}c\u{2029}e界Z".as_bytes()).unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert_eq!(select(), "e\u{301}c\u{2029}e界Z");
    terminal.feed(b"\r\nx\r\ny\r\n").unwrap();
    let viewport = capture_scrollback(&terminal, 2);
    assert!(viewport.history.is_some());
    view.present(
        &viewport.frame,
        viewport.live_margin_gaps,
        viewport.history.as_ref(),
        viewport.colors.as_ref(),
    );
    assert_eq!(select(), "e\u{301}c\u{2029}e界Z");

    let widget = view.widget.clone();
    drop(view);
    assert!(!is_terminal_text_view(widget.upcast_ref()));
    assert_eq!(terminal_view_selection(widget.upcast_ref()), None);

    let finished = crate::FinishedTextView::plain_command(
        "printf 界",
        pango::FontDescription::from_string("Monospace 12"),
        1.0,
        gdk::RGBA::WHITE,
        &default_ansi_palette(),
    );
    let finished = finished.widget();
    let buffer = finished.buffer();
    buffer.select_range(&buffer.start_iter(), &buffer.end_iter());
    assert!(is_terminal_text_view(finished.upcast_ref()));
    assert_eq!(
        terminal_view_selection(finished.upcast_ref()).as_deref(),
        Some("printf 界")
    );
    widget.set_widget_name("shared-finished-command");
    assert!(!is_terminal_text_view(widget.upcast_ref()));
}

fn live_updates(before: &CellFrame, after: &CellFrame, changed_gaps: u128) -> Option<Vec<usize>> {
    if before.stamp() == after.stamp() {
        return Some(Vec::new());
    }
    let mut rows = before.changed_row_indices(after).ok()?;
    if changed_gaps != 0 {
        rows.extend((0..after.rows().len()).filter(|row| changed_gaps & (1 << row) != 0));
    }
    if before.cursor() != after.cursor()
        || (after.cursor().shape == CursorShape::Block
            && before.cursor_blink() != after.cursor_blink())
    {
        rows.push(before.cursor().paint_position().0);
        rows.push(after.cursor().paint_position().0);
    }
    rows.sort_unstable();
    rows.dedup();
    Some(rows)
}

fn retained_scroll_rows(
    before: &CellFrame,
    after: &CellFrame,
    before_gaps: u128,
    after_gaps: u128,
    repaint: &[usize],
) -> Option<Vec<(usize, usize)>> {
    let repaint_count = repaint.len();
    if repaint_count < 2 || std::ptr::eq(before.rows(), after.rows()) {
        return None;
    }
    // A profitable scroll must retain at least one of the distinct dirty
    // targets. With fewer than k unmatched rows on each side, ordered
    // matches can move by at most k-1 positions. Most sparse edits create
    // new cells, so reject them before allocating or sorting a row index.
    // For larger redraws the ordered scan below is cheaper than k² probes.
    if repaint_count <= 8 {
        let old_cursor = before.cursor().paint_position().0;
        let new_cursor = after.cursor().paint_position().0;
        let possible = repaint.iter().any(|&target| {
            if target == new_cursor {
                return false;
            }
            let start = target.saturating_sub(repaint_count - 1);
            let end = (target + repaint_count).min(before.rows().len());
            (start..end).any(|source| {
                source != old_cursor
                    && Arc::ptr_eq(&before.rows()[source].cells, &after.rows()[target].cells)
            })
        });
        if !possible {
            return None;
        }
    }
    ordered_scroll_rows(before, after, before_gaps, after_gaps, repaint_count)
}

fn ordered_scroll_rows(
    before: &CellFrame,
    after: &CellFrame,
    before_gaps: u128,
    after_gaps: u128,
    repaint_count: usize,
) -> Option<Vec<(usize, usize)>> {
    let old_cursor = before.cursor().paint_position().0;
    let new_cursor = after.cursor().paint_position().0;
    let old_rows = before.rows();
    let mut sources = None;
    // Structural edits preserve the order of surviving rows. Consecutive
    // matches usually need only the next row or the row after it.
    let mut last_retained = true;
    let mut retained = Vec::new();
    let mut next_source = 0;
    for (target, row) in after.rows().iter().enumerate() {
        if target == new_cursor {
            continue;
        }
        let address = row.cells.as_ptr();
        let can_reuse = |source| {
            ((before_gaps >> source) ^ (after_gaps >> target)) & 1 == 0
                && before.synthetic_copy_suffix_start(source)
                    == after.synthetic_copy_suffix_start(target)
                && before.shares_row_paint_with(source, after, target)
        };
        let nearby_end = if last_retained {
            (next_source + 2).min(old_rows.len())
        } else {
            next_source
        };
        let nearby = (next_source..nearby_end).find(|&source| {
            source != old_cursor && old_rows[source].cells.as_ptr() == address && can_reuse(source)
        });
        let source = nearby.or_else(|| {
            if nearby_end == old_rows.len() {
                return None;
            }
            let sources = sources.get_or_insert_with(|| {
                let mut positions: Vec<_> = old_rows
                    .iter()
                    .enumerate()
                    .filter(|(row, _)| *row != old_cursor)
                    .map(|(index, row)| (row.cells.as_ptr(), index))
                    .collect();
                positions.sort_unstable();
                positions
            });
            let start = sources.partition_point(|&(candidate, _)| candidate < address);
            sources[start..]
                .iter()
                .take_while(|&&(candidate, _)| candidate == address)
                .map(|&(_, index)| index)
                .find(|&source| source >= nearby_end && can_reuse(source))
        });
        last_retained = source.is_some();
        if let Some(source) = source {
            retained.push((source, target));
            next_source = source + 1;
        }
    }
    (after.rows().len() - retained.len() < repaint_count
        && retained.iter().any(|(source, target)| source != target))
    .then_some(retained)
}

#[cfg(test)]
#[test]
fn sparse_scroll_filter_preserves_ordered_matches() {
    use jterm_engine::terminal::Terminal;

    let mut kept = 0;
    let mut rejected = 0;
    for cursor in [1, 4, 12] {
        for height in 2..=8 {
            for command in ['S', 'T'] {
                for shift in 1..=height {
                    let mut terminal = Terminal::new(12, 12).unwrap();
                    for row in 1..=12 {
                        terminal
                            .feed(format!("\x1b[{row};1Hrow {row}").as_bytes())
                            .unwrap();
                    }
                    terminal
                        .feed(format!("\x1b[3;{}r\x1b[{cursor};1H", 2 + height).as_bytes())
                        .unwrap();
                    let before = terminal.frame().unwrap();
                    terminal
                        .feed(format!("\x1b[{shift}{command}").as_bytes())
                        .unwrap();
                    let after = terminal.frame().unwrap();
                    let repaint = live_updates(&before, &after, 0).unwrap();
                    assert!((2..=8).contains(&repaint.len()));
                    let expected = ordered_scroll_rows(&before, &after, 0, 0, repaint.len());
                    let actual = retained_scroll_rows(&before, &after, 0, 0, &repaint);
                    assert_eq!(actual, expected, "{cursor} {height} {command} {shift}");
                    if actual.is_some() {
                        kept += 1;
                    } else {
                        rejected += 1;
                    }
                }
            }
        }
    }
    assert!(kept > 0 && rejected > 0);
}

#[cfg(test)]
#[test]
fn retained_scroll_rows_resume_after_a_gap_in_a_counted_scroll() {
    let mut terminal = jterm_engine::terminal::Terminal::new(8, 6).unwrap();
    terminal
        .feed(b"A\r\nB\r\nC\r\nD\r\nE\r\nF\r\nG\r\nH\x1b[1;1H")
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[3S").unwrap();
    let after = terminal.frame().unwrap();
    let repaint = live_updates(&before, &after, 1 << 5).unwrap();

    // The cursor is on row zero. A changed margin on old row five
    // also makes its paint ineligible even though the cell storage survived.
    assert_eq!(
        retained_scroll_rows(&before, &after, 1 << 5, 0, &repaint),
        Some(vec![(4, 1), (6, 3), (7, 4)])
    );
}

fn restore_dense_styles(presentation: &LiveSelection, rows: Range<usize>) {
    let Some(presentation) = presentation.upgrade() else {
        return;
    };
    // Applying tags emits buffer signals. The callback may inspect the view.
    let mut current = presentation.take();
    if let Some(current) = &mut current {
        current.restore_dense_styles(rows);
    }
    presentation.replace(current);
}

fn remove_tags<'a>(buffer: &gtk4::TextBuffer, tags: impl Iterator<Item = &'a gtk4::TextTag>) {
    let table = buffer.tag_table();
    let mut tags: Vec<_> = tags.collect();
    // Remove the highest priorities first to avoid reordering the remaining tags.
    tags.sort_unstable_by_key(|tag| std::cmp::Reverse(tag.priority()));
    for tag in tags {
        table.remove(tag);
    }
}

impl Presentation {
    /// Keep text and coordinates intact when only a palette changes. A tag may
    /// be recolored in place only if every use still resolves to one style and
    /// no two old tags merge. Other cases retain the complete paint path.
    fn recolor(
        &mut self,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        view: Option<&CursorTextView>,
    ) -> bool {
        // Conceal is a paint admission decision, never a palette-tag retarget.
        if self.tags.concealed_style_count != 0 {
            return false;
        }
        let Some(view) = view else { return false };
        let Some((before, gaps)) = &self.live else {
            return false;
        };
        let after = viewport.frame;
        if viewport.history.is_some()
            || self.history.is_some()
            || before.stamp().epoch != after.stamp().epoch
            || before.stamp().layout != after.stamp().layout
            || before.stamp().screen != after.stamp().screen
            || before.cols() != after.cols()
            || before.rows().len() != after.rows().len()
            || *gaps != viewport.margin_gaps
            || before.cursor() != after.cursor()
            || before.cursor().visible
            || before.cursor_blink() != after.cursor_blink()
            || self.tags.opaque_paper != Some(theme.background())
            || self.tags.font.font_desc().as_ref() != Some(&theme.configured.font)
            || self.buffer != view.buffer()
            || self.buffer.tag_table().size() as usize != self.tags.owned_count()
            || self.rows.iter().any(|row| row.dense.is_some())
            || (0..after.rows().len()).any(|index| {
                before.synthetic_copy_suffix_start(index)
                    != after.synthetic_copy_suffix_start(index)
                    || !before.shares_row_paint_with(index, after, index)
                    || viewport.row(index).has_image()
            })
        {
            return false;
        }
        let Some(placeholder) = self.rows.iter().flat_map(|row| &row.tags).next().cloned() else {
            self.live = viewport.live_snapshot();
            return true;
        };
        let mut mapping = HashMap::<Style, Style>::new();
        let mut reverse = HashMap::<Style, Style>::new();
        let mut text = String::new();
        let mut targets = HashMap::new();
        for (index, row) in self.rows.iter().enumerate() {
            let mut styles = Vec::new();
            text.clear();
            let _formatted = format_row(
                viewport.row(index),
                theme,
                viewport.caret(index),
                &mut targets,
                &mut text,
                |length, style| {
                    styles.push((length, style));
                    placeholder.clone()
                },
            );
            let Some(mut position) = self.buffer.iter_at_line(index as i32) else {
                return false;
            };
            let mut line_end = position;
            line_end.forward_to_line_end();
            if styles.len() != row.tags.len()
                || self.buffer.text(&position, &line_end, true).as_str() != text
            {
                return false;
            }
            for ((length, new), old) in styles.into_iter().zip(&row.tags) {
                let Some(tag) = old.tag.get() else {
                    return false;
                };
                if new.concealed
                    || old.style.concealed
                    || !position.has_tag(tag)
                    || self
                        .tags
                        .styles
                        .get(&old.style)
                        .is_none_or(|entry| !Rc::ptr_eq(entry, old))
                    || (
                        old.style.bold,
                        old.style.italic,
                        old.style.fixed_space,
                        old.style.letter_spacing,
                        old.style.underline,
                        old.style.strikethrough,
                        old.style.overline,
                    ) != (
                        new.bold,
                        new.italic,
                        new.fixed_space,
                        new.letter_spacing,
                        new.underline,
                        new.strikethrough,
                        new.overline,
                    )
                {
                    return false;
                }
                let mut end = position;
                end.forward_to_tag_toggle(Some(tag));
                if end.offset() - position.offset() != length || end > line_end {
                    return false;
                }
                position = end;
                if mapping.get(&old.style).is_some_and(|style| *style != new)
                    || reverse.get(&new).is_some_and(|style| *style != old.style)
                {
                    return false;
                }
                mapping.insert(old.style, new);
                reverse.insert(new, old.style);
            }
            if position != line_end {
                return false;
            }
        }
        if mapping
            .values()
            .any(|style| self.tags.styles.contains_key(style) && !mapping.contains_key(style))
        {
            return false;
        }
        // Validate every range before changing any native tag. Keep each tag's
        // identity/priority and its font attributes while replacing cache keys.
        let replacements: HashMap<_, _> = mapping
            .iter()
            .map(|(&old, &new)| {
                let entry = &self.tags.styles[&old];
                let tag = entry.tag.get().expect("validated materialized style");
                let replacement = if old == new {
                    entry.clone()
                } else {
                    Rc::new(StyleTag {
                        style: new,
                        tag: OnceCell::from(tag.clone()),
                        render_pristine: OnceCell::new(),
                    })
                };
                (old, replacement)
            })
            .collect();
        for (&old, entry) in &replacements {
            let new = entry.style;
            let tag = entry.tag.get().expect("retained materialized style");
            if old.foreground != new.foreground {
                tag.set_foreground_rgba(Some(&new.foreground));
            }
            if old.background != new.background {
                if self.tags.opaque_paper == Some(new.background) {
                    tag.set_property("background-set", false);
                } else {
                    tag.set_background_rgba(Some(&new.background));
                }
            }
            if old.underline_color != new.underline_color {
                tag.set_underline_rgba(new.underline_color.as_ref());
            }
        }
        for old in mapping.keys() {
            self.tags.styles.remove(old);
        }
        for row in &mut self.rows {
            row.native_run_lengths = Box::default();
            for tag in &mut row.tags {
                *tag = replacements[&tag.style].clone();
            }
        }
        for entry in replacements.into_values() {
            self.tags.styles.insert(entry.style, entry);
        }
        self.live = viewport.live_snapshot();
        true
    }

    fn new(
        buffer: gtk4::TextBuffer,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        dense_view: Option<&CursorTextView>,
    ) -> Self {
        let conceal_trust = conceal_linear::Trust::for_view(&buffer, dense_view);
        let empty_publication = conceal_trust.begin_empty_publication();
        // Keep Pango's emoji-aware fallback on complete graphemes even
        // when a host sets a monospace family without color glyphs. Fixed
        // padding spaces override this in their higher-priority style tag.
        let font = gtk4::TextTag::builder()
            .font_desc(&theme.configured.font)
            .fallback(true)
            .build();
        let font_render_pristine = observe_render_tag(&font);
        buffer.tag_table().add(&font);
        let paper = theme.background();
        let mut tags = PaintTags {
            conceal_gate: conceal_trust.gate.clone(),
            history_epoch: Cell::new(None),
            row_fit_tags: Rc::new(RefCell::new(BTreeMap::new())),
            font,
            font_render_pristine,
            hidden_ink: None,
            dense_spacing: BTreeMap::new(),
            opaque_paper: (paper.alpha() == 1.0).then_some(paper),
            native_style_count: 0,
            concealed_style_count: 0,
            styles: HashMap::new(),
        };
        let dense_context = tags.dense_context(&buffer, dense_view);
        let height = viewport.height();
        let archive_shapes = dense_context
            .as_ref()
            .filter(|_| viewport.history.is_some())
            .map(ArchiveShapes::new);
        let archived = viewport.history.into_iter().flat_map(|(_, page)| {
            (0..page.row_count).map(move |index| RowSource::History(page, index))
        });
        let live =
            (0..height).map(|index| RowSource::Live(viewport.frame, index, viewport.margin_gaps));
        let mut rows = Vec::with_capacity(height);
        let mut targets = HashMap::new();
        let mut text = String::with_capacity(height * (viewport.frame.cols() + 1));
        let mut run_lengths = Vec::with_capacity(height);
        for (index, source) in archived.chain(live).take(height).enumerate() {
            if index != 0 {
                text.push('\n');
            }
            let text_start = text.len();
            let first_run = run_lengths.len();
            let mut row = format_row(
                source,
                theme,
                viewport.caret(index),
                &mut targets,
                &mut text,
                |length, style| {
                    run_lengths.push(length);
                    tags.style_entry(style)
                },
            );
            row.dense = dense_context
                .as_ref()
                .filter(|_| !source.blinking_block(viewport.caret(index)))
                .and_then(|context| {
                    DenseRow::prepare(
                        context,
                        theme,
                        source,
                        &text[text_start..],
                        &row.tags,
                        &run_lengths[first_run..],
                        DenseReuse::recent(&rows),
                    )
                });
            if row.has_prompt_runs() {
                row.native_run_lengths = run_lengths[first_run..].into();
            }
            rows.push(row);
        }
        let scratch = RowPaintScratch {
            text,
            run_lengths,
            targets,
        };
        insert_formatted_rows(
            &buffer,
            &mut buffer.end_iter(),
            &rows,
            &scratch,
            &mut tags,
            false,
            false,
        );
        if let Some(view) = dense_view.filter(|_| tags.hidden_ink.is_some()) {
            // GTK can validate the new buffer's line positions while painting
            // its text, after the layer that draws our dense row backgrounds.
            // Request allocation first so that layer sees the rebuilt layout.
            view.queue_allocate();
        }
        conceal_trust.seal(
            empty_publication,
            &rows,
            1 + tags.native_style_count + usize::from(tags.hidden_ink.is_some()),
        );
        Self {
            conceal_trust,
            buffer,
            tags,
            rows,
            live: viewport.live_snapshot(),
            history: viewport.history_position(),
            archive_shapes,
            scratch: RowPaintScratch::default(),
        }
    }

    fn remove_tags(&self) {
        remove_tags(
            &self.buffer,
            self.tags
                .styles
                .values()
                .filter_map(|style| style.tag.get())
                .chain(std::iter::once(&self.tags.font))
                .chain(self.tags.hidden_ink.iter())
                .chain(self.tags.dense_spacing.values())
                .chain(self.tags.row_fit_tags.borrow().values()),
        );
    }

    // GTK TextTag and Pango backgrounds paint the text band, not the
    // additional pixels set by pixels-above/below-lines. Extend each
    // terminal background run into those two strips, without changing the
    // line metrics or covering glyphs, selections, or the cursor.
    fn snapshot_line_padding(&self, view: &CursorTextView, snapshot: &gtk4::Snapshot) {
        use gtk4::TextIter;

        let above = view.pixels_above_lines();
        let below = view.pixels_below_lines();
        if (above == 0 && below == 0) || self.buffer != view.buffer() {
            return;
        }
        let visible = view.visible_rect();
        let (first, _) = view.line_at_y(visible.y());
        let (last, _) = view.line_at_y(visible.y().saturating_add(visible.height()));
        for row in first.line() as usize..=(last.line() as usize) {
            let Some(painted) = self.rows.get(row) else {
                continue;
            };
            if painted
                .dense
                .as_ref()
                .and_then(|dense| dense.default_background_only)
                .is_some_and(|paper| self.tags.opaque_paper == Some(paper))
            {
                continue;
            }
            // A private native row only has terminal background tags. Skip
            // its padding when every terminal background is already supplied
            // by the view or contributes no paint. A cursor may have a
            // temporary normal-style tag during its dark phase.
            if painted.dense.is_none()
                && painted.cursor.is_none()
                && self.tags.opaque_paper.is_some_and(|paper| {
                    painted.tags.iter().all(|tag| {
                        let background = tag.style.background;
                        background == paper || background.alpha() == 0.0
                    })
                })
                && self.conceal_trust.gate.current()
            {
                continue;
            }
            let Some(start) = self.buffer.iter_at_line(row as i32) else {
                continue;
            };
            let (y, height) = view.line_yrange(&start);
            if start.ends_line() || height <= above + below {
                continue;
            }
            let mut run_end_x = None;
            let mut fill = |from: &TextIter, to: &TextIter, color: Option<gdk::RGBA>| {
                let Some(color) = color
                    .filter(|&color| self.tags.opaque_paper != Some(color) && color.alpha() != 0.0)
                else {
                    run_end_x = None;
                    return;
                };
                // Adjacent runs share an iterator at their boundary.
                let left = run_end_x.unwrap_or_else(|| view.iter_location(from).x());
                let right = view.iter_location(to).x();
                run_end_x = Some(right);
                if right <= left {
                    return;
                }
                // Opaque underpaint also removes the fractional Pango edge
                // seam. Translucent runs only extend into the padding to
                // avoid alpha-compositing their main text band twice.
                let bands = if color.alpha() == 1.0 {
                    [(y, height), (0, 0)]
                } else {
                    [(y, above), (y + height - below, below)]
                };
                for (top, size) in bands {
                    if size > 0 {
                        snapshot.append_color(
                            &color,
                            &graphene::Rect::new(
                                left as f32,
                                top as f32,
                                (right - left) as f32,
                                size as f32,
                            ),
                        );
                    }
                }
            };
            let mut end = start;
            end.forward_to_line_end();
            let mut at = start;
            if let Some(dense) = &painted.dense {
                // In a printable ASCII row the x coordinates advance in
                // buffer order. Foreground changes inside a solid background
                // need neither a GTK position lookup nor another fill node.
                let merge = dense.ascii
                    && view.wrap_mode() == gtk4::WrapMode::None
                    && view.direction() == gtk4::TextDirection::Ltr
                    && painted
                        .tags
                        .windows(2)
                        .any(|pair| pair[0].style.background == pair[1].style.background)
                    && self.tags.preserves_dense_text(
                        &self.buffer,
                        &start,
                        &end,
                        &dense.text(),
                        dense,
                    );
                let mut runs = painted.tags.iter().zip(dense.run_lengths.iter()).peekable();
                while let Some((style, &length)) = runs.next() {
                    let background = style.style.background;
                    let mut count = length;
                    if merge {
                        while let Some((_, &extra)) =
                            runs.next_if(|(tag, _)| tag.style.background == background)
                        {
                            count += extra;
                        }
                    }
                    let mut next = at;
                    next.forward_chars(count);
                    if next > end {
                        break;
                    }
                    fill(&at, &next, Some(background));
                    at = next;
                }
            } else {
                // Seed the active backgrounds once per row since a full lookup
                // walks earlier tag ranges on every boundary.
                let background = |tag: gtk4::TextTag| {
                    tag.is_background_set()
                        .then(|| (tag.priority(), tag.background_rgba()))
                };
                let mut active = start
                    .tags()
                    .into_iter()
                    .filter_map(background)
                    .collect::<BTreeMap<_, _>>();
                while at < end {
                    let mut next = at;
                    if !next.forward_to_tag_toggle(None::<&gtk4::TextTag>) || next > end {
                        next = end;
                    }
                    let color = active.last_key_value().and_then(|(_, color)| *color);
                    fill(&at, &next, color);
                    if next < end {
                        for tag in next.toggled_tags(false) {
                            active.remove(&tag.priority());
                        }
                        active.extend(next.toggled_tags(true).into_iter().filter_map(background));
                    }
                    at = next;
                }
            }
        }
    }

    // Paint a dense row as a single node only at a proved, shorter
    // ordinary native predecessor. Global concealment authority may be
    // retired after an earlier selection or host edit; do not restore it.
    // Instead read the actual mounted range and require its two unchanged
    // rendering tags, no intervening toggles, and an ASCII line.
    fn dense_after_short_plain_row(
        &self,
        view: &CursorTextView,
        row: usize,
        y: i32,
        height: i32,
    ) -> bool {
        let Some(previous) = row.checked_sub(1).and_then(|row| self.rows.get(row)) else {
            return false;
        };
        let [tag] = previous.tags.as_slice() else {
            return false;
        };
        if previous.dense.is_some()
            || previous.cursor.is_some()
            || previous.copy.wrapped
            || previous.copy.suffix_start.is_none()
            || previous.copy.margin_gap.is_some()
            || previous.conceal_lengths.is_some()
            || !previous.column_spans.is_empty()
            || !previous.links.is_empty()
            || !previous.line_separators.is_empty()
            || !tag.style.plain_paper(self.tags.opaque_paper)
            || self.buffer.has_selection()
            || view.imp().rectangle_active.get()
            || view.wrap_mode() != gtk4::WrapMode::None
            || view.justification() != gtk4::Justification::Left
            || view.direction() != gtk4::TextDirection::Ltr
            || !self.tags.font_render_pristine.get()
            || !tag.render_pristine.get().is_some_and(|value| value.get())
            || self.buffer.tag_table().size() as usize
                != self.tags.owned_count() + cursor_animation_tag_count(&self.buffer, Some(view))
        {
            return false;
        }
        let Some(style_tag) = tag.tag.get() else {
            return false;
        };
        if style_tag.priority() <= self.tags.font.priority() {
            return false;
        }
        let Some(begin) = self.buffer.iter_at_line((row - 1) as i32) else {
            return false;
        };
        let (previous_y, previous_height) = view.line_yrange(&begin);
        if previous_height <= 0
            || previous_height >= height
            || previous_y.checked_add(previous_height) != Some(y)
        {
            return false;
        }
        let mut end = begin;
        end.forward_to_line_end();
        if !(1..=4096).contains(&(end.offset() - begin.offset())) {
            return false;
        }
        let actual_tags = begin.tags();
        let mut toggle = begin;
        actual_tags.len() == 2
            && actual_tags.contains(&self.tags.font)
            && actual_tags.contains(style_tag)
            && (!toggle.forward_to_tag_toggle(None::<&gtk4::TextTag>) || toggle >= end)
            && self
                .buffer
                .text(&begin, &end, true)
                .as_str()
                .bytes()
                .all(|byte| (b' '..=b'~').contains(&byte))
    }

    fn snapshot_dense_rows(
        &self,
        view: &CursorTextView,
        snapshot: &gtk4::Snapshot,
        layer: gtk4::TextViewLayer,
    ) {
        if self.tags.hidden_ink.is_none() || self.buffer != view.buffer() {
            return;
        }
        let visible = view.visible_rect();
        let left = view.left_margin() as f32;
        let padding = view.pixels_above_lines();
        for (row, painted) in self.rows.iter().enumerate() {
            let Some(dense) = &painted.dense else {
                continue;
            };
            let follows_native = row > 0 && self.rows[row - 1].dense.is_none();
            #[cfg(test)]
            let above_suffix = DENSE_LAYER_CONTROL.get() == DenseLayerControl::AboveSuffix
                && (5..8).contains(&row);
            #[cfg(not(test))]
            let above_suffix = false;
            if layer != gtk4::TextViewLayer::BelowText && !follows_native && !above_suffix {
                continue;
            }
            let Some(iter) = self.buffer.iter_at_line(row as i32) else {
                continue;
            };
            let (y, height) = view.line_yrange(&iter);
            if y + height <= visible.y() || y >= visible.y() + visible.height() {
                continue;
            }
            // Retain the original fractional edge ordering except for a
            // proved short plain native predecessor.
            let whole_below =
                follows_native && self.dense_after_short_plain_row(view, row, y, height);
            let part = match (layer, follows_native && !whole_below) {
                (gtk4::TextViewLayer::BelowText, false) => Some(DenseRowPart::Whole),
                (gtk4::TextViewLayer::BelowText, true) => Some(DenseRowPart::Rest),
                (gtk4::TextViewLayer::AboveText, true) => Some(DenseRowPart::Top),
                _ => None,
            };
            // Only the controlled eight-script failure chooses an alternative
            // layer. WholeBelow removes the row-5 split without changing the
            // following rows; AboveSuffix paints the final three dense rows
            // in native row order, after the GTK text layer. Both are
            // diagnostic only.
            #[cfg(test)]
            let part = match DENSE_LAYER_CONTROL.get() {
                DenseLayerControl::WholeBelow if row == 5 => {
                    if layer == gtk4::TextViewLayer::BelowText {
                        Some(DenseRowPart::Whole)
                    } else {
                        None
                    }
                }
                DenseLayerControl::AboveSuffix if (5..8).contains(&row) => {
                    if layer == gtk4::TextViewLayer::AboveText {
                        Some(DenseRowPart::Whole)
                    } else {
                        None
                    }
                }
                _ => part,
            };
            let Some(part) = part else { continue };
            snapshot.save();
            snapshot.translate(&graphene::Point::new(left, (y + padding) as f32));
            dense.snapshot(snapshot, part);
            #[cfg(test)]
            if let Some(bit) = (whole_below && layer == gtk4::TextViewLayer::BelowText)
                .then(|| {
                    u32::try_from(row)
                        .ok()
                        .and_then(|row| 1u64.checked_shl(row))
                })
                .flatten()
            {
                DENSE_SHORT_NATIVE_DRAWS.set(DENSE_SHORT_NATIVE_DRAWS.get() | bit);
            }
            #[cfg(test)]
            if matches!(
                (DENSE_LAYER_CONTROL.get(), layer),
                (DenseLayerControl::WholeBelow, gtk4::TextViewLayer::BelowText) if row == 5
            ) || matches!(
                (DENSE_LAYER_CONTROL.get(), layer),
                (DenseLayerControl::AboveSuffix, gtk4::TextViewLayer::AboveText) if (5..8).contains(&row)
            ) {
                DENSE_LAYER_WITNESS.set(DENSE_LAYER_WITNESS.get() | (1 << row));
            }
            snapshot.restore();
        }
    }

    fn restore_dense_styles(&mut self, rows: Range<usize>) {
        let Some(hidden) = self.tags.hidden_ink.clone() else {
            return;
        };
        for index in rows.start..rows.end.min(self.rows.len()) {
            let row = &mut self.rows[index];
            let Some(dense) = row.dense.take() else {
                continue;
            };
            let Some(mut start) = self.buffer.iter_at_line(index as i32) else {
                continue;
            };
            let mut end = start;
            end.forward_to_line_end();
            self.buffer.remove_tag(&hidden, &start, &end);
            for tag in self.tags.dense_spacing.values() {
                self.buffer.remove_tag(tag, &start, &end);
            }
            self.tags.apply_style_runs(
                &self.buffer,
                &mut start,
                &row.tags,
                dense.run_lengths.iter().copied(),
            );
        }
    }

    fn update(
        &mut self,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        dense_view: Option<&CursorTextView>,
    ) -> bool {
        if viewport.history.is_some() {
            if self.history.is_some()
                && !self.tags.row_fit_tags.borrow().is_empty()
                && !self
                    .tags
                    .history_epoch
                    .get()
                    .is_some_and(|epoch| self.tags.conceal_gate.history_epoch() == Some(epoch))
            {
                // An existing tag may have been recolored or removed from
                // a range without changing the tag table size or the text.
                return false;
            }
            if let Some(retained) = self.retained_history_rows(viewport) {
                return self.update_scroll(viewport, theme, &retained, dense_view);
            }
            if let Some(retained) = self.fitted_history_rows(viewport, theme, dense_view) {
                // Shape keys are relative to a layout. Do not carry them
                // across publication even when the text itself is equal.
                self.archive_shapes = None;
                return self.update_scroll(viewport, theme, &retained, dense_view);
            }
        } else if self.history.is_none() {
            let (before, old_gaps) = self.live.as_ref().expect("presented live frame");
            let frame = viewport.frame;
            let gaps = viewport.margin_gaps;
            if let Some(indices) = live_updates(before, frame, *old_gaps ^ gaps) {
                if let Some(retained) =
                    retained_scroll_rows(before, frame, *old_gaps, gaps, &indices)
                {
                    return self.update_scroll(viewport, theme, &retained, dense_view);
                }
                return self.update_live(viewport, theme, indices, dense_view);
            }
        }
        false
    }

    // GtkTextView::line_yrange reads cached metrics. Just after a splice
    // two adjacent rows can still measure as 0 and 42 instead of 21 each.
    // Shape only unwrapped, unfitted fallback rows with the font and run
    // attributes used by native_style_tag. TextIter::line_index and Pango
    // both count UTF-8 bytes. Reject incomplete or foreign style ranges.
    fn history_row_height(
        &self,
        view: &CursorTextView,
        text: &str,
        mut at: gtk4::TextIter,
        end: gtk4::TextIter,
    ) -> Option<i32> {
        let row = self.rows.get(at.line() as usize)?;
        let layout = pango::Layout::new(&view.pango_context());
        layout.set_font_description(Some(&self.tags.font.font_desc()?));
        layout.set_text(text);
        let attributes = pango::AttrList::new();
        for run in &row.tags {
            let tag = run.tag.get()?;
            if !at.has_tag(tag) || !at.has_tag(&self.tags.font) {
                return None;
            }
            let start = at.line_index() as u32;
            at.forward_to_tag_toggle(Some(tag));
            if at > end {
                return None;
            }
            let add = |attr: pango::AttrInt| {
                let mut attr: pango::Attribute = attr.into();
                attr.set_start_index(start);
                attr.set_end_index(at.line_index() as u32);
                attributes.insert(attr);
            };
            let style = run.style;
            add(pango::AttrInt::new_weight(if style.bold {
                pango::Weight::Bold
            } else {
                pango::Weight::Normal
            }));
            add(pango::AttrInt::new_style(if style.italic {
                pango::Style::Italic
            } else {
                pango::Style::Normal
            }));
            if style.fixed_space {
                add(pango::AttrInt::new_fallback(false));
            }
            if style.letter_spacing > 0 {
                add(pango::AttrInt::new_letter_spacing(style.letter_spacing));
            }
        }
        if at != end || end.line_index() as usize != text.len() {
            return None;
        }
        layout.set_attributes(Some(&attributes));
        let rounded = (layout.size().1 + pango::SCALE / 2) / pango::SCALE;
        Some(rounded + view.pixels_above_lines() + view.pixels_below_lines())
    }

    // Appending output can replace the archive layout without changing a
    // single displayed character. Rebuilding the native paragraphs then
    // discards their fallback-font line-height tags and makes the reader
    // jump until GTK fits the rows again. Compare the *actual* text and
    // every style span before retaining a fitted line across layouts.
    // Refresh copy geometry, links and source boundaries from the new page.
    fn fitted_history_rows(
        &mut self,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        view: Option<&CursorTextView>,
    ) -> Option<Vec<(usize, usize)>> {
        let before = self.history.as_ref()?;
        let (after, _) = viewport.history?;
        if self.tags.row_fit_tags.borrow().is_empty()
            || Arc::downgrade(&after.layout).ptr_eq(&before.layout)
            || self.rows.len() != viewport.height()
            || self.rows.len() > 128
            || view?.buffer() != self.buffer
            || self.buffer.has_selection()
            || self.tags.concealed_style_count != 0
            || self.buffer.tag_table().size() as usize != self.tags.owned_count()
            || self.tags.conceal_gate.text_epoch().is_none()
        {
            return None;
        }
        let mut retained = Vec::new();
        let mut text = String::new();
        let mut targets = HashMap::new();
        for (index, row) in self.rows.iter_mut().enumerate() {
            let source = viewport.row(index);
            if row.dense.is_some() || source.has_image() || row.tags.is_empty() {
                continue;
            }
            let Some(mut position) = self.buffer.iter_at_line(index as i32) else {
                continue;
            };
            let mut end = position;
            if !end.ends_line() {
                end.forward_to_line_end();
            }
            text.clear();
            let mut runs = row.tags.iter();
            let mut equal = true;
            let next = format_row(
                source,
                theme,
                None,
                &mut targets,
                &mut text,
                |len, style| {
                    let Some(old) = runs.next() else {
                        equal = false;
                        return row.tags[0].clone();
                    };
                    equal &= old.style == style
                        && old.tag.get().is_some_and(|tag| {
                            let start = position.offset();
                            if !position.has_tag(tag) {
                                return false;
                            }
                            position.forward_to_tag_toggle(Some(tag));
                            position <= end && position.offset() - start == len
                        });
                    old.clone()
                },
            );
            if equal
                && runs.next().is_none()
                && position == end
                && self
                    .buffer
                    .text(&self.buffer.iter_at_line(index as i32)?, &end, true)
                    .as_str()
                    == text
            {
                *row = next;
                retained.push((index, index));
            }
        }
        (!retained.is_empty()).then_some(retained)
    }

    fn retained_history_rows(&self, viewport: ViewportRows<'_>) -> Option<Vec<(usize, usize)>> {
        let before = self.history.as_ref()?;
        let (after, _) = viewport.history?;
        // One layout identifies immutable archive rows in their projected order.
        let layout = before.layout.upgrade()?;
        if !Arc::ptr_eq(&layout, &after.layout) {
            return None;
        }
        let height = viewport.height();
        let start = before.first.max(after.first);
        let end = before.first.min(after.first) + height;
        let live_top = after.layout.len();
        let mut retained = Vec::with_capacity(end.saturating_sub(start));
        for line in start..end {
            let unchanged = line < live_top
                || self.live.as_ref().is_some_and(|(frame, gaps)| {
                    let row = line - live_top;
                    (gaps ^ viewport.margin_gaps) & (1 << row) == 0
                        && frame.synthetic_copy_suffix_start(row)
                            == viewport.frame.synthetic_copy_suffix_start(row)
                        && frame.shares_row_paint_with(row, viewport.frame, row)
                });
            if unchanged {
                retained.push((line - before.first, line - after.first));
            }
        }
        (!retained.is_empty()).then_some(retained)
    }

    fn update_scroll(
        &mut self,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        retained: &[(usize, usize)],
        dense_view: Option<&CursorTextView>,
    ) -> bool {
        let dense_context = self.tags.dense_context(&self.buffer, dense_view);
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut old_end = self.rows.len();
        let height = viewport.height();
        if let Some(cache) = &mut self.archive_shapes {
            if dense_context
                .as_ref()
                .is_some_and(|context| !cache.matches(context))
            {
                self.archive_shapes = None;
            } else if dense_context.is_none()
                || self.live.is_some()
                || viewport.archived_rows() != height
            {
                cache.rows.clear();
            }
        }
        let mut new_end = height;
        // Edit from the bottom so the old line indices above each edit stay valid.
        for &(source, target) in retained.iter().rev() {
            if self
                .replace_scroll_gap(
                    viewport,
                    theme,
                    source + 1..old_end,
                    target + 1..new_end,
                    &mut scratch,
                    dense_context.as_ref(),
                )
                .is_none()
            {
                return false;
            }
            old_end = source;
            new_end = target;
        }
        if self
            .replace_scroll_gap(
                viewport,
                theme,
                0..old_end,
                0..new_end,
                &mut scratch,
                dense_context.as_ref(),
            )
            .is_none()
            || self.buffer.line_count() as usize != height
        {
            return false;
        }
        if let Some(view) = dense_view
            .filter(|_| retained.len() < height && self.rows.iter().any(|row| row.dense.is_some()))
        {
            // The below-text layer needs the new row positions after the splice.
            view.queue_allocate();
        }
        self.live = viewport.live_snapshot();
        self.history = viewport.history_position();
        scratch.targets.clear();
        self.scratch = scratch;
        true
    }

    fn replace_scroll_gap(
        &mut self,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        old: Range<usize>,
        new: Range<usize>,
        scratch: &mut RowPaintScratch,
        dense_context: Option<&pango::Context>,
    ) -> Option<()> {
        if old.is_empty() && new.is_empty() {
            return Some(());
        }
        // The retained-history check already identified a single layout.
        let archive = self
            .history
            .as_ref()
            .zip(viewport.history)
            .filter(|(_, (_, page))| {
                self.archive_shapes.is_some()
                    && dense_context.is_some()
                    && self.live.is_none()
                    && page.row_count == viewport.height()
            })
            .map(|(before, (after, _))| (before.first + old.start, after.first));
        let tail = old.end == self.rows.len();
        // Middle and leading gaps own the newline after each of their rows.
        // A tail gap owns the newline immediately after the last retained row.
        let (mut start, mut end) = if tail {
            let mut start = self.buffer.iter_at_line(old.start.checked_sub(1)? as i32)?;
            if !start.ends_line() {
                start.forward_to_line_end();
            }
            (start, self.buffer.end_iter())
        } else {
            (
                self.buffer.iter_at_line(old.start as i32)?,
                self.buffer.iter_at_line(old.end as i32)?,
            )
        };
        if start != end
            && !self
                .conceal_trust
                .gate
                .delete(&self.buffer, &mut start, &mut end)
        {
            return None;
        }
        let mut painted = Vec::with_capacity(new.len());
        // A single row needs the same cached archive shape and newline
        // ownership as a longer run. Insert them in one GTK mutation.
        if !new.is_empty() {
            scratch.text.clear();
            scratch.run_lengths.clear();
            for index in new {
                if tail || !painted.is_empty() {
                    scratch.text.push('\n');
                }
                let source = viewport.row(index);
                let text_start = scratch.text.len();
                let first_run = scratch.run_lengths.len();
                let mut row = format_row(
                    source,
                    theme,
                    viewport.caret(index),
                    &mut scratch.targets,
                    &mut scratch.text,
                    |length, style| {
                        scratch.run_lengths.push(length);
                        self.tags.style_entry(style)
                    },
                );
                row.dense = dense_context
                    .filter(|_| !source.blinking_block(viewport.caret(index)))
                    .and_then(|context| {
                        archive
                            .and_then(|(_, first)| {
                                self.archive_shapes.as_mut()?.take(first + index, context)
                            })
                            .or_else(|| {
                                DenseRow::prepare(
                                    context,
                                    theme,
                                    source,
                                    &scratch.text[text_start..],
                                    &row.tags,
                                    &scratch.run_lengths[first_run..],
                                    DenseReuse::recent(&painted),
                                )
                            })
                    });
                if row.has_prompt_runs() {
                    row.native_run_lengths = scratch.run_lengths[first_run..].into();
                }
                painted.push(row);
            }
            if !tail {
                scratch.text.push('\n');
            }
            insert_formatted_rows(
                &self.buffer,
                &mut start,
                &painted,
                scratch,
                &mut self.tags,
                tail,
                !tail,
            );
        }
        let cache = &mut self.archive_shapes;
        self.tags.retire(
            &self.buffer,
            self.rows
                .splice(old, painted)
                .enumerate()
                .flat_map(|(index, mut row)| {
                    if let (Some((first, _)), Some(cache)) = (archive, cache.as_mut()) {
                        if let Some(dense) = row.dense.take() {
                            cache.remember(first + index, dense);
                        }
                    }
                    row.tags
                }),
        );
        Some(())
    }

    fn update_live(
        &mut self,
        viewport: ViewportRows<'_>,
        theme: &PaintTheme<'_>,
        indices: Vec<usize>,
        dense_view: Option<&CursorTextView>,
    ) -> bool {
        if indices.is_empty() {
            self.live = viewport.live_snapshot();
            return true;
        }
        let dense_context = self.tags.dense_context(&self.buffer, dense_view);
        let mut scratch = None;
        let mut retired = Vec::new();
        let mut repaint_dense_text = false;
        // Only freshly prepared neighbors can supply an entire styled row.
        // The previous frame can supply glyphs at the same row index.
        let mut prepared = 0..0;
        for index in indices {
            let cursor_only = dense_view.is_some()
                && self.live.as_ref().is_some_and(|(before, gaps)| {
                    (gaps ^ viewport.margin_gaps) & (1 << index) == 0
                        && before.synthetic_copy_suffix_start(index)
                            == viewport.frame.synthetic_copy_suffix_start(index)
                        && before.shares_row_paint_with(index, viewport.frame, index)
                });
            let paints_block = |cursor: Cursor| {
                cursor.visible
                    && cursor.shape == CursorShape::Block
                    && cursor.paint_position().0 == index
            };
            if cursor_only
                && !paints_block(self.live.as_ref().expect("presented live frame").0.cursor())
                && !paints_block(viewport.frame.cursor())
            {
                let cursor = viewport.caret(index);
                let painted = &mut self.rows[index];
                painted.cursor =
                    cursor.map(|cursor| painted.character_offset(cursor.paint_position().1));
                painted.blank_tail = viewport.row(index).blank_tail(cursor);
                continue;
            }
            if cursor_only {
                let old = self.live.as_ref().expect("presented live frame").0.cursor();
                let columns = [old, viewport.frame.cursor()]
                    .map(|cursor| paints_block(cursor).then(|| cursor.paint_position().1));
                if let Some(committed) = self.update_native_cursor_row(
                    index,
                    viewport.row(index),
                    theme,
                    viewport.caret(index),
                    columns,
                    &mut retired,
                ) {
                    if !committed {
                        return false;
                    }
                    continue;
                }
            }
            if let Some(view) = dense_view {
                if let Some(committed) = self.replace_ascii_span(viewport, index, view) {
                    if !committed {
                        return false;
                    }
                    continue;
                }
            }
            let scratch = scratch.get_or_insert_with(|| std::mem::take(&mut self.scratch));
            if prepared.end != index {
                prepared = index..index;
            }
            let mut painted = prepare_row(
                viewport.row(index),
                theme,
                &mut self.tags,
                viewport.caret(index),
                scratch,
                dense_context.as_ref(),
                DenseReuse {
                    recent: &self.rows[prepared.clone()],
                    previous: Some(&self.rows[index]),
                },
            );
            prepared.end = index + 1;
            let previous = &self.rows[index];
            let native = previous.dense.is_none() && painted.dense.is_none();
            // A style-only change must preserve the mounted text, including
            // the original UTF-8 of wide glyphs and combining sequences.
            let style_only = !cursor_only
                && native
                && dense_view.is_some()
                && previous.conceal_lengths.is_none()
                && painted.conceal_lengths.is_none()
                && previous.tags.len() < dense_rows::MIN_STYLE_RUNS
                && painted.tags.len() < dense_rows::MIN_STYLE_RUNS
                && !viewport.row(index).has_image()
                && self.conceal_trust.gate.current()
                && self.live.as_ref().is_some_and(|(before, _)| {
                    before.inline_image_rows(index).next().is_none()
                        && before.rows()[index]
                            .cells
                            .iter()
                            .zip(viewport.frame.rows()[index].cells.iter())
                            .all(|(old, new)| old.character == new.character)
                })
                && self.line_matches(index, &scratch.text);
            let can_retag = native && (cursor_only || style_only);
            let materialized =
                can_retag && painted.tags.iter().all(|entry| entry.tag.get().is_some());
            let retag = can_retag
                && (materialized
                    || ((style_only || !previous.column_spans.is_empty())
                        && self.conceal_trust.private_tag_additions()))
                && self.conceal_trust.private_tag_ranges();
            if retag && !materialized {
                // Both callbacks and existing ranges are private. Register
                // missing styles before creating any live text iterators.
                for entry in &painted.tags {
                    self.tags.materialize(&self.buffer, entry);
                    if !self.conceal_trust.gate.current() {
                        return false;
                    }
                }
            }
            let Some(mut start) = self.buffer.iter_at_line(index as i32) else {
                return false;
            };
            let mut end = start;
            end.forward_to_line_end();
            #[cfg(test)]
            repaint_probe::record_prompt_route(
                index,
                native,
                cursor_only,
                style_only,
                dense_view.is_some(),
            );
            let prompt_edit = if native && !cursor_only && !style_only && dense_view.is_some() {
                self.edit_prompt(
                    index,
                    start,
                    end,
                    &painted,
                    scratch,
                    paints_block(viewport.frame.cursor()),
                )
            } else {
                None
            };
            if let Some(committed) = prompt_edit {
                if !committed {
                    return false;
                }
            } else if retag {
                let previous = &self.rows[index];
                let committed = if style_only
                    && previous.native_run_lengths.as_ref() == scratch.run_lengths
                {
                    self.retag_changed_runs(index, start, end, &painted)
                } else if style_only || previous.column_spans.is_empty() {
                    self.retag_native_row(index, start, end, &painted, &scratch.run_lengths)
                } else {
                    let old = self.live.as_ref().expect("presented live frame").0.cursor();
                    let ranges = [old, viewport.frame.cursor()].map(|cursor| {
                        paints_block(cursor)
                            .then(|| previous.character_range(cursor.paint_position().1))
                    });
                    self.retag_cursor_spans(start, end, &painted.tags, &scratch.run_lengths, ranges)
                };
                if !committed {
                    return false;
                }
            } else if self.rows[index].dense.as_ref().is_some_and(|previous| {
                painted.dense.as_ref().is_some_and(|dense| {
                    previous.matches_text(&scratch.text)
                        && self.tags.preserves_dense_text(
                            &self.buffer,
                            &start,
                            &end,
                            &scratch.text,
                            dense,
                        )
                })
            }) {
                repaint_dense_text = true;
            } else {
                if !self
                    .conceal_trust
                    .gate
                    .delete(&self.buffer, &mut start, &mut end)
                {
                    return false;
                }
                insert_prepared_row(&self.buffer, &mut start, &painted, &mut self.tags, scratch);
            }
            if painted.has_prompt_runs()
                || (retag
                    && painted.conceal_lengths.is_none()
                    && painted.tags.len() + 4 < dense_rows::MIN_STYLE_RUNS)
            {
                let mut lengths = std::mem::take(&mut self.rows[index].native_run_lengths);
                if lengths.len() == scratch.run_lengths.len() {
                    lengths.copy_from_slice(&scratch.run_lengths);
                } else {
                    lengths = scratch.run_lengths.as_slice().into();
                }
                painted.native_run_lengths = lengths;
            }
            let replaced = std::mem::replace(&mut self.rows[index], painted);
            if retired.is_empty() {
                retired = replaced.tags;
            } else {
                retired.extend(replaced.tags);
            }
        }
        // A style removed from one row can reappear in a later dirty row.
        // Keep the old references until all replacement rows have reused them.
        self.tags.retire(&self.buffer, retired.into_iter());
        if let Some(view) = dense_view.filter(|_| repaint_dense_text) {
            view.queue_draw();
        }
        self.live = viewport.live_snapshot();
        if let Some(mut scratch) = scratch {
            scratch.targets.clear();
            self.scratch = scratch;
        }
        true
    }

    fn update_native_cursor_row(
        &mut self,
        index: usize,
        source: RowSource<'_>,
        theme: &PaintTheme<'_>,
        caret: Option<Cursor>,
        block_columns: [Option<usize>; 2],
        retired: &mut Vec<Rc<StyleTag>>,
    ) -> Option<bool> {
        let row = &self.rows[index];
        // Each changed glyph can introduce two style boundaries. Keep the
        // previous and new rows below dense-paint admission without shaping.
        if row.dense.is_some()
            || row.conceal_lengths.is_some()
            || row.blank_tail.is_none()
            || row.tags.len() + 4 >= dense_rows::MIN_STYLE_RUNS
            || row.tags.len() != row.native_run_lengths.len()
            || source.has_image()
            || !self.conceal_trust.private_tag_ranges()
        {
            return None;
        }
        let ranges = block_columns.map(|col| col.map(|col| row.character_range(col)));
        let cursor = caret.map(|caret| row.character_offset(caret.paint_position().1));
        if ranges[0] != ranges[1] {
            let mut changes =
                [0, 1].map(|at| Some((ranges[at].clone()?, block_columns[at]?, at == 1)));
            changes.sort_unstable_by_key(|entry| entry.as_ref().map(|(range, _, _)| range.start));
            let mut changes = changes.into_iter().flatten().peekable();
            let mut tags: Vec<Rc<StyleTag>> = Vec::with_capacity(row.tags.len() + 4);
            let mut lengths = Vec::<i32>::with_capacity(row.tags.len() + 4);
            let mut push = |entry: &Rc<StyleTag>, length| {
                if length == 0 {
                    return;
                }
                if tags.last().is_some_and(|last| Rc::ptr_eq(last, entry)) {
                    *lengths.last_mut().expect("last cursor style length") += length;
                } else {
                    tags.push(Rc::clone(entry));
                    lengths.push(length);
                }
            };
            let cells = &source.row()?.cells;
            let underlines = source.underline_colors();
            let mut offset = 0;
            let mut materialized = true;
            for (entry, length) in row.tags.iter().zip(row.native_run_lengths.iter()) {
                let stop = offset + length;
                while changes
                    .peek()
                    .is_some_and(|(range, _, _)| range.start < stop)
                {
                    let (range, column, block) = changes.next()?;
                    if offset > range.start || range.end > stop {
                        return None;
                    }
                    let column = column
                        .checked_sub(usize::from(cells.get(column)?.flags.wide_continuation()))?;
                    let cell = &cells[column];
                    let color = underlines
                        .get(underlines.partition_point(|run| usize::from(run.end) <= column))
                        .filter(|run| usize::from(run.start) <= column)
                        .map(|run| run.color);
                    let mut style = TerminalView::style(theme, cell, color, block);
                    style.fixed_space = entry.style.fixed_space;
                    style.letter_spacing = entry.style.letter_spacing;
                    let replacement = if let Some(known) = self
                        .tags
                        .styles
                        .get(&style)
                        .filter(|known| known.tag.get().is_some())
                    {
                        Rc::clone(known)
                    } else {
                        if materialized
                            && (row.column_spans.is_empty()
                                || !self.conceal_trust.private_tag_additions())
                        {
                            return None;
                        }
                        materialized = false;
                        self.tags.style_entry(style)
                    };
                    push(entry, range.start - offset);
                    push(&replacement, range.end - range.start);
                    offset = range.end;
                }
                push(entry, stop - offset);
                offset = stop;
            }
            if changes.next().is_some() {
                return None;
            }
            if !materialized {
                for entry in tags.iter().filter(|entry| entry.tag.get().is_none()) {
                    self.tags.materialize(&self.buffer, entry);
                    if !self.conceal_trust.gate.current() {
                        return Some(false);
                    }
                }
            }
            let Some(start) = self.buffer.iter_at_line(index as i32) else {
                return Some(false);
            };
            let mut end = start;
            end.forward_to_line_end();
            if !self.retag_cursor_spans(start, end, &tags, &lengths, ranges) {
                return Some(false);
            }
            let row = &mut self.rows[index];
            retired.extend(std::mem::replace(&mut row.tags, tags));
            row.native_run_lengths = lengths.into_boxed_slice();
        }
        self.rows[index].cursor = cursor;
        self.rows[index].blank_tail = source.blank_tail(caret);
        Some(true)
    }

    fn line_matches(&self, index: usize, text: &str) -> bool {
        let Some(start) = self.buffer.iter_at_line(index as i32) else {
            return false;
        };
        let mut end = start;
        end.forward_to_line_end();
        self.buffer.text(&start, &end, true).as_str() == text
    }

    // Both rows have the same run boundaries. Change just the affected
    // ranges and leave all other tags, marks and the font range in place.
    fn retag_changed_runs(
        &self,
        index: usize,
        line: gtk4::TextIter,
        end: gtk4::TextIter,
        row: &PresentedRow,
    ) -> bool {
        let old = &self.rows[index];
        let gate = &self.conceal_trust.gate;
        let mut offset = 0;
        for ((before, after), &length) in old
            .tags
            .iter()
            .zip(&row.tags)
            .zip(old.native_run_lengths.iter())
        {
            if !Rc::ptr_eq(before, after) {
                let (Some(from), Some(to)) = (before.tag.get(), after.tag.get()) else {
                    return false;
                };
                let mut start = line;
                start.forward_chars(offset);
                let mut stop = start;
                stop.forward_chars(length);
                if stop > end || stop.offset() - line.offset() != offset + length {
                    return false;
                }
                gate.owned([0, 0, 1, 0, 0, 0], || {
                    self.buffer.remove_tag(from, &start, &stop)
                });
                if !gate.current() {
                    return false;
                }
                gate.owned([0, 1, 0, 0, 0, 0], || {
                    self.buffer.apply_tag(to, &start, &stop)
                });
                if !gate.current() {
                    return false;
                }
            }
            offset += length;
        }
        offset == end.offset() - line.offset()
    }

    // A cursor move or style change may leave the text unchanged.
    fn retag_native_row(
        &mut self,
        index: usize,
        mut start: gtk4::TextIter,
        end: gtk4::TextIter,
        row: &PresentedRow,
        run_lengths: &[i32],
    ) -> bool {
        let gate = &self.conceal_trust.gate;
        let old = &self.rows[index].tags;
        for (index, entry) in old.iter().enumerate() {
            if old[..index].iter().any(|prior| Rc::ptr_eq(prior, entry)) {
                continue;
            }
            let Some(tag) = entry.tag.get() else {
                return false;
            };
            gate.owned([0, 0, 1, 0, 0, 0], || {
                self.buffer.remove_tag(tag, &start, &end)
            });
            if !gate.current() {
                return false;
            }
        }
        for (entry, length) in row.tags.iter().zip(run_lengths) {
            let mut stop = start;
            stop.forward_chars(*length);
            if stop.offset() - start.offset() != *length || stop > end {
                return false;
            }
            let tag = entry.tag.get().expect("materialized cursor row style");
            gate.owned([0, 1, 0, 0, 0, 0], || {
                self.buffer.apply_tag(tag, &start, &stop)
            });
            if !gate.current() {
                return false;
            }
            start = stop;
        }
        start == end
    }

    fn retag_cursor_spans(
        &self,
        line: gtk4::TextIter,
        end: gtk4::TextIter,
        tags: &[Rc<StyleTag>],
        run_lengths: &[i32],
        ranges: [Option<Range<i32>>; 2],
    ) -> bool {
        if ranges[0] == ranges[1] {
            return true;
        }
        let gate = &self.conceal_trust.gate;
        for range in ranges.into_iter().flatten() {
            let mut offset = 0;
            let mut desired = None;
            for (style, length) in tags.iter().zip(run_lengths) {
                let stop = offset + length;
                if offset <= range.start && range.end <= stop {
                    desired = style.tag.get();
                    break;
                }
                offset = stop;
            }
            let Some(desired) = desired else { return false };
            let mut from = line;
            from.forward_chars(range.start);
            let mut to = from;
            to.forward_chars(range.end - range.start);
            if to.offset() - line.offset() != range.end || to > end {
                return false;
            }
            let tags = from.tags();
            if tags.len() != 2 || !tags.contains(&self.tags.font) {
                return false;
            }
            let Some(old) = tags.iter().find(|tag| *tag != &self.tags.font) else {
                return false;
            };
            if old == desired {
                continue;
            }
            gate.owned([0, 0, 1, 0, 0, 0], || {
                self.buffer.remove_tag(old, &from, &to)
            });
            if !gate.current() {
                return false;
            }
            gate.owned([0, 1, 0, 0, 0, 0], || {
                self.buffer.apply_tag(desired, &from, &to)
            });
            if !gate.current() {
                return false;
            }
        }
        true
    }

    // Compare native style runs in GTK character coordinates. Neither
    // display columns nor UTF-8 byte counts can serve as GTK offsets.
    // None declines before mutation. Some(false) requests a full repair.
    fn edit_prompt(
        &self,
        index: usize,
        line: gtk4::TextIter,
        end: gtk4::TextIter,
        next: &PresentedRow,
        scratch: &RowPaintScratch,
        block_cursor: bool,
    ) -> Option<bool> {
        let previous = &self.rows[index];
        #[cfg(test)]
        repaint_probe::record_prompt_attempt(
            previous,
            next,
            scratch,
            block_cursor,
            &self.conceal_trust.gate,
        );
        let (from, to) = (previous.cursor?, next.cursor?);
        if block_cursor && previous.tags.len().checked_add(1) == Some(next.tags.len()) {
            return self.edit_mixed_block(previous, next, scratch, line, end, (from, to));
        }
        if block_cursor && next.tags.len().checked_add(1) == Some(previous.tags.len()) {
            return self.erase_mixed_block(previous, next, scratch, line, end, (from, to));
        }
        if !previous.has_prompt_runs()
            || !next.has_prompt_runs()
            || previous.tags.len() != next.tags.len()
            || !previous
                .tags
                .iter()
                .zip(&next.tags)
                .all(|(a, b)| Rc::ptr_eq(a, b))
            || !self.conceal_trust.private_tag_ranges()
        {
            return None;
        }

        let lengths = &scratch.run_lengths;
        let keep = lengths
            .len()
            .checked_sub(if block_cursor { 3 } else { 1 })?;
        if previous.native_run_lengths.get(..keep)? != &lengths[..keep] {
            return if block_cursor {
                None
            } else {
                self.advance_prompt_tail(previous, next, scratch, line, end, (from, to))
            };
        }
        if !previous.line_separators.is_empty() || !next.line_separators.is_empty() {
            return None;
        }
        let prefix: i32 = lengths[..keep].iter().sum();
        let old = self.buffer.text(&line, &end, true);
        let new = scratch.text.as_str();
        let (edit, style) = if block_cursor {
            if from <= prefix || to != prefix + lengths[keep] || lengths[keep + 1] != 1 {
                return None;
            }
            let block = previous.tags[keep + 1].tag.get()?;
            let mut caret = line;
            caret.forward_chars(from);
            let mut after = caret;
            after.forward_char();
            if !caret.starts_tag(Some(block)) || !after.ends_tag(Some(block)) {
                return None;
            }
            // Typed input can have a different foreground from the empty
            // cells replenished by backspace on the other side of the block.
            let style = if from < to { keep } else { keep + 2 };
            (PromptEdit::at_block(&old, new, from, to)?, style)
        } else {
            (PromptEdit::in_tail(&old, new, prefix)?, keep)
        };
        let tag = next.tags[style].tag.get()?;
        let gate = &self.conceal_trust.gate;
        let offset = line.offset();
        if !edit.remove.is_empty() {
            let mut start = self.buffer.iter_at_offset(offset + edit.remove.start);
            let mut stop = self.buffer.iter_at_offset(offset + edit.remove.end);
            if !gate.delete(&self.buffer, &mut start, &mut stop) || !gate.current() {
                return Some(false);
            }
        }
        if !edit.text.is_empty() {
            let mut at = self.buffer.iter_at_offset(offset + edit.insert);
            if !gate.insert(&self.buffer, &mut at, edit.text, &[&self.tags.font, tag]) {
                return Some(false);
            }
        }
        Some(gate.current())
    }

    // A wide scalar can advance the penultimate run even without a block
    // caret. Only retain the exact mounted run boundary and remove blanks.
    fn advance_prompt_tail(
        &self,
        previous: &PresentedRow,
        next: &PresentedRow,
        scratch: &RowPaintScratch,
        line: gtk4::TextIter,
        end: gtk4::TextIter,
        cursors: (i32, i32),
    ) -> Option<bool> {
        let (from, to) = cursors;
        if !previous.links.is_empty()
            || !next.links.is_empty()
            || !previous.line_separators.is_empty()
            || !next.line_separators.is_empty()
            || !self.conceal_trust.private_tag_ranges()
        {
            return None;
        }
        let old = self.buffer.text(&line, &end, true);
        let new = scratch.text.as_str();
        let plan = prompt_mixed::TailAdvance::plan(
            (&previous.tags, &previous.native_run_lengths),
            (&next.tags, &scratch.run_lengths),
            (from, to),
            (
                end.offset().checked_sub(line.offset())?,
                i32::try_from(new.chars().count()).ok()?,
            ),
            Rc::ptr_eq,
        )?;
        let inserted = plan.insertion(&old, new, from, to)?;

        let typed = previous.tags.len().checked_sub(2)?;
        let tag = previous.tags[typed].tag.get()?;
        let tail = previous.tags[typed + 1].tag.get()?;
        let offset = line.offset().checked_add(from)?;
        let stop = offset.checked_add(plan.removed)?;
        let finish = offset.checked_add(plan.added)?;
        let exact = |pos, tag: &gtk4::TextTag| {
            let tags = self.buffer.iter_at_offset(pos).tags();
            tags.len() == 2 && tags.contains(&self.tags.font) && tags.contains(tag)
        };
        if !exact(offset.checked_sub(1)?, tag)
            || !self.buffer.iter_at_offset(offset).starts_tag(Some(tail))
            || !(offset..=stop).all(|pos| exact(pos, tail))
        {
            return None;
        }
        self.buffer
            .char_count()
            .checked_sub(plan.removed)?
            .checked_add(plan.added)?;
        let gate = &self.conceal_trust.gate;
        let mut start = self.buffer.iter_at_offset(offset);
        let mut end = self.buffer.iter_at_offset(stop);
        if !gate.delete(&self.buffer, &mut start, &mut end) || !gate.current() {
            return Some(false);
        }
        let mut at = self.buffer.iter_at_offset(offset);
        if !gate.insert(&self.buffer, &mut at, inserted, &[&self.tags.font, tag]) || !gate.current()
        {
            return Some(false);
        }
        // If GTK inherited an unexpected style, use the existing repair path.
        Some((offset..finish).all(|pos| exact(pos, tag)) && exact(finish, tail))
    }

    // Admit only a forward block-caret edit that extends the last typed run
    // and adds exactly one already-materialized style before the retained
    // cursor. The old single-run, erase and general repaint paths are intact.
    fn edit_mixed_block(
        &self,
        previous: &PresentedRow,
        next: &PresentedRow,
        scratch: &RowPaintScratch,
        line: gtk4::TextIter,
        end: gtk4::TextIter,
        cursors: (i32, i32),
    ) -> Option<bool> {
        let (from, to) = cursors;
        if !previous.has_prompt_runs()
            || !next.has_prompt_runs()
            || !previous.links.is_empty()
            || !next.links.is_empty()
            || !previous.line_separators.is_empty()
            || !next.line_separators.is_empty()
            || !self.conceal_trust.private_tag_ranges()
        {
            return None;
        }
        let old = self.buffer.text(&line, &end, true);
        let new = scratch.text.as_str();
        let plan = prompt_mixed::MixedBlock::plan(
            (&previous.tags, &previous.native_run_lengths),
            (&next.tags, &scratch.run_lengths),
            (from, to),
            (
                end.offset().checked_sub(line.offset())?,
                i32::try_from(new.chars().count()).ok()?,
            ),
            Rc::ptr_eq,
        )?;
        let edit = PromptEdit::at_block(&old, new, from, to)?;
        if edit.insert != from
            || edit.remove
                != (from.checked_add(1)?..from.checked_add(1)?.checked_add(plan.removed)?)
            || i32::try_from(edit.text.chars().count()).ok()?
                != plan.first.checked_add(plan.second)?
        {
            return None;
        }

        let (_, old_tail) = PromptEdit::split(&old, edit.remove.start)?;
        let (removed, _) = PromptEdit::split(old_tail, plan.removed)?;
        if !removed.chars().all(|ch| ch == ' ') {
            return None;
        }

        // Both insertion neighbours must be distinct, exact native runs.
        // All tags are already materialized; no tag-added callbacks run.
        let typed = previous.tags.len() - 3;
        let first = next.tags[typed].tag.get()?;
        let second = next.tags[typed + 1].tag.get()?;
        let block = previous.tags[typed + 1].tag.get()?;
        let tail = previous.tags[typed + 2].tag.get()?;
        let offset = line.offset();
        let caret = self.buffer.iter_at_offset(offset.checked_add(from)?);
        let left = self.buffer.iter_at_offset(caret.offset().checked_sub(1)?);
        let after = self.buffer.iter_at_offset(caret.offset().checked_add(1)?);
        let exact = |at: &gtk4::TextIter, tag: &gtk4::TextTag| {
            let tags = at.tags();
            tags.len() == 2 && tags.contains(&self.tags.font) && tags.contains(tag)
        };
        if !exact(&left, first)
            || !exact(&caret, block)
            || !exact(&after, tail)
            || !caret.starts_tag(Some(block))
            || !after.ends_tag(Some(block))
        {
            return None;
        }

        let inserted = caret.offset(); // scalar offset is unchanged by the tail deletion
        let split = inserted.checked_add(plan.first)?;
        let finish = split.checked_add(plan.second)?;
        // Also prove the complete buffer's final character count is representable.
        self.buffer
            .char_count()
            .checked_sub(plan.removed)?
            .checked_add(plan.first.checked_add(plan.second)?)?;
        let gate = &self.conceal_trust.gate;
        let mut start = self
            .buffer
            .iter_at_offset(offset.checked_add(edit.remove.start)?);
        let mut stop = self
            .buffer
            .iter_at_offset(offset.checked_add(edit.remove.end)?);
        if !gate.delete(&self.buffer, &mut start, &mut stop) || !gate.current() {
            return Some(false);
        }
        let mut at = self.buffer.iter_at_offset(inserted);
        if !gate.insert(&self.buffer, &mut at, edit.text, &[&self.tags.font]) || !gate.current() {
            return Some(false);
        }
        // Inspect only the bounded inserted span. A foreign/unexpected GTK
        // inheritance must trigger a repair rather than leave a second tag.
        for (position, stop, tag) in [(inserted, split, first), (split, finish, second)] {
            for scalar in position..stop {
                let tags = self.buffer.iter_at_offset(scalar).tags();
                if tags
                    .iter()
                    .any(|entry| entry != &self.tags.font && entry != tag)
                {
                    return Some(false);
                }
            }
            let begin = self.buffer.iter_at_offset(position);
            let end = self.buffer.iter_at_offset(stop);
            gate.owned([0, 1, 0, 0, 0, 0], || {
                self.buffer.apply_tag(tag, &begin, &end)
            });
            if !gate.current() {
                return Some(false);
            }
        }
        Some(true)
    }

    // Remove exactly the last typed style run before a retained block
    // cursor and restore only ASCII blanks to the original tail style.
    fn erase_mixed_block(
        &self,
        previous: &PresentedRow,
        next: &PresentedRow,
        scratch: &RowPaintScratch,
        line: gtk4::TextIter,
        end: gtk4::TextIter,
        cursors: (i32, i32),
    ) -> Option<bool> {
        let (from, to) = cursors;
        if !previous.has_prompt_runs()
            || !next.has_prompt_runs()
            || !previous.links.is_empty()
            || !next.links.is_empty()
            || !previous.line_separators.is_empty()
            || !next.line_separators.is_empty()
            || !self.conceal_trust.private_tag_ranges()
        {
            return None;
        }
        let old = self.buffer.text(&line, &end, true);
        let new = scratch.text.as_str();
        let plan = prompt_mixed::MixedBlockErase::plan(
            (&previous.tags, &previous.native_run_lengths),
            (&next.tags, &scratch.run_lengths),
            (from, to),
            (
                end.offset().checked_sub(line.offset())?,
                i32::try_from(new.chars().count()).ok()?,
            ),
            Rc::ptr_eq,
        )?;
        let edit = PromptEdit::at_block(&old, new, from, to)?;
        if edit.remove != (to..from)
            || edit.insert != to.checked_add(1)?
            || i32::try_from(edit.text.chars().count()).ok()? != plan.added
            || !edit.text.chars().all(|ch| ch == ' ')
        {
            return None;
        }

        let typed = next.tags.len() - 3;
        let left = previous.tags[typed].tag.get()?;
        let removed = previous.tags[typed + 1].tag.get()?;
        let block = previous.tags[typed + 2].tag.get()?;
        let tail = previous.tags[typed + 3].tag.get()?;
        let offset = line.offset();
        let start = offset.checked_add(to)?;
        let stop = offset.checked_add(from)?;
        let caret = self.buffer.iter_at_offset(stop);
        let after = self.buffer.iter_at_offset(stop.checked_add(1)?);
        let exact = |at: &gtk4::TextIter, tag: &gtk4::TextTag| {
            let tags = at.tags();
            tags.len() == 2 && tags.contains(&self.tags.font) && tags.contains(tag)
        };
        if !exact(&self.buffer.iter_at_offset(start.checked_sub(1)?), left)
            || !exact(&caret, block)
            || !exact(&after, tail)
            || !caret.starts_tag(Some(block))
            || !after.ends_tag(Some(block))
            || !(start..stop).all(|pos| exact(&self.buffer.iter_at_offset(pos), removed))
        {
            return None;
        }

        // Delete first, so the insertion point is now just after the same
        // caret and before the original tail. Prove every resulting offset
        // before dispatching any mutation signal.
        let inserted = start.checked_add(1)?;
        let finish = inserted.checked_add(plan.added)?;
        self.buffer
            .char_count()
            .checked_sub(plan.removed)?
            .checked_add(plan.added)?;
        let gate = &self.conceal_trust.gate;
        let mut begin = self.buffer.iter_at_offset(start);
        let mut end = self.buffer.iter_at_offset(stop);
        if !gate.delete(&self.buffer, &mut begin, &mut end) || !gate.current() {
            return Some(false);
        }
        let mut at = self.buffer.iter_at_offset(inserted);
        if !gate.insert(&self.buffer, &mut at, edit.text, &[&self.tags.font]) || !gate.current() {
            return Some(false);
        }
        // As in the forward case, reject unexpected inherited tags on the
        // bounded new span before applying the existing native tail style.
        for pos in inserted..finish {
            let tags = self.buffer.iter_at_offset(pos).tags();
            if tags.iter().any(|tag| tag != &self.tags.font && tag != tail) {
                return Some(false);
            }
        }
        let begin = self.buffer.iter_at_offset(inserted);
        let end = self.buffer.iter_at_offset(finish);
        gate.owned([0, 1, 0, 0, 0, 0], || {
            self.buffer.apply_tag(tail, &begin, &end)
        });
        Some(gate.current())
    }

    fn replace_ascii_span(
        &mut self,
        viewport: ViewportRows<'_>,
        index: usize,
        view: &CursorTextView,
    ) -> Option<bool> {
        let painted = &self.rows[index];
        if painted.dense.is_some()
            || painted.tags.len() != 1
            || !painted.links.is_empty()
            || !painted.column_spans.is_empty()
            || !painted.line_separators.is_empty()
            || painted.blank_tail.is_none()
        {
            return None;
        }
        let (before, gaps) = self.live.as_ref()?;
        let frame = viewport.frame;
        let block_on_row = |cursor: Cursor| {
            cursor.visible
                && cursor.shape == CursorShape::Block
                && cursor.paint_position().0 == index
        };
        if (gaps ^ viewport.margin_gaps) & (1 << index) != 0
            || block_on_row(before.cursor())
            || block_on_row(frame.cursor())
            || before.synthetic_copy_suffix_start(index) != frame.synthetic_copy_suffix_start(index)
            || before.rows()[index].wrapped
            || frame.rows()[index].wrapped
            || before.underline_color_runs(index) != frame.underline_color_runs(index)
        {
            return None;
        }
        let old = &before.rows()[index].cells;
        let new = &frame.rows()[index].cells;
        if old.len() != new.len() {
            return None;
        }
        let first = old.iter().zip(new.iter()).position(|(a, b)| a != b)?;
        let end = new.len()
            - old[first..]
                .iter()
                .zip(new[first..].iter())
                .rev()
                .take_while(|(a, b)| a == b)
                .count();
        if first == 0 && end == new.len() {
            return None;
        }
        if before.row_clusters(index).next().is_some()
            || frame.row_clusters(index).next().is_some()
            || frame.inline_image_rows(index).next().is_some()
            || old.iter().zip(new.iter()).any(|(a, b)| {
                !matches!(a.character, ' '..='~')
                    || !matches!(b.character, ' '..='~')
                    || a.foreground != b.foreground
                    || a.background != b.background
                    || a.flags != b.flags
                    || !a.hyperlink_id.is_none()
                    || !b.hyperlink_id.is_none()
            })
            || self.buffer.tag_table().size() as usize
                != self.tags.owned_count() + cursor_animation_tag_count(&self.buffer, Some(view))
        {
            return None;
        }
        let tag = painted.tags[0].tag.get()?;
        let mut start = self.buffer.iter_at_line(index as i32)?;
        let mut line_end = start;
        line_end.forward_to_line_end();
        let tags = start.tags();
        let mut toggle = start;
        if tags.len() != 2
            || !tags.contains(&self.tags.font)
            || !tags.contains(tag)
            || (toggle.forward_to_tag_toggle(None::<&gtk4::TextTag>) && toggle < line_end)
        {
            return None;
        }
        // Outside edits invalidate the counted publication. In that case
        // check the mounted line before retaining any of its text.
        let gate = &self.conceal_trust.gate;
        let trusted = gate.current();
        if !trusted {
            let text = self.buffer.text(&start, &line_end, true);
            if text.len() != old.len()
                || text
                    .bytes()
                    .zip(old.iter())
                    .any(|(byte, cell)| byte != cell.character as u8)
            {
                return None;
            }
        }
        start.forward_chars(first as i32);
        let mut stop = start;
        stop.forward_chars((end - first) as i32);
        self.scratch.text.clear();
        self.scratch
            .text
            .extend(new[first..end].iter().map(|cell| cell.character));
        if !gate.delete(&self.buffer, &mut start, &mut stop) || (trusted && !gate.current()) {
            return Some(false);
        }
        // Strictly inside one run GTK already extends both tags through
        // inserted text. At either edge assign the tags explicitly.
        let explicit = [&self.tags.font, tag];
        let tags = if trusted && first > 0 && end < new.len() {
            &[][..]
        } else {
            &explicit[..]
        };
        if !gate.insert(&self.buffer, &mut start, &self.scratch.text, tags) {
            return Some(false);
        }
        let cursor = viewport.caret(index);
        self.rows[index].copy.suffix_start = viewport.row(index).copy_suffix_start();
        self.rows[index].cursor = cursor.map(|cursor| cursor.paint_position().1 as i32);
        self.rows[index].blank_tail = viewport.row(index).blank_tail(cursor);
        Some(!trusted || gate.current())
    }
}

// A replacement within a single native style. The removal range belongs
// to the mounted text. The insertion offset is measured after removal.
struct PromptEdit<'a> {
    remove: Range<i32>,
    insert: i32,
    text: &'a str,
}

impl<'a> PromptEdit<'a> {
    fn split(text: &str, offset: i32) -> Option<(&str, &str)> {
        let count = usize::try_from(offset).ok()?;
        if count == 0 || text.is_ascii() {
            return text.split_at_checked(count);
        }
        let mut chars = text.chars();
        chars.nth(count - 1)?;
        Some(text.split_at(text.len() - chars.as_str().len()))
    }

    fn at_block(old: &str, new: &'a str, from: i32, to: i32) -> Option<Self> {
        let (left, right) = Self::split(old, from)?;
        let (next_left, next_right) = Self::split(new, to)?;
        let block = right.chars().next()?;
        let tail = right.strip_prefix(block)?;
        let next_tail = next_right.strip_prefix(block)?;
        // Keep the single tagged cursor character. One Han scalar can
        // consume two trailing spaces. A combining mark can consume none.
        if from < to {
            let count = tail.strip_suffix(next_tail)?.chars().count() as i32;
            Some(Self {
                remove: from + 1..from + 1 + count,
                insert: from,
                text: next_left.strip_prefix(left)?,
            })
        } else if from > to {
            left.strip_prefix(next_left)?;
            Some(Self {
                remove: to..from,
                insert: to + 1,
                text: next_tail.strip_suffix(tail)?,
            })
        } else {
            None
        }
    }

    fn in_tail(old: &str, new: &'a str, prefix: i32) -> Option<Self> {
        let (fixed, next) = Self::split(new, prefix)?;
        let prior = old.strip_prefix(fixed)?;
        let same = prior
            .chars()
            .zip(next.chars())
            .take_while(|(a, b)| a == b)
            .count() as i32;
        let (_, prior) = Self::split(prior, same)?;
        let (_, next) = Self::split(next, same)?;
        let end = prior
            .chars()
            .rev()
            .zip(next.chars().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let insert = prefix + same;
        let removed = (prior.chars().count() - end) as i32;
        let added = (next.chars().count() - end) as i32;
        Some(Self {
            remove: insert..insert + removed,
            insert,
            text: Self::split(next, added)?.0,
        })
    }
}

fn insert_formatted_rows(
    buffer: &gtk4::TextBuffer,
    end: &mut gtk4::TextIter,
    rows: &[PresentedRow],
    scratch: &RowPaintScratch,
    tags: &mut PaintTags,
    leading_newline: bool,
    trailing_newline: bool,
) {
    if scratch.text.is_empty() {
        return;
    }
    let offset = end.offset();
    tags.conceal_gate
        .insert(buffer, end, &scratch.text, &[&tags.font]);
    let mut position = buffer.iter_at_offset(offset);
    let mut run_lengths = scratch.run_lengths.as_slice();
    for (index, row) in rows.iter().enumerate() {
        if index != 0 || leading_newline {
            position.forward_char();
        }
        let (lengths, remaining) = run_lengths.split_at(row.tags.len());
        run_lengths = remaining;
        if row.dense.is_some() {
            let start = position;
            position.forward_to_line_end();
            let hidden = tags.hidden_ink(buffer);
            tags.conceal_gate.owned([0, 1, 0, 0, 0, 0], || {
                buffer.apply_tag(&hidden, &start, &position)
            });
            tags.space_dense_row(buffer, start.offset(), row);
        } else {
            tags.apply_style_runs(buffer, &mut position, &row.tags, lengths.iter().copied());
        }
    }
    if trailing_newline {
        position.forward_char();
    }
    debug_assert!(run_lengths.is_empty());
    debug_assert_eq!(position, *end);
}

fn prepare_row(
    source: RowSource<'_>,
    theme: &PaintTheme<'_>,
    tags: &mut PaintTags,
    cursor: Option<Cursor>,
    scratch: &mut RowPaintScratch,
    dense_context: Option<&pango::Context>,
    reuse: DenseReuse<'_>,
) -> PresentedRow {
    let RowPaintScratch {
        text,
        run_lengths,
        targets,
    } = scratch;
    text.clear();
    run_lengths.clear();
    let mut row = format_row(source, theme, cursor, targets, text, |length, style| {
        run_lengths.push(length);
        tags.style_entry(style)
    });
    row.dense = dense_context
        .filter(|_| !source.blinking_block(cursor))
        .and_then(|context| {
            DenseRow::prepare(context, theme, source, text, &row.tags, run_lengths, reuse)
        });
    row
}

fn insert_prepared_row(
    buffer: &gtk4::TextBuffer,
    end: &mut gtk4::TextIter,
    row: &PresentedRow,
    tags: &mut PaintTags,
    scratch: &RowPaintScratch,
) {
    let RowPaintScratch {
        text, run_lengths, ..
    } = scratch;
    if row.dense.is_some() {
        let offset = end.offset();
        let hidden = tags.hidden_ink(buffer);
        tags.conceal_gate
            .insert(buffer, end, text, &[&tags.font, &hidden]);
        tags.space_dense_row(buffer, offset, row);
        return;
    }
    match row.tags.as_slice() {
        [] => {}
        [entry] => {
            let tag = tags.materialize(buffer, entry);
            tags.conceal_gate
                .insert(buffer, end, text, &[&tags.font, tag]);
        }
        runs => {
            let offset = end.offset();
            tags.conceal_gate.insert(buffer, end, text, &[&tags.font]);
            let mut start = buffer.iter_at_offset(offset);
            tags.apply_style_runs(buffer, &mut start, runs, run_lengths.iter().copied());
            debug_assert_eq!(start, *end);
        }
    }
}

fn format_row(
    source: RowSource<'_>,
    theme: &PaintTheme<'_>,
    cursor: Option<Cursor>,
    targets: &mut HashMap<HyperlinkId, Option<Rc<str>>>,
    text: &mut String,
    mut style_run: impl FnMut(i32, Style) -> Rc<StyleTag>,
) -> PresentedRow {
    let row = source
        .row()
        .expect("frame and history indices are admitted");
    let margin_gap = source.margin_gap();
    let has_image = source.has_image();
    let uniform_ascii = row.cells.first().filter(|first| {
        !has_image
            && source.underline_colors().is_empty()
            && source.clusters().next().is_none()
            && row.cells.iter().all(|cell| {
                matches!(cell.character, ' '..='~')
                    && cell.foreground == first.foreground
                    && cell.background == first.background
                    && cell.flags.is_plain_text()
                    && cell.hyperlink_id.is_none()
            })
    });
    let mut result = PresentedRow {
        conceal_lengths: (!has_image
            && uniform_ascii.is_none()
            && row.cells.iter().any(|cell| cell.flags.concealed()))
        .then(Vec::new),
        native_run_lengths: Box::default(),
        tags: Vec::new(),
        dense: None,
        links: Vec::new(),
        column_spans: Vec::new(),
        copy: CopyRow {
            wrapped: row.wrapped,
            margin_gap: None,
            suffix_start: None,
        },
        uncertain_reference_boundary: match source {
            RowSource::History(page, index) => page.has_uncertain_reference_boundary(index),
            RowSource::Live(..) => false,
        },
        unproven_reference_margin: row.wrapped
            && margin_gap.is_none()
            && row.cells.last().is_some_and(|cell| {
                cell.character == ' '
                    && !cell.flags.wide_continuation()
                    && !cell.is_written_space()
                    && source.cluster(row.cells.len() - 1).is_none()
            }),
        line_separators: Vec::new(),
        cursor: None,
        blank_tail: source.blank_tail(cursor),
    };
    if let Some(first) = uniform_ascii {
        let length = row.cells.len() as i32;
        let normal = TerminalView::style(theme, first, None, false);
        text.extend(row.cells.iter().map(|cell| cell.character));
        result.copy.margin_gap = margin_gap.filter(|&column| column < row.cells.len());
        result.copy.suffix_start = source.copy_suffix_start();
        result.cursor = cursor
            .map(|cursor| cursor.paint_position().1 as i32)
            .filter(|&column| column < length);
        if let Some(column) = result.cursor.filter(|_| {
            cursor.is_some_and(|cursor| cursor.visible && cursor.shape == CursorShape::Block)
        }) {
            let block = TerminalView::style(theme, first, None, true);
            if block != normal {
                for (count, style) in [(column, normal), (1, block), (length - column - 1, normal)]
                {
                    if count != 0 {
                        result.tags.push(style_run(count, style));
                    }
                }
            }
        }
        if result.tags.is_empty() {
            result.tags.push(style_run(length, normal));
        }
        return result;
    }
    let mut offset = 0;
    let mut run_offset = 0;
    let mut previous = None;
    // Repeated styles are common in text rows. Diverse rows retain the
    // ordinary resolver, including rows whose first cells only happen to match.
    let mut cache_styles = row
        .cells
        .first()
        .zip(row.cells.get(1))
        .is_some_and(|(a, b)| a.foreground == b.foreground && a.background == b.background);
    let mut previous_key = None;
    let mut style_misses = 0u8;
    let mut underline_colors = source.underline_colors().iter().peekable();
    let mut clusters = source.clusters();
    let mut next_cluster = clusters.next();
    // Pango can shape spaces next to wide text with its fallback font.
    // Keep column gaps in the configured terminal font without disabling
    // fallback for the wide glyphs or styling unused cells at the row end.
    let fixed_spaces_end = if row.cells.iter().any(|cell| cell.flags.wide()) {
        row.cells
            .iter()
            .rposition(|cell| cell.character != ' ')
            .unwrap_or_default()
    } else {
        0
    };
    for (column, cell) in row.cells.iter().enumerate() {
        if cell.flags.wide_continuation() {
            continue;
        }
        if margin_gap == Some(column) {
            result.copy.margin_gap = Some(offset as usize);
        }
        let caret = cursor.filter(|cursor| {
            let position = cursor.paint_position().1;
            position == column || (cell.flags.wide() && position == column + 1)
        });
        if caret.is_some() {
            result.cursor = Some(offset);
        }
        while underline_colors
            .peek()
            .is_some_and(|color| usize::from(color.end) <= column)
        {
            underline_colors.next();
        }
        let underline_color = underline_colors
            .peek()
            .filter(|color| usize::from(color.start) <= column)
            .map(|color| color.color);
        let block_cursor =
            caret.is_some_and(|cursor| cursor.visible && cursor.shape == CursorShape::Block);
        while next_cluster.is_some_and(|(at, _)| at < column) {
            next_cluster = clusters.next();
        }
        let cluster = next_cluster
            .filter(|(at, _)| *at == column)
            .map(|(_, text)| text);
        let fixed_space = column < fixed_spaces_end && cell.character == ' ' && cluster.is_none();
        let letter_spacing = if cell.flags.wide() && cluster.is_none() {
            theme.wide_grid.map_or(0, |view| {
                view.wide_spacing(&theme.configured.font, cell, column, row.cells.len())
            })
        } else {
            0
        };
        let same_key = if cache_styles {
            let key = (
                cell.foreground,
                cell.background,
                cell.flags,
                underline_color,
                block_cursor,
                fixed_space,
                letter_spacing,
            );
            if previous_key == Some(key) {
                style_misses = 0;
                true
            } else {
                if previous_key.is_some() {
                    style_misses += 1;
                    // Two misses can surround an isolated cursor or underline
                    // change. Three indicate that caching is no longer useful.
                    cache_styles = style_misses < 3;
                }
                if cache_styles {
                    previous_key = Some(key);
                }
                false
            }
        } else {
            false
        };
        // Matching inputs continue the current run without comparing RGBA
        // values and decorations again.
        if !same_key {
            let mut style = TerminalView::style(theme, cell, underline_color, block_cursor);
            style.fixed_space = fixed_space;
            style.letter_spacing = letter_spacing;
            if let Some(old_style) = previous.filter(|old| *old != style) {
                if let Some(lengths) = result.conceal_lengths.as_mut() {
                    lengths.push(offset - run_offset);
                }
                result.tags.push(style_run(offset - run_offset, old_style));
                run_offset = offset;
            }
            previous = Some(style);
        }
        let length = if let Some(cluster) = cluster {
            next_cluster = clusters.next();
            let mut length = 0;
            for character in cluster.chars() {
                push_painted_character(
                    text,
                    &mut result.line_separators,
                    offset + length,
                    character,
                );
                length += 1;
            }
            length
        } else {
            push_painted_character(text, &mut result.line_separators, offset, cell.character);
            1
        };
        let end_offset = offset + length;
        if length != 1 || cell.flags.wide() {
            result.column_spans.push(ColumnSpan {
                start: offset,
                end: end_offset,
                column: column as i32,
                width: if cell.flags.wide() { 2 } else { 1 },
            });
        }
        let id = cell.hyperlink_id;
        if !id.is_none() {
            if let Some(previous) = result
                .links
                .last_mut()
                .filter(|previous| previous.end == offset && previous.id == id)
            {
                previous.end = end_offset;
            } else {
                let target = targets
                    .entry(id)
                    .or_insert_with(|| source.target(id).map(Rc::from));
                if let Some(target) = target {
                    result.links.push(PresentedLink {
                        id,
                        start: offset,
                        end: end_offset,
                        target: target.clone(),
                    });
                }
            }
        }
        offset = end_offset;
    }
    if let Some(style) = previous {
        if let Some(lengths) = result.conceal_lengths.as_mut() {
            lengths.push(offset - run_offset);
        }
        result.tags.push(style_run(offset - run_offset, style));
    }
    result.copy.suffix_start = source
        .copy_suffix_start()
        .map(|column| result.character_offset(column) as usize);
    result
}

fn push_painted_character(
    run: &mut String,
    separators: &mut Vec<(usize, char)>,
    offset: i32,
    character: char,
) {
    // Keep terminal cells inside one GTK display line and restore these characters on copy.
    if matches!(character, '\u{2028}' | '\u{2029}') {
        separators.push((offset as usize, character));
        run.push(' ');
    } else {
        run.push(character);
    }
}

fn needs_row_fit(
    align_overlay_rows: bool,
    requires_immediate_row_fit: bool,
    content_bottom: i32,
    grid_bottom: i32,
    viewport_bottom: i32,
) -> bool {
    if align_overlay_rows {
        return content_bottom > grid_bottom;
    }
    // A projected history page may still have spare space. Letting new
    // fallback rows keep their natural heights until it fills would shrink
    // several rows together mid-scroll and move the reading position back.
    requires_immediate_row_fit || content_bottom.saturating_sub(viewport_bottom) > 1
}

#[test]
fn a_fitted_history_step_keeps_its_stride_even_with_spare_space() {
    for content in [790, 800, 801] {
        assert!(needs_row_fit(false, true, content, 784, 800));
        assert!(!needs_row_fit(false, false, content, 784, 800));
    }
    assert!(needs_row_fit(false, false, 802, 784, 800));
    assert!(!needs_row_fit(true, true, 784, 784, 800));
    assert!(needs_row_fit(true, false, 785, 784, 800));
}

fn fitted_grid(width: i32, height: i32, cell_width: f64, cell_height: i32) -> (usize, usize) {
    let rows = (height.saturating_sub(MARGIN * 2) / cell_height).clamp(1, 128) as usize;
    let columns =
        (f64::from(width.saturating_sub(MARGIN * 2)) / cell_width).clamp(1.0, 256.0) as usize;
    (rows, columns)
}

#[cfg(test)]
#[test]
fn an_embedded_overlay_fits_full_fractional_columns() {
    let font = FontGeometry {
        cell_width: 10,
        cell_height: 21,
        space_advance: 9.6328125,
        text_height: 20,
    };
    let available = MARGIN * 2 + 1125;
    let columns = |aligned| fitted_grid(available, 800, font.fitted_column_width(aligned), 20).1;
    assert_eq!(columns(true), 116);
    assert_eq!(columns(false), 112);
}

#[cfg(test)]
#[test]
fn an_embedded_overlay_fits_the_same_rows_gtk_draws() {
    let font = FontGeometry {
        cell_width: 10,
        cell_height: 21,
        space_advance: 10.0,
        text_height: 20,
    };
    let spaced_cell_height = 24;
    let gtk_row_height = font.text_height(spaced_cell_height);
    assert_eq!(gtk_row_height, 23);
    let available = MARGIN * 2 + 41 * gtk_row_height;
    let aligned = font.fitted_row_height(spaced_cell_height, true);
    assert_eq!(aligned, gtk_row_height);
    assert_eq!(fitted_grid(1600, available, 10.0, aligned).0, 41);
    let ordinary = font.fitted_row_height(spaced_cell_height, false);
    assert_eq!(ordinary, spaced_cell_height);
    assert_eq!(fitted_grid(1600, available, 10.0, ordinary).0, 39);
}

fn font_row_height(pango_height: i32) -> i32 {
    ((pango_height + pango::SCALE - 1) / pango::SCALE).max(1)
}

fn rgb16(color: gdk::RGBA) -> [u16; 3] {
    [color.red(), color.green(), color.blue()]
        .map(|component| (component * f32::from(u16::MAX)).round() as u16)
}

pub(crate) fn faint_palette_color(color: gdk::RGBA) -> gdk::RGBA {
    let intensity = 2.0 / 3.0;
    gdk::RGBA::new(
        color.red() * intensity,
        color.green() * intensity,
        color.blue() * intensity,
        color.alpha(),
    )
}

pub(crate) fn terminal_color(
    color: Color,
    default: gdk::RGBA,
    palette: &[gdk::RGBA; 16],
) -> gdk::RGBA {
    resolve_terminal_color(color, default, palette, None, false)
}

fn resolve_terminal_color(
    color: Color,
    default: gdk::RGBA,
    palette: &[gdk::RGBA; 16],
    dynamic: Option<&ColorState>,
    reverse_video: bool,
) -> gdk::RGBA {
    let index = match color {
        Color::Default => return default,
        Color::Rgb(r, g, b) => return rgba(r, g, b),
        Color::Indexed(index) => index,
        Color::Black => 0,
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::White => 7,
        Color::BrightBlack => 8,
        Color::BrightRed => 9,
        Color::BrightGreen => 10,
        Color::BrightYellow => 11,
        Color::BrightBlue => 12,
        Color::BrightMagenta => 13,
        Color::BrightCyan => 14,
        Color::BrightWhite => 15,
    };
    if let Some((red, green, blue)) =
        dynamic.and_then(|state| state.palette_overrides()[usize::from(index)])
    {
        return rgba(red, green, blue);
    }
    let fallback = if reverse_video {
        match index {
            0 => 7,
            7 => 0,
            8 => 15,
            15 => 8,
            _ => index,
        }
    } else {
        index
    };
    palette
        .get(usize::from(fallback))
        .copied()
        .unwrap_or_else(|| {
            let (r, g, b) = ColorState::default_256_color(index);
            rgba(r, g, b)
        })
}
pub fn default_ansi_palette() -> [gdk::RGBA; 16] {
    std::array::from_fn(|index| {
        let (r, g, b) = ColorState::default_256_color(index as u8);
        rgba(r, g, b)
    })
}

fn rgba(r: u8, g: u8, b: u8) -> gdk::RGBA {
    gdk::RGBA::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        1.0,
    )
}

pub(crate) fn concealed_ink() -> gdk::RGBA {
    // Existing native layout bridges retain this compatibility ink.
    // SGR8 never relies on it: explicit glyph admission handles color fonts.
    // Dense admission excludes emoji presentation and all conceal styles.
    gdk::RGBA::new(0., 0., 0., 1. / f32::from(u16::MAX))
}

fn native_style_tag(style: Style, opaque_paper: Option<gdk::RGBA>) -> gtk4::TextTag {
    let builder = gtk4::TextTag::builder();
    let builder = if style.concealed {
        builder.name(conceal::tag_name())
    } else {
        builder
    };
    let tag = builder
        .foreground_rgba(&style.foreground)
        .weight(if style.bold { 700 } else { 400 })
        .style(if style.italic {
            pango::Style::Italic
        } else {
            pango::Style::Normal
        })
        .underline(style.underline)
        .strikethrough(style.strikethrough)
        .overline(if style.overline {
            pango::Overline::Single
        } else {
            pango::Overline::None
        })
        .build();
    if style.fixed_space {
        tag.set_fallback(false);
    }
    if style.letter_spacing > 0 {
        tag.set_letter_spacing(style.letter_spacing);
    }
    // The view already supplies opaque paper. Painting it again in a
    // following run can cover the antialiased edge of a decoration.
    if opaque_paper != Some(style.background) {
        tag.set_background_rgba(Some(&style.background));
    }
    if let Some(color) = style.underline_color {
        tag.set_underline_rgba(Some(&color));
    }
    tag
}

// A retained Block animation owns one additional tag. Its range stays on
// the native cursor row; ordinary row tag/range checks still reject overlap.
fn cursor_animation_tag_count(buffer: &gtk4::TextBuffer, view: Option<&CursorTextView>) -> usize {
    usize::from(view.is_some_and(|view| {
        view.imp()
            .animation
            .borrow()
            .as_ref()
            .is_some_and(|animation| animation.buffer == *buffer && animation.normal.is_some())
    }))
}

impl PaintTags {
    // Account only for our own apply-tag and tag-added signals. A host
    // may change another style synchronously in either callback.
    fn after_fits(mut epoch: [u64; 6], applied: u64, added: u64) -> Option<[u64; 6]> {
        epoch[1] = epoch[1].checked_add(applied)?;
        epoch[4] = epoch[4].checked_add(added)?;
        Some(epoch)
    }

    fn record_fits(&self, applied: u64, added: u64) {
        self.history_epoch.set(
            self.history_epoch
                .get()
                .and_then(|epoch| Self::after_fits(epoch, applied, added)),
        );
    }

    fn dense_context(
        &self,
        buffer: &gtk4::TextBuffer,
        view: Option<&CursorTextView>,
    ) -> Option<pango::Context> {
        view.filter(|view| {
            self.opaque_paper.is_some()
                && (self.row_fit_tags.borrow().is_empty() || self.conceal_gate.current())
                && buffer.tag_table().size() as usize
                    == self.owned_count() + cursor_animation_tag_count(buffer, Some(view))
                && view.wrap_mode() == gtk4::WrapMode::None
                && view.justification() == gtk4::Justification::Left
                && view.direction() == gtk4::TextDirection::Ltr
        })
        .map(WidgetExt::pango_context)
    }

    fn owned_count(&self) -> usize {
        self.native_style_count
            + 1
            + usize::from(self.hidden_ink.is_some())
            + self.dense_spacing.len()
            + self.row_fit_tags.borrow().len()
    }

    fn preserves_dense_text(
        &self,
        buffer: &gtk4::TextBuffer,
        start: &gtk4::TextIter,
        end: &gtk4::TextIter,
        text: &str,
        dense: &DenseRow,
    ) -> bool {
        let Some(hidden) = &self.hidden_ink else {
            return false;
        };
        if buffer.text(start, end, true).as_str() != text
            || end.offset() - start.offset() != dense.run_lengths.iter().sum::<i32>()
        {
            return false;
        }
        // Host-applied ranges still take the ordinary delete/insert path.
        let tags = start.tags();
        let mut toggle = *start;
        tags.len() == 2
            && tags.contains(&self.font)
            && tags.contains(hidden)
            && (!toggle.forward_to_tag_toggle(None::<&gtk4::TextTag>) || toggle >= *end)
    }

    fn hidden_ink(&mut self, buffer: &gtk4::TextBuffer) -> gtk4::TextTag {
        self.hidden_ink
            .get_or_insert_with(|| {
                let tag = gtk4::TextTag::builder()
                    .foreground_rgba(&concealed_ink())
                    .build();
                self.conceal_gate
                    .owned([0, 0, 0, 0, 1, 0], || buffer.tag_table().add(&tag));
                tag
            })
            .clone()
    }

    fn style_entry(&mut self, style: Style) -> Rc<StyleTag> {
        let concealed_style_count = &mut self.concealed_style_count;
        let entry = self.styles.entry(style).or_insert_with(|| {
            *concealed_style_count += usize::from(style.concealed);
            // Dense rows use the style to build Pango attributes. GTK only
            // needs a tag if the style is also painted into the text buffer.
            Rc::new(StyleTag {
                style,
                tag: OnceCell::new(),
                render_pristine: OnceCell::new(),
            })
        });
        Rc::clone(entry)
    }

    fn materialize<'a>(
        &mut self,
        buffer: &gtk4::TextBuffer,
        entry: &'a StyleTag,
    ) -> &'a gtk4::TextTag {
        entry.tag.get_or_init(|| {
            let tag = native_style_tag(entry.style, self.opaque_paper);
            if entry.style.plain_paper(self.opaque_paper) {
                let _ = entry.render_pristine.set(observe_render_tag(&tag));
            }
            self.conceal_gate
                .owned([0, 0, 0, 0, 1, 0], || buffer.tag_table().add(&tag));
            self.native_style_count += 1;
            tag
        })
    }

    fn apply_style_runs(
        &mut self,
        buffer: &gtk4::TextBuffer,
        end: &mut gtk4::TextIter,
        styles: &[Rc<StyleTag>],
        mut run_lengths: impl Iterator<Item = i32>,
    ) {
        for style in styles {
            let start = *end;
            end.forward_chars(run_lengths.next().expect("length of the styled run"));
            let tag = self.materialize(buffer, style);
            self.conceal_gate
                .owned([0, 1, 0, 0, 0, 0], || buffer.apply_tag(tag, &start, end));
        }
    }

    fn retire(&mut self, buffer: &gtk4::TextBuffer, runs: impl Iterator<Item = Rc<StyleTag>>) {
        let mut unused = Vec::new();
        for run in runs {
            // Only the cache and this retired run still own the tag. Process
            // retired runs after painting so replacement text can reuse it.
            if Rc::strong_count(&run) == 2 {
                let Some(entry) = self.styles.remove(&run.style) else {
                    continue;
                };
                self.concealed_style_count -= usize::from(entry.style.concealed);
                if entry.tag.get().is_some() {
                    unused.push(entry);
                }
            }
        }
        if !unused.is_empty() {
            self.native_style_count -= unused.len();
            let mut tags: Vec<_> = unused.iter().filter_map(|entry| entry.tag.get()).collect();
            tags.sort_unstable_by_key(|tag| std::cmp::Reverse(tag.priority()));
            for tag in tags {
                self.conceal_gate
                    .owned([0, 0, 0, 0, 0, 1], || buffer.tag_table().remove(tag));
            }
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn find_joins_touching_ranges_only_through_the_current_buffer_line_end() {
    use crate::find::{FindFrame, FindMatch, FindPoint, FindSource};

    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let terminal = jterm_engine::terminal::Terminal::new(2, 8).unwrap();
    let frame = FindFrame(Rc::new(FindSource {
        owner: Weak::new(),
        stamp: terminal.frame().unwrap().stamp(),
        history_rows: 0,
        history_start: 0,
        history_end: 0,
    }));
    let hits: Rc<[_]> = (0..6)
        .map(|offset| FindMatch {
            frame: frame.clone(),
            start: FindPoint { row: 0, offset },
            end: FindPoint {
                row: 0,
                offset: offset + 1,
            },
        })
        .collect::<Vec<_>>()
        .into();
    let buffer = view.widget.buffer();
    buffer.set_text("aé猫xyz\nend");
    buffer.delete(&mut buffer.iter_at_offset(4), &mut buffer.iter_at_offset(6));

    let regular_ranges = Rc::new(RefCell::new(Vec::new()));
    buffer.connect_apply_tag({
        let ranges = regular_ranges.clone();
        move |_, tag, start, end| {
            if tag.name().as_deref() == Some("jterm-screen-find-match") {
                ranges.borrow_mut().push(start.offset()..end.offset());
            }
        }
    });
    view.paint_find(0, &hits, Some(0));
    assert_eq!(*regular_ranges.borrow(), [0..1, 1..4]);
    assert_eq!(
        view.find_paint.borrow().as_ref().unwrap().current,
        Some(0..1)
    );

    // Apply two disjoint ranges before a host edit makes further seeks stale.
    view.clear_find();
    regular_ranges.borrow_mut().clear();
    let disjoint: Rc<[_]> = Rc::from([hits[0].clone(), hits[2].clone(), hits[3].clone()]);
    let edit = buffer.connect_local("apply-tag", true, |values| {
        let tag = values[1].get::<gtk4::TextTag>().unwrap();
        let start = values[2].get::<gtk4::TextIter>().unwrap();
        if tag.name().as_deref() == Some("jterm-screen-find-match") && start.offset() == 2 {
            let buffer = values[0].get::<gtk4::TextBuffer>().unwrap();
            buffer.insert(&mut buffer.end_iter(), "!");
        }
        None
    });
    view.paint_find(0, &disjoint, Some(2));
    buffer.disconnect(edit);
    assert_eq!(*regular_ranges.borrow(), [0..1, 2..3]);
    assert!(view.find_dirty.get());
    assert!(view.find_paint.borrow().as_ref().unwrap().current.is_none());
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn dense_recolor_keeps_native_text_and_repairs_a_host_edit() {
    use std::fmt::Write;

    gtk4::init().unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 64).unwrap();
    let present = |terminal: &mut jterm_engine::terminal::Terminal, colors: [u8; 2]| {
        let mut data = String::from("\x1b[?25l\x1b[1;1H");
        for index in 0..60 {
            write!(data, "\x1b[{}m{}", colors[index % 2], ['a', 'b'][index % 2]).unwrap();
        }
        terminal.feed(data.as_bytes()).unwrap();
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
        assert!(view.presentation.borrow().as_ref().unwrap().rows[0]
            .dense
            .is_some());
    };
    present(&mut terminal, [31, 32]);
    let buffer = view.widget.buffer();
    let edits = Rc::new(Cell::new((0, 0)));
    buffer.connect_insert_text({
        let edits = edits.clone();
        move |_, _, _| {
            let (inserts, deletes) = edits.get();
            edits.set((inserts + 1, deletes));
        }
    });
    buffer.connect_delete_range({
        let edits = edits.clone();
        move |_, _, _| {
            let (inserts, deletes) = edits.get();
            edits.set((inserts, deletes + 1));
        }
    });
    present(&mut terminal, [34, 35]);
    assert_eq!(edits.get(), (0, 0));

    buffer.insert(&mut buffer.iter_at_offset(8), "host");
    edits.set((0, 0));
    present(&mut terminal, [36, 37]);
    assert_eq!(edits.get(), (1, 1));
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    assert_eq!(text.lines().next().unwrap().trim_end(), "ab".repeat(30));
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn dense_rows_match_native_selection_find_and_scroll() {
    gtk4::init().expect("GTK display");
    // A host can alter the tag synchronously during registration, and
    // setting it back later must not re-arm the rendering proof.
    let buffer = gtk4::TextBuffer::new(None::<&gtk4::TextTagTable>);
    let tag = gtk4::TextTag::builder().build();
    let witness = observe_render_tag(&tag);
    let changed = buffer
        .tag_table()
        .connect_tag_added(|_, tag| tag.set_invisible(true));
    assert!(witness.get());
    assert!(buffer.tag_table().add(&tag));
    buffer.tag_table().disconnect(changed);
    assert!(!witness.get());
    tag.set_invisible(false);
    assert!(!witness.get());
    let unchanged = gtk4::TextTag::builder().build();
    let witness = observe_render_tag(&unchanged);
    assert!(buffer.tag_table().add(&unchanged));
    assert!(witness.get());
    unchanged.set_invisible(true);
    assert!(!witness.get());
    check_dense_row_parity("ASCII", 56, 28, [&["A", "M"], &["B", "N"]], true);
    check_dense_row_parity("CJK", 96, 24, [&["字", "猫"], &["黑", "明"]], true);
    check_dense_row_parity(
        "Latin combining marks",
        64,
        16,
        [
            &["a", "e\u{301}", "n", "o\u{308}"],
            &["c", "i\u{301}", "m", "u\u{308}"],
        ],
        true,
    );
    let grouped_mixed = |wide: [&'static str; 2], latin: [&'static str; 2]| {
        let pair: Vec<_> = wide
            .into_iter()
            .cycle()
            .take(10)
            .chain(latin.into_iter().cycle().take(10))
            .collect();
        let mut cells = pair.repeat(4);
        cells.extend(wide);
        cells
    };
    let first = grouped_mixed(["字", "猫"], ["e\u{301}", "o\u{308}"]);
    let second = grouped_mixed(["黑", "明"], ["i\u{301}", "u\u{308}"]);
    check_dense_row_parity("eight script changes", 124, 1, [&first, &second], true);
    check_dense_row_parity(
        "combining marks with mixed scripts",
        96,
        16,
        [
            &["字", "e\u{301}", "猫", "o\u{308}"],
            &["黑", "i\u{301}", "明", "u\u{308}"],
        ],
        false,
    );
    check_dense_row_parity(
        "single and joined emoji",
        96,
        12,
        [
            &["字", "👩\u{200d}💻", "🙂", "猫"],
            &["黑", "👨\u{200d}💻", "🚀", "明"],
        ],
        false,
    );
    check_dense_row_parity(
        "left-to-right base with mixed scripts",
        96,
        16,
        [&["字", "ב", "猫", "ك"], &["黑", "ג", "明", "ب"]],
        false,
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn dense_rows_keep_missing_glyphs_native() {
    gtk4::init().expect("GTK display");
    let mut cells = ["\u{0378}"; 48];
    cells[0] = "A";
    check_dense_row_parity("missing glyphs", 48, 1, [&cells, &cells], false);
}

#[cfg(test)]
fn check_dense_row_parity(
    scenario: &str,
    columns: usize,
    repeat: usize,
    phases: [&[&str]; 2],
    supports_dense: bool,
) {
    use crate::find::{FindFrame, FindPoint, FindSource};
    use std::time::{Duration, Instant};
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let rows = 8;
    let payload = |phase: bool, partial: bool, first_row: usize| {
        let mut output = String::new();
        let inks = if phase {
            [
                "\x1b[38;2;245;234;224;48;2;16;28;82m",
                "\x1b[38;2;250;222;90;48;2;64;12;70m",
            ]
        } else {
            ["\x1b[37;44m", "\x1b[33;45m"]
        };
        for row in first_row..rows {
            if partial && row % 2 == 0 {
                continue;
            }
            use std::fmt::Write;
            write!(output, "\x1b[{};1H\x1b[0m", row + 1).unwrap();
            if partial {
                output.push_str("\x1b[2K\x1b[36;41m          ");
                continue;
            }
            let cells = phases[usize::from(phase)];
            for _ in 0..repeat {
                for (col, cell) in cells.iter().enumerate() {
                    output.push_str(inks[(col + row) % 2]);
                    output.push_str(cell);
                }
            }
        }
        output.into_bytes()
    };
    #[derive(Clone, Copy, PartialEq)]
    enum ScrollControl {
        Original,
        Rebuild,
        NativeFirstAfterGap,
        WholeBelow,
        AboveSuffix,
    }
    let run = |native: bool, control: ScrollControl| {
        let view = TerminalView::new(theme.clone());
        let [old_dense, new_dense] = if !native && supports_dense {
            let layout = view.widget.create_pango_layout(None);
            layout.set_font_description(Some(&theme.font));
            phases.map(|phase| {
                layout.set_text(&phase.concat().repeat(repeat));
                layout.unknown_glyphs_count() == 0
            })
        } else {
            [false; 2]
        };
        let old_dense_rows = usize::from(old_dense) * rows;
        let new_dense_rows = usize::from(new_dense) * rows;
        let buffer = view.widget.buffer();
        if native {
            let tag = gtk4::TextTag::builder().name("host-tag").build();
            buffer.tag_table().add(&tag);
        }
        let window = gtk4::Window::builder()
            .decorated(false)
            .default_width(880)
            .default_height(256)
            .child(&view.widget)
            .build();
        let clock = std::rc::Rc::new(Cell::new(0));
        window.present();
        let frame_clock = view.widget.frame_clock().unwrap();
        let tick = frame_clock.connect_after_paint({
            let clock = clock.clone();
            move |_| clock.set(clock.get() + 1)
        });
        let context = glib::MainContext::default();
        let draw = |request_frame| {
            let before = clock.get();
            if request_frame {
                view.widget.queue_draw();
            }
            let deadline = Instant::now() + Duration::from_secs(4);
            while clock.get() == before {
                assert!(Instant::now() < deadline, "GTK draw exceeded timeout");
                if !context.iteration(false) {
                    std::thread::sleep(Duration::from_micros(250));
                }
            }
            let snapshot = gtk4::Snapshot::new();
            window.snapshot_child(&view.widget, &snapshot);
            let node = snapshot.to_node().expect("terminal scene");
            let clip = graphene::Rect::new(
                0.0,
                0.0,
                view.widget.width() as f32,
                view.widget.height() as f32,
            );
            let texture = window
                .renderer()
                .unwrap()
                .render_texture(&node, Some(&clip));
            let (pixels, stride) = gdk::TextureDownloader::new(&texture).download_bytes();
            (pixels.to_vec(), stride, texture.width(), texture.height())
        };
        let _ = draw(true);
        if std::env::var("GSK_RENDERER").is_ok_and(|renderer| renderer == "ngl") {
            assert!(window.is_mapped());
            let renderer = window.renderer().expect("mapped terminal renderer");
            assert!(
                renderer.is::<gtk4::gsk::GLRenderer>(),
                "requested NGL, got {}",
                renderer.type_().name()
            );
        }
        let mut snapshots = Vec::new();
        let mut terminal = jterm_engine::terminal::Terminal::new(rows, columns).unwrap();
        terminal.enable_grapheme_clusters();
        let present = |terminal: &jterm_engine::terminal::Terminal| {
            view.present(
                &terminal.frame().unwrap(),
                terminal.live_margin_gaps(),
                None,
                None,
            );
        };
        let dense_rows = || {
            let shown = view.presentation.borrow();
            shown
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .filter(|row| row.dense.is_some())
                .count()
        };
        terminal.feed(b"\x1b[?25l").unwrap();
        terminal.feed(&payload(false, false, 0)).unwrap();
        present(&terminal);
        assert_eq!(dense_rows(), old_dense_rows);
        snapshots.push(draw(false));

        terminal.feed(b"\x1b[?1049h\x1b[?25l").unwrap();
        terminal.feed(&payload(true, false, 0)).unwrap();
        present(&terminal);
        assert_eq!(dense_rows(), new_dense_rows);
        snapshots.push(draw(false));
        terminal.feed(b"\x1b[?1049l").unwrap();
        present(&terminal);
        assert_eq!(dense_rows(), old_dense_rows);
        snapshots.push(draw(false));

        terminal.feed(&payload(true, true, 0)).unwrap();
        present(&terminal);
        assert_eq!(dense_rows(), old_dense_rows / 2);
        snapshots.push(draw(true));
        terminal.feed(&payload(true, false, 0)).unwrap();
        present(&terminal);
        assert_eq!(dense_rows(), new_dense_rows);
        // Each distinct positive advance correction has a hidden native
        // tag. The two alternating colors combine independently with each
        // advance (including zero) when the two selected rows materialize.
        let mut dense_tags = 2;
        let mut native_tags = 2;
        if new_dense {
            let shown = view.presentation.borrow();
            let shown = shown.as_ref().unwrap();
            let gaps: std::collections::HashSet<_> = shown.rows[0]
                .tags
                .iter()
                .map(|entry| entry.style.letter_spacing)
                .collect();
            dense_tags += gaps.iter().filter(|&&gap| gap > 0).count() as i32;
            native_tags *= gaps.len() as i32;
            assert_eq!(
                buffer.tag_table().size(),
                dense_tags,
                "font, hidden ink and spacing"
            );
        }
        snapshots.push(draw(true));
        let begin = buffer.iter_at_line(0).unwrap();
        let row_y = view.widget.iter_location(&begin).y() + 7;
        let positions = (0..view.widget.width())
            .map(|x| view.text_cell_at(x, row_y))
            .collect::<Vec<_>>();
        let chars = (0..begin.chars_in_line())
            .filter_map(|offset| buffer.iter_at_line_offset(0, offset))
            .map(|iter| view.widget.iter_location(&iter))
            .map(|r| (r.x(), r.y(), r.width(), r.height()))
            .collect::<Vec<_>>();

        let first = buffer.iter_at_line_offset(1, 13).unwrap();
        let second = buffer.iter_at_line_offset(2, 38).unwrap();
        assert!(view.widget.grab_focus());
        buffer.select_range(&second, &first);
        assert_eq!(
            view.selected_text().as_deref(),
            Some(buffer.text(&first, &second, true).as_str())
        );
        assert_eq!(dense_rows(), new_dense_rows.saturating_sub(2));
        if new_dense {
            assert_eq!(
                buffer.tag_table().size(),
                dense_tags + native_tags,
                "selected rows materialize styles"
            );
        }
        snapshots.push(draw(true));

        let expanded = buffer.iter_at_line_offset(3, 3).unwrap();
        buffer.select_range(&expanded, &first);
        assert_eq!(dense_rows(), new_dense_rows.saturating_sub(3));
        snapshots.push(draw(true));

        buffer.place_cursor(&buffer.start_iter());
        let stamp = terminal.frame().unwrap().stamp();
        let frame = FindFrame(Rc::new(FindSource {
            owner: Weak::new(),
            stamp,
            history_rows: 0,
            history_start: 0,
            history_end: 0,
        }));
        let hits: Rc<[crate::FindMatch]> = Rc::from([
            crate::FindMatch {
                frame: frame.clone(),
                start: FindPoint { row: 4, offset: 5 },
                end: FindPoint { row: 5, offset: 31 },
            },
            crate::FindMatch {
                frame: frame.clone(),
                start: FindPoint { row: 4, offset: 13 },
                end: FindPoint { row: 5, offset: 38 },
            },
        ]);
        view.paint_find(0, &hits, Some(0));
        assert_eq!(dense_rows(), new_dense_rows.saturating_sub(5));
        snapshots.push(draw(true));
        let original_tags = view.find_paint.borrow().as_ref().unwrap().tags.clone();
        let table = buffer.tag_table();
        assert_eq!(original_tags[0].priority(), table.size() - 2);
        assert_eq!(original_tags[1].priority(), table.size() - 1);
        assert!(original_tags[1].is_scale_set());
        assert_eq!(original_tags[1].scale(), 1.0);
        let added = Rc::new(Cell::new(0));
        let removed = Rc::new(Cell::new(0));
        let applied = Rc::new(Cell::new(0));
        let cleared = Rc::new(Cell::new(0));
        let added_handler = table.connect_tag_added({
            let counter = added.clone();
            move |_, _| counter.set(counter.get() + 1)
        });
        let removed_handler = table.connect_tag_removed({
            let counter = removed.clone();
            move |_, _| counter.set(counter.get() + 1)
        });
        let applied_handler = buffer.connect_apply_tag({
            let counter = applied.clone();
            let current = original_tags[1].clone();
            move |_, tag, _, _| {
                if tag == &current {
                    counter.set(counter.get() + 1);
                }
            }
        });
        let cleared_handler = buffer.connect_remove_tag({
            let counter = cleared.clone();
            let current = original_tags[1].clone();
            move |_, tag, _, _| {
                if tag == &current {
                    counter.set(counter.get() + 1);
                }
            }
        });
        view.paint_find(0, &hits, Some(1));
        assert_eq!(
            (added.get(), removed.get(), applied.get(), cleared.get()),
            (0, 0, 1, 1)
        );
        assert_eq!(
            &view.find_paint.borrow().as_ref().unwrap().tags,
            &original_tags
        );
        assert!(buffer
            .iter_at_line_offset(4, 7)
            .unwrap()
            .has_tag(&original_tags[0]));
        assert!(!buffer
            .iter_at_line_offset(4, 7)
            .unwrap()
            .has_tag(&original_tags[1]));
        assert!(buffer
            .iter_at_line_offset(4, 20)
            .unwrap()
            .has_tag(&original_tags[1]));
        view.paint_find(0, &hits, Some(1));
        assert_eq!(
            (added.get(), removed.get(), applied.get(), cleared.get()),
            (0, 0, 1, 1)
        );
        snapshots.push(draw(true));
        let match_tag = view.find_paint.borrow().as_ref().unwrap().tags[0].clone();
        let affected = buffer.iter_at_line_offset(6, 6).unwrap();
        let end = buffer.iter_at_line_offset(6, 24).unwrap();
        let unaffected = buffer.iter_at_line_offset(7, 6).unwrap();
        buffer.apply_tag(&match_tag, &affected, &end);
        assert!(affected.has_tag(&match_tag));
        assert!(!unaffected.has_tag(&match_tag));
        assert_eq!(dense_rows(), new_dense_rows.saturating_sub(6));
        snapshots.push(draw(true));

        let mut tail = buffer.end_iter();
        let mut last_char = tail;
        assert!(last_char.backward_char());
        let original = buffer.text(&last_char, &tail, true);
        buffer.delete(&mut last_char, &mut tail);
        assert_eq!(dense_rows(), 0);
        snapshots.push(draw(true));
        buffer.insert(&mut buffer.end_iter(), &original);
        view.paint_find(0, &hits, Some(1));
        assert_eq!((added.get(), removed.get()), (2, 2));
        assert_ne!(
            view.find_paint.borrow().as_ref().unwrap().tags[1],
            original_tags[1]
        );
        table.disconnect(added_handler);
        table.disconnect(removed_handler);
        buffer.disconnect(applied_handler);
        buffer.disconnect(cleared_handler);

        view.paint_find(0, &Rc::from([]), None);
        assert!(view.find_paint.borrow().is_none());
        terminal.feed(&payload(false, false, 0)).unwrap();
        present(&terminal);
        assert_eq!(dense_rows(), old_dense_rows);
        terminal
            .feed(b"\x1b[8;1H\x1b[0m\r\nplain terminal line")
            .unwrap();
        present(&terminal);
        assert_eq!(dense_rows() != 0, old_dense, "retained rows after scroll");
        snapshots.push(draw(true));

        let before = terminal.frame().unwrap();
        let before_gaps = terminal.live_margin_gaps();
        terminal.feed(b"\x1b[8;1H\x1b[0m\r\n\r\n\r\n").unwrap();
        terminal.feed(&payload(true, false, rows - 3)).unwrap();
        let after = terminal.frame().unwrap();
        let after_gaps = terminal.live_margin_gaps();
        let repaint = live_updates(&before, &after, before_gaps ^ after_gaps).unwrap();
        let retained = retained_scroll_rows(&before, &after, before_gaps, after_gaps, &repaint);
        assert!(retained.is_some());
        if matches!(
            control,
            ScrollControl::Rebuild | ScrollControl::WholeBelow | ScrollControl::AboveSuffix
        ) {
            // Exercise the existing full presentation route on the same
            // final engine frame, not the retained-scroll splice.
            view.appearance_changed.set(true);
        }
        present(&terminal);
        {
            let shown = view.presentation.borrow();
            assert!(shown.as_ref().unwrap().rows[rows - 3..]
                .iter()
                .all(|row| row.dense.is_some() == new_dense));
        }
        if control == ScrollControl::NativeFirstAfterGap {
            // A height-14 plain row precedes row 5 in this fixture.
            // Move the native/dense boundary down one row. Subsequent
            // rows remain dense; compare the exact changed-byte bounds.
            {
                let shown = view.presentation.borrow();
                let shown = shown.as_ref().unwrap();
                assert!(shown.rows[4].dense.is_none());
                assert!(shown.rows[5].dense.is_some());
                assert!(shown.rows[6].dense.is_some());
            }
            restore_dense_styles(&Rc::downgrade(&view.presentation), 5..6);
            {
                let shown = view.presentation.borrow();
                let shown = shown.as_ref().unwrap();
                assert!(shown.rows[5].dense.is_none());
                assert!(shown.rows[6].dense.is_some());
            }
        }
        DENSE_SHORT_NATIVE_DRAWS.set(0);
        let scroll_texture = match control {
            ScrollControl::WholeBelow | ScrollControl::AboveSuffix => {
                {
                    let shown = view.presentation.borrow();
                    let shown = shown.as_ref().unwrap();
                    assert!(shown.rows[4].dense.is_none());
                    assert!(shown.rows[5..8].iter().all(|row| row.dense.is_some()));
                }
                let mode = if control == ScrollControl::WholeBelow {
                    DenseLayerControl::WholeBelow
                } else {
                    DenseLayerControl::AboveSuffix
                };
                let (texture, mask) = with_dense_layer_control(mode, || draw(false));
                eprintln!("DENSE_SCROLL_LAYER_ROUTE mode={mode:?} mask={mask:#04x}");
                texture
            }
            _ => draw(control == ScrollControl::NativeFirstAfterGap),
        };
        if scenario == "eight script changes" && control == ScrollControl::Original {
            eprintln!(
                "DENSE_SCROLL_SHORT_NATIVE_ROUTE native={native} mask={:#04x}",
                DENSE_SHORT_NATIVE_DRAWS.get()
            );
        }
        snapshots.push(scroll_texture);
        if control != ScrollControl::Original {
            // The normal run has already completed every original stage.
            // These controls stop at the exact failing frame.
            frame_clock.disconnect(tick);
            window.close();
            while context.pending() {
                context.iteration(false);
            }
            return (snapshots, positions, chars);
        }

        // Only the existing synthetic eight-script fixture produces a
        // bounded witness, after its original retained-scroll texture.
        // No additional draw, frame-clock request or buffer mutation.
        if scenario == "eight script changes" {
            use std::hash::{Hash, Hasher};
            eprintln!(
                "DENSE_SCROLL_ROUTE native={native} repaint={repaint:?} retained={retained:?} old_dense={old_dense} new_dense={new_dense}"
            );
            let rows = 0..rows;
            let shown = view.presentation.borrow();
            let shown = shown.as_ref().unwrap();
            // The prior short-line production predicate did not admit this
            // frame. Report each guard separately from the actual mounted
            // buffer, without changing the original draw or pixel gate.
            let prior = &shown.rows[4];
            let style = prior.tags.first().map(|tag| tag.style);
            let begin = buffer.iter_at_line(4).expect("plain fixture row");
            let mut end = begin;
            end.forward_to_line_end();
            let actual_tags = begin.tags();
            let font_tag = actual_tags.contains(&shown.tags.font);
            let style_tag = prior
                .tags
                .first()
                .and_then(|tag| tag.tag.get())
                .is_some_and(|tag| actual_tags.contains(tag));
            let mut next = begin;
            let whole_range = !next.forward_to_tag_toggle(None::<&gtk4::TextTag>) || next >= end;
            let ascii = buffer
                .text(&begin, &end, true)
                .as_str()
                .bytes()
                .all(|byte| (b' '..=b'~').contains(&byte));
            let (prior_y, prior_h) = view.widget.line_yrange(&begin);
            let (next_y, next_h) = view.widget.line_yrange(&buffer.iter_at_line(5).unwrap());
            eprintln!(
                "DENSE_SHORT_NATIVE_ADMISSION native={native} dense={} tags={} cursor={} wrapped={} suffix={} margin={} conceal={} spans={} links={} separators={} style_conceal={} bold={} italic={} fixed_space={} spacing={} underline={} strike={} overline={} paper={} selection={} rectangle={} trusted={} prior_y={} prior_h={} next_y={} next_h={} actual_tags={} font_tag={} style_tag={} whole_range={} ascii={} table_tags={} owned_tags={} font_pristine={} style_pristine={}",
                prior.dense.is_some(),
                prior.tags.len(),
                prior.cursor.is_some(),
                prior.copy.wrapped,
                prior.copy.suffix_start.is_some(),
                prior.copy.margin_gap.is_some(),
                prior.conceal_lengths.is_some(),
                prior.column_spans.len(),
                prior.links.len(),
                prior.line_separators.len(),
                style.is_some_and(|style| style.concealed),
                style.is_some_and(|style| style.bold),
                style.is_some_and(|style| style.italic),
                style.is_some_and(|style| style.fixed_space),
                style.map_or(0, |style| style.letter_spacing),
                style.is_some_and(|style| style.underline != pango::Underline::None),
                style.is_some_and(|style| style.strikethrough),
                style.is_some_and(|style| style.overline),
                style.is_some_and(|style| shown.tags.opaque_paper == Some(style.background)),
                buffer.has_selection(),
                view.widget.imp().rectangle_active.get(),
                shown.conceal_trust.gate.current(),
                prior_y,
                prior_h,
                next_y,
                next_h,
                actual_tags.len(),
                font_tag,
                style_tag,
                whole_range,
                ascii,
                buffer.tag_table().size(),
                shown.tags.owned_count() + cursor_animation_tag_count(&buffer, Some(&view.widget)),
                shown.tags.font_render_pristine.get(),
                prior.tags.first().and_then(|tag| tag.render_pristine.get()).is_some_and(|value| value.get())
            );
            for index in rows {
                let begin = buffer
                    .iter_at_line(index as i32)
                    .expect("presented fixture row");
                let mut end = begin;
                end.forward_to_line_end();
                let text = buffer.text(&begin, &end, true);
                let mut digest = std::collections::hash_map::DefaultHasher::new();
                text.as_str().hash(&mut digest);
                let (y, height) = view.widget.line_yrange(&begin);
                let first = view.widget.iter_location(&begin);
                let last = view.widget.iter_location(&end);
                let row = &shown.rows[index];
                eprintln!(
                    "DENSE_SCROLL_ROW native={native} row={index} text_hash={:016x} scalars={} bytes={} line_y={y} line_h={height} first={:?} end={:?} dense={} style_runs={} native_lengths={} dense_lengths={} spans={} cursor={:?} copy_suffix={:?}",
                    digest.finish(), text.chars().count(), text.len(),
                    (first.x(), first.y(), first.width(), first.height()),
                    (last.x(), last.y(), last.width(), last.height()),
                    row.dense.is_some(), row.tags.len(), row.native_run_lengths.len(),
                    row.dense.as_ref().map_or(0, |row| row.run_lengths.len()),
                    row.column_spans.len(), row.cursor, row.copy.suffix_start
                );
            }
        }

        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal
            .feed(
                concat!(
                    "\x1b[2;1H\x1b[3;4:3;58:2::200:100:50;53;44m字 z\u{301} 👩\u{200d}💻",
                    "\x1b[3;1H\x1b[0mאבג \x1b[31mdef\x1b[0m",
                    "\x1b[5;3H\x1b[5 q\x1b[?25h",
                )
                .as_bytes(),
            )
            .unwrap();
        present(&terminal);
        assert_eq!(
            dense_rows() != 0,
            old_dense || new_dense,
            "dense rows after mixed update"
        );
        {
            let shown = view.presentation.borrow();
            assert!(shown.as_ref().unwrap().rows[1..3]
                .iter()
                .all(|row| row.dense.is_none()));
        }
        snapshots.push(draw(true));

        terminal.feed(b"\x1b[?25l").unwrap();
        for phase in [false, true, false] {
            terminal.feed(&payload(phase, false, 0)).unwrap();
            terminal.feed(b"\x1b[8;1H\x1b[0m").unwrap();
            terminal.feed(&b"\r\n".repeat(rows)).unwrap();
        }
        let first_page = capture_scrollback(&terminal, (rows * 2) as u64);
        let next_page = capture_scrollback(&terminal, (rows * 2 - 3) as u64);
        let first_history = first_page.history.as_ref().unwrap();
        let next_history = next_page.history.as_ref().unwrap();
        assert!(Arc::ptr_eq(&first_history.layout, &next_history.layout));
        assert_eq!(next_history.first, first_history.first + 3);
        // The first page starts at the middle block of the three fills.
        // Moving down three rows brings in three rows from the last block.
        let next_dense_rows = (rows - 3) * usize::from(new_dense) + 3 * usize::from(old_dense);
        for (viewport, expected_dense) in
            [(&first_page, new_dense_rows), (&next_page, next_dense_rows)]
        {
            assert_eq!(viewport.history.as_ref().unwrap().window.history_rows, rows);
            view.present(
                &viewport.frame,
                viewport.live_margin_gaps,
                viewport.history.as_ref(),
                viewport.colors.as_ref(),
            );
            assert_eq!(dense_rows(), expected_dense);
            snapshots.push(draw(false));
        }
        let outside = next_history.first + rows;
        let tag_count = buffer.tag_table().size();
        view.paint_find(
            next_history.first,
            &Rc::from([crate::FindMatch {
                frame: frame.clone(),
                start: FindPoint {
                    row: outside,
                    offset: 3,
                },
                end: FindPoint {
                    row: outside,
                    offset: 7,
                },
            }]),
            Some(0),
        );
        assert!(view.find_paint.borrow().is_none());
        assert_eq!(buffer.tag_table().size(), tag_count);
        assert_eq!(dense_rows(), next_dense_rows);
        let start = buffer.iter_at_line_offset(0, 3).unwrap();
        let end = buffer.iter_at_line_offset(0, 7).unwrap();
        buffer.select_range(&end, &start);
        assert_eq!(
            view.selected_text().as_deref(),
            Some(buffer.text(&start, &end, true).as_str())
        );
        assert_eq!(dense_rows(), next_dense_rows - usize::from(new_dense));
        snapshots.push(draw(true));
        buffer.place_cursor(&buffer.start_iter());

        if supports_dense {
            for insert_anchor in [true, false] {
                view.clear_find();
                view.appearance_changed.set(true);
                view.present(
                    &next_page.frame,
                    next_page.live_margin_gaps,
                    Some(next_history),
                    next_page.colors.as_ref(),
                );
                view.paint_find(
                    next_history.first,
                    &Rc::from([crate::FindMatch {
                        frame: frame.clone(),
                        start: FindPoint {
                            row: next_history.first,
                            offset: 3,
                        },
                        end: FindPoint {
                            row: next_history.first,
                            offset: 7,
                        },
                    }]),
                    Some(0),
                );
                assert_eq!(dense_rows(), next_dense_rows - usize::from(new_dense));
                let mut point = buffer.iter_at_line_offset(2, 3).unwrap();
                if insert_anchor {
                    buffer.create_child_anchor(&mut point);
                } else {
                    let pixels = glib::Bytes::from_static(&[0, 255, 0, 255]);
                    let pixel =
                        gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &pixels, 4);
                    buffer.insert_paintable(&mut point, &pixel);
                }
                assert_eq!(dense_rows(), 0);
                snapshots.push(draw(true));
            }
        }

        view.widget.set_justification(gtk4::Justification::Right);
        assert_eq!(dense_rows(), 0);
        snapshots.push(draw(true));
        frame_clock.disconnect(tick);
        window.close();
        while context.pending() {
            context.iteration(false);
        }
        (snapshots, positions, chars)
    };

    let (expected, expected_positions, expected_chars) = run(true, ScrollControl::Original);
    let (actual, actual_positions, actual_chars) = run(false, ScrollControl::Original);
    assert_eq!(
        expected_positions, actual_positions,
        "pixel hit test {scenario}"
    );
    assert_eq!(
        expected_chars, actual_chars,
        "character geometry {scenario}"
    );
    for (index, (expected, actual)) in expected.into_iter().zip(actual).enumerate() {
        let (expected, expected_stride, expected_width, expected_height) = expected;
        let (actual, actual_stride, actual_width, actual_height) = actual;
        assert_eq!(expected.len(), actual.len(), "terminal texture allocation");
        let first_difference = expected.iter().zip(&actual).position(|(a, b)| a != b);
        if let Some(first) = first_difference {
            eprintln!(
                "DENSE_TEXTURE_DIFF scenario={scenario} stage={index} expected_geometry=({expected_width},{expected_height},{expected_stride}) actual_geometry=({actual_width},{actual_height},{actual_stride}) first_byte={first} expected_byte={} actual_byte={} summary={:?}",
                expected[first], actual[first],
                dense_texture_difference(&expected, &actual, expected_stride)
            );
            if scenario == "eight script changes" && index == 12 {
                // The original comparison remains the acceptance gate. Run
                // independent controls only after that comparison has failed;
                // never substitute their output for the original texture.
                let control = |native, mode| {
                    let (mut frames, _, _) = run(native, mode);
                    assert_eq!(frames.len(), index + 1, "control stage");
                    frames.pop().unwrap()
                };
                let native_rebuild = control(true, ScrollControl::Rebuild);
                let dense_rebuild = control(false, ScrollControl::Rebuild);
                for (label, left, right) in [
                    ("native-retained/rebuilt", &expected, &native_rebuild.0),
                    ("dense-retained/rebuilt", &actual, &dense_rebuild.0),
                    ("rebuilt-native/dense", &native_rebuild.0, &dense_rebuild.0),
                ] {
                    eprintln!(
                        "DENSE_SCROLL_CONTROL {label} bytes=({},{}) equal={} summary={:?}",
                        left.len(),
                        right.len(),
                        left == right,
                        dense_texture_difference(left, right, expected_stride)
                    );
                }
                for (label, (_, stride, width, height)) in [
                    ("native-rebuild", &native_rebuild),
                    ("dense-rebuild", &dense_rebuild),
                ] {
                    eprintln!("DENSE_SCROLL_CONTROL_GEOMETRY {label} ({width},{height},{stride})");
                }
                for (label, mode) in [
                    ("whole-below", ScrollControl::WholeBelow),
                    ("above-suffix", ScrollControl::AboveSuffix),
                ] {
                    let (pixels, stride, width, height) = control(false, mode);
                    eprintln!(
                        "DENSE_SCROLL_LAYER_CONTROL {label} geometry=({width},{height},{stride}) bytes=({},{}) equal={} summary={:?}",
                        expected.len(), pixels.len(), expected == pixels,
                        dense_texture_difference(&expected, &pixels, expected_stride)
                    );
                }
                let (pixels, stride, width, height) =
                    control(false, ScrollControl::NativeFirstAfterGap);
                eprintln!(
                    "DENSE_SCROLL_CONTROL native/first-row-materialized geometry=({width},{height},{stride}) bytes=({},{}) equal={} summary={:?}",
                    expected.len(), pixels.len(), expected == pixels,
                    dense_texture_difference(&expected, &pixels, expected_stride)
                );
            }
        }
        assert_eq!(
            first_difference, None,
            "terminal texture for {scenario} in stage {index}"
        );
    }
}

// Count differing bytes using the already downloaded texture's actual stride.
// No assumptions about byte order or pixel format, and no pixel buffers logged.
#[cfg(test)]
fn dense_texture_difference(
    expected: &[u8],
    actual: &[u8],
    stride: usize,
) -> Option<(usize, usize, usize, usize, usize)> {
    if stride == 0 || expected.len() != actual.len() {
        return None;
    }
    let mut count = 0;
    let (mut top, mut bottom, mut left, mut right) = (usize::MAX, 0, usize::MAX, 0);
    for (offset, (a, b)) in expected.iter().zip(actual).enumerate() {
        if a != b {
            let (row, column) = (offset / stride, offset % stride);
            count += 1;
            top = top.min(row);
            bottom = bottom.max(row);
            left = left.min(column);
            right = right.max(column);
        }
    }
    (count != 0).then_some((count, top, bottom, left, right))
}

#[cfg(test)]
#[test]
fn dense_texture_witness_counts_byte_bounds_without_changing_gate() {
    let expected = [0u8; 24];
    let mut actual = expected;
    for at in [5, 9, 22] {
        actual[at] = 1;
    }
    assert_eq!(
        dense_texture_difference(&expected, &actual, 8),
        Some((3, 0, 2, 1, 6))
    );
    assert_eq!(dense_texture_difference(&expected, &expected, 8), None);
    assert_eq!(dense_texture_difference(&expected, &actual[..23], 8), None);
    assert_eq!(dense_texture_difference(&expected, &actual, 0), None);
}

#[cfg(test)]
#[test]
fn reverse_theme_preserves_configured_precision_and_physical_overrides() {
    let configured = Theme {
        font: pango::FontDescription::new(),
        foreground: gdk::RGBA::new(0.8123, 0.7234, 0.6345, 1.0),
        background: gdk::RGBA::new(0.1123, 0.2234, 0.3345, 0.75),
        palette: default_ansi_palette(),
        cursor: None,
    };
    let theme = PaintTheme {
        configured: &configured,
        dynamic: None,
        reverse_video: true,
        wide_grid: None,
    };
    assert_eq!(theme.foreground(), configured.background);
    assert_eq!(theme.background(), configured.foreground);
    for (from, to) in [(0, 7), (7, 0), (8, 15), (15, 8), (1, 1)] {
        assert_eq!(
            theme.color(Color::Indexed(from), theme.foreground()),
            configured.palette[to]
        );
    }
    let plain = TerminalCell::default();
    let style = TerminalView::style(&theme, &plain, None, false);
    assert_eq!(style.foreground, configured.background);
    assert_eq!(style.background, configured.foreground);
    let mut follow = configured.clone();
    follow.cursor = Some(crate::pane::CursorColors {
        foreground: configured.background,
        background: configured.foreground,
    });
    let theme = PaintTheme {
        configured: &follow,
        dynamic: None,
        reverse_video: true,
        wide_grid: None,
    };
    assert_eq!(theme.cursor(), Some(configured.background));
    let block = TerminalView::style(&theme, &plain, None, true);
    assert_eq!(block.foreground, configured.foreground);
    assert_eq!(block.background, configured.background);
    follow.cursor.as_mut().unwrap().background = gdk::RGBA::RED;
    let theme = PaintTheme {
        configured: &follow,
        dynamic: None,
        reverse_video: true,
        wide_grid: None,
    };
    assert_eq!(theme.cursor(), Some(gdk::RGBA::RED));
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 8).unwrap();
    terminal.set_color_defaults(Default::default());
    terminal
        .feed(b"\x1b]10;#123456\x07\x1b]11;#654321\x07\x1b]4;0;#102030\x07\x1b[?5h")
        .unwrap();
    let (_, dynamic) = terminal.paint_colors().unwrap();
    let theme = PaintTheme {
        configured: &configured,
        dynamic: Some(&dynamic),
        reverse_video: true,
        wide_grid: None,
    };
    assert_eq!(theme.foreground(), rgba(0x65, 0x43, 0x21));
    assert_eq!(theme.background(), rgba(0x12, 0x34, 0x56));
    assert_eq!(
        theme.color(Color::Indexed(7), theme.foreground()),
        rgba(0x10, 0x20, 0x30)
    );
    assert_eq!(
        theme.color(Color::Rgb(1, 2, 3), theme.foreground()),
        rgba(1, 2, 3)
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn palette_reuse_matches_full_rebuild_pixels_and_coordinates() {
    use std::time::{Duration, Instant};
    gtk4::init().expect("GTK display");
    let update = "\x1b]4;200;rgb:e9/ad/29\x07";
    let mut cases = vec![
        ("indexed foreground", "\x1b[38;5;200mASCII", update, true, false),
        ("indexed background", "\x1b[48;5;200mPAPER", update, true, false),
        ("default foreground", "DEFAULT", "\x1b]10;#11ab71\x07", true, false),
        ("default background", "DEFAULT", "\x1b]11;#17395b\x07", false, false),
        ("inverse", "\x1b[7;38;5;200;48;5;201mINVERSE", update, true, false),
        ("underline ink", "\x1b[4;58;5;200mUNDERLINE", update, true, false),
        ("font and decorations", "\x1b[1;3;4;9;53;38;5;200mDECORATED", update, true, false),
        ("protected links", "\x1b[38;5;200m\x1b[1\"q\x1b]8;;https://example.test/erase\x07PPP界e\u{301}PPP\x1b]8;;\x07\x1b[0\"q UUU", update, true, false),
        ("active selection", "\x1b[38;5;200mSELECT", update, false, true),
        ("concealed mixed color glyphs", "\x1b[8;38;5;200mM🧪\x1b[28m VISIBLE", update, false, false),
        ("concealed selection color glyphs", "\x1b[8;38;5;200mM🧪\x1b[28m VISIBLE", update, false, true),
        ("concealed clusters", "\x1b[8;38;5;200m👩‍🔬🇺🇳❤️e\u{301}\x1b[28m VISIBLE", update, false, false),
        ("RGB split alias", "\x1b[38;5;200mINDEX \x1b[38;2;228;238;248mRGB", update, false, false),
        ("RGB merge alias", "\x1b[38;5;200mINDEX \x1b[38;2;233;173;41mRGB", update, false, false),
        ("default split alias", "DEFAULT \x1b[38;2;255;255;255mRGB", "\x1b]10;#11ab71\x07", false, false),
        ("indexed split alias", "\x1b[38;5;200mFIRST \x1b[38;5;202mSECOND", update, false, false),
        ("palette key swap", "\x1b[38;5;200mFIRST \x1b[38;5;201mSECOND", "\x1b]4;200;#17395b\x07\x1b]4;201;#e4eef8\x07", true, false),
        ("global reverse", "\x1b[38;5;200mREVERSE", "\x1b[?5h\x1b]4;200;#e9ad29\x07", false, false),
    ];
    let unicode: Vec<_> = ["中文测试", "e\u{301}o\u{308}", "👩‍👩‍👧‍👦🇺🇳❤️"]
        .iter()
        .map(|c| format!("\x1b[38;5;200mINK {c}"))
        .collect();
    for body in &unicode {
        cases.push(("Unicode", body.as_str(), update, true, false));
    }
    for (scenario, body, update, reuse, selection) in cases {
        let run = |force: bool| {
            let theme = Theme {
                font: pango::FontDescription::from_string("Monospace 12px"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            };
            let view = TerminalView::new(theme);
            let window = gtk4::Window::builder()
                .decorated(false)
                .default_width(600)
                .default_height(120)
                .child(&view.widget)
                .build();
            window.present();
            let context = glib::MainContext::default();
            let paint = || {
                let clock = view.widget.frame_clock().unwrap();
                let done = Rc::new(Cell::new(false));
                let handler = clock.connect_after_paint({
                    let done = done.clone();
                    move |_| done.set(true)
                });
                view.widget.queue_draw();
                let deadline = Instant::now() + Duration::from_secs(4);
                while !done.get() {
                    assert!(Instant::now() < deadline);
                    context.iteration(false);
                }
                clock.disconnect(handler);
                let snapshot = gtk4::Snapshot::new();
                window.snapshot_child(&view.widget, &snapshot);
                let texture = window
                    .renderer()
                    .unwrap()
                    .render_texture(snapshot.to_node().unwrap(), None);
                gdk::TextureDownloader::new(&texture)
                    .download_bytes()
                    .0
                    .to_vec()
            };
            let _ = paint();
            let mut terminal = jterm_engine::terminal::Terminal::new(4, 60).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            terminal.enable_hyperlinks(|_, target| target == "https://example.test/erase");
            terminal.set_color_defaults(jterm_engine::colors::TerminalDefaultColors::default());
            terminal
                .feed(
                    b"\x1b[?25l\x1b]4;200;#e4eef8\x07\x1b]4;201;#17395b\x07\x1b]4;202;#e4eef8\x07",
                )
                .unwrap();
            terminal.feed(body.as_bytes()).unwrap();
            view.present(
                &terminal.frame().unwrap(),
                0,
                None,
                terminal.paint_colors().as_ref(),
            );
            let before = paint();
            let buffer = view.widget.buffer();
            if selection {
                buffer.select_range(&buffer.iter_at_offset(3), &buffer.start_iter());
            }
            let changes = Rc::new(Cell::new(0));
            buffer.connect_changed({
                let changes = changes.clone();
                move |_| changes.set(changes.get() + 1)
            });
            terminal.feed(update.as_bytes()).unwrap();
            view.appearance_changed.set(force);
            view.present(
                &terminal.frame().unwrap(),
                0,
                None,
                terminal.paint_colors().as_ref(),
            );
            let after = paint();
            assert!(
                before != after,
                "visible palette update {scenario} force={force}"
            );
            if !force {
                assert_eq!(changes.get() == 0, reuse, "safe reuse/fallback {scenario}");
            }
            let shown = view.presentation.borrow();
            let metadata = shown
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .map(|row| {
                    (
                        row.column_spans
                            .iter()
                            .map(|s| (s.start, s.end, s.column, s.width))
                            .collect::<Vec<_>>(),
                        row.line_separators.clone(),
                        row.cursor,
                        row.blank_tail,
                        row.uncertain_reference_boundary,
                        row.unproven_reference_margin,
                        (row.copy.wrapped, row.copy.margin_gap, row.copy.suffix_start),
                        row.links.clone(),
                        row.tags.iter().map(|tag| tag.style).collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            let positions = (0..view.widget.width())
                .map(|x| view.text_cell_at(x, 8))
                .collect::<Vec<_>>();
            drop(shown);
            let prior_selection = view.selected_text();
            buffer.select_range(&buffer.end_iter(), &buffer.start_iter());
            let copied = view.selected_text();
            assert!(view.widget.grab_focus());
            let selected_pixels = paint();
            let protected = if scenario == "protected links" {
                buffer.place_cursor(&buffer.start_iter());
                terminal.feed(b"\x1b[1;1H\x1b[?2K").unwrap();
                view.present(
                    &terminal.frame().unwrap(),
                    0,
                    None,
                    terminal.paint_colors().as_ref(),
                );
                let value = buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), true)
                    .to_string();
                assert!(value.contains("PPP界e\u{301}PPP") && !value.contains("UUU"));
                Some(value)
            } else {
                None
            };
            window.close();
            (
                after,
                metadata,
                text,
                positions,
                prior_selection,
                copied,
                selected_pixels,
                protected,
            )
        };
        assert!(run(false) == run(true), "{scenario}");
    }
}

/// Component preparation only: synchronous present(), excluding engine feed,
/// event-loop layout/shape/paint and transport. Run an optimized test binary.
#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "manual GTK preparation microbenchmark; requires display"]
fn palette_reuse_preparation_cost() {
    use std::time::Instant;
    gtk4::init().expect("GTK display");
    let cpu = || -> u64 {
        std::fs::read_to_string("/proc/thread-self/schedstat")
            .expect("Linux per-thread scheduler CPU accounting")
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    for (name, unit, columns) in [
        ("ascii", "fn x() { a + 1 } ", 17),
        ("chinese", "中文 ", 5),
        ("combining", "e\u{301} a\u{308} ", 4),
        ("emoji", "♥\u{fe0e} ♥\u{fe0f} ", 5),
        ("zwj", "👩\u{200d}💻 👍🏽 ", 6),
        ("flags", "🇨🇳 🇫🇷 ", 6),
        ("mixed", "public 中文 e\u{301} ", 14),
    ] {
        let mut terminal = jterm_engine::terminal::Terminal::new(40, 120).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.set_color_defaults(Default::default());
        terminal.feed(b"\x1b[?25l").unwrap();
        for row in 10..29 {
            terminal
                .feed(
                    format!(
                        "\x1b[{row};1H\x1b[38;5;200m{}{}\x1b[0m",
                        if name == "mixed" { "\x1b[1m" } else { "" },
                        unit.repeat(80 / columns)
                    )
                    .as_bytes(),
                )
                .unwrap();
        }
        terminal.feed(b"\x1b]4;200;#e4eef8\x07").unwrap();
        let first = (terminal.frame().unwrap(), terminal.paint_colors().unwrap());
        terminal.feed(b"\x1b]4;200;#e9ad29\x07").unwrap();
        let second = (terminal.frame().unwrap(), terminal.paint_colors().unwrap());
        let frames = [first, second];
        for force in [true, false] {
            let view = TerminalView::new(Theme {
                font: pango::FontDescription::from_string("Monospace 12px"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            });
            let present = |index: usize| {
                view.appearance_changed.set(force);
                view.present(&frames[index].0, 0, None, Some(&frames[index].1));
            };
            for index in 0..20 {
                present(index % 2);
            }
            let buffer = view.widget.buffer();
            let changed = Rc::new(Cell::new(false));
            let handler = buffer.connect_changed({
                let changed = changed.clone();
                move |_| changed.set(true)
            });
            present(0);
            present(1);
            assert_eq!(changed.get(), force, "benchmark path {name}");
            buffer.disconnect(handler);
            let mut wall = Vec::new();
            let mut thread_cpu = Vec::new();
            for _ in 0..10 {
                let start_cpu = cpu();
                let start = Instant::now();
                for index in 0..100 {
                    present(index % 2);
                }
                wall.push(start.elapsed().as_nanos() as u64);
                thread_cpu.push(cpu().saturating_sub(start_cpu));
            }
            println!("JTERM_PALETTE_PREP {{\"corpus\":\"{name}\",\"force_rebuild\":{force},\"operations_per_batch\":100,\"wall_ns\":{wall:?},\"scheduler_thread_cpu_ns\":{thread_cpu:?}}}");
        }
    }
}

#[cfg(test)]
mod hard_line_copy_suffix_tests {
    use super::*;
    use jterm_engine::terminal::Terminal;
    fn live(frame: &CellFrame, row: usize) -> RowSource<'_> {
        RowSource::Live(frame, row, 0)
    }
    #[test]
    fn written_spaces_and_frozen_frame_remain_distinct_from_layout() {
        for tracked in [false, true] {
            let mut t = Terminal::new(3, 12).unwrap();
            if tracked {
                t.track_printed_spaces();
            }
            t.feed(b"A  \r\nB").unwrap();
            let before = t.frame().unwrap();
            assert_eq!(live(&before, 0).copy_suffix_start(), Some(3));
            let metadata = |row| {
                (
                    CopyRow {
                        suffix_start: live(&before, row).copy_suffix_start(),
                        ..CopyRow::default()
                    },
                    &[][..],
                )
            };
            assert_eq!(
                logical_selection("A           \nB", 0, 0, metadata),
                "A  \nB"
            );
            t.feed(b"\x1b[1;8H ").unwrap();
            let after = t.frame().unwrap();
            assert_eq!(live(&after, 0).copy_suffix_start(), Some(8));
            assert_eq!(live(&before, 0).copy_suffix_start(), Some(3));
            assert_eq!(
                logical_selection("A           \nB", 0, 0, metadata),
                "A  \nB"
            );
        }
    }
    #[test]
    fn hard_empty_rows_keep_newlines_and_soft_rows_keep_spaces() {
        let mut t = Terminal::new(3, 8).unwrap();
        t.feed(b"\r\nB").unwrap();
        let f = t.frame().unwrap();
        assert_eq!(live(&f, 0).copy_suffix_start(), Some(0));
        assert_eq!(
            logical_selection("        \nB", 0, 0, |row| (
                CopyRow {
                    suffix_start: live(&f, row).copy_suffix_start(),
                    ..CopyRow::default()
                },
                &[][..]
            )),
            "\nB"
        );
        let mut soft = Terminal::new(3, 4).unwrap();
        soft.feed(b"A   B").unwrap();
        let f = soft.frame().unwrap();
        assert!(f.rows()[0].wrapped);
        assert_eq!(live(&f, 0).copy_suffix_start(), None);
        assert_eq!(
            logical_selection("A   \nB", 0, 0, |row| (
                CopyRow {
                    wrapped: row == 0,
                    ..CopyRow::default()
                },
                &[][..]
            )),
            "A   B"
        );
    }
    #[test]
    fn decoration_and_rich_blank_are_never_inferred_layout() {
        for prefix in ["\x1b[41m\x1b[2K", "\x1b[1\"q        ", "\x1b[4m        "] {
            let mut t = Terminal::new(2, 8).unwrap();
            t.feed(prefix.as_bytes()).unwrap();
            let f = t.frame().unwrap();
            assert_eq!(live(&f, 0).copy_suffix_start(), None, "{prefix:?}");
        }
        let mut t = Terminal::new(2, 8).unwrap();
        t.enable_grapheme_clusters();
        t.feed(" \u{301}".as_bytes()).unwrap();
        let f = t.frame().unwrap();
        assert_eq!(live(&f, 0).copy_suffix_start(), Some(1));
        assert_eq!(f.cluster_text(0, 0), Some(" \u{301}"));
    }
    #[test]
    fn colored_erase_is_separate_from_written_background_spaces_and_full_blank_rows() {
        let mut t = Terminal::new(3, 8).unwrap();
        t.feed(b"abc\x1b[41m  \x1b[K\x1b[0m\r\nB").unwrap();
        let frame = t.frame().unwrap();
        let row = live(&frame, 0);
        assert_eq!(
            row.copy_suffix_start(),
            None,
            "rectangle and link policy unchanged"
        );
        assert_eq!(row.linear_colored_erase_end(), Some(5));
        let mut t = Terminal::new(2, 8).unwrap();
        t.feed(b"\x1b[41m\x1b[2K\r\nB").unwrap();
        let frame = t.frame().unwrap();
        assert_eq!(live(&frame, 0).linear_colored_erase_end(), None);
    }

    #[test]
    fn erasing_ascii_content_changes_copy_metadata_without_changing_width() {
        let mut t = Terminal::new(2, 12).unwrap();
        t.feed(b"A        Z").unwrap();
        let before = t.frame().unwrap();
        t.feed(b"\x1b[1;10H\x1b[K").unwrap();
        let after = t.frame().unwrap();
        assert_eq!(live(&before, 0).copy_suffix_start(), Some(10));
        assert_eq!(live(&after, 0).copy_suffix_start(), Some(9)); // nine authored cells include8spaces
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn hard_live_copy_preserves_written_spaces_and_frozen_presentation() {
    gtk4::init().expect("GTK display");
    let mut terminal = jterm_engine::terminal::Terminal::new(3, 12).unwrap();
    terminal.feed(b"\x1b[?25lA  \r\nB").unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let before = terminal.frame().unwrap();
    view.present(&before, terminal.live_margin_gaps(), None, None);
    let buffer = view.widget.buffer();
    let select = || {
        buffer.select_range(
            &buffer.iter_at_line_offset(0, 0).unwrap(),
            &buffer.iter_at_line_offset(1, 1).unwrap(),
        )
    };
    select();
    assert_eq!(view.selected_text().as_deref(), Some("A  \nB"));
    // The producer may advance while an owner holds the selected publication.
    // Copy still consults that same stored Presentation, never this new frame.
    terminal.feed(b"\x1b[1;8H ").unwrap();
    assert_eq!(view.selected_text().as_deref(), Some("A  \nB"));
    buffer.place_cursor(&buffer.end_iter());
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    select();
    assert_eq!(view.selected_text().as_deref(), Some("A       \nB"));
    buffer.place_cursor(&buffer.end_iter());
    terminal.feed(b"\x1b[1;10HZ").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    terminal.feed(b"\x1b[1;10H\x1b[K").unwrap();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    select();
    assert_eq!(view.selected_text().as_deref(), Some("A       \nB"));
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn native_reflow_copy_distinguishes_authored_spaces_from_default_grid() {
    gtk4::init().expect("GTK display");
    // Preserve the independent resize-primary-grow differential contract.
    // These paired native TextBuffer observations pinpoint the copy behavior:
    // the same selected cells, with zero, one, or two authored spaces per row.
    for fragmented in [false, true] {
        for (count, write, expected) in [
            (0, b"".as_slice(), "ABCDEFGHXY\n"),
            (1, b"\x1b[1;11H \x1b[2;1H ".as_slice(), "ABCDEFGHXY \n "),
            (2, b"\x1b[1;11H  \x1b[2;1H  ".as_slice(), "ABCDEFGHXY  \n  "),
        ] {
            let mut terminal = jterm_engine::terminal::Terminal::new(4, 8).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_primary_reflow();
            let feed = |terminal: &mut jterm_engine::terminal::Terminal, bytes: &[u8]| {
                if fragmented {
                    for &byte in bytes {
                        terminal.feed(&[byte]).unwrap();
                    }
                } else {
                    terminal.feed(bytes).unwrap();
                }
            };
            feed(&mut terminal, b"ABCDEFGHXY");
            terminal.resize(4, 12).unwrap();
            feed(&mut terminal, write);
            let frame = terminal.frame().unwrap();
            let view = TerminalView::new(Theme {
                font: pango::FontDescription::from_string("Monospace 12"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            });
            view.present(&frame, terminal.live_margin_gaps(), None, None);
            let buffer = view.widget.buffer();
            let start = buffer.iter_at_line_offset(0, 0).unwrap();
            let end = buffer.iter_at_line_offset(1, 2).unwrap();
            buffer.select_range(&start, &end);
            let (start, end) = buffer.selection_bounds().expect("exact selected cells");
            assert_eq!((start.line(), start.line_offset()), (0, 0));
            assert_eq!((end.line(), end.line_offset()), (1, 2));
            let raw = buffer.text(&start, &end, true);
            let copied = view.selected_text().expect("native selected text");
            println!(
                "GTK_REFLOW_COPY authored={count} fragmented={fragmented} raw={:?} selected={copied:?}",
                raw.as_str()
            );
            assert_eq!(raw.as_str(), "ABCDEFGHXY  \n  ");
            assert_eq!(copied, expected);
        }
    }
}

#[cfg(test)]
mod rectangle_copy_tests {
    use super::*;
    fn row(text: &str, spans: Vec<ColumnSpan>, suffix: Option<usize>) -> RectangleRow {
        RectangleRow {
            text: text.chars().collect(),
            spans,
            copy: CopyRow {
                suffix_start: suffix,
                ..CopyRow::default()
            },
            separators: Vec::new(),
        }
    }
    #[test]
    fn each_rows_wide_tail_or_head_expands_only_its_own_cluster() {
        let a = row(
            "A界B",
            vec![ColumnSpan {
                start: 1,
                end: 2,
                column: 1,
                width: 2,
            }],
            None,
        );
        let b = row(
            "界AB",
            vec![ColumnSpan {
                start: 0,
                end: 1,
                column: 0,
                width: 2,
            }],
            None,
        );
        assert_eq!(a.copy_columns(2, 3), "界");
        assert_eq!(b.copy_columns(2, 3), "A");
        assert_eq!(a.copy_columns(1, 2), "界");
        assert_eq!(b.copy_columns(1, 2), "界");
        let joined = row(
            "👩\u{200d}💻X",
            vec![ColumnSpan {
                start: 0,
                end: 3,
                column: 0,
                width: 2,
            }],
            None,
        );
        assert_eq!(joined.copy_columns(1, 2), "👩\u{200d}💻");
        assert_eq!(joined.copy_columns(0, 1), "👩\u{200d}💻");
    }
    #[test]
    fn live_and_retained_apply_the_same_written_vs_layout_blank_policy() {
        let live = row("AB       ", Vec::new(), Some(3));
        let retained = row("AB ", Vec::new(), None);
        assert_eq!(live.copy_columns(1, 8), "B ");
        assert_eq!(retained.copy_columns(1, 8), "B ");
        assert_eq!(live.copy_columns(4, 8), "");
        assert_eq!(retained.copy_columns(4, 8), "");
        let cluster = row(
            "e\u{301} ",
            vec![ColumnSpan {
                start: 0,
                end: 2,
                column: 0,
                width: 1,
            }],
            Some(2),
        );
        assert_eq!(cluster.copy_columns(0, 1), "e\u{301}");
    }
    #[test]
    fn rectangle_never_reuses_linear_soft_wrap_joining() {
        let rows = [
            row("R0abcXYZ", vec![], None),
            row("R1defUVW", vec![], None),
            row("R2ghiRST", vec![], None),
        ];
        let copy = rows
            .iter()
            .map(|r| r.copy_columns(2, 5))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(copy, "abc\ndef\nghi");
    }
}

#[cfg(test)]
enum FixtureInk {
    Characters(Range<i32>),
    Runs(&'static [&'static str]),
}

#[cfg(test)]
fn reference_without_fixture_ink(
    view: &TerminalView,
    window: &gtk4::Window,
    node: &gtk4::gsk::RenderNode,
    reference: &FixtureInk,
) -> (gtk4::gsk::RenderNode, usize) {
    use gtk4::gsk::{self, prelude::*};

    fn omit_fixture_glyphs(
        node: &gsk::RenderNode,
        matrix: &graphene::Matrix,
        select: &mut impl FnMut(&gsk::TextNode, &graphene::Matrix) -> usize,
        omitted: &mut usize,
    ) -> Option<gsk::RenderNode> {
        if let Some(text) = node.downcast_ref::<gsk::TextNode>() {
            let inside = select(text, matrix);
            if inside == 0 {
                return Some(node.clone());
            }
            assert_eq!(
                inside,
                text.num_glyphs() as usize,
                "reference run crosses the fixture range"
            );
            *omitted += inside;
            return None;
        }
        if let Some(container) = node.downcast_ref::<gsk::ContainerNode>() {
            let children: Vec<_> = (0..container.n_children())
                .filter_map(|index| {
                    omit_fixture_glyphs(&container.child(index), matrix, select, omitted)
                })
                .collect();
            return (!children.is_empty()).then(|| gsk::ContainerNode::new(&children).upcast());
        }
        if let Some(transform) = node.downcast_ref::<gsk::TransformNode>() {
            let combined = transform.transform().to_matrix().multiply(matrix);
            return omit_fixture_glyphs(&transform.child(), &combined, select, omitted).map(
                |child| gsk::TransformNode::new(&child, Some(&transform.transform())).upcast(),
            );
        }
        if let Some(clip) = node.downcast_ref::<gsk::ClipNode>() {
            return omit_fixture_glyphs(&clip.child(), matrix, select, omitted)
                .map(|child| gsk::ClipNode::new(&child, &clip.clip()).upcast());
        }
        if let Some(opacity) = node.downcast_ref::<gsk::OpacityNode>() {
            return omit_fixture_glyphs(&opacity.child(), matrix, select, omitted)
                .map(|child| gsk::OpacityNode::new(&child, opacity.opacity()).upcast());
        }
        Some(node.clone())
    }

    let matrix = graphene::Matrix::new_identity();
    let mut omitted = 0;
    let node = match reference {
        FixtureInk::Characters(offsets) => {
            let buffer = view.widget.buffer();
            let window_x = |x, y| {
                let (x, y) =
                    view.widget
                        .buffer_to_window_coords(gtk4::TextWindowType::Widget, x, y);
                view.widget
                    .compute_point(window, &graphene::Point::new(x as f32, y as f32))
                    .unwrap()
                    .x()
            };
            // Character rectangles describe visual positions even when the
            // fixture's logical endpoints meet at a bidirectional boundary.
            let span = offsets
                .clone()
                .map(|offset| {
                    let rect = view.widget.iter_location(&buffer.iter_at_offset(offset));
                    let first = window_x(rect.x(), rect.y());
                    let last = window_x(rect.x() + rect.width(), rect.y());
                    first.min(last)..first.max(last)
                })
                .reduce(|left, right| left.start.min(right.start)..left.end.max(right.end))
                .unwrap();
            omit_fixture_glyphs(
                node,
                &matrix,
                &mut |text, matrix| {
                    let mut pen = text.offset().x();
                    let glyphs = text.glyphs();
                    let mut inside = 0;
                    for glyph in &glyphs {
                        let advance = glyph.geometry().width() as f32 / pango::SCALE as f32;
                        let center = graphene::Point::new(pen + advance / 2., text.offset().y());
                        inside += usize::from(span.contains(&matrix.transform_point(&center).x()));
                        pen += advance;
                    }
                    inside
                },
                &mut omitted,
            )
            .unwrap()
        }
        FixtureInk::Runs(pieces) => {
            // The native character rectangles can miss part of a shaped
            // run at a bidi boundary. Identify the complete fixture runs
            // by independently shaping the literal concealed words.
            let theme = view.theme.borrow();
            let mut remaining: Vec<_> = pieces
                .iter()
                .flat_map(|piece| {
                    let layout = view.widget.create_pango_layout(Some(piece));
                    layout.set_font_description(Some(&theme.font));
                    layout
                        .line_readonly(0)
                        .unwrap()
                        .runs()
                        .into_iter()
                        .map(|run| {
                            let font = run.item().analysis().font().describe_with_absolute_size();
                            let ids = run
                                .glyph_string()
                                .glyph_info()
                                .iter()
                                .map(|glyph| glyph.glyph())
                                .collect::<Vec<_>>();
                            (font, ids)
                        })
                })
                .collect();
            assert!(!remaining.is_empty(), "the fixture must shape hidden runs");
            let node = omit_fixture_glyphs(
                node,
                &matrix,
                &mut |text, _| {
                    let signature = (
                        text.font().describe_with_absolute_size(),
                        text.glyphs()
                            .iter()
                            .map(|glyph| glyph.glyph())
                            .collect::<Vec<_>>(),
                    );
                    if let Some(index) = remaining.iter().position(|run| *run == signature) {
                        remaining.remove(index);
                        signature.1.len()
                    } else {
                        0
                    }
                },
                &mut omitted,
            )
            .unwrap();
            assert!(
                remaining.is_empty(),
                "some concealed native runs were not found: {remaining:?}"
            );
            node
        }
    };
    (node, omitted)
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display and clipboard"]
fn conceal_color_glyphs_keep_paper_columns_selection_and_exact_copy() {
    use std::time::{Duration, Instant};

    gtk4::init().expect("GTK display");
    let theme = Theme {
        font: pango::FontDescription::from_string("Monospace 12"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::new(0.125, 0.25, 0.375, 1.0),
        palette: default_ansi_palette(),
        cursor: None,
    };
    let hidden = TerminalView::new(theme.clone());
    let expected = TerminalView::new(theme);
    let window = gtk4::Window::builder()
        .default_width(360)
        .default_height(130)
        .build();
    window.present();
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 20).unwrap();
    terminal
        .feed(
            "\x1b[?25l\x1b[4;9;53mAA\x1b[0m \x1b[8;4;9;53;48;2;20;100;40mM🧪\x1b[0m ZZ".as_bytes(),
        )
        .unwrap();
    let mut reference = jterm_engine::terminal::Terminal::new(2, 20).unwrap();
    reference
        .feed("\x1b[?25l\x1b[4;9;53mAA\x1b[0m \x1b[48;2;20;100;40mM🧪\x1b[0m ZZ".as_bytes())
        .unwrap();
    hidden.present(&terminal.frame().unwrap(), 0, None, None);
    expected.present(&reference.frame().unwrap(), 0, None, None);
    let draw = |view: &TerminalView, selection: u8, reference: bool| {
        let hidden_offsets = 3..5;
        window.set_child(Some(&view.widget));
        view.widget.grab_focus();
        let buffer = view.widget.buffer();
        let wanted = match selection {
            1 => Some((hidden_offsets.start, hidden_offsets.end)),
            2 => Some((0, buffer.iter_at_line(1).unwrap().offset())),
            _ => None,
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut retries = 0;
        loop {
            match selection {
                1 => buffer.select_range(
                    &buffer.iter_at_offset(hidden_offsets.start),
                    &buffer.iter_at_offset(hidden_offsets.end),
                ),
                2 => buffer.select_range(&buffer.start_iter(), &buffer.iter_at_line(1).unwrap()),
                _ => buffer.place_cursor(&buffer.start_iter()),
            }
            let painted = Rc::new(Cell::new(0u8));
            let ready = painted.clone();
            let clock = window.frame_clock().unwrap();
            let signal = clock.connect_after_paint(move |_| ready.set(ready.get() + 1));
            view.widget.queue_draw();
            while painted.get() < 2 || view.widget.width() <= 0 {
                if painted.get() == 1 {
                    view.widget.queue_draw();
                }
                assert!(Instant::now() < deadline);
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
            clock.disconnect(signal);
            if buffer
                .selection_bounds()
                .map(|(start, end)| (start.offset(), end.offset()))
                == wanted
            {
                break;
            }
            retries += 1;
            eprintln!(
                "re-established requested selection after PRIMARY owner retirement: {retries}"
            );
            assert!(
                Instant::now() < deadline,
                "requested selection did not settle"
            );
        }
        let snapshot = gtk4::Snapshot::new();
        window.snapshot_child(&view.widget, &snapshot);
        let mut node = snapshot.to_node().unwrap();
        if reference {
            // Preserve the native advance and paper geometry of the emoji.
            // The fixture's background tag and fallback font create whole
            // paint runs for M and the emoji, including in the selection.
            let (reference, omitted) = reference_without_fixture_ink(
                view,
                &window,
                &node,
                &FixtureInk::Characters(hidden_offsets),
            );
            node = reference;
            assert!(omitted >= 2, "reference must omit both fixture glyphs");
        }
        let bounds = graphene::Rect::new(0., 0., window.width() as f32, window.height() as f32);
        let texture = window
            .renderer()
            .unwrap()
            .render_texture(&node, Some(&bounds));
        let mut pixels = vec![0; texture.width() as usize * texture.height() as usize * 4];
        texture.download(&mut pixels, texture.width() as usize * 4);
        let (left, top, width, height) = view.cell_metrics();
        let hits: Vec<_> = (0..10)
            .map(|column| {
                view.cell_at(
                    (
                        (left + column * width + width / 2) as f64,
                        (top + height / 2) as f64,
                    ),
                    (2, 20),
                    false,
                )
            })
            .collect();
        let text = buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .to_string();
        let selected = view.selected_text();
        let copy = if selection == 1 && !reference {
            buffer.copy_clipboard(&view.widget.clipboard());
            glib::MainContext::default()
                .block_on(view.widget.clipboard().read_text_future())
                .unwrap()
                .map(|text| text.to_string())
        } else {
            None
        };
        (pixels, hits, text, selected, copy)
    };
    for selection in [0, 1, 2] {
        let actual = draw(&hidden, selection, false);
        let reference = draw(&expected, selection, true);
        if actual.0 != reference.0 {
            if let Some(directory) = std::env::var_os("JTERM_TEST_ARTIFACT_DIR") {
                let directory = std::path::PathBuf::from(directory);
                std::fs::create_dir_all(&directory).unwrap();
                std::fs::write(
                    directory.join(format!("selection-{selection}-actual.bgra")),
                    &actual.0,
                )
                .unwrap();
                std::fs::write(
                    directory.join(format!("selection-{selection}-reference.bgra")),
                    &reference.0,
                )
                .unwrap();
                eprintln!(
                    "different surface {}x{} renderer {}",
                    window.width(),
                    window.height(),
                    window.renderer().unwrap().type_().name()
                );
            }
        }
        assert!(
            actual.0 == reference.0,
            "concealed color glyphs must preserve native paper and selection, selection {selection}"
        );
        assert_eq!(actual.1, reference.1, "actual cell hit targets");
        assert_eq!(actual.2, reference.2, "same native text in both layouts");
        assert!(actual.2.starts_with("AA M🧪 ZZ"));
        if selection == 1 {
            assert_eq!(actual.3.as_deref(), Some("M🧪"));
            assert_eq!(
                actual.4.as_deref(),
                Some("M🧪"),
                "native clipboard must retain exact concealed UTF-8"
            );
        }
    }
    // Removing SGR8 restores the same embedded-color glyph and decorations.
    terminal
        .feed("\x1b[H\x1b[4;9;53mAA\x1b[0m \x1b[4;9;53;48;2;20;100;40mM🧪\x1b[0m ZZ".as_bytes())
        .unwrap();
    hidden.present(&terminal.frame().unwrap(), 0, None, None);
    assert!(draw(&hidden, 0, false).0 != draw(&expected, 0, true).0);
    let mut iter = hidden.widget.buffer().iter_at_offset(3);
    assert!(iter
        .tags()
        .iter()
        .any(|tag| tag.overline() == pango::Overline::Single
            && tag.is_strikethrough()
            && tag.underline() != pango::Underline::None));
    iter.forward_char();
    assert!(iter.tags().iter().all(|tag| !tag
        .name()
        .is_some_and(|name| name.starts_with("jterm-concealed-"))));
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a fresh GTK display process"]
fn rectangle_snapshot_freezes_source_and_releases_on_external_edit_or_present() {
    gtk4::init().unwrap();
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 12).unwrap();
    terminal
        .feed(b"\x1b[?25lR0abcXYZ\r\nR1defUVW\r\nR2ghiRST")
        .unwrap();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 10"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder()
        .default_width(240)
        .default_height(140)
        .child(&view.widget)
        .build();
    window.present();
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    let context = glib::MainContext::default();
    for _ in 0..20 {
        while context.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let point = |row, column| {
        let buffer = view.widget.buffer();
        let iter = buffer.iter_at_line_offset(row, column).unwrap();
        let area = view.widget.iter_location(&iter);
        let (x, y) = view.widget.buffer_to_window_coords(
            gtk4::TextWindowType::Widget,
            area.x() + 1,
            area.y() + area.height() / 2,
        );
        (f64::from(x), f64::from(y))
    };
    let retained = rectangle_budget().usage().retained_bytes;
    view.start_rectangle(point(0, 2), 12).unwrap();
    view.update_rectangle(point(2, 5), true);
    assert!(!view.widget.buffer().has_selection());
    assert!(view.has_selection());
    assert_eq!(view.selected_text().as_deref(), Some("abc\ndef\nghi"));
    assert_eq!(
        terminal_view_selection(view.widget.upcast_ref()).as_deref(),
        Some("abc\ndef\nghi")
    );
    assert!(rectangle_budget().usage().retained_bytes > retained);
    terminal.feed(b"\x1b[1;1Hnew").unwrap();
    assert_eq!(view.selected_text().as_deref(), Some("abc\ndef\nghi"));
    view.widget
        .buffer()
        .insert(&mut view.widget.buffer().start_iter(), "!");
    assert!(!view.has_selection());
    assert_eq!(rectangle_budget().usage().retained_bytes, retained);
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    view.start_rectangle(point(0, 2), 12).unwrap();
    view.update_rectangle(point(2, 5), true);
    view.present(
        &terminal.frame().unwrap(),
        terminal.live_margin_gaps(),
        None,
        None,
    );
    assert!(!view.has_selection());
    assert_eq!(rectangle_budget().usage().retained_bytes, retained);
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_keeps_adjacent_emoji_native_layout() {
    check_conceal_neighbors(
        "Monospace 12",
        "🧪\x1b[8m🧪\x1b[28m🧪",
        Some(FixtureInk::Characters(1..2)),
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_preserves_combining_neighbors_of_joined_emoji() {
    check_conceal_neighbors(
        "Monospace 12",
        "e\u{301}\x1b[8m👩‍🔬\x1b[28mo\u{308}",
        Some(FixtureInk::Characters(2..5)),
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_keeps_neighbors_of_hidden_ligature() {
    check_conceal_neighbors("DejaVu Sans 16", "of\x1b[8mfi\x1b[28mce", None);
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_does_not_erase_visible_neighbors_or_cross_ligatures() {
    check_conceal_neighbors("DejaVu Sans 16", "o\x1b[8mf\x1b[28mfice", None);
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_hides_arabic_span_in_ltr_text() {
    check_conceal_neighbors(
        "DejaVu Sans 16",
        "LTR \x1b[8mسَلام\x1b[28m END",
        Some(FixtureInk::Characters(4..9)),
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_hides_mixed_script_span_in_ltr_text() {
    check_conceal_neighbors(
        "DejaVu Sans 16",
        "LTR \x1b[8mकर्म سَلام\x1b[28m END",
        Some(FixtureInk::Characters(4..14)),
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn conceal_hides_mixed_script_span_in_rtl_text() {
    check_conceal_neighbors(
        "DejaVu Sans 16",
        "نور \x1b[8mकर्म سَلام\x1b[28m نور",
        Some(FixtureInk::Runs(&["कर्म", "سَلام"])),
    );
}

#[cfg(test)]
fn check_conceal_neighbors(font: &str, body: &str, reference: Option<FixtureInk>) {
    use std::time::{Duration, Instant};
    gtk4::init().unwrap();
    let theme = Theme {
        font: pango::FontDescription::from_string(font),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    };
    let view = TerminalView::new(theme);
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 20).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed(format!("\x1b[?25l{body}").as_bytes())
        .unwrap();
    view.present(&terminal.frame().unwrap(), 0, None, None);
    let window = gtk4::Window::builder()
        .default_width(360)
        .default_height(130)
        .build();
    window.present();
    let paint = |reference: Option<&FixtureInk>| {
        window.set_child(Some(&view.widget));
        let painted = Rc::new(Cell::new(false));
        let done = painted.clone();
        let clock = window.frame_clock().unwrap();
        let id = clock.connect_after_paint(move |_| done.set(true));
        view.widget.queue_draw();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !painted.get() {
            assert!(Instant::now() < deadline);
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        clock.disconnect(id);
        let snapshot = gtk4::Snapshot::new();
        window.snapshot_child(&view.widget, &snapshot);
        let mut node = snapshot.to_node().unwrap();
        if let Some(fixture) = reference {
            let (reference, omitted) =
                reference_without_fixture_ink(&view, &window, &node, fixture);
            assert!(
                omitted > 0,
                "reference must omit the concealed fixture glyphs"
            );
            node = reference;
        }
        let texture = window.renderer().unwrap().render_texture(
            &node,
            Some(&graphene::Rect::new(
                0.,
                0.,
                window.width() as f32,
                window.height() as f32,
            )),
        );
        let mut pixels = vec![0; texture.width() as usize * texture.height() as usize * 4];
        texture.download(&mut pixels, texture.width() as usize * 4);
        pixels
    };
    let pixels = paint(None);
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
    // Retain the native layout for the pixel oracle so every remaining
    // paint run keeps its measured position and advance.
    let original = paint(reference.as_ref());
    view.presentation
        .borrow_mut()
        .as_mut()
        .unwrap()
        .tags
        .concealed_style_count = count;
    if reference.is_some() {
        assert!(pixels == original, "neighbors {body:?}");
    } else {
        assert!(pixels
            .chunks_exact(4)
            .any(|p| p[..3].iter().any(|v| *v != 0)));
        let masks = conceal::rectangles(view.widget.upcast_ref());
        // Visible logical hit cells must not enter the conceal mask.
        let buffer = view.widget.buffer();
        let mut cursor = buffer.start_iter();
        while cursor.line() == 0 && cursor.offset() < buffer.char_count() {
            let is_concealed = cursor.tags().iter().any(|tag| {
                tag.name()
                    .is_some_and(|name| name.starts_with("jterm-concealed-"))
            });
            if !is_concealed && !cursor.char().is_whitespace() {
                let area = view.widget.iter_location(&cursor);
                let (left, y) = view.widget.buffer_to_window_coords(
                    gtk4::TextWindowType::Widget,
                    area.x().min(area.x() + area.width()),
                    area.y(),
                );
                let visible = graphene::Rect::new(
                    left as f32,
                    y as f32,
                    area.width().unsigned_abs() as f32,
                    area.height() as f32,
                );
                assert!(
                    masks.iter().all(|mask| mask
                        .intersection(&visible)
                        .is_none_or(|part| part.width() == 0. || part.height() == 0.)),
                    "visible mask overlap {body:?} {:?}",
                    cursor.char()
                );
            }
            if !cursor.forward_char() {
                break;
            }
        }
        let before = view
            .widget
            .buffer()
            .text(
                &view.widget.buffer().start_iter(),
                &view.widget.buffer().end_iter(),
                true,
            )
            .to_string();
        assert_eq!(
            paint(None),
            pixels,
            "conceal must remain deterministic after unmasked oracle"
        );
        let width = window.width() as usize;
        let stride = width * 4;
        for y in 0..window.height() as usize {
            for x in 0..width {
                let concealed = masks.iter().any(|area| {
                    area.contains_point(&graphene::Point::new(x as f32 + 0.5, y as f32 + 0.5))
                });
                if !concealed {
                    assert_eq!(
                        &pixels[y * stride + x * 4..][..4],
                        &original[y * stride + x * 4..][..4],
                        "visible neighbor {body:?} {x},{y}"
                    );
                }
            }
        }
        assert_eq!(
            before,
            view.widget.buffer().text(
                &view.widget.buffer().start_iter(),
                &view.widget.buffer().end_iter(),
                true
            )
        );
        for area in &masks {
            for y in area.y().ceil() as usize..(area.y() + area.height()).floor() as usize {
                for x in
                    (area.x() + 2.).ceil() as usize..(area.x() + area.width() - 2.).floor() as usize
                {
                    let pixel = &pixels[y * stride + x * 4..][..3];
                    assert!(
                        pixel.iter().all(|value| *value == 0),
                        "concealed {body:?} pixel {x},{y}: {pixel:?}"
                    );
                }
            }
        }
        eprintln!("mixed neighbor {body:?} masks {masks:?} passed");
    }
    window.close();
}

#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn block_cursor_retag_respects_external_range_handlers() {
    gtk4::init().expect("GTK display");
    for (mixed, signal) in [false, true].into_iter().flat_map(|mixed| {
        [None, Some("apply-tag"), Some("remove-tag")]
            .into_iter()
            .map(move |signal| (mixed, signal))
    }) {
        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string("Monospace 12px"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        let window = gtk4::Window::builder()
            .default_width(580)
            .default_height(150)
            .child(&view.widget)
            .build();
        window.present();
        let mut terminal = jterm_engine::terminal::Terminal::new(2, 28).unwrap();
        terminal.enable_grapheme_clusters();
        let initial = if mixed {
            // Seed both destination tags. A fitted wide glyph uses a
            // distinct letter spacing even when its colors match the Latin run.
            "\x1b[?25h\x1b[2 q界e\u{301} block cursor row\x1b[2;1H界\x1b[7me\u{301}\x1b[0m\x1b[1;1H"
        } else {
            "\x1b[?25h\x1b[2 qblock cursor row\x1b[1;3H"
        };
        terminal.feed(initial.as_bytes()).unwrap();
        let publish = |terminal: &jterm_engine::terminal::Terminal| {
            view.present(
                &terminal.frame().unwrap(),
                terminal.live_margin_gaps(),
                None,
                None,
            );
        };
        publish(&terminal);
        let buffer = view.widget.buffer();
        let unchanged = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        let mark = buffer.create_mark(None, &buffer.iter_at_line_offset(0, 11).unwrap(), true);
        let edits = Rc::new(Cell::new((0, 0)));
        let inserts = edits.clone();
        buffer.connect_insert_text(move |_, _, _| {
            let (inserted, deleted) = inserts.get();
            inserts.set((inserted + 1, deleted));
        });
        let deletes = edits.clone();
        buffer.connect_delete_range(move |_, _, _| {
            let (inserted, deleted) = deletes.get();
            deletes.set((inserted, deleted + 1));
        });
        let attempted = Rc::new(Cell::new(false));
        let host = signal.map(|name| {
            let edits = edits.clone();
            let attempted = attempted.clone();
            buffer.connect_local(name, false, move |values| {
                // The legacy row repaint has deleted its text before
                // applying tags. An in-place emission has live iterators.
                if edits.get().1 == 0 && !attempted.replace(true) {
                    let buffer = values[0].get::<gtk4::TextBuffer>().unwrap();
                    buffer.insert(&mut buffer.end_iter(), "foreign");
                }
                None
            })
        });
        let styles = |offset| buffer.iter_at_line_offset(0, offset).unwrap().tags();
        let reference = |offset| buffer.iter_at_line_offset(1, offset).unwrap().tags();
        let wide_style = styles(0);
        let combined_style = styles(1);
        if mixed && signal.is_none() {
            assert_ne!(wide_style, combined_style);
            terminal.feed(b"\x1b[1;2H").unwrap();
            publish(&terminal);
            assert_eq!(buffer.cursor_position(), 0);
            assert_eq!(styles(0), wide_style);
            assert_eq!(edits.get(), (0, 0));
        }
        let motion = if mixed { b"\x1b[1;3H" } else { b"\x1b[1;9H" };
        terminal.feed(motion).unwrap();
        publish(&terminal);
        if mixed {
            assert_eq!(styles(0), reference(0));
            assert_eq!(styles(1), reference(1));
            assert_eq!(styles(2), reference(2));
            assert_ne!(styles(0), wide_style);
            assert_ne!(styles(1), combined_style);
        }
        assert!(!attempted.get(), "{signal:?}");
        if let Some(handler) = host {
            buffer.disconnect(handler);
            assert_eq!(edits.get(), (1, 1), "{signal:?}");
        } else {
            assert_eq!(edits.get(), (0, 0));
            assert_eq!(buffer.iter_at_mark(&mark).line_offset(), 11);
        }
        assert_eq!(buffer.cursor_position(), if mixed { 1 } else { 8 });
        assert_eq!(
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
            unchanged
        );
        window.destroy();
    }
}
#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn cold_mixed_cursor_tag_registration_respects_host_signal_order() {
    gtk4::init().expect("GTK display");
    for foreign in [
        None,
        Some("tag-added"),
        Some("apply-tag"),
        Some("remove-tag"),
    ] {
        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string("Monospace 12px"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        let window = gtk4::Window::builder().child(&view.widget).build();
        window.present();
        let mut terminal = jterm_engine::terminal::Terminal::new(2, 28).unwrap();
        terminal.enable_grapheme_clusters();
        // Keep the unhighlighted wide style warm. Only the fixed-space
        // cursor style should need registration after cursor movement.
        terminal
            .feed("\x1b[?25h\x1b[2 q界e\u{301} block cursor row\x1b[2;1H界\x1b[1;1H".as_bytes())
            .unwrap();
        let publish = |terminal: &jterm_engine::terminal::Terminal| {
            view.present(
                &terminal.frame().unwrap(),
                terminal.live_margin_gaps(),
                None,
                None,
            );
        };
        publish(&terminal);
        let buffer = view.widget.buffer();
        let table = buffer.tag_table();
        let changes = Rc::new(Cell::new(0));
        let history = changes.clone();
        buffer.connect_delete_range(move |_, _, _| history.set(history.get() + 1));
        let touched_early = Rc::new(Cell::new(false));
        let host_calls = Rc::new(Cell::new(0));
        let host = foreign.map(|name| {
            let changes = changes.clone();
            let touched_early = touched_early.clone();
            let screen = buffer.clone();
            let host_calls = host_calls.clone();
            let callback = move |_: &[glib::Value]| {
                host_calls.set(host_calls.get() + 1);
                if changes.get() == 0 && !touched_early.replace(true) {
                    screen.insert(&mut screen.end_iter(), "foreign");
                }
                None
            };
            if name == "tag-added" {
                table.connect_local(name, false, callback)
            } else {
                buffer.connect_local(name, false, callback)
            }
        });
        let text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        let initial = text();
        let mark = buffer.create_mark(None, &buffer.iter_at_line_offset(0, 11).unwrap(), true);
        let fixed_space = || buffer.iter_at_line_offset(0, 3).unwrap().tags();
        let normal = fixed_space();
        terminal.feed(b"\x1b[1;4H").unwrap();
        publish(&terminal);
        assert_eq!(buffer.cursor_position(), 3);
        assert_eq!(text(), initial);
        assert_ne!(
            fixed_space(),
            normal,
            "the fixed space gains the cursor colors"
        );
        assert!(!touched_early.get(), "foreign {foreign:?}");
        assert_eq!(
            changes.get(),
            u32::from(foreign.is_some()),
            "foreign {foreign:?}"
        );
        if let Some(id) = host {
            if foreign == Some("tag-added") {
                table.disconnect(id);
                assert_eq!(host_calls.get(), 1, "the original path adds the cold style");
            } else {
                buffer.disconnect(id);
            }
        } else {
            assert_eq!(buffer.iter_at_mark(&mark).line_offset(), 11);
        }
        window.destroy();
    }
}
#[cfg(test)]
#[test]
#[ignore = "requires a GTK display"]
fn sparse_cursor_preparation_reuses_native_metadata_until_host_mutation() {
    gtk4::init().expect("GTK display");
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    let window = gtk4::Window::builder().child(&view.widget).build();
    window.present();
    let mut terminal = jterm_engine::terminal::Terminal::new(2, 28).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed("\x1b[?25h\x1b[2 q\x1b[4:2;58:2::20:126:224m界e\u{301} \x1b[0mblock cursor row\x1b[2;1H\x1b[4:2;58:2::20:126:224m界\x1b[7me\u{301}\x1b[0m\x1b[1;1H".as_bytes()).unwrap();
    let publish = |terminal: &jterm_engine::terminal::Terminal| {
        view.present(
            &terminal.frame().unwrap(),
            terminal.live_margin_gaps(),
            None,
            None,
        );
    };
    publish(&terminal);
    let buffer = view.widget.buffer();
    let text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let unchanged = text();
    let span_storage = || {
        view.presentation.borrow().as_ref().unwrap().rows[0]
            .column_spans
            .as_ptr()
    };
    let styled = |offset| buffer.iter_at_line_offset(0, offset).unwrap().tags();
    // The second line has the target colors, underline and advances.
    let block_style = buffer.iter_at_line_offset(1, 1).unwrap().tags();
    let normal_style = buffer.iter_at_line_offset(1, 0).unwrap().tags();
    assert_ne!(styled(0), normal_style);
    assert_ne!(styled(1), block_style);
    // The lead and tail both anchor on the first GTK scalar. This seeds the
    // native run lengths without reinterpreting the decorated grapheme.
    terminal.feed(b"\x1b[1;2H").unwrap();
    publish(&terminal);
    let original = span_storage();
    terminal.feed(b"\x1b[1;3H").unwrap();
    publish(&terminal);
    assert_eq!(span_storage(), original);
    assert_eq!(styled(0), normal_style);
    assert_eq!(styled(1), block_style);
    assert_eq!(styled(2), block_style);
    assert_eq!(buffer.cursor_position(), 1);
    // Both the base font and the fixed-space override set fallback.
    // Check the effective tag independently of GTK's enumeration order.
    let fallback_tag = |offset| {
        styled(offset)
            .into_iter()
            .filter(|tag| tag.is_fallback_set())
            .max_by_key(|tag| tag.priority())
            .unwrap()
    };
    assert!(fallback_tag(0).is_fallback());
    let paper = fallback_tag(3);
    assert!(!paper.is_fallback());
    terminal.feed(b"\x1b[1;4H").unwrap();
    publish(&terminal);
    assert_eq!(span_storage(), original);
    assert_eq!(buffer.cursor_position(), 3);
    let cursor = fallback_tag(3);
    assert_ne!(cursor, paper);
    assert!(!cursor.is_fallback());
    assert_eq!(text(), unchanged);

    terminal.feed(b"\x1b[1 q\x1b[1;3H").unwrap();
    publish(&terminal);
    assert_eq!(span_storage(), original);
    {
        let animation = view.widget.imp().animation.borrow();
        let animation = animation.as_ref().unwrap();
        assert_eq!((animation.offset, animation.characters), (1, 2));
    }

    let host = gtk4::TextTag::new(Some("external-cursor-metadata-test"));
    assert!(buffer.tag_table().add(&host));
    buffer.apply_tag(
        &host,
        &buffer.start_iter(),
        &buffer.iter_at_line_offset(0, 7).unwrap(),
    );
    terminal.feed(b"\x1b[2 q\x1b[1;4H").unwrap();
    publish(&terminal);
    assert_ne!(span_storage(), original);
    assert_eq!(text(), unchanged);
    window.destroy();
}

#[cfg(test)]
mod rendition_peer;

#[cfg(test)]
mod repaint_probe;

#[cfg(test)]
mod offscreen;

#[cfg(all(test, target_os = "linux"))]
mod pty_offscreen;
