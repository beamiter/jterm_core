//! Linux-only opt-in GStreamer path. Compressed bytes enter appsrc from the
//! bounded JTS queue. No file names, launch strings or URIs come from the PTY.
use super::{Canvas, InlineRaster};
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::AppSrc;
use gtk4::{gdk, glib, graphene, prelude::*};
use std::{
    cell::{Cell, RefCell},
    io::{self, Read},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Va,
    V4l2,
    Gl,
    System,
}

impl Mode {
    fn requested() -> &'static [Self] {
        Self::choices(std::env::var("JTERM_MEDIA_GTK").ok().as_deref())
    }

    // Keep in-process demuxing opt-in. Neither a missing setting nor a
    // misspelled one may switch untrusted output to GStreamer.
    fn choices(setting: Option<&str>) -> &'static [Self] {
        match setting {
            Some("auto" | "dmabuf") => &[Self::Va, Self::V4l2],
            Some("gl") => &[Self::Gl],
            Some("system") => &[Self::System],
            _ => &[],
        }
    }

    fn dmabuf(self) -> bool {
        matches!(self, Self::Va | Self::V4l2)
    }

    fn decoder(self, av1: bool) -> &'static str {
        match (self, av1) {
            (Self::Va, true) => "vaav1dec",
            (Self::Va, false) => "vah264dec",
            (Self::V4l2, true) => "v4l2slav1dec",
            (Self::V4l2, false) => "v4l2slh264dec",
            (_, true) => "av1dec",
            (_, false) => "avdec_h264",
        }
    }

    // A direct hardware link never autoplugs a converter or maps a surface
    // into host memory. Reject a link with incompatible DRM modifiers.
    fn launch(self, av1: bool, audio: bool, w: u32, h: u32) -> String {
        let codec = if av1 { "av1" } else { "h264" };
        let decoder = self.decoder(av1);
        let threads = if decoder == "avdec_h264" {
            " max-threads=2"
        } else {
            ""
        };
        let output = match self {
            Self::Va | Self::V4l2 => "video/x-raw(memory:DMABuf),format=DMA_DRM",
            Self::Gl => "glupload ! glcolorconvert ! video/x-raw(memory:GLMemory),format=RGBA",
            Self::System => "videoconvert ! video/x-raw,format=RGBA",
        };
        let caps = format!("{output},width={w},height={h}");
        let link = if self.dmabuf() {
            format!(r#"capsfilter name=direct caps="{caps}""#)
        } else {
            caps
        };
        let video = format!("{decoder} name=decoder{threads} ! {link}");
        // Keep the compressed queues short. appsrc blocks only our reader
        // thread. Clocked audio and video sinks share the pipeline base time.
        let queue = "queue max-size-buffers=12 max-size-bytes=524288 max-size-time=300000000";
        let mut pipeline = format!(
            "appsrc name=input format=bytes block=true max-bytes=131072 max-buffers=8 ! matroskademux name=demux \
             demux.video_0 ! video/x-{codec},width={w},height={h} ! {queue} ! {codec}parse ! \
             {video} ! gtk4paintablesink name=video sync=true \
             max-lateness=40000000 enable-last-sample=false"
        );
        if audio {
            pipeline.push_str(&format!(
                " demux.audio_0 ! audio/x-opus ! {queue} ! opusdec ! audioconvert ! audioresample ! volume name=audio_gate mute=true ! autoaudiosink"
            ));
        }
        pipeline
    }
}

// Query the *opened* device and the instantiated GTK sink. Pad templates
// alone can advertise DMA-BUF even on an unsupported display. Don't accept
// wildcard caps, system memory or mutually exclusive format/modifier lists.
fn direct_caps(src: &gst::CapsRef, sink: &gst::CapsRef, size: (u32, u32)) -> Option<gst::Caps> {
    let required = gst::Caps::builder("video/x-raw")
        .features(["memory:DMABuf"])
        .field("format", "DMA_DRM")
        .field("width", size.0 as i32)
        .field("height", size.1 as i32)
        .build();
    let explicit = |caps: &gst::CapsRef| {
        caps.iter_with_features()
            // A missing field is a wildcard in a caps intersection. Check
            // each alternative on each pad *before* intersecting so it
            // cannot inherit a modifier only the other pad advertises.
            .filter(|(s, features)| {
                !features.is_any()
                    && features.contains("memory:DMABuf")
                    && s.has_field("drm-format")
            })
            .map(|(s, f)| (s.to_owned(), f.to_owned()))
            .collect::<gst::Caps>()
    };
    let common = explicit(src)
        .intersect(&explicit(sink))
        .intersect(&required);
    (!common.is_empty()).then_some(common)
}

