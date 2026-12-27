use jterm_engine::{frame::Limits, terminal::Terminal};
use std::{
    fs,
    hint::black_box,
    io::{self, Write},
    path::Path,
    time::Instant,
};
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verify = args[0] == "verify";
    let chunk: usize = args[1].parse().unwrap();
    let rows: usize = args[2].parse().unwrap();
    let cols: usize = args[3].parse().unwrap();
    let limits = Limits {
        max_rows: rows,
        max_cols: cols,
        max_cells: rows * cols,
    };
    let out = io::stdout();
    let mut out = out.lock();
    for name in &args[4..] {
        let bytes = fs::read(name).unwrap();
        let label = Path::new(name).file_name().unwrap().to_str().unwrap();
        let mut t = Terminal::new(rows, cols).unwrap();
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        t.enable_device_answers();
        t.enable_window_updates();
        t.enable_primary_reflow();
        let mut previous = t.frame().unwrap();
        let mut receiver = previous.clone();
        let held = previous.clone();
        let held_before = verify.then(|| format!("{held:?}"));
        for (i, input) in bytes.chunks(chunk).enumerate() {
            let start = Instant::now();
            let raw = black_box(t.feed(black_box(input)).unwrap());
            let fed = Instant::now();
            let frame = black_box(t.frame().unwrap());
            let captured = Instant::now();
            let a = previous.stamp();
            let b = frame.stamp();
            let same = a.epoch == b.epoch && a.layout == b.layout && a.screen == b.screen;
            let delta = (same && a != b).then(|| black_box(previous.delta_to(&frame).unwrap()));
            let delta_done = Instant::now();
            let patches = delta.as_ref().map_or(0, |d| d.rows.len());
            if let Some(d) = &delta {
                receiver = black_box(receiver.apply(d, limits).unwrap());
            } else if !same {
                receiver = frame.clone();
            }
            let applied = Instant::now();
            assert!(receiver == frame, "reconstruction {label} {i}");
            if verify {
                let raw_text = raw.iter().map(|x| format!("{x:02x}")).collect::<String>();
                writeln!(
                    out,
                    "{label} {i} {patches} {} {} {} {raw_text} {frame:?}",
                    frame.retained_delivery_bytes(),
                    t.history_rows(),
                    t.unsupported_count()
                )
                .unwrap();
            } else {
                writeln!(
                    out,
                    "{label},{i},{},{},{},{},{patches},{}",
                    (fed - start).as_nanos(),
                    (captured - fed).as_nanos(),
                    (delta_done - captured).as_nanos(),
                    (applied - delta_done).as_nanos(),
                    frame.retained_delivery_bytes()
                )
                .unwrap();
            }
            previous = frame;
        }
        if verify {
            assert_eq!(held_before.unwrap(), format!("{held:?}"));
            let mut text = Vec::new();
            t.write_retained_text(&mut text).unwrap();
            writeln!(out, "{label} retained {text:?}").unwrap();
        }
    }
}
