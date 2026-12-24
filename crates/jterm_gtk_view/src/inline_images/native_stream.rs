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
    DmaBuf,
    Gl,
    System,
}

impl Mode {
    fn requested() -> Option<Self> {
        match std::env::var("JTERM_MEDIA_GTK").ok()?.as_str() {
            "dmabuf" => Some(Self::DmaBuf),
            "gl" => Some(Self::Gl),
            "system" => Some(Self::System),
            _ => None,
        }
    }

    // The explicit feature on the final caps filter is important: fail
    // negotiation rather than silently copying GPU frames through system RAM.
    fn launch(self, av1: bool, audio: bool, w: u32, h: u32) -> String {
        let (codec, hardware, software) = if av1 {
            ("av1", "vaav1dec", "av1dec")
        } else {
            ("h264", "vah264dec", "avdec_h264 max-threads=2")
        };
        let video = match self {
            Self::DmaBuf => format!("{hardware} ! video/x-raw(memory:DMABuf),format=DMA_DRM"),
            Self::Gl => format!(
                "{software} ! glupload ! glcolorconvert ! video/x-raw(memory:GLMemory),format=RGBA"
            ),
            Self::System => format!("{software} ! videoconvert ! video/x-raw,format=RGBA"),
        };
        // Keep the compressed queues short. appsrc blocks only our reader
        // thread. Clocked audio and video sinks share the pipeline base time.
        let queue = "queue max-size-buffers=12 max-size-bytes=524288 max-size-time=300000000";
        let mut pipeline = format!(
            "appsrc name=input format=bytes block=true max-bytes=131072 ! matroskademux name=demux \
             demux.video_0 ! video/x-{codec},width={w},height={h} ! {queue} ! {codec}parse ! \
             {video},width={w},height={h} ! gtk4paintablesink name=video sync=true \
             max-lateness=40000000 enable-last-sample=false"
        );
        if audio {
            pipeline.push_str(&format!(
                " demux.audio_0 ! audio/x-opus ! {queue} ! opusdec ! audioconvert ! audioresample ! autoaudiosink"
            ));
        }
        pipeline
    }
}

pub(super) struct Player {
    pipeline: gst::Pipeline,
    _watch: gst::bus::BusWatchGuard,
    paintable: gdk::Paintable,
    stopped: Arc<AtomicBool>,
    playing: Cell<bool>,
    last: Rc<RefCell<Option<gdk::Paintable>>>,
    size: (u32, u32),
}