// The hardware link has just a capsfilter between decoder and sink. Keep a
// single reference across that synchronous hop, never a history of surfaces.
#[derive(Default)]
struct Link {
    pending: Option<gst::Buffer>,
    decoded: u64,
    delivered: u64,
    matched: u64,
}

impl Link {
    fn decode(&mut self, buffer: Option<&gst::Buffer>) {
        self.decoded += 1;
        self.pending = buffer.cloned();
    }

    fn deliver(&mut self, buffer: Option<&gst::Buffer>) {
        self.delivered += 1;
        if let Some((src, dst)) = self.pending.take().zip(buffer) {
            if src.pts() == dst.pts()
                && src.n_memory() > 0
                && src.n_memory() == dst.n_memory()
                && src
                    .iter_memories()
                    .zip(dst.iter_memories())
                    .all(|(a, b)| a.is_type("dmabuf") && std::ptr::eq(a, b))
            {
                self.matched += 1;
            }
        }
    }

    fn direct(&self) -> bool {
        self.matched > 0 && self.decoded == self.matched && self.delivered == self.matched
    }
}

#[derive(Default)]
struct Trace {
    link: Arc<std::sync::Mutex<Link>>,
    texture: Cell<Option<&'static str>>,
    textures: Cell<u64>,
    imports: Cell<u64>,
}

impl Trace {
    fn record(&self, kind: &'static str) {
        if self.texture.replace(Some(kind)) != Some(kind) {
            eprintln!("jterm GTK video presented texture={kind}");
        }
        self.textures.set(self.textures.get() + 1);
        if kind == "GdkDmabufTexture" {
            self.imports.set(self.imports.get() + 1);
        }
    }

    fn all_imported(&self) -> bool {
        self.imports.get() > 0 && self.imports.get() == self.textures.get()
    }

    fn visit(&self, node: &gtk4::gsk::RenderNode) {
        use gtk4::gsk;
        if let Some(n) = node.downcast_ref::<gsk::TextureNode>() {
            self.record(n.texture().type_().name());
        } else if let Some(n) = node.downcast_ref::<gsk::TextureScaleNode>() {
            self.record(n.texture().type_().name());
        } else if let Some(n) = node.downcast_ref::<gsk::ContainerNode>() {
            for i in 0..n.n_children() {
                self.visit(&n.child(i));
            }
        } else if let Some(n) = node.downcast_ref::<gsk::TransformNode>() {
            self.visit(&n.child());
        } else if let Some(n) = node.downcast_ref::<gsk::ClipNode>() {
            self.visit(&n.child());
        }
    }
}

fn trace_link(decoder: &gst::Pad, sink: &gst::Pad, mode: Mode, trace: &Trace) {
    sink.add_probe(gst::PadProbeType::BUFFER, |pad, _| {
        if let Some(caps) = pad.current_caps() {
            eprintln!("jterm GTK video negotiated {caps}");
        }
        gst::PadProbeReturn::Remove
    });
    if !mode.dmabuf() {
        return;
    }
    let link = trace.link.clone();
    decoder.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Ok(mut state) = link.lock() {
            state.decode(info.buffer());
        }
        gst::PadProbeReturn::Ok
    });
    let link = trace.link.clone();
    sink.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Ok(mut state) = link.lock() {
            state.deliver(info.buffer());
        }
        gst::PadProbeReturn::Ok
    });
}

pub(super) struct Player {
    pipeline: gst::Pipeline,
    _watch: gst::bus::BusWatchGuard,
    paintable: gdk::Paintable,
    stopped: Arc<AtomicBool>,
    visible: Rc<Cell<bool>>,
    audio_gate: Option<gst::Element>,
    trace: Option<Trace>,
    last: Rc<RefCell<Option<gdk::Paintable>>>,
    size: (u32, u32),
}

