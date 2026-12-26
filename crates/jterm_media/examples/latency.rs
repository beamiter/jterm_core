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
    // Simulate a late compositor without stopping VT input or the media
    // workers. Values are opt-in and affect only this benchmark executable.
    let delay = |name| {
        std::env::var(name)
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.min(9000)))
            .unwrap_or_default()
    };
    let startup = delay("JTERM_BENCH_STARTUP_MS");
    let stall = delay("JTERM_BENCH_STALL_MS");
    let trace = std::env::var_os("JTERM_BENCH_TRACE").is_some();
    let mut timeline = Vec::new();
    let mut claimed = None;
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
    let mut first: Option<Instant> = None;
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
        // Before the first envelope there is no decoder and no input
        // progress to measure. Keep the sender's cold start separate.
        let idle = active.elapsed();
        if start.is_none() {
            if idle > Duration::from_secs(60) {
                return Err("no input from sender after 60 seconds".into());
            }
        } else if idle > Duration::from_secs(15) {
            return Err(format!("stalled after {bytes} bytes, frame {last}, eof={eof}").into());
        }
        let Some(image) = &raster else {
            if eof {
                return Err("no raster".into());
            }
            next = Some(Duration::from_millis(2));
            continue;
        };
        let now = Instant::now();
        if let Some(claim) = claimed {
            let during_startup = first.is_none() && now.duration_since(claim) < startup;
            let stalled = first.is_some_and(|at| {
                let elapsed = now.duration_since(at);
                elapsed >= Duration::from_secs(2) && elapsed < Duration::from_secs(2) + stall
            });
            if during_startup || stalled {
                next = Some(Duration::from_millis(5));
                continue;
            }
        } else {
            claimed = Some(now);
        }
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
            if trace && timeline.len() < 32768 {
                timeline.push((index, now.duration_since(start.unwrap()).as_micros()));
            }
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
            let trace_json = if trace {
                let samples = timeline
                    .iter()
                    .map(|(i, us)| format!("[{i},{us}]"))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(",\"samples\":[{samples}]")
            } else {
                String::new()
            };
            let ingress_json = if let Some(stats) = jterm_media::stream_ingress_stats(image) {
                let unread = match stats.overflow_unread {
                    Some([video, audio]) => format!("[{video},{audio}]"),
                    None => "null".to_owned(),
                };
                format!(
                    r#","stream_ingress":{{"high_water_bytes":{},"capacity_bytes":{},"overflow_unread":{unread},"rejected":{}}}"#,
                    stats.high_water_bytes, stats.capacity_bytes, stats.rejected
                )
            } else {
                String::new()
            };
            let audio_json = match jterm_media::stream_audio_frames(image) {
                Some((source, output)) => format!(
                    r#","audio_frames":{{"source":{source},"output":{output},"rate":48000}}"#
                ),
                None => String::new(),
            };
            println!("{{\"stream\":{},\"input_bytes\":{},\"charged_bytes\":{},\"feed_us\":{},\"max_feed_us\":{},\"first_us\":{},\"frames\":{},\"shown\":{},\"changes_ms\":{:?}{trace_json}{ingress_json}{audio_json}}}",
                image.is_stream(), bytes, image.retained_bytes(), feed.as_micros(), longest.as_micros(),
                ready.as_micros(), last, shown, changes);
            return Ok(());
        }
    }
}
