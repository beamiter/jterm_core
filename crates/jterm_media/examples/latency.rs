//! Measure initial feed, frame readiness and frame cadence in the same
//! headless VT for an OSC File or a sequence of JTS packets on stdin.
//! The clock starts on the first byte; it excludes sender startup and GUI work.
use jterm_media::{enable_graphics, sample_stream, Terminal};
use std::{
    io::{self, Read},
    sync::mpsc,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut term = Terminal::new(30, 120)?;
    enable_graphics(&mut term, (8, 16));
    let (send, receive) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut chunk = vec![0; 8192];
            let Ok(n) = input.read(&mut chunk) else { break };
            chunk.truncate(n);
            if n == 0 || send.send(chunk).is_err() {
                break;
            }
        }
    });
    let mut raster = None;
    let mut feed = Duration::ZERO;
    let mut longest = Duration::ZERO;
    let mut next = Some(Duration::ZERO);
    let mut first = None;
    let mut last = 0;
    let mut shown = 0;
    let mut start = None;
    let mut changes = Vec::new();
    let mut previous = None;
    let mut eof = false;
    let mut bytes = 0;
    let mut active = Instant::now();
    loop {
        let wait = next
            .unwrap_or(Duration::from_millis(3))
            .min(Duration::from_millis(5));
        if eof {
            std::thread::sleep(wait);
        } else {
            match receive.recv_timeout(wait) {
                Ok(chunk) => {
                    let now = Instant::now();
                    start.get_or_insert(now);
                    active = now;
                    bytes += chunk.len();
                    term.feed(&chunk)?;
                    let duration = now.elapsed();
                    feed += duration;
                    longest = longest.max(duration);
                    if raster.is_none() {
                        raster = term
                            .frame()?
                            .inline_images(0)
                            .find_map(|(_, image, _)| image.shared_raster());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => eof = true,
                Err(_) => {}
            }
        }
        if active.elapsed() > Duration::from_secs(15) {
            return Err("stalled input or decoder".into());
        }
        let Some(image) = &raster else {
            if eof {
                return Err("no raster".into());
            }
            next = Some(Duration::from_millis(2));
            continue;
        };
        let now = Instant::now();
        let (index, pixel) = if let Some(frame) = sample_stream(image, now, true) {
            next = frame.next_in;
            (frame.index, [frame.rgba[0], frame.rgba[2]])
        } else {
            let frame =
                image.sample(first.map_or(Duration::ZERO, |at| now.saturating_duration_since(at)));
            next = frame.next_in;
            (frame.index + 1, [frame.rgba[0], frame.rgba[2]])
        };
        if index > last {
            active = now;
            last = index;
            shown += 1;
            let origin = *first.get_or_insert(now);
            let red = pixel[0] > pixel[1];
            if previous != Some(red) {
                if changes.len() < 512 {
                    changes.push(now.duration_since(origin).as_millis());
                }
                previous = Some(red);
            }
        }
        if eof && next.is_none() {
            let ready = first
                .ok_or("decoder ended without a frame")?
                .duration_since(start.unwrap());
            println!("{{\"stream\":{},\"input_bytes\":{},\"charged_bytes\":{},\"feed_us\":{},\"max_feed_us\":{},\"first_us\":{},\"frames\":{},\"shown\":{},\"changes_ms\":{:?}}}",
                image.is_stream(), bytes, image.retained_bytes(), feed.as_micros(), longest.as_micros(),
                ready.as_micros(), last, shown, changes);
            return Ok(());
        }
    }
}