impl Player {
    pub(super) fn open(canvas: &Canvas, source: &InlineRaster) -> Option<Self> {
        let modes = Mode::requested();
        if modes.is_empty() {
            return None;
        }
        let info = jterm_media::stream_info(source)?;
        let audio =
            info.has_audio && std::env::var_os("JTERM_MEDIA_AUDIO").is_some_and(|v| v == "1");
        let size = (source.width(), source.height());
        let trace = std::env::var_os("JTERM_MEDIA_TRACE").is_some_and(|v| v == "1");
        gst::init().ok()?;
        // Only the selected, fully prepared pipeline may take input. Dropping
        // a rejected Player resets its pipeline to NULL and releases devices.
        let Some((player, app)) = modes.iter().find_map(|&mode| {
            if mode.dmabuf()
                && (gtk4::minor_version() < 14
                    || canvas
                        .native()?
                        .renderer()?
                        .is::<gtk4::gsk::CairoRenderer>())
            {
                return None;
            }
            gst::ElementFactory::find(mode.decoder(info.av1))?;
            Self::prepare(canvas, mode, info, audio, size, trace)
        }) else {
            if trace {
                eprintln!("jterm GTK video no compatible native path; falling back to FFmpeg");
            }
            return None;
        };
        // A failure to create the worker must still leave FFmpeg an intact
        // stream. Hand it the one-shot reader only after startup succeeds.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let stopped = player.stopped.clone();
        std::thread::Builder::new()
            .name("jterm-gtk-stream".into())
            .spawn(move || {
                if let Ok(input) = rx.recv() {
                    feed(input, app, stopped);
                }
            })
            .ok()?;
        tx.send(jterm_media::take_stream_input(source)?).ok()?;
        Some(player)
    }

