//! Report deadline-to-after-paint latency without forcing a texture download.
//! The measurement includes the compositor-facing GDK frame clock, not scanout.
use super::*;
use std::num::NonZeroU32;

const FRAMES: usize = 120;
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 60);

#[test]
fn sample_lead_is_bounded_by_refresh_and_prediction() {
    let micros = |interval, predicted| Canvas::sample_lead(interval, predicted, 10_000).as_micros();
    assert_eq!(micros(16_667, 0), 8_000);
    assert_eq!(micros(8_334, 30_000), 4_167);
    assert_eq!(micros(16_667, 12_500), 2_500);
    assert_eq!(micros(16_667, 9_999), 0);
    assert_eq!(micros(0, 0), 0);
    assert_eq!(micros(-1, 20_000), 0);
}

fn ramp(_: &[u8], _: usize) -> Option<InlineRaster> {
    let frames = (0..FRAMES)
        .map(|i| ([i as u8, 0, 0, 255].repeat(96 * 64), PERIOD))
        .collect();
    InlineRaster::from_frames(96, 64, frames, NonZeroU32::new(1))
}

#[test]
#[ignore = "requires a GTK display and a fresh process"]
fn media_after_paint_latency() {
    gtk4::init().unwrap();
    let overlay = gtk4::Overlay::new();
    let mut images = InlineImages::attach(&overlay);
    let window = gtk4::Window::builder()
        .default_width(240)
        .default_height(180)
        .child(&overlay)
        .build();
    window.present();
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !overlay.is_mapped() || overlay.width() == 0 {
        assert!(Instant::now() < deadline, "mapping failed");
        context.iteration(false);
    }
    let mut terminal = Terminal::new(10, 25).unwrap();
    terminal.enable_inline_media((8, 16), ramp);
    terminal.feed(b"\x1b]1337;File=inline=1:AA==\x07").unwrap();
    images.present(&terminal.frame().unwrap(), None, || (0, 0, 8, 16));
    let paint = images.canvas.imp().playback.borrow()[0].clone();
    let records = Rc::new(RefCell::new(Vec::<(usize, i64)>::new()));
    let clock = overlay.frame_clock().unwrap();
    let handler = clock.connect_after_paint({
        let records = records.clone();
        move |_| {
            let i = paint.index.get();
            if i > 0 && records.borrow().last().is_none_or(|(n, _)| i != *n) {
                let due = paint.origin.get().unwrap() + PERIOD * i as u32;
                let painted = Instant::now();
                let error = if painted >= due {
                    painted.duration_since(due).as_micros() as i64
                } else {
                    -(due.duration_since(painted).as_micros() as i64)
                };
                records.borrow_mut().push((i, error));
            }
        }
    });
    while records.borrow().last().is_none_or(|(i, _)| *i + 1 < FRAMES) {
        assert!(Instant::now() < deadline, "last frame did not paint");
        context.iteration(false);
        std::thread::sleep(Duration::from_micros(100));
    }
    clock.disconnect(handler);
    assert!(!images.animation_scheduled());
    let records = records.borrow();
    assert!(records.windows(2).all(|p| p[0].0 < p[1].0));
    let mut delays: Vec<_> = records.iter().map(|(_, d)| (*d).max(0)).collect();
    delays.sort_unstable();
    let samples = delays.len();
    let mut errors: Vec<_> = records.iter().map(|(_, d)| d.unsigned_abs()).collect();
    errors.sort_unstable();
    let early = records.iter().filter(|(_, d)| *d < 0).count();
    let max_lead = records.iter().map(|(_, d)| (-d).max(0)).max().unwrap();
    assert!(max_lead <= 8_000);
    println!(
        "after-paint samples={samples} skipped={} median_us={} p95_us={} max_us={}",
        FRAMES - 1 - samples,
        delays[samples / 2],
        delays[(samples * 95).div_ceil(100) - 1],
        delays[samples - 1]
    );
    println!(
        "absolute-error median_us={} p95_us={} early={} max_lead_us={}",
        errors[samples / 2],
        errors[(samples * 95).div_ceil(100) - 1],
        early,
        max_lead,
    );
    window.close();
}

#[test]
fn stream_gbytes_keep_exact_original_frame_without_copying() {
    let rgba = Arc::new(vec![12, 23, 44, 255]);
    let owner = Arc::downgrade(&rgba);
    let pointer = rgba.as_slice().as_ptr();
    let bytes = glib::Bytes::from_owned(SharedFrame(rgba));
    assert_eq!(bytes.as_ref().as_ptr(), pointer);
    assert_eq!(bytes.as_ref(), &[12, 23, 44, 255]);
    assert_eq!(owner.strong_count(), 1);
    drop(bytes);
    assert_eq!(owner.strong_count(), 0);
}
