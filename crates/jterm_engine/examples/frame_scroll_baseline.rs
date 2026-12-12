//! Snapshot and one-row scroll costs for repeated and changing terminal rows.
//! Wall times exclude parsing, delta application and all correctness checks.

use jterm_engine::{
    frame::{CellFrame, Limits},
    terminal::Terminal,
};
use std::{collections::HashSet, fmt::Write, hint::black_box, time::Instant};

const TASKS: &[&str] = &[
    "blank",
    "short",
    "identical",
    "tail",
    "head",
    "middle",
    "clusters",
    "groups",
    "scatter",
    "status",
    "colors",
    "burst",
];
const WARMUP: usize = 4;

fn terminal(rows: usize, cols: usize) -> Terminal {
    let mut t = Terminal::new(rows, cols).unwrap();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    t
}

fn seed(rows: usize, cols: usize, task: &str, phase: usize) -> String {
    let mut packet = String::new();
    let ch = if phase == 0 { "x" } else { "y" };
    if task == "burst" {
        return format!(
            "\x1b[{rows};1H{}",
            format!("\x1b[36m{ch} processed 界 e\u{301}\x1b[m\r\n").repeat(rows)
        );
    }
    for row in 0..rows {
        write!(packet, "\x1b[{};1H", row + 1).unwrap();
        let id = row + phase * rows;
        match task {
            "blank" => {}
            "short" => write!(packet, "{ch}\x1b[4;58;5;33mpublic text e\u{301} 界\x1b[0m").unwrap(),
            "identical" => packet.push_str(&ch.repeat(cols - 1)),
            "tail" => write!(packet, "{}{id:03}", ".".repeat(cols - 3)).unwrap(),
            "head" => write!(packet, "{id:03}{}", ".".repeat(cols - 3)).unwrap(),
            "middle" => write!(
                packet,
                "{}{id:03}{}",
                ".".repeat(cols / 2),
                ".".repeat(cols / 2 - 3)
            )
            .unwrap(),
            "clusters" => {
                let mark = if (row + phase) % 2 == 0 {
                    '\u{301}'
                } else {
                    '\u{300}'
                };
                write!(
                    packet,
                    "\x1b[4;58;5;{}mdata e{mark} e\u{300}\x1b[0m",
                    id % 7
                )
                .unwrap();
            }
            "groups" => write!(packet, "block {:03} {}", id / 4, ".".repeat(cols / 2)).unwrap(),
            "scatter" => {
                let at = (cols * 7 / 13 + row * 13) % (cols - 4);
                write!(
                    packet,
                    "{}{id:03}{}",
                    ".".repeat(at),
                    ".".repeat(cols - 3 - at)
                )
                .unwrap();
            }
            "status" => write!(
                packet,
                "service {id:03} OK, request received {}",
                ".".repeat(cols - 38)
            )
            .unwrap(),
            "colors" => write!(
                packet,
                "{}\x1b[38;2;34;56;{id}mready\x1b[m",
                ".".repeat(cols - 6)
            )
            .unwrap(),
            _ => unreachable!(),
        }
    }
    packet
}

fn distinct_storage(frame: &CellFrame) -> usize {
    frame
        .rows()
        .iter()
        .map(|row| row.cells.as_ptr())
        .collect::<HashSet<_>>()
        .len()
}

fn check_scroll(before: &CellFrame, after: &CellFrame, limits: Limits) {
    let n = before.rows().len() - 1;
    assert_eq!(&before.rows()[1..], &after.rows()[..n]);
    for i in 0..n {
        assert_eq!(
            before.underline_color_runs(i + 1),
            after.underline_color_runs(i)
        );
        for col in 0..limits.max_cols {
            assert_eq!(before.cluster_text(i + 1, col), after.cluster_text(i, col));
        }
    }
}

fn measure(rows: usize, cols: usize, mode: &str, task: &str, samples: usize) {
    let limits = Limits {
        max_rows: rows,
        max_cols: cols,
        max_cells: rows * cols,
    };
    let packets = [seed(rows, cols, task, 0), seed(rows, cols, task, 1)];
    let mut t = terminal(rows, cols);
    for trial in 0..WARMUP + samples {
        if mode != "live" && trial != 0 {
            t = terminal(rows, cols);
        }
        let base = (mode != "fresh").then(|| t.frame().unwrap());
        t.feed(packets[trial % 2].as_bytes()).unwrap();
        let start = Instant::now();
        let before = black_box(t.frame().unwrap());
        let capture = start.elapsed().as_nanos();

        t.feed(b"\r\n").unwrap();
        let start = Instant::now();
        let after = black_box(t.frame().unwrap());
        let captured = Instant::now();
        let delta = black_box(before.delta_to(&after).unwrap());
        let done = Instant::now();

        assert_eq!(t.unsupported_count(), 0);
        assert_eq!(before.apply(&delta, limits).unwrap(), after);
        check_scroll(&before, &after, limits);
        if let Some(base) = &base {
            if base.stamp() != before.stamp() {
                let update = base.delta_to(&before).unwrap();
                assert_eq!(base.apply(&update, limits).unwrap(), before);
            } else {
                assert_eq!(*base, before);
            }
        }
        if trial >= WARMUP {
            println!(
                "{rows},{cols},{mode},{task},{},{capture},{},{},{},{},{}",
                trial - WARMUP,
                (captured - start).as_nanos(),
                (done - captured).as_nanos(),
                distinct_storage(&before),
                delta.rows.len(),
                before.retained_delivery_bytes()
            );
        }
    }
}

fn main() {
    let smoke = std::env::args().any(|s| s == "--smoke");
    let samples = if smoke { 2 } else { 24 };
    println!("rows,cols,mode,task,sample,capture_ns,scroll_ns,delta_ns,distinct_cell_buffers,delta_rows,retained_bytes");
    for (rows, cols) in [(40, 120), (128, 256)] {
        for mode in ["fresh", "updated", "live"] {
            for task in TASKS {
                measure(rows, cols, mode, task, samples);
            }
        }
    }
}