    fn prepare(
        canvas: &Canvas,
        mode: Mode,
        info: jterm_media::StreamInfo,
        audio: bool,
        size: (u32, u32),
        trace: bool,
    ) -> Option<(Self, AppSrc)> {
        let launch = mode.launch(info.av1, audio, size.0, size.1);
        let pipeline = gst::parse::launch(&launch)
            .inspect_err(|e| glib::g_warning!("jterm", "GTK video unavailable ({mode:?}): {e}"))
            .ok()?
            .downcast::<gst::Pipeline>()
            .ok()?;
        let app = pipeline.by_name("input")?.downcast::<AppSrc>().ok()?;
        let sink = pipeline.by_name("video")?;
        let paintable: gdk::Paintable = sink.property::<Option<gdk::Paintable>>("paintable")?;
        let decoder = pipeline.by_name("decoder")?.static_pad("src")?;
        let input = sink.static_pad("sink")?;
        let audio_gate = if audio {
            Some(pipeline.by_name("audio_gate")?)
        } else {
            None
        };
        let visible = Rc::new(Cell::new(false));
        let redraw = visible.clone();
        let weak = canvas.downgrade();
        paintable.connect_invalidate_contents(move |_| {
            if let Some(canvas) = weak.upgrade().filter(|c| redraw.get() && c.is_mapped()) {
                canvas.queue_draw();
            }
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let last = Rc::new(RefCell::new(None));
        let watch = pipeline
            .bus()?
            .add_watch_local({
                let stopped = stopped.clone();
                let pipeline = pipeline.downgrade();
                let last = last.clone();
                let paintable = paintable.clone();
                move |_, message| {
                    use gst::MessageView;
                    match message.view() {
                        MessageView::Error(error) => {
                            glib::g_warning!(
                                "jterm",
                                "GTK video pipeline error ({mode:?}): {}",
                                error.error()
                            );
                        }
                        MessageView::Eos(_) => {}
                        _ => return glib::ControlFlow::Continue,
                    }
                    stopped.store(true, Ordering::Release);
                    if let Some(pipeline) = pipeline.upgrade() {
                        // Freeze the actual render node at EOF before the sink
                        // releases its surfaces. This also works if the sink's
                        // current_image() returns the live paintable itself.
                        let snapshot = gtk4::Snapshot::new();
                        paintable.snapshot(&snapshot, size.0.into(), size.1.into());
                        last.replace(snapshot.to_paintable(None));
                        let _ = pipeline.set_state(gst::State::Null);
                    }
                    glib::ControlFlow::Continue
                }
            })
            .ok()?;
        let player = Self {
            pipeline,
            _watch: watch,
            paintable,
            stopped,
            trace: trace.then(Trace::default),
            visible,
            audio_gate,
            last,
            size,
        };
        player.pipeline.set_state(gst::State::Ready).ok()?;
        if mode.dmabuf() {
            let caps = direct_caps(&decoder.query_caps(None), &input.query_caps(None), size)?;
            // Keep the actual link inside the set validated in READY.
            // The stream is single-use once the worker starts feeding it.
            player
                .pipeline
                .by_name("direct")?
                .set_property("caps", &caps);
        }
        if let Some(trace) = &player.trace {
            eprintln!("jterm GTK video prepared {}", mode.decoder(info.av1));
            trace_link(&decoder, &input, mode, trace);
        }
        Some((player, app))
    }

    pub(super) fn resume(&self) {
        if self.stopped.load(Ordering::Acquire) || self.visible.replace(true) {
            return;
        }
        if let Some(gate) = &self.audio_gate {
            gate.set_property("mute", false);
        }
        let _ = self.pipeline.set_state(gst::State::Playing);
    }

    pub(super) fn suspend(&self) {
        // JTS is a one-shot, paced input. Pausing the pipeline would stop
        // the appsrc reader, fill the compressed ring and strand playback
        // behind the live position. Keep both sinks on the pipeline clock.
        if self.visible.replace(false) {
            if let Some(gate) = &self.audio_gate {
                gate.set_property("mute", true);
            }
        }
    }

    pub(super) fn draw(&self, snapshot: &gtk4::Snapshot, bounds: &graphene::Rect) {
        snapshot.save();
        snapshot.translate(&graphene::Point::new(bounds.x(), bounds.y()));
        // gtk4paintablesink owns the imported DMA-BUF or shared GL texture
        // and holds decoder surfaces through all outstanding GSK snapshots.
        let last = self.last.borrow();
        let frame = last.as_ref().unwrap_or(&self.paintable);
        if let Some(trace) = self.trace.as_ref() {
            // Record the texture GSK actually consumes, never a readback of
            // the texture or a conclusion inferred from the decoder name.
            let scene = gtk4::Snapshot::new();
            frame.snapshot(&scene, bounds.width().into(), bounds.height().into());
            if let Some(node) = scene.to_node() {
                trace.visit(&node);
                snapshot.append_node(node);
            }
        } else {
            frame.snapshot(snapshot, bounds.width().into(), bounds.height().into());
        }
        snapshot.restore();
    }

    // Only an explicit clipboard or file export needs a flattened texture.
    pub(super) fn capture(&self, canvas: &Canvas) -> Option<gdk::Texture> {
        let renderer = canvas.native()?.renderer()?;
        let snapshot = gtk4::Snapshot::new();
        let bounds = graphene::Rect::new(0., 0., self.size.0 as f32, self.size.1 as f32);
        self.draw(&snapshot, &bounds);
        Some(renderer.render_texture(&snapshot.to_node()?, Some(&bounds)))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        // Flush a blocked appsrc push even when the terminal is hidden or
        // idle. A pending StreamInput read wakes after at most 100 ms.
        let _ = self.pipeline.set_state(gst::State::Null);
        if let Some(trace) = &self.trace {
            if let Ok(link) = trace.link.lock() {
                eprintln!(
                    "jterm GTK video decoded={} delivered={} matched={} same-dmabuf={} imported={}/{} all-imported={}",
                    link.decoded, link.delivered, link.matched, link.direct(),
                    trace.imports.get(), trace.textures.get(), trace.all_imported()
                );
            }
        }
    }
}

// Fill the compressed input allocation owned by appsrc. Bound its queue by
// both used bytes and buffer count, including short PTY reads. Decoded
// surfaces never pass through this function.
fn packet(input: &mut impl Read) -> io::Result<gst::Buffer> {
    let mut packet = gst::Buffer::with_size(32768).map_err(io::Error::other)?;
    let buffer = packet.get_mut().expect("exclusive new buffer");
    let n = input.read(
        buffer
            .map_writable()
            .map_err(io::Error::other)?
            .as_mut_slice(),
    )?;
    buffer.set_size(n);
    Ok(packet)
}

fn feed(mut input: jterm_media::StreamInput, app: AppSrc, stopped: Arc<AtomicBool>) {
    let mut active = Instant::now();
    while !stopped.load(Ordering::Acquire) {
        match packet(&mut input) {
            Ok(buffer) if buffer.size() == 0 => break,
            Ok(buffer) => {
                if app.push_buffer(buffer).is_err() {
                    return;
                }
                active = Instant::now();
            }
            Err(e)
                if e.kind() == io::ErrorKind::TimedOut
                    && active.elapsed() < Duration::from_secs(10) => {}
            Err(_) => break,
        }
    }
    let _ = app.end_of_stream();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_exposes_only_compressed_bytes_written() {
        gst::init().unwrap();
        let input = vec![42; 32771];
        let mut reader = input.as_slice();
        assert_eq!(packet(&mut reader).unwrap().size(), 32768);
        let tail = packet(&mut reader).unwrap();
        assert_eq!(tail.map_readable().unwrap().as_slice(), &[42; 3]);
        assert_eq!(packet(&mut reader).unwrap().size(), 0);
    }

    #[test]
    fn trace_rejects_late_copies_missing_buffers_and_cpu_textures() {
        gst::init().unwrap();
        let buffer = gst::Buffer::from_slice(vec![42; 4]);
        let mut link = Link::default();
        assert!(!link.direct());
        // Start with a successful transfer, then a system-memory buffer.
        link.decoded = 1;
        link.delivered = 1;
        link.matched = 1;
        assert!(link.direct());
        link.decode(Some(&buffer));
        link.deliver(Some(&buffer));
        assert!(!link.direct());
        assert_eq!(link.matched, 1);
        assert!(link.pending.is_none());
        link.deliver(Some(&buffer));
        assert_eq!(link.delivered, 3);
        assert_eq!(link.matched, 1);
        let trace = Trace::default();
        assert!(!trace.all_imported());
        trace.record("GdkDmabufTexture");
        assert!(trace.all_imported());
        trace.record("GdkMemoryTexture");
        trace.record("GdkDmabufTexture");
        assert!(!trace.all_imported());
    }

    #[test]
    fn auto_uses_only_known_hardware_decoders_and_requires_opt_in() {
        assert!(Mode::choices(None).is_empty());
        assert!(Mode::choices(Some("bogus")).is_empty());
        let modes = Mode::choices(Some("auto"));
        assert_eq!(modes, &[Mode::Va, Mode::V4l2]);
        assert_eq!(modes, Mode::choices(Some("dmabuf")));
        assert_eq!(Mode::Va.decoder(false), "vah264dec");
        assert_eq!(Mode::Va.decoder(true), "vaav1dec");
        assert_eq!(Mode::V4l2.decoder(false), "v4l2slh264dec");
        assert_eq!(Mode::V4l2.decoder(true), "v4l2slav1dec");
    }

    #[test]
    fn dmabuf_requires_matching_drm_format_modifier_geometry_and_memory() {
        gst::init().unwrap();
        let caps = |s: &str| s.parse::<gst::Caps>().unwrap();
        let src =
            caps("video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=NV12,width=640,height=360");
        let display =
            caps("video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=(string){ NV12, P010 }");
        let size = (640, 360);
        let matched = direct_caps(&src, &display, size).unwrap();
        assert_eq!(matched, src);
        let compatible_dmabuf =
            |a: &gst::Caps, b: &gst::Caps, size| direct_caps(a, b, size).is_some();
        assert!(!compatible_dmabuf(&src, &display, (320, 180)));
        for other in [
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=(string)NV12:0x0100000000000002",
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=P010",
            "video/x-raw(memory:GLMemory),format=RGBA",
            "video/x-raw(ANY),format=DMA_DRM",
            "video/x-raw,format=NV12",
            "ANY",
            "EMPTY",
        ] {
            let caps = caps(other);
            assert!(!compatible_dmabuf(&src, &caps, size), "{other}");
            assert!(!compatible_dmabuf(&caps, &src, size), "{other}");
        }
        let unqualified = caps("video/x-raw(memory:DMABuf),format=DMA_DRM");
        assert!(!compatible_dmabuf(&unqualified, &unqualified, size));
        assert!(!compatible_dmabuf(&unqualified, &display, size));
        assert!(!compatible_dmabuf(&src, &unqualified, size));
        let mixed = caps("video/x-raw(memory:DMABuf),format=DMA_DRM; video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=P010");
        assert!(!compatible_dmabuf(&src, &mixed, size));
        assert!(!compatible_dmabuf(&mixed, &src, size));
        let matched = direct_caps(&mixed, &display, size).unwrap();
        assert_eq!(
            matched,
            caps("video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=P010,width=640,height=360")
        );
    }

    #[test]
    fn direct_filter_constrains_the_live_link_without_a_converter() {
        gst::init().unwrap();
        // The same capsfilter and linking syntax work without a GPU.
        let desc = Mode::Va.launch(false, false, 640, 360);
        let link = desc
            .split("name=decoder ! ")
            .nth(1)
            .unwrap()
            .split(" ! gtk4")
            .next()
            .unwrap();
        let pipeline = gst::parse::launch(&format!("fakesrc ! {link} ! fakesink"))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
        let filter = pipeline.by_name("direct").unwrap();
        let offered = filter.property::<gst::Caps>("caps");
        let nv12 = "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=NV12";
        let src = nv12.parse::<gst::Caps>().unwrap();
        let incompatible = nv12.replace("NV12", "P010").parse::<gst::Caps>().unwrap();
        assert!(offered.can_intersect(&incompatible));
        let agreed = direct_caps(&src, &src, (640, 360)).unwrap();
        filter.set_property("caps", &agreed);
        let actual = filter.static_pad("src").unwrap().query_caps(None);
        assert_eq!(actual, agreed);
        assert!(!actual.can_intersect(&incompatible));
    }

    #[test]
    fn native_pipeline_has_explicit_transport_codec_and_memory_type() {
        for mode in [Mode::Va, Mode::V4l2, Mode::Gl, Mode::System] {
            for av1 in [false, true] {
                let description = mode.launch(av1, false, 320, 240);
                assert!(description.starts_with("appsrc "));
                assert!(description.contains("max-buffers=8"));
                assert!(description.contains("matroskademux"));
                assert!(description.contains(if av1 { "av1parse" } else { "h264parse" }));
                assert!(!description.contains("audio_0"));
                assert!(description.contains("gtk4paintablesink"));
                assert!(description.contains("width=320,height=240"));
                assert_eq!(description.contains("memory:DMABuf"), mode.dmabuf());
                assert_eq!(description.contains("memory:GLMemory"), mode == Mode::Gl);
                if mode.dmabuf() {
                    assert!(!description.contains("upload"));
                    assert!(!description.contains("convert"));
                    assert!(description.contains(mode.decoder(av1)));
                }
                let with_audio = mode.launch(av1, true, 320, 240);
                assert!(with_audio.contains("audio/x-opus"));
                assert!(with_audio.contains("opusdec"));
                assert!(with_audio.contains("volume name=audio_gate mute=true ! autoaudiosink"));
                assert!(!description.contains("audio_gate"));
            }
        }
    }
}

#[cfg(test)]
fn fixture(file: &str, flag: u8, audio: bool, hardware: bool) -> InlineRaster {
    repeated_fixture(file, flag, audio, hardware, 0)
}

#[cfg(test)]
fn repeated_fixture(file: &str, flag: u8, audio: bool, hardware: bool, loops: u8) -> InlineRaster {
    use jterm_engine::terminal::STREAM_MAGIC;
    use std::process::Command;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../jterm_media/tests/data")
        .join(file);
    let mut encoder = Command::new("ffmpeg");
    encoder
        .args([
            "-v",
            "error",
            "-nostdin",
            "-stream_loop",
            &loops.to_string(),
            "-i",
        ])
        .arg(fixture);
    encoder.args(if audio {
        &["-c:a", "libopus"][..]
    } else {
        &["-an"]
    });
    let (width, height): (u16, u16) = if hardware {
        // A 32x24 test fixture is smaller than many hardware decoder minima.
        encoder.args(["-vf", "scale=640:360,setsar=1", "-threads", "2"]);
        if flag == 2 {
            // SVT provides the sequence header before the first packet on
            // a non-seekable Matroska pipe, just like stream_media.py.
            encoder.args([
                "-c:v",
                "libsvtav1",
                "-preset",
                "12",
                "-svtav1-params",
                "lp=2:pred-struct=1",
            ]);
        } else {
            encoder.args(["-c:v", "libx264", "-tune", "zerolatency"]);
        }
        (640, 360)
    } else {
        encoder.args(["-c:v", "copy"]);
        (32, 24)
    };
    let encoded = encoder
        .args(["-f", "matroska", "-live", "1", "pipe:1"])
        .output()
        .unwrap();
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let mut header = STREAM_MAGIC.to_vec();
    header.extend_from_slice(&1u64.to_be_bytes());
    header.extend_from_slice(&[0; 4]);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[10, flag | u8::from(audio)]);
    let raster =
        jterm_media::decode_extended(&header, jterm_media::MAX_MEDIA_PIXELS_BYTES).unwrap();
    let stream = raster.stream().unwrap();
    let mut seq = 1;
    for packet in encoded.stdout.chunks(32768) {
        assert!(stream.push(seq, packet));
        seq += 1;
    }
    assert!(stream.push(seq, &[]));

    raster
}

#[test]
#[ignore = "requires GTK, JTERM_MEDIA_GTK=auto, GSK_RENDERER=cairo and FFmpeg"]
fn unsupported_renderer_preserves_input_for_ffmpeg() {
    gtk4::init().unwrap();
    assert_eq!(Mode::requested(), &[Mode::Va, Mode::V4l2]);
    let canvas: Canvas = glib::Object::new();
    let window = gtk4::Window::builder().child(&canvas).build();
    window.present();
    assert!(canvas
        .native()
        .unwrap()
        .renderer()
        .unwrap()
        .is::<gtk4::gsk::CairoRenderer>());
    let context = glib::MainContext::default();
    for (file, flag) in [("colors.mp4", 0), ("colors-av1.webm", 2)] {
        let raster = fixture(file, flag, false, true);
        assert!(Player::open(&canvas, &raster).is_none());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let frame = jterm_media::sample_stream(&raster, Instant::now(), true).unwrap();
            if frame.next_in.is_none() {
                assert_eq!(frame.index, 10);
                assert!(
                    frame.rgba[2] > 180 && frame.rgba[0] < 70 && frame.rgba[1] < 70,
                    "{file} did not end blue"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{file} FFmpeg fallback timed out"
            );
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    window.close();
}

#[test]
#[ignore = "requires GTK, JTERM_MEDIA_GTK=gl, JTERM_MEDIA_AUDIO=1 and a clocked audio sink"]
fn hidden_native_stream_mutes_pcm_and_keeps_the_live_clock() {
    use std::sync::Mutex;
    gtk4::init().unwrap();
    let canvas: Canvas = glib::Object::new();
    let window = gtk4::Window::builder().child(&canvas).build();
    window.present();
    let context = glib::MainContext::default();
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "native playback stalled");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&|| canvas.is_mapped());
    for (file, flag) in [("colors.mp4", 0), ("colors-av1.webm", 2)] {
        let raster = repeated_fixture(file, flag, true, false, 2);
        let player = Player::open(&canvas, &raster).unwrap();
        let gate = player.audio_gate.as_ref().unwrap();
        let samples = Arc::new(Mutex::new(Vec::new()));
        let pcm = samples.clone();
        gate.static_pad("src")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let Some(buffer) = info.buffer() {
                    if let Ok(map) = buffer.map_readable() {
                        pcm.lock()
                            .unwrap()
                            .push(map.as_slice().iter().any(|b| *b != 0));
                    }
                }
                gst::PadProbeReturn::Ok
            });
        let frames = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = frames.clone();
        player
            .pipeline
            .by_name("video")
            .unwrap()
            .static_pad("sink")
            .unwrap()
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                count.fetch_add(1, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
        player.resume();
        wait(&|| samples.lock().unwrap().contains(&true) && frames.load(Ordering::Relaxed) >= 2);
        player.suspend();
        let video = frames.load(Ordering::Relaxed);
        wait(&|| {
            frames.load(Ordering::Relaxed) >= video + 4
                && samples.lock().unwrap().ends_with(&[false; 8])
        });
        let hidden = samples.lock().unwrap().len();
        player.resume();
        wait(&|| samples.lock().unwrap()[hidden..].contains(&true));
        assert!(!player.stopped.load(Ordering::Acquire));
    }
    window.close();
}

