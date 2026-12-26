use gtk4::{gdk, glib, graphene, prelude::*, subclass::prelude::*};
use jterm_engine::{
    frame::{CellFrame, Screen},
    retained_bytes::{RetainedBytes, RetainedBytesBudget},
    terminal::{
        HistoryPage, InlineImage, InlineImageId, InlineImageRow, InlineRaster, PlacedInlineImage,
        PreparedInlineImage, Terminal,
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

#[cfg(all(feature = "gstreamer", target_os = "linux"))]
mod native_stream;

const MAX_RETAINED_BYTES: usize = 16 * 1024 * 1024;
const PROCESS_IMAGE_BYTES: usize = 8 * MAX_RETAINED_BYTES;
const MAX_IMAGES: usize = 64;
const IMAGE_BOOKKEEPING_BYTES: usize = 64 * 1024;

/// Keep application-owned graphics on the live screen while an embedding
/// host continues to archive ordinary command-output images.
#[derive(Default)]
pub struct KittyScreenRouting {
    screen_transfer: Cell<bool>,
}

impl KittyScreenRouting {
    /// Forward an admitted APC when it addresses live cursor placement.
    /// Continuations belong to the same consumer as their first packet.
    pub fn forward(&self, payload: &[u8], alternate: bool, apply: impl FnOnce(&[u8])) -> bool {
        let Some(rest) = payload.strip_prefix(b"G") else {
            return false;
        };
        let header = rest.split(|&byte| byte == b';').next().unwrap_or_default();
        let mut more = false;
        let mut continuation = false;
        let mut metadata = false;
        let mut placement_action = false;
        let mut image_id = false;
        let mut stays_at_cursor = false;
        let mut quiet = false;
        for field in header.split(|&byte| byte == b',') {
            match field {
                b"m=1" => {
                    more = true;
                    continuation = true;
                }
                b"m=0" => continuation = true,
                b"q=2" => quiet = true,
                b"" | b"q=0" | b"q=1" => {}
                _ => {
                    metadata = true;
                    placement_action |= matches!(field, b"a=p" | b"a=d");
                    image_id |= field.starts_with(b"i=");
                    stays_at_cursor |= field == b"C=1";
                }
            }
        }
        let screen = if continuation && !metadata {
            self.screen_transfer.get()
        } else {
            alternate || placement_action || (image_id && stays_at_cursor && quiet)
        };
        self.screen_transfer.set(screen && more);
        if screen {
            let mut sequence = Vec::with_capacity(payload.len() + 4);
            sequence.extend_from_slice(b"\x1b_");
            sequence.extend_from_slice(payload);
            sequence.extend_from_slice(b"\x1b\\");
            apply(&sequence);
        }
        screen
    }

    pub fn reset(&self) {
        self.screen_transfer.set(false);
    }
}

/// Static primary-screen image geometry. Height is authoritative and a
/// missing width uses the texture's aspect ratio at the actual cell size.
pub struct InlineImageRequest {
    pub columns: Option<u32>,
    pub rows: u32,
    pub move_cursor: bool,
    pub cursor: (i64, i64),
}

/// Texture and engine reservation checked before a protocol reply is queued.
pub struct PendingInlineImage {
    owner: glib::WeakRef<Canvas>,
    reservation: PreparedInlineImage,
    texture: gdk::Texture,
    columns: u16,
    rows: u16,
    charge: usize,
    lease: RetainedBytes,
}

struct Image {
    source: PlacedInlineImage,
    texture: gdk::Texture,
    columns: u16,
    rows: u16,
    charge: usize,
    _lease: RetainedBytes,
}

#[derive(Clone)]
struct PaintSlice {
    backing: PaintTexture,
    bounds: graphene::Rect,
    strip: graphene::Rect,
}

#[derive(Clone)]
enum PaintTexture {
    Archive(Rc<Image>),
    Raster(Rc<RasterPaint>),
}

impl PaintTexture {
    #[cfg(target_os = "linux")]
    fn id(&self) -> InlineImageId {
        match self {
            Self::Archive(image) => image.source.id(),
            Self::Raster(paint) => paint.id,
        }
    }

    #[cfg(all(feature = "gstreamer", target_os = "linux"))]
    fn native_stream(&self) -> Option<&native_stream::Player> {
        if let Self::Raster(paint) = self {
            return paint.native.get()?.as_ref();
        }
        None
    }

    fn draw(&self, snapshot: &gtk4::Snapshot, bounds: &graphene::Rect) {
        #[cfg(all(feature = "gstreamer", target_os = "linux"))]
        if let Some(player) = self.native_stream() {
            player.draw(snapshot, bounds);
            return;
        }
        snapshot.append_texture(&self.texture(), bounds);
    }

    fn texture(&self) -> gdk::Texture {
        match self {
            Self::Archive(image) => image.texture.clone(),
            Self::Raster(paint) => paint.texture.borrow().clone(),
        }
    }
}

impl PartialEq for PaintTexture {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Archive(a), Self::Archive(b)) => Rc::ptr_eq(a, b),
            (Self::Raster(a), Self::Raster(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl PartialEq for PaintSlice {
    fn eq(&self, other: &Self) -> bool {
        self.backing == other.backing && self.bounds == other.bounds && self.strip == other.strip
    }
}

fn process_image_budget() -> &'static Arc<RetainedBytesBudget> {
    static PROCESS: OnceLock<Arc<RetainedBytesBudget>> = OnceLock::new();
    PROCESS.get_or_init(|| Arc::new(RetainedBytesBudget::new(PROCESS_IMAGE_BYTES)))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub(super) slices: RefCell<Vec<PaintSlice>>,
        pub(super) playback: RefCell<Vec<Rc<RasterPaint>>>,
        pub(super) next_frame: RefCell<Option<glib::SourceId>>,
        pub(super) tick: RefCell<Option<gtk4::TickCallbackId>>,
        pub(super) sampled_at: Cell<Option<Instant>>,
        pub(super) owner_audio: Cell<bool>,
        pub(super) history: Cell<bool>,
        pub(super) latest_audio: Cell<u64>,
        #[cfg(target_os = "linux")]
        pub(super) viewer: Viewer,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "JtermInlineImageCanvas";
        type Type = super::Canvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for Canvas {
        fn dispose(&self) {
            self.obj().stop_playback();
        }
    }

    impl WidgetImpl for Canvas {
        fn map(&self) {
            self.parent_map();
            self.obj().advance_playback();
        }

        fn unmap(&self) {
            self.obj().stop_playback();
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            // Keep row-level hit testing and retention. Submit a continuous
            // image once so scaling never samples across internal clip edges.
            for span in self.slices.borrow().chunk_by(PaintSlice::joins) {
                let first = &span[0];
                let clip = if span.len() == 1 {
                    first.strip
                } else {
                    first.strip.union(&span[span.len() - 1].strip)
                };
                let clipped = clip != first.bounds;
                if clipped {
                    snapshot.push_clip(&clip);
                }
                first.backing.draw(snapshot, &first.bounds);
                if clipped {
                    snapshot.pop();
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Canvas {
    fn cancel_timer(&self) {
        if let Some(id) = self.imp().next_frame.take() {
            id.remove();
        }
        if let Some(id) = self.imp().tick.take() {
            id.remove();
        }
    }

    fn stop_playback(&self) {
        self.cancel_timer();
        self.imp().sampled_at.set(None);
        for paint in self.imp().playback.borrow().iter() {
            paint.suspend(self.imp().owner_audio.get());
        }
    }

    // One clock per canvas. Sample high-rate media during GTK's update phase,
    // so a late decoder frame cannot trigger an extra upload before repaint.
    fn advance_playback(&self) {
        self.cancel_timer();
        let Some(delay) = self.present_due(Duration::ZERO) else {
            return;
        };
        if delay > Self::TICK_WINDOW {
            self.schedule_timeout(delay);
            return;
        }
        let id = self.add_tick_callback(|canvas, clock| {
            let (interval, presentation) = clock.refresh_info(glib::monotonic_time());
            let lead = Self::sample_lead(interval, presentation, glib::monotonic_time());
            let delay = canvas.present_due(lead);
            if delay.is_some_and(|delay| delay <= Self::TICK_WINDOW) {
                return glib::ControlFlow::Continue;
            }
            canvas.imp().tick.take();
            if let Some(delay) = delay {
                canvas.schedule_timeout(delay);
            }
            glib::ControlFlow::Break
        });
        self.imp().tick.replace(Some(id));
    }

    const TICK_WINDOW: Duration = Duration::from_millis(50);

    // Choose the nearest refresh instead of always rounding a media deadline
    // up to the next tick. On unsynchronised backends GDK has no prediction.
    // Limit the lead to half a refresh and 8 ms even on slow displays.
    fn sample_lead(interval: i64, presentation: i64, now: i64) -> Duration {
        let limit = (interval / 2).clamp(0, 8_000);
        let micros = if presentation > 0 {
            presentation.saturating_sub(now).clamp(0, limit)
        } else {
            limit
        };
        Duration::from_micros(micros as u64)
    }

    fn schedule_timeout(&self, delay: Duration) {
        // Distant deadlines (for example, a GIF with a long hold) do not need
        // an active frame clock. Bound the millisecond conversion for GLib.
        let millis = delay
            .saturating_sub(Self::TICK_WINDOW)
            .as_nanos()
            .div_ceil(1_000_000)
            .clamp(1, u32::MAX as u128);
        let weak = self.downgrade();
        let id = glib::timeout_add_local_once(Duration::from_millis(millis as u64), move || {
            if let Some(canvas) = weak.upgrade() {
                canvas.imp().next_frame.take();
                canvas.advance_playback();
            }
        });
        self.imp().next_frame.replace(Some(id));
    }

    fn present_due(&self, lead: Duration) -> Option<Duration> {
        if !self.is_mapped() {
            return None;
        }
        let now = Instant::now();
        // A PTY damage or resize may refresh this canvas between two ticks.
        // Never seek backwards to an older GIF frame during that update.
        let target = self.imp().sampled_at.get().unwrap_or(now).max(now + lead);
        self.imp().sampled_at.set(Some(target));
        let mut delay: Option<Duration> = None;
        let mut changed = false;
        for paint in self.imp().playback.borrow().iter() {
            if paint.source.is_stream() {
                let owner = self.imp().owner_audio.get();
                if self.imp().history.get() {
                    paint.suspend(owner);
                    continue;
                }
                #[cfg(all(feature = "gstreamer", target_os = "linux"))]
                if owner {
                    if let Some(player) = paint
                        .native
                        .get_or_init(|| native_stream::Player::open(self, &paint.source))
                    {
                        player.resume();
                        continue;
                    }
                }
                if let Some(sample) = jterm_media::sample_stream(&paint.source, target, owner) {
                    if paint.index.replace(sample.index) != sample.index {
                        let pixels = glib::Bytes::from_owned(SharedFrame(sample.rgba));
                        paint
                            .texture
                            .replace(memory_texture(&paint.source, &pixels));
                        changed = true;
                    }
                    if let Some(next) = sample.next_in {
                        delay = Some(delay.map_or(next, |d| d.min(next)));
                    }
                }
                continue;
            }
            let origin = paint.origin.get().unwrap_or_else(|| {
                paint.origin.set(Some(now));
                if self.imp().owner_audio.get()
                    && paint.source.audio().is_some()
                    && paint.id.get() > self.imp().latest_audio.get()
                {
                    self.imp().latest_audio.set(paint.id.get());
                    paint.audio.replace(jterm_media::play_audio(&paint.source));
                }
                now
            });
            let elapsed = target.duration_since(origin);
            let sample = paint.source.sample(elapsed);
            if paint.index.replace(sample.index) != sample.index {
                paint.texture.replace(texture_at(&paint.source, elapsed));
                changed = true;
            }
            if let Some(next) = sample.next_in {
                delay = Some(delay.map_or(next, |d| d.min(next)));
            }
        }
        if changed {
            self.queue_draw();
        }
        delay
    }

    fn refresh_playback(&self, history: bool) {
        let mut active = Vec::new();
        for slice in self.imp().slices.borrow().iter() {
            if let PaintTexture::Raster(paint) = &slice.backing {
                if (paint.source.is_stream()
                    || paint.source.frame_count() > 1
                    || paint.source.audio().is_some())
                    && !active.iter().any(|p| Rc::ptr_eq(p, paint))
                {
                    if history {
                        // Scrolling back to a clip must not start its audio.
                        paint.audio.take();
                        if paint.origin.get().is_none() {
                            paint.origin.set(Some(Instant::now()));
                        }
                    }
                    active.push(paint.clone());
                }
            }
        }
        // A later packet may place its image above an earlier one. Start
        // sound in allocation order so the replay guard admits both.
        active.sort_unstable_by_key(|paint| paint.id.get());
        for previous in self.imp().playback.borrow().iter() {
            if !active.iter().any(|paint| Rc::ptr_eq(paint, previous)) {
                previous.suspend(self.imp().owner_audio.get());
            }
        }
        self.imp().playback.replace(active);
        self.advance_playback();
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ImageAction {
    Open,
    Copy,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct Viewer {
    pointer: Cell<Option<(f64, f64, gdk::ModifierType)>>,
    cursor: RefCell<Option<ImageCursor>>,
    link_at: std::cell::OnceCell<Box<dyn Fn(f64, f64) -> bool>>,
}

#[cfg(target_os = "linux")]
struct ImageCursor {
    target: glib::WeakRef<gtk4::Widget>,
    previous: Option<gdk::Cursor>,
    hand: gdk::Cursor,
}

#[cfg(target_os = "linux")]
impl Drop for ImageCursor {
    fn drop(&mut self) {
        if let Some(target) = self.target.upgrade() {
            // A file link or the text selection may have taken over since.
            if target.cursor().as_ref() == Some(&self.hand) {
                target.set_cursor(self.previous.as_ref());
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Canvas {
    #[cfg(test)]
    fn hit(&self, x: f64, y: f64) -> Option<gdk::Texture> {
        self.hit_backing(x, y).map(|backing| backing.texture())
    }

    fn hit_backing(&self, x: f64, y: f64) -> Option<PaintTexture> {
        let (x, y) = (x as f32, y as f32);
        self.imp().slices.borrow().iter().rev().find_map(|slice| {
            let r = slice.strip;
            (x >= r.x() && x < r.x() + r.width() && y >= r.y() && y < r.y() + r.height())
                .then(|| slice.backing.clone())
        })
    }

    fn action_at(
        &self,
        x: f64,
        y: f64,
        state: gdk::ModifierType,
    ) -> Option<(ImageAction, PaintTexture)> {
        use gdk::ModifierType as M;
        let backing = self.hit_backing(x, y)?;
        let action = if crate::text_link::link_modifier(state) {
            if self
                .imp()
                .viewer
                .link_at
                .get()
                .is_some_and(|link| link(x, y))
            {
                return None;
            }
            ImageAction::Copy
        } else if !state.intersects(
            M::SHIFT_MASK
                | M::CONTROL_MASK
                | M::ALT_MASK
                | M::SUPER_MASK
                | M::META_MASK
                | M::HYPER_MASK,
        ) {
            ImageAction::Open
        } else {
            return None;
        };
        Some((action, backing))
    }

    fn set_pointer(&self, point: Option<(f64, f64, gdk::ModifierType)>) {
        self.imp().viewer.pointer.set(point);
        self.refresh_cursor();
    }

    fn refresh_cursor(&self) {
        let viewer = &self.imp().viewer;
        // The image canvas never takes input. The actual text widget owns
        // the cursor, including any cursor already installed by the host.
        let target = viewer.pointer.get().and_then(|(x, y, state)| {
            self.action_at(x, y, state)?;
            self.parent()?
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .filter(|widget| widget.is::<gtk4::TextView>())
        });
        if viewer
            .cursor
            .borrow()
            .as_ref()
            .is_some_and(|cursor| target.is_some() && cursor.target.upgrade() == target)
        {
            return;
        }
        viewer.cursor.take();
        if let Some(target) = target {
            if let Some(hand) = gdk::Cursor::from_name("pointer", None) {
                let previous = target.cursor();
                target.set_cursor(Some(&hand));
                viewer.cursor.replace(Some(ImageCursor {
                    target: target.downgrade(),
                    previous,
                    hand,
                }));
            }
        }
    }

    // Observe the viewport during capture, leaving selection, wheel events
    // and both halves of an application's mouse reports with the text view.
    fn connect_viewer(&self, viewport: &gtk4::Overlay) {
        use std::io::Write;
        let gesture = gtk4::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(gtk4::PropagationPhase::Capture)
            .build();
        let pending = Rc::new(RefCell::new(None));
        let pressed = pending.clone();
        let canvas = self.downgrade();
        gesture.connect_pressed(move |gesture, count, x, y| {
            *pressed.borrow_mut() = canvas
                .upgrade()
                .filter(|_| count == 1)
                .and_then(|canvas| canvas.action_at(x, y, gesture.current_event_state()))
                // A clip may advance to a new GDK texture before release.
                .map(|(action, backing)| (x, y, action, backing.id()));
        });
        let moved = pending.clone();
        let motion = gtk4::EventControllerMotion::new();
        motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let canvas = self.downgrade();
        let update = move |motion: &gtk4::EventControllerMotion, x, y| {
            if let Some(canvas) = canvas.upgrade() {
                canvas.set_pointer(Some((x, y, motion.current_event_state())));
            }
        };
        motion.connect_enter(update.clone());
        motion.connect_motion(move |motion, x, y| {
            update(motion, x, y);
            if moved
                .borrow()
                .as_ref()
                .is_some_and(|(px, py, _, _)| (x - px).hypot(y - py) > 4.0)
            {
                moved.borrow_mut().take();
            }
        });
        let left = pending.clone();
        let canvas = self.downgrade();
        motion.connect_leave(move |_| {
            left.borrow_mut().take();
            if let Some(canvas) = canvas.upgrade() {
                canvas.set_pointer(None);
            }
        });
        viewport.add_controller(motion);
        let canvas = self.downgrade();
        viewport.connect_unmap(move |_| {
            if let Some(canvas) = canvas.upgrade() {
                canvas.set_pointer(None);
            }
        });
        // Key events carry the state before the transition. Observe the
        // resulting state even when the host handles the keystroke.
        if let Some(keyboard) = viewport.display().default_seat().and_then(|s| s.keyboard()) {
            let canvas = self;
            keyboard.connect_closure(
                "notify::modifier-state",
                false,
                glib::closure_local!(
                    #[watch]
                    canvas,
                    move |keyboard: &gdk::Device, _: &glib::ParamSpec| {
                        if let Some((x, y, _)) = canvas.imp().viewer.pointer.get() {
                            canvas.set_pointer(Some((x, y, keyboard.modifier_state())));
                        }
                    }
                ),
            );
        }
        let stopped = pending.clone();
        gesture.connect_stopped(move |_| {
            stopped.borrow_mut().take();
        });
        let canvas = self.downgrade();
        gesture.connect_released(move |gesture, count, x, y| {
            let Some((px, py, action, pressed)) = pending.borrow_mut().take() else {
                return;
            };
            if count != 1 || (x - px).hypot(y - py) > 4.0 {
                return;
            }
            let Some(canvas) = canvas.upgrade().filter(|c| c.is_mapped()) else {
                return;
            };
            let Some((current, backing)) = canvas.action_at(x, y, gesture.current_event_state())
            else {
                return;
            };
            if current != action || pressed != backing.id() {
                return;
            }
            #[cfg(all(feature = "gstreamer", target_os = "linux"))]
            let texture = match backing.native_stream() {
                Some(player) => {
                    let Some(texture) = player.capture(&canvas) else {
                        return;
                    };
                    texture
                }
                None => backing.texture(),
            };
            #[cfg(not(feature = "gstreamer"))]
            let texture = backing.texture();
            if action == ImageAction::Copy {
                canvas.clipboard().set_texture(&texture);
                return;
            }
            if let Err(error) = jterm_runtime::image_viewer::open_png(move |file| {
                file.write_all(&texture.save_to_png_bytes())
            }) {
                glib::g_warning!("jterm", "Could not open terminal image: {error}");
            }
        });
        viewport.add_controller(gesture);
    }
}

pub(crate) struct InlineImages {
    canvas: Canvas,
    retained: HashMap<InlineImageId, Rc<Image>>,
    retained_bytes: usize,
    archived: Vec<(usize, usize, InlineImageRow)>,
    raster_textures: HashMap<InlineImageId, RasterTexture>,
    process: Arc<RetainedBytesBudget>,
}

#[derive(Clone, Copy, Default)]
struct RasterGeometry {
    source_rect: Option<(u32, u32, u32, u32)>,
    cell_offset: (u32, u32),
    explicit_dimensions: (bool, bool),
}

struct RasterPaint {
    id: InlineImageId,
    source: Arc<InlineRaster>,
    texture: RefCell<gdk::Texture>,
    index: Cell<usize>,
    origin: Cell<Option<Instant>>,
    audio: RefCell<Option<jterm_media::AudioPlayback>>,
    #[cfg(all(feature = "gstreamer", target_os = "linux"))]
    native: std::cell::OnceCell<Option<native_stream::Player>>,
}

impl RasterPaint {
    fn suspend(&self, owner: bool) {
        self.audio.take();
        if self.source.is_stream() && owner {
            #[cfg(all(feature = "gstreamer", target_os = "linux"))]
            if let Some(Some(player)) = self.native.get() {
                player.suspend();
                return;
            }
            jterm_media::suspend_stream_audio(&self.source);
        }
    }
}

struct RasterTexture {
    geometry: RasterGeometry,
    paint: Rc<RasterPaint>,
    size: (u16, u16),
}

impl RasterTexture {
    fn new<'a>(image: &InlineImage, mut resident: impl Iterator<Item = &'a Self>) -> Option<Self> {
        let raster = image.shared_raster()?;
        // Resizing can replace the placement without replacing its immutable
        // pixels. Match only that allocation in this pane, never the Kitty ID.
        let paint =
            if let Some(found) = resident.find(|old| Arc::ptr_eq(&old.paint.source, &raster)) {
                found.paint.clone()
            } else {
                Rc::new(RasterPaint {
                    id: image.id(),
                    texture: RefCell::new(texture_at(&raster, Duration::ZERO)),
                    source: raster,
                    index: Cell::new(0),
                    origin: Cell::new(None),
                    audio: RefCell::new(None),
                    #[cfg(all(feature = "gstreamer", target_os = "linux"))]
                    native: std::cell::OnceCell::new(),
                })
            };
        Some(Self {
            paint,
            geometry: RasterGeometry {
                source_rect: image.source_rect(),
                cell_offset: image.cell_offset(),
                explicit_dimensions: image.explicit_dimensions(),
            },
            size: (image.columns(), image.rows()),
        })
    }
}

// The GDK bytes must keep pointing to the same immutable sample, even
// after the live canvas has advanced to a later frame.
struct SharedPixels(Arc<InlineRaster>, Duration);

impl AsRef<[u8]> for SharedPixels {
    fn as_ref(&self) -> &[u8] {
        self.0.sample(self.1).rgba
    }
}

// The ring may advance immediately after sampling. GBytes keeps this exact
// allocation alive through GTK snapshot retention and asynchronous GPU upload.
struct SharedFrame(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedFrame {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

fn texture_at(raster: &Arc<InlineRaster>, elapsed: Duration) -> gdk::Texture {
    let pixels = glib::Bytes::from_owned(SharedPixels(raster.clone(), elapsed));
    memory_texture(raster, &pixels)
}

fn memory_texture(raster: &InlineRaster, pixels: &glib::Bytes) -> gdk::Texture {
    gdk::MemoryTexture::new(
        raster.width() as i32,
        raster.height() as i32,
        gdk::MemoryFormat::R8g8b8a8,
        pixels,
        raster.width() as usize * 4,
    )
    .upcast()
}

impl InlineImages {
    /// Only the owner plays sound. A read-only observer has a separate canvas.
    pub(crate) fn enable_owner_audio(&self) {
        self.canvas.imp().owner_audio.set(true);
    }

    pub(crate) fn attach(viewport: &gtk4::Overlay) -> Self {
        Self::with_budget(viewport, Arc::clone(process_image_budget()))
    }

    fn with_budget(viewport: &gtk4::Overlay, process: Arc<RetainedBytesBudget>) -> Self {
        let canvas = glib::Object::builder::<Canvas>()
            .property("can-target", false)
            .property("focusable", false)
            .property("hexpand", true)
            .property("vexpand", true)
            .property("visible", false)
            .build();
        canvas.update_state(&[gtk4::accessible::State::Hidden(true)]);
        viewport.add_overlay(&canvas);
        viewport.set_measure_overlay(&canvas, false);
        viewport.set_clip_overlay(&canvas, true);
        #[cfg(target_os = "linux")]
        canvas.connect_viewer(viewport);
        Self {
            canvas,
            retained: HashMap::new(),
            retained_bytes: 0,
            archived: Vec::new(),
            raster_textures: HashMap::new(),
            process,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn set_link_hit(&self, link_at: impl Fn(f64, f64) -> bool + 'static) {
        self.canvas
            .imp()
            .viewer
            .link_at
            .get_or_init(|| Box::new(link_at));
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn animation_scheduled(&self) -> bool {
        self.canvas.imp().next_frame.borrow().is_some() || self.canvas.imp().tick.borrow().is_some()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn audio_handles(&self) -> usize {
        self.canvas
            .imp()
            .playback
            .borrow()
            .iter()
            .filter(|paint| paint.audio.borrow().is_some())
            .count()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn audio_finished(&self) -> bool {
        self.canvas.imp().playback.borrow().iter().all(|paint| {
            paint
                .audio
                .borrow()
                .as_ref()
                .is_none_or(jterm_media::AudioPlayback::is_finished)
        })
    }

    #[cfg(test)]
    pub(crate) fn painted_slices(&self) -> usize {
        self.canvas.imp().slices.borrow().len()
    }

    pub(crate) fn overlaps(&self, screen: &gtk4::TextView, rect: graphene::Rect) -> bool {
        let slices = self.canvas.imp().slices.borrow();
        if slices.is_empty() {
            return false;
        }
        let Some(origin) = self.canvas.parent().and_then(|viewport| {
            screen.compute_point(&viewport, &graphene::Point::new(rect.x(), rect.y()))
        }) else {
            return true;
        };
        let footprint = graphene::Rect::new(origin.x(), origin.y(), rect.width(), rect.height());
        slices
            .iter()
            .any(|slice| slice.strip.intersection(&footprint).is_some())
    }

    pub(crate) fn prepare(
        &self,
        terminal: &Terminal,
        texture: gdk::Texture,
        encoded_source_bytes: usize,
        request: InlineImageRequest,
        cell: (i32, i32),
    ) -> Option<PendingInlineImage> {
        let pixels = (usize::try_from(texture.width()).ok()?)
            .checked_mul(usize::try_from(texture.height()).ok()?)?
            .checked_mul(4)?;
        let charge = pixels
            .checked_add(encoded_source_bytes)?
            .checked_add(IMAGE_BOOKKEEPING_BYTES)?;
        if self.retained.len() >= MAX_IMAGES
            || self.retained_bytes.checked_add(charge)? > MAX_RETAINED_BYTES
        {
            return None;
        }

        let rows = u16::try_from(request.rows).ok()?;
        let columns = request
            .columns
            .filter(|&width| width != 0)
            .or_else(|| infer_columns(rows, cell, (texture.width(), texture.height())))?;
        let columns = u16::try_from(columns).ok()?;
        let cursor = (
            usize::try_from(request.cursor.0).ok()?,
            usize::try_from(request.cursor.1).ok()?,
        );
        let reservation =
            terminal.prepare_inline_image(cursor, columns, rows, request.move_cursor)?;
        let lease = self.process.reserve(charge)?;
        Some(PendingInlineImage {
            owner: self.canvas.downgrade(),
            reservation,
            texture,
            columns,
            rows,
            charge,
            lease,
        })
    }

    pub(crate) fn admit(
        &mut self,
        prepared: PendingInlineImage,
        place: impl FnOnce(PreparedInlineImage) -> Option<PlacedInlineImage>,
    ) -> bool {
        if prepared.owner.upgrade().as_ref() != Some(&self.canvas) {
            return false;
        }
        let Some(source) = place(prepared.reservation) else {
            return false;
        };
        self.retained_bytes += prepared.charge;
        self.retained.insert(
            source.id(),
            Rc::new(Image {
                source,
                texture: prepared.texture,
                columns: prepared.columns,
                rows: prepared.rows,
                charge: prepared.charge,
                _lease: prepared.lease,
            }),
        );
        true
    }

    pub(crate) fn missing_backing(&self, frame: &CellFrame) -> bool {
        (0..frame.rows().len()).any(|row| {
            frame.inline_images(row).any(|(_, image, _)| {
                image.raster().is_none() && !self.retained.contains_key(&image.id())
            })
        })
    }

    pub(crate) fn clear(&mut self) {
        self.retained.clear();
        self.retained_bytes = 0;
        self.archived.clear();
        self.raster_textures.clear();
        self.canvas.imp().slices.borrow_mut().clear();
        self.canvas.stop_playback();
        self.canvas.imp().playback.borrow_mut().clear();
        self.canvas.set_visible(false);
        #[cfg(target_os = "linux")]
        self.canvas.refresh_cursor();
    }

    /// Share already admitted backing; no image reservation or raster copy.
    pub(crate) fn share_from(&mut self, source: &Self) {
        self.retained.clone_from(&source.retained);
        self.retained_bytes = source.retained_bytes;
    }

    pub(crate) fn present(
        &mut self,
        frame: &CellFrame,
        history: Option<(crate::viewport::HistoricalWindow, Option<&HistoryPage>)>,
        metrics: impl FnOnce() -> (i32, i32, i32, i32),
    ) {
        if self.retained.is_empty()
            && self.raster_textures.is_empty()
            && self.archived.is_empty()
            && history.is_none()
            && !frame.has_annotations()
        {
            return;
        }
        // Leave the old textures charged through a synchronized update or
        // selection hold. This method runs only when the matching frame paints.
        let mut removed_bytes = 0;
        self.retained.retain(|_, image| {
            let keep = image.source.is_retained();
            if !keep {
                removed_bytes += image.charge;
            }
            keep
        });
        self.retained_bytes -= removed_bytes;

        let mut slices = Vec::new();
        let mut textures = HashMap::new();
        let history = history.filter(|_| frame.stamp().screen == Screen::Primary);
        if let Some((_, Some(page))) = history {
            self.archived.clear();
            for row in 0..page.row_count {
                for (column, image, slice) in page.inline_images(row) {
                    Self::raster_texture(image, &mut self.raster_textures, &mut textures);
                    self.archived.push((
                        row,
                        column,
                        InlineImageRow {
                            image: image.id(),
                            slice,
                        },
                    ));
                }
            }
        } else if history.is_some() {
            for (_, _, source) in &self.archived {
                if let Some(texture) = self.raster_textures.remove(&source.image) {
                    textures.insert(source.image, texture);
                }
            }
        } else {
            self.archived.clear();
        }
        let archived_rows = history.map_or(0, |(window, _)| window.history_rows);
        let live_rows = history.map_or(frame.rows().len(), |(window, _)| {
            window.paint_rows() - archived_rows
        });
        for row in 0..live_rows {
            for (_, image, _) in frame.inline_images(row) {
                Self::raster_texture(image, &mut self.raster_textures, &mut textures);
            }
        }
        self.raster_textures = textures;
        if !self.retained.is_empty() || !self.raster_textures.is_empty() {
            let mut resolved_metrics = None;
            let mut metrics = Some(metrics);
            let visible = self
                .archived
                .iter()
                .copied()
                .chain((0..live_rows).flat_map(|row| {
                    frame
                        .inline_image_rows(row)
                        .map(move |(column, image)| (archived_rows + row, column, image))
                }));
            slices.extend(visible.filter_map(|(row, column, source)| {
                let (backing, size, geometry) =
                    if let Some(image) = self.retained.get(&source.image) {
                        (
                            PaintTexture::Archive(Rc::clone(image)),
                            (image.columns, image.rows),
                            RasterGeometry {
                                explicit_dimensions: (true, true),
                                ..RasterGeometry::default()
                            },
                        )
                    } else {
                        let image = self.raster_textures.get(&source.image)?;
                        (
                            PaintTexture::Raster(image.paint.clone()),
                            image.size,
                            image.geometry,
                        )
                    };
                PaintSlice::for_row(
                    backing,
                    size,
                    geometry,
                    (row, column),
                    source.slice,
                    frame.cols(),
                    || {
                        *resolved_metrics
                            .get_or_insert_with(|| metrics.take().expect("metrics resolve once")())
                    },
                )
            }));
        }
        let visible = !slices.is_empty();
        let mut painted = self.canvas.imp().slices.borrow_mut();
        let history_changed =
            self.canvas.imp().history.replace(history.is_some()) != history.is_some();
        if *painted != slices || history_changed {
            *painted = slices;
            drop(painted);
            self.canvas.refresh_playback(history.is_some());
            self.canvas.set_visible(visible);
            #[cfg(target_os = "linux")]
            self.canvas.refresh_cursor();
            self.canvas.queue_draw();
        }
    }

    fn raster_texture(
        image: &InlineImage,
        previous: &mut HashMap<InlineImageId, RasterTexture>,
        visible: &mut HashMap<InlineImageId, RasterTexture>,
    ) {
        if image.raster().is_none() || visible.contains_key(&image.id()) {
            return;
        }
        if let Some(texture) = previous
            .remove(&image.id())
            .or_else(|| RasterTexture::new(image, previous.values().chain(visible.values())))
        {
            visible.insert(image.id(), texture);
        }
    }
}

impl PaintSlice {
    // Only adjacent entries in paint order may join. A missing row, a new
    // placement or an intervening layer must keep its own clipping boundary.
    fn joins(&self, next: &Self) -> bool {
        self.backing == next.backing
            && self.bounds == next.bounds
            && self.strip.x() == next.strip.x()
            && self.strip.width() == next.strip.width()
            && self.strip.y() + self.strip.height() == next.strip.y()
    }

    fn for_row(
        backing: PaintTexture,
        (columns, rows): (u16, u16),
        geometry: RasterGeometry,
        (row, column): (usize, usize),
        slice: u16,
        viewport_columns: usize,
        metrics: impl FnOnce() -> (i32, i32, i32, i32),
    ) -> Option<PaintSlice> {
        if slice >= rows || column.checked_add(usize::from(columns))? > viewport_columns {
            return None;
        }
        let (left, top, cell_width, cell_height) = metrics();
        if cell_width <= 0 || cell_height <= 0 {
            return None;
        }
        let offset_x = geometry.cell_offset.0.min((cell_width - 1) as u32) as f32;
        let offset_y = geometry.cell_offset.1.min((cell_height - 1) as u32) as f32;
        let x = (left + column as i32 * cell_width) as f32 + offset_x;
        let y = (top + row as i32 * cell_height) as f32;
        let width = (i32::from(columns) * cell_width) as f32 - offset_x;
        let height = (i32::from(rows) * cell_height) as f32 - offset_y;
        // Reservations round up to cells for cursor motion and row coverage.
        // Raster content keeps native pixels, or the aspect implied by one axis.
        let (source_width, source_height) = geometry.source_rect.map_or_else(
            || {
                (
                    backing.texture().width() as f32,
                    backing.texture().height() as f32,
                )
            },
            |(_, _, w, h)| (w as f32, h as f32),
        );
        let (width, height) = match geometry.explicit_dimensions {
            (true, true) => (width, height),
            (true, false) => (width, width * source_height / source_width),
            (false, true) => (height * source_width / source_height, height),
            (false, false) => (source_width, source_height),
        };
        let origin_y = y - f32::from(slice) * cell_height as f32 + offset_y;
        let bounds = if let Some((sx, sy, sw, sh)) = geometry.source_rect {
            if sw == 0 || sh == 0 {
                return None;
            }
            let scale_x = width / sw as f32;
            let scale_y = height / sh as f32;
            graphene::Rect::new(
                x - sx as f32 * scale_x,
                origin_y - sy as f32 * scale_y,
                backing.texture().width() as f32 * scale_x,
                backing.texture().height() as f32 * scale_y,
            )
        } else {
            graphene::Rect::new(x, origin_y, width, height)
        };
        let strip_top = y.max(origin_y);
        let strip_bottom = (y + cell_height as f32).min(origin_y + height);
        if strip_top >= strip_bottom {
            return None;
        }
        Some(Self {
            backing,
            bounds,
            strip: graphene::Rect::new(x, strip_top, width, strip_bottom - strip_top),
        })
    }
}

fn infer_columns(
    rows: u16,
    (cell_width, cell_height): (i32, i32),
    (image_width, image_height): (i32, i32),
) -> Option<u32> {
    let numerator = u128::from(rows)
        .checked_mul(u128::try_from(cell_height).ok()?)?
        .checked_mul(u128::try_from(image_width).ok()?)?;
    let denominator = u128::try_from(image_height)
        .ok()?
        .checked_mul(u128::try_from(cell_width).ok()?)?;
    if numerator == 0 || denominator == 0 {
        return None;
    }
    u32::try_from(numerator.div_ceil(denominator)).ok()
}

#[cfg(test)]
mod observer_tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display and a fresh process"]
    fn sidebar_uses_contiguous_texture_spans_and_clears_on_delete() {
        use gtk4::gsk;

        fn scene(images: &InlineImages) -> Option<gsk::RenderNode> {
            let snapshot = gtk4::Snapshot::new();
            images.canvas.imp().snapshot(&snapshot);
            snapshot.to_node()
        }

        gtk4::init().unwrap();
        let mut terminal = Terminal::new(32, 48).unwrap();
        terminal.enable_inline_graphics((8, 16), jterm_media::decode_kitty_png);
        let mut images = InlineImages::attach(&gtk4::Overlay::new());
        assert!(!images.canvas.can_target());
        terminal
            .feed(b"\x1b[?1049h\x1b[2;13H\x1b_Ga=T,i=7,s=2,v=2,c=10,r=24,q=2,C=1;/wAA/wD/AP8AAP////8A/w==\x1b\\")
            .unwrap();
        let frame = terminal.frame().unwrap();
        images.present(&frame, None, || (0, 0, 8, 16));
        assert_eq!(images.painted_slices(), 24);
        let full = scene(&images).unwrap();
        assert_eq!(full.bounds(), graphene::Rect::new(96., 16., 80., 384.));
        assert!(
            full.downcast_ref::<gsk::TextureNode>().is_some(),
            "expected one texture, got {:?}",
            full.node_type()
        );

        // A missing row must remain transparent. Its neighbors still sample
        // the same full image at their original offsets.
        let previous_row = images.canvas.imp().slices.borrow_mut().remove(10);
        #[cfg(target_os = "linux")]
        assert_eq!(images.canvas.hit(105., 177.), None);
        let split = scene(&images).unwrap();
        let group = split.downcast_ref::<gsk::ContainerNode>().unwrap();
        assert_eq!(group.n_children(), 2);
        assert_eq!(
            group.child(0).bounds(),
            graphene::Rect::new(96., 16., 80., 160.)
        );
        assert_eq!(
            group.child(1).bounds(),
            graphene::Rect::new(96., 192., 80., 208.)
        );
        for i in 0..2 {
            let span = group.child(i);
            let clip = span.downcast_ref::<gsk::ClipNode>().unwrap();
            assert_eq!(clip.child().bounds(), full.bounds());
        }

        // Replacing the same client ID must change the backing. An old row
        // between two runs of the new texture must keep its paint order.
        terminal
            .feed(b"\x1b_Ga=T,i=7,s=2,v=2,c=10,r=24,q=2,C=1;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\")
            .unwrap();
        let frame = terminal.frame().unwrap();
        images.present(&frame, None, || (0, 0, 8, 16));
        let current = scene(&images).unwrap();
        let updated = current
            .downcast_ref::<gsk::TextureNode>()
            .unwrap()
            .texture();
        let old = full.downcast_ref::<gsk::TextureNode>().unwrap().texture();
        assert_ne!(old, updated);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(images.canvas.hit(96., 16.), Some(updated.clone()));
            assert_eq!(images.canvas.hit(176., 16.), None);
            assert_eq!(images.canvas.hit(105., 400.), None);
        }
        images.canvas.imp().slices.borrow_mut()[10] = previous_row;
        let layered = scene(&images).unwrap();
        let group = layered.downcast_ref::<gsk::ContainerNode>().unwrap();
        assert_eq!(group.n_children(), 3);
        for (i, texture) in [&updated, &old, &updated].into_iter().enumerate() {
            let span = group.child(i as u32);
            let child = span.downcast_ref::<gsk::ClipNode>().unwrap().child();
            assert_eq!(
                &child.downcast_ref::<gsk::TextureNode>().unwrap().texture(),
                texture
            );
        }

        images.present(&frame, None, || (3, 4, 10, 20));
        let scaled = scene(&images).unwrap();
        assert_eq!(scaled.bounds(), graphene::Rect::new(123., 24., 100., 480.));
        // Codex moves a preview by deleting the placement and placing the
        // same pixels again. The new source crop and dimensions still apply.
        terminal.feed(b"\x1b[4;20H\x1b_Ga=d,d=i,i=7,q=2;\x1b\\\x1b_Ga=p,i=7,c=8,r=5,x=1,w=1,C=1,q=2;\x1b\\").unwrap();
        images.present(&terminal.frame().unwrap(), None, || (3, 4, 10, 20));
        let cropped = scene(&images).unwrap();
        assert_eq!(cropped.bounds(), graphene::Rect::new(193., 64., 80., 100.));
        let source = cropped.downcast_ref::<gsk::ClipNode>().unwrap().child();
        assert_eq!(source.bounds(), graphene::Rect::new(113., 64., 160., 100.));
        assert_eq!(
            source.downcast_ref::<gsk::TextureNode>().unwrap().texture(),
            updated
        );

        terminal.feed(b"\x1b_Ga=d,d=I,i=7,q=2;\x1b\\").unwrap();
        images.present(&terminal.frame().unwrap(), None, || (3, 4, 10, 20));
        assert!(scene(&images).is_none());
        #[cfg(target_os = "linux")]
        assert_eq!(images.canvas.hit(202., 94.), None);
        assert!(images.raster_textures.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private X11 display, clipboard and xdotool"]
    fn image_pointer_follows_paint_and_ctrl_click_copies_one_texture() {
        use gdk::ModifierType as M;
        use std::{
            process::Command,
            time::{Duration, Instant},
        };

        fn wait(mut ready: impl FnMut() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready() {
                assert!(Instant::now() < deadline, "GTK image event timed out");
                glib::MainContext::default().iteration(false);
            }
        }
        let pointer = |args: &[&str]| {
            assert!(Command::new("xdotool")
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        gtk4::init().unwrap();
        let text = gtk4::TextView::new();
        let viewport = gtk4::Overlay::builder().child(&text).build();
        let mut images = InlineImages::attach(&viewport);
        images.set_link_hit(|x, _| x >= 145.);
        let window = gtk4::Window::builder()
            .decorated(false)
            .default_width(420)
            .default_height(440)
            .child(&viewport)
            .build();
        window.present();
        wait(|| text.width() >= 400 && text.is_mapped());
        let target = Command::new("xdotool")
            .args([
                "search",
                "--onlyvisible",
                "--pid",
                &std::process::id().to_string(),
            ])
            .output()
            .unwrap();
        let id = std::str::from_utf8(&target.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap();
        let original = text.cursor();
        let hand = || text.cursor().and_then(|c| c.name()).as_deref() == Some("pointer");
        pointer(&["windowfocus", id, "mousemove", "--window", id, "110", "42"]);
        wait(|| images.canvas.imp().viewer.pointer.get().is_some());
        assert!(!hand());

        let mut terminal = Terminal::new(32, 48).unwrap();
        terminal.enable_inline_graphics((8, 16), jterm_media::decode_kitty_png);
        terminal.feed(b"\x1b[?1049h\x1b[2;13H\x1b_Ga=T,i=7,s=2,v=2,c=10,r=24,q=2,C=1;/wAA/wD/AP8AAP////8A/w==\x1b\\").unwrap();
        let frame = terminal.frame().unwrap();
        images.present(&frame, None, || (0, 0, 8, 16));
        wait(|| images.canvas.is_mapped() && hand());
        assert!(images
            .canvas
            .action_at(157., 42., M::CONTROL_MASK)
            .is_none());
        assert!(images
            .canvas
            .action_at(110., 42., M::CONTROL_MASK | M::SHIFT_MASK)
            .is_none());
        assert!(images.canvas.action_at(110., 42., M::ALT_MASK).is_none());
        pointer(&["keydown", "Shift_L"]);
        wait(|| text.cursor() == original);
        pointer(&["keyup", "Shift_L", "keydown", "Control_L"]);
        wait(|| {
            hand()
                && images
                    .canvas
                    .imp()
                    .viewer
                    .pointer
                    .get()
                    .unwrap()
                    .2
                    .contains(M::CONTROL_MASK)
        });
        let clipboard = text.clipboard();
        clipboard.set_text("sentinel");
        pointer(&["click", "1"]);
        wait(|| {
            clipboard
                .formats()
                .contains_type(gdk::Texture::static_type())
        });
        let copied = glib::MainContext::default()
            .block_on(clipboard.read_texture_future())
            .unwrap()
            .unwrap();
        assert_eq!(copied, images.canvas.hit(110., 42.).unwrap());
        pointer(&["mousemove", "--window", id, "155", "42"]);
        wait(|| text.cursor() == original);
        pointer(&["keyup", "Control_L"]);
        wait(hand);
        images.present(&frame, None, || (120, 0, 8, 16));
        assert_eq!(text.cursor(), original);
        images.present(&frame, None, || (0, 0, 8, 16));
        assert!(hand());
        pointer(&["mousemove", "--window", id, "410", "400"]);
        wait(|| text.cursor() == original);
        pointer(&["mousemove", "--window", id, "110", "42"]);
        wait(hand);
        images.clear();
        assert_eq!(text.cursor(), original);
        window.close();
    }

    #[test]
    fn screen_graphics_keep_continuations_and_leave_flow_images_with_the_host() {
        let routing = KittyScreenRouting::default();
        let mut forwarded = Vec::new();
        let mut apply = |bytes: &[u8]| forwarded.push(bytes.to_vec());
        assert!(!routing.forward(b"Ga=T,f=100,i=2,q=2,m=1;aa", false, &mut apply));
        assert!(!routing.forward(b"Gm=0;aa", false, &mut apply));
        assert!(!routing.forward(b"Ga=T,f=100,i=2,C=1;aaaa", false, &mut apply));
        assert!(routing.forward(b"Ga=T,f=100,i=2,C=1,q=2,m=1;aa", false, &mut apply));
        assert!(routing.forward(b"Gm=0;aa", false, &mut apply));
        assert!(!routing.forward(b"Gm=0;aa", false, &mut apply));
        assert!(routing.forward(b"Ga=d,d=i,i=2,q=2;", false, &mut apply));
        assert!(routing.forward(b"Ga=p,i=2,r=1,c=1,C=1,q=2;", false, &mut apply));
        assert!(routing.forward(b"Ga=T,f=100;aaaa", true, &mut apply));
        assert_eq!(forwarded[1], b"\x1b_Gm=0;aa\x1b\\");
        assert_eq!(forwarded.len(), 5);
    }

    #[test]
    #[ignore = "requires a GTK display and a fresh process"]
    fn observer_shares_admitted_image_backing_and_releases_it_on_detach() {
        gtk4::init().unwrap();
        let mut terminal = Terminal::new(4, 8).unwrap();
        let charge = 16 + IMAGE_BOOKKEEPING_BYTES;
        let process = Arc::new(RetainedBytesBudget::new(charge));
        let mut owner = InlineImages::with_budget(&gtk4::Overlay::new(), Arc::clone(&process));
        let peer = InlineImages::with_budget(&gtk4::Overlay::new(), Arc::clone(&process));
        let texture: gdk::Texture = gdk::MemoryTexture::new(
            2,
            2,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[255; 16]),
            8,
        )
        .upcast();
        let request = || InlineImageRequest {
            columns: Some(3),
            rows: 2,
            move_cursor: false,
            cursor: (0, 0),
        };
        let prepared = owner
            .prepare(&terminal, texture.clone(), 0, request(), (8, 16))
            .unwrap();
        assert_eq!(process.usage().retained_bytes, charge);
        assert!(peer
            .prepare(&terminal, texture.clone(), 0, request(), (8, 16))
            .is_none());
        assert!(owner.admit(prepared, |r| terminal.place_inline_image(r)));
        let frame = terminal.frame().unwrap();
        let mut observer = InlineImages::with_budget(&gtk4::Overlay::new(), Arc::clone(&process));
        assert!(observer.missing_backing(&frame));
        observer.share_from(&owner);
        assert!(!observer.missing_backing(&frame));
        assert!(Rc::ptr_eq(
            owner.retained.values().next().unwrap(),
            observer.retained.values().next().unwrap()
        ));
        owner.clear();
        assert_eq!(process.usage().retained_bytes, charge);
        let metric_calls = std::cell::Cell::new(0);
        let metrics = || {
            metric_calls.set(metric_calls.get() + 1);
            (0, 0, 8, 16)
        };
        observer.present(&frame, None, metrics);
        assert_eq!(observer.painted_slices(), 2);
        assert_eq!(metric_calls.replace(0), 1);
        terminal.feed(b"\x1b[4;1H\r\n\r\n\r\n\r\n").unwrap();
        let offscreen = terminal.frame().unwrap();
        for _ in 0..1000 {
            observer.present(&offscreen, None, metrics);
        }
        assert_eq!(observer.painted_slices(), 0);
        assert_eq!(metric_calls.get(), 0);
        assert!(!observer.retained.is_empty());
        assert_eq!(process.usage().retained_bytes, charge);
        observer.present(&frame, None, metrics);
        assert_eq!(observer.painted_slices(), 2);
        assert_eq!(metric_calls.replace(0), 1);
        observer.present(&frame, None, || {
            metric_calls.set(metric_calls.get() + 1);
            (0, 0, 0, 16)
        });
        assert_eq!(observer.painted_slices(), 0);
        assert_eq!(metric_calls.get(), 1);
        drop(terminal);
        observer.present(&frame, None, || (0, 0, 8, 16));
        assert_eq!(observer.painted_slices(), 2);
        let painted = observer.canvas.imp().slices.borrow()[0].clone();
        observer.clear();
        assert_eq!(observer.painted_slices(), 0);
        assert!(observer.retained.is_empty());
        assert_eq!(process.usage().retained_bytes, charge);
        drop(painted);
        assert_eq!(process.usage().retained_bytes, 0);
        let terminal = Terminal::new(4, 8).unwrap();
        let admitted_after_clear = peer
            .prepare(&terminal, texture, 0, request(), (8, 16))
            .unwrap();
        assert_eq!(process.usage().retained_bytes, charge);
        drop(admitted_after_clear);
        assert_eq!(process.usage().retained_bytes, 0);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod frame_clock_tests;