impl Player {
    pub(super) fn open(canvas: &Canvas, source: &InlineRaster) -> Option<Self> {
        let mode = Mode::requested()?;
        let info = jterm_media::stream_info(source)?;
        let audio =
            info.has_audio && std::env::var_os("JTERM_MEDIA_AUDIO").is_some_and(|v| v == "1");
        let size = (source.width(), source.height());
        // Preflight every factory and the sink before claiming the one-shot
        // input. Missing plugins leave the normal FFmpeg path available.
        gst::init().ok()?;
        let launch = mode.launch(info.av1, audio, size.0, size.1);
        let pipeline = gst::parse::launch(&launch)
            .inspect_err(|e| glib::g_warning!("jterm", "GTK video unavailable ({mode:?}): {e}"))
            .ok()?
            .downcast::<gst::Pipeline>()
            .ok()?;
        let app = pipeline.by_name("input")?.downcast::<AppSrc>().ok()?;
        let sink = pipeline.by_name("video")?;
        let paintable: gdk::Paintable = sink.property::<Option<gdk::Paintable>>("paintable")?;
        if std::env::var_os("JTERM_MEDIA_TRACE").is_some_and(|v| v == "1") {
            sink.static_pad("sink")?
                .connect_notify(Some("caps"), |pad, _| {
                    if let Some(caps) = pad.current_caps() {
                        eprintln!("jterm GTK video negotiated {caps}");
                    }
                });
        }
        let weak = canvas.downgrade();
        paintable.connect_invalidate_contents(move |_| {
            if let Some(canvas) = weak.upgrade().filter(|c| c.is_mapped()) {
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
            stopped: stopped.clone(),
            playing: Cell::new(false),
            last,
            size,
        };
        player.pipeline.set_state(gst::State::Ready).ok()?;
        let input = jterm_media::take_stream_input(source)?;
        std::thread::Builder::new()
            .name("jterm-gtk-stream".into())
            .spawn(move || feed(input, app, stopped))
            .ok()?;
        Some(player)
    }

    pub(super) fn resume(&self) {
        if !self.stopped.load(Ordering::Acquire) && !self.playing.replace(true) {
            let _ = self.pipeline.set_state(gst::State::Playing);
        }
    }

    pub(super) fn pause(&self) {
        if !self.stopped.load(Ordering::Acquire) && self.playing.replace(false) {
            let _ = self.pipeline.set_state(gst::State::Paused);
        }
    }

    pub(super) fn draw(&self, snapshot: &gtk4::Snapshot, bounds: &graphene::Rect) {
        snapshot.save();
        snapshot.translate(&graphene::Point::new(bounds.x(), bounds.y()));
        // gtk4paintablesink owns the imported DMA-BUF or shared GL texture
        // and holds decoder surfaces through all outstanding GSK snapshots.
        self.last
            .borrow()
            .as_ref()
            .unwrap_or(&self.paintable)
            .snapshot(snapshot, bounds.width().into(), bounds.height().into());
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
    }
}

fn feed(mut input: jterm_media::StreamInput, app: AppSrc, stopped: Arc<AtomicBool>) {
    let mut active = Instant::now();
    let mut bytes = [0; 32768];
    while !stopped.load(Ordering::Acquire) {
        match input.read(&mut bytes) {
            Ok(0) => break,
            Ok(n) => {
                if app
                    .push_buffer(gst::Buffer::from_slice(bytes[..n].to_vec()))
                    .is_err()
                {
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
    fn native_pipeline_has_explicit_transport_codec_and_memory_type() {
        for mode in [Mode::DmaBuf, Mode::Gl, Mode::System] {
            for av1 in [false, true] {
                let description = mode.launch(av1, false, 320, 240);
                assert!(description.starts_with("appsrc "));
                assert!(description.contains("matroskademux"));
                assert!(description.contains(if av1 { "av1parse" } else { "h264parse" }));
                assert!(!description.contains("audio_0"));
                assert!(description.contains("gtk4paintablesink"));
                assert!(description.contains("width=320,height=240"));
                assert_eq!(description.contains("memory:DMABuf"), mode == Mode::DmaBuf);
                assert_eq!(description.contains("memory:GLMemory"), mode == Mode::Gl);
                if mode == Mode::DmaBuf {
                    assert!(!description.contains("upload"));
                    assert!(!description.contains("convert"));
                    assert!(description.contains(if av1 { "vaav1dec" } else { "vah264dec" }));
                }
                let with_audio = mode.launch(av1, true, 320, 240);
                assert!(with_audio.contains("audio/x-opus"));
                assert!(with_audio.contains("opusdec"));
                assert!(with_audio.contains("autoaudiosink"));
            }
        }
    }
}

#[test]
#[ignore = "requires GTK, JTERM_MEDIA_GTK, gtk4paintablesink, FFmpeg and selected codecs"]
fn native_paintable_keeps_last_valid_frame_on_eos() {
    use jterm_engine::terminal::STREAM_MAGIC;
    use std::{process::Command, sync::Mutex};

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
    assert!(Mode::requested().is_some());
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
    for (file, flag) in [("colors.mp4", 0), ("colors-av1.webm", 2)] {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../jterm_media/tests/data")
            .join(file);
        let encoded = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(fixture)
            .args(if audio {
                &["-c:a", "libopus"][..]
            } else {
                &["-an"]
            })
            .args(["-c:v", "copy", "-f", "matroska", "-live", "1", "pipe:1"])
            .output()
            .unwrap();
        assert!(encoded.status.success());
        let mut header = STREAM_MAGIC.to_vec();
        header.extend_from_slice(&1u64.to_be_bytes());
        header.extend_from_slice(&[0, 0, 0, 0, 0, 32, 0, 24, 10, flag | u8::from(audio)]);
        let raster =
            jterm_media::decode_extended(&header, jterm_media::MAX_MEDIA_PIXELS_BYTES).unwrap();
        let stream = raster.stream().unwrap();
        assert!(stream.push(1, &encoded.stdout));
        assert!(stream.push(2, &[]));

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
        wait(&|| player.stopped.load(Ordering::Acquire));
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