#[test]
#[ignore = "requires GTK, JTERM_MEDIA_GTK, gtk4paintablesink, FFmpeg and selected codecs"]
fn native_paintable_keeps_last_valid_frame_on_eos() {
    use std::sync::Mutex;

    struct Sample {
        start_ms: u64,
        end_ms: u64,
        bytes: usize,
    }

    fn record_pts(pad: gst::Pad) -> Arc<Mutex<Vec<Sample>>> {
        let samples = Arc::new(Mutex::new(Vec::new()));
        let observed = samples.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(buffer) = info.buffer() {
                if let (Some(pts), Some(duration)) = (buffer.pts(), buffer.duration()) {
                    observed.lock().unwrap().push(Sample {
                        start_ms: pts.mseconds(),
                        end_ms: (pts + duration).mseconds(),
                        bytes: buffer.size(),
                    });
                }
            }
            gst::PadProbeReturn::Ok
        });
        samples
    }

    gtk4::init().unwrap();
    assert!(!Mode::requested().is_empty());
    let canvas: Canvas = glib::Object::new();
    let window = gtk4::Window::builder().child(&canvas).build();
    window.present();

    let context = glib::MainContext::default();
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !ready() {
            assert!(Instant::now() < deadline, "GTK frame did not arrive");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&|| canvas.is_mapped());
    let audio = std::env::var_os("JTERM_MEDIA_AUDIO").is_some_and(|v| v == "1");
    let hardware = Mode::requested()[0].dmabuf();
    for (file, flag) in [("colors.mp4", 0), ("colors-av1.webm", 2)] {
        let raster = fixture(file, flag, audio, hardware);
        let player = Player::open(&canvas, &raster).expect("native path unavailable");
        // This fixture verifies the last presentation and track timestamps.
        // Disable lateness drops only here. On a busy software renderer the
        // production 40 ms budget can legitimately skip the entire blue half.
        let sink = player.pipeline.by_name("video").unwrap();
        sink.set_property("qos", false);
        sink.set_property("max-lateness", -1i64);
        let video_pts = record_pts(sink.static_pad("sink").unwrap());
        let audio_pts = audio.then(|| {
            let decoder = player
                .pipeline
                .children()
                .into_iter()
                .find(|e| e.factory().is_some_and(|f| f.name() == "opusdec"))
                .unwrap();
            record_pts(decoder.static_pad("src").unwrap())
        });
        player.resume();
        let observed = Cell::new(0);
        wait(&|| {
            // Exercise live snapshots as well as the frozen EOS picture.
            let count = video_pts.lock().unwrap().len();
            if observed.replace(count) != count {
                let scene = gtk4::Snapshot::new();
                player.draw(&scene, &graphene::Rect::new(0., 0., 320., 180.));
                let _ = scene.to_node();
            }
            player.stopped.load(Ordering::Acquire)
        });
        let video = video_pts.lock().unwrap();
        assert_eq!(video.len(), 10);
        if let Some(pts) = audio_pts {
            let audio = pts.lock().unwrap();
            let bytes = audio.iter().map(|sample| sample.bytes).sum::<usize>();
            assert!(bytes > 90_000, "expected one second of decoded mono PCM");
            // Opus packets and 10 Hz video frames cover different intervals.
            // Compare their ends, not the PTS of the final two buffers.
            let audio_end = audio.last().unwrap().end_ms;
            let video_end = video.last().unwrap().end_ms;
            assert!(video[0].start_ms.abs_diff(audio[0].start_ms) < 20);
            assert!(video_end.abs_diff(audio_end) < 20);
            eprintln!("{file} PCM bytes={bytes} audio end={audio_end}ms video end={video_end}ms");
        }
        assert!(player.last.borrow().is_some());
        let texture = player.capture(&canvas).expect("empty EOS snapshot");
        if hardware {
            let trace = player
                .trace
                .as_ref()
                .expect("set JTERM_MEDIA_TRACE=1 to verify DMA-BUF");
            let link = trace.link.lock().unwrap();
            assert_eq!(link.matched, video.len() as u64);
            assert!(link.direct(), "{file} planes changed");
            assert!(trace.all_imported(), "{file} not imported");
        }
        let mut downloader = gdk::TextureDownloader::new(&texture);
        downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (pixels, _) = downloader.download_bytes();
        assert!(
            pixels[2] > 180 && pixels[0] < 70 && pixels[1] < 70,
            "{file} did not end blue"
        );
    }
    window.close();
}
