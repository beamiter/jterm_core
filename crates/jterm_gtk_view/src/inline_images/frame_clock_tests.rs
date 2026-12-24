//! Report deadline-to-after-paint latency without forcing a texture download.
//! The measurement includes the compositor-facing GDK frame clock, not scanout.
use super::*;
use std::num::NonZeroU32;

const FRAMES: usize = 120;
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 60);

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
    let records = Rc::new(RefCell::new(Vec::<(usize, Duration)>::new()));
    let clock = overlay.frame_clock().unwrap();
    let handler = clock.connect_after_paint({
        let records = records.clone();
        move |_| {
            let i = paint.index.get();
            if i > 0 && records.borrow().last().is_none_or(|(n, _)| i != *n) {
                let due = paint.origin.get().unwrap() + PERIOD * i as u32;
                records.borrow_mut().push((i, due.elapsed()));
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
    let mut delays: Vec<_> = records.iter().map(|(_, d)| d.as_micros()).collect();
    delays.sort_unstable();
    let samples = delays.len();
    println!(
        "after-paint samples={samples} skipped={} median_us={} p95_us={} max_us={}",
        FRAMES - 1 - samples,
        delays[samples / 2],
        delays[(samples * 95).div_ceil(100) - 1],
        delays[samples - 1]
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
