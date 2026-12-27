//! Compare terminal feed, capture and delta costs on fixed public workloads.

use jterm_engine::frame::Limits;
use jterm_engine::terminal::Terminal;
use std::{hint::black_box, sync::Arc, time::Instant};

const WARMUP: usize = 48;
const SAMPLES: usize = 400;

fn terminal(rows: usize, cols: usize) -> Terminal {
    let mut terminal = Terminal::new(rows, cols).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    for row in 1..=rows {
        terminal
            .feed(format!("\x1b[{row};1H\x1b[4;58;5;33mpublic text e\u{301} 界\x1b[0m").as_bytes())
            .unwrap();
    }
    terminal
}

fn measure(
    rows: usize,
    cols: usize,
    name: &str,
    inputs: [&[u8]; 2],
    expected: Option<Option<usize>>,
    smoke: bool,
) {
    let mut terminal = terminal(rows, cols);
    let mut previous = terminal.frame().unwrap();
    let samples = if smoke { 4 } else { SAMPLES };
    for index in 0..(WARMUP + samples) {
        let input = inputs[index % inputs.len()];
        let start = Instant::now();
        black_box(terminal.feed(black_box(input)).unwrap());
        let fed = Instant::now();
        let frame = black_box(terminal.frame().unwrap());
        let captured = Instant::now();
        let same_stream = frame.stamp().epoch == previous.stamp().epoch
            && frame.stamp().layout == previous.stamp().layout
            && frame.stamp().screen == previous.stamp().screen;
        let full_frame = !same_stream;
        let delta = (same_stream && frame.stamp() != previous.stamp())
            .then(|| black_box(previous.delta_to(&frame).unwrap()));
        let changed_rows = delta.as_ref().map(|delta| delta.rows.len());
        let delta_done = Instant::now();
        if let Some(expected) = expected {
            assert_eq!(changed_rows, expected, "{name}");
        }
        if let Some(delta) = &delta {
            let applied = previous
                .apply(
                    delta,
                    Limits {
                        max_rows: rows,
                        max_cols: cols,
                        max_cells: rows * cols,
                    },
                )
                .unwrap();
            assert!(
                applied == frame,
                "delta reconstruction disagrees with full frame: {name}"
            );
        } else if same_stream {
            assert!(
                previous == frame,
                "unchanged revision changed frame: {name}"
            );
        }
        // Count immutable cell storage retained across any row relocation.
        // These observations are outside all three measured intervals.
        let shared_rows = frame
            .rows()
            .iter()
            .filter(|row| {
                previous
                    .rows()
                    .iter()
                    .any(|before| Arc::ptr_eq(&row.cells, &before.cells))
            })
            .count();
        if index >= WARMUP {
            println!(
                "{rows},{cols},{name},{},{},{},{},{},{},{},{}",
                index - WARMUP,
                (fed - start).as_nanos(),
                (captured - fed).as_nanos(),
                (delta_done - captured).as_nanos(),
                changed_rows.map_or(-1, |count| count as i32),
                shared_rows,
                frame.retained_delivery_bytes(),
                u8::from(full_frame),
            );
        }
        previous = frame;
    }
}

fn main() {
    let smoke = std::env::args().any(|arg| arg == "--smoke");
    let scrolling_log = std::env::args().any(|arg| arg == "--scroll-log");
    println!("rows,cols,scenario,sample,feed_ns,capture_ns,delta_ns,changed_rows,shared_rows,retained_delivery_bytes,full_frame");
    for (rows, cols) in [(40, 120), (128, 256)] {
        if scrolling_log {
            // Every scroll inserts new text. Consecutive lines differ in
            // both content and, for the colored variants, decoration.
            for (name, seq) in [
                ("log_full", ["\x1b[999;1H\r\nfoo", "\x1b[999;1H\r\nbar"]),
                (
                    "log_region",
                    ["\x1b[3;8r\x1b[8;1H\nfoo", "\x1b[3;8r\x1b[8;1H\nbar"],
                ),
                (
                    "log_colored",
                    [
                        "\x1b[999;1H\r\n\x1b[4;58;5;33mfoo\x1b[0m",
                        "\x1b[999;1H\r\n\x1b[4;58;5;31mbar\x1b[0m",
                    ],
                ),
                (
                    "log_color_region",
                    [
                        "\x1b[3;8r\x1b[8;1H\n\x1b[4;58;5;33mfoo\x1b[0m",
                        "\x1b[3;8r\x1b[8;1H\n\x1b[4;58;5;31mbar\x1b[0m",
                    ],
                ),
            ] {
                measure(
                    rows,
                    cols,
                    name,
                    [seq[0].as_bytes(), seq[1].as_bytes()],
                    None,
                    smoke,
                );
            }
            continue;
        }
        measure(rows, cols, "query_only", [b"\x1b[6n"; 2], Some(None), smoke);
        measure(
            rows,
            cols,
            "cursor_only",
            [b"\x1b[1;1H", b"\x1b[1;2H"],
            Some(Some(0)),
            smoke,
        );
        measure(
            rows,
            cols,
            "single_row",
            [b"\x1b[3;9Hx", b"\x1b[3;9Hy"],
            Some(Some(1)),
            smoke,
        );
        measure(
            rows,
            cols,
            "full_scroll",
            [b"\x1b[999;1H\r\n"; 2],
            None,
            smoke,
        );
        measure(
            rows,
            cols,
            "region_scroll",
            [b"\x1b[3;8r\x1b[8;1H\n"; 2],
            None,
            smoke,
        );
        measure(
            rows,
            cols,
            "palette",
            [b"\x1b]4;1;#ff0000\x07", b"\x1b]4;1;#ee0000\x07"],
            None,
            smoke,
        );
        measure(
            rows,
            cols,
            "hyperlink",
            [
                b"\x1b[3;9H\x1b]8;;https://example.org/a\x07x\x1b]8;;\x07",
                b"\x1b[3;9H\x1b]8;;https://example.org/b\x07x\x1b]8;;\x07",
            ],
            None,
            smoke,
        );
        measure(
            rows,
            cols,
            "grapheme",
            [
                "\x1b[3;9He\u{301}".as_bytes(),
                "\x1b[3;9He\u{308}".as_bytes(),
            ],
            None,
            smoke,
        );
        measure(
            rows,
            cols,
            "alternate",
            [b"\x1b[?1049h", b"\x1b[?1049l"],
            None,
            smoke,
        );
    }
}
