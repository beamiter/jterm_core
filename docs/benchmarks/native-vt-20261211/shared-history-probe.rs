//! Timed input only. The final scan attests that replay processed the cells.
use jterm_engine::{grid::TerminalCell, terminal::Terminal, Color};
use std::{env, fs, time::Instant};

const ROWS: usize = 40;
const COLS: usize = 120;
const CHUNK: usize = 4096;

fn hash_row<'a>(
    cells: &[TerminalCell],
    cluster: impl Fn(usize) -> Option<&'a str>,
    hash: &mut impl FnMut(u64),
) -> Result<(), &'static str> {
    if cells.len() != COLS {
        return Err("unexpected row width");
    }
    for (col, cell) in cells.iter().enumerate() {
        if cell.flags.wide_continuation() {
            hash(2);
            continue;
        }
        hash(u64::from(cell.flags.wide()));
        if let Some(text) = cluster(col) {
            hash(text.chars().count() as u64);
            for scalar in text.chars() {
                hash(u64::from(scalar));
            }
        } else {
            hash(1);
            hash(u64::from(if cell.character == '\0' {
                ' '
            } else {
                cell.character
            }));
        }
        hash(u64::from(cell.flags.bold()));
        hash(match cell.foreground {
            Color::Default => 0,
            Color::Rgb(r, g, b) => 1 + u64::from(u32::from_be_bytes([0, r, g, b])),
            _ => return Err("unexpected foreground color"),
        });
    }
    Ok(())
}


use jterm_engine::retained_history::process_history_usage;
use std::{sync::Barrier, thread};

fn main() {
    let args: Vec<_> = env::args().collect();
    assert_eq!(args.len(), 5);
    let payload = fs::read(&args[1]).unwrap();
    let repeats: usize = args[2].parse().unwrap();
    let threads: usize = args[3].parse().unwrap();
    let history_rows: usize = args[4].parse().unwrap();
    let ready = Barrier::new(threads);
    let finished = Barrier::new(threads);
    let mut measurements = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| scope.spawn(|| {
                let mut terminal = Terminal::new(ROWS, COLS).unwrap();
                terminal.enable_grapheme_clusters();
                terminal.set_history_row_limit(1024);
                ready.wait();
                let start = Instant::now();
                for _ in 0..repeats {
                    for part in payload.chunks(CHUNK) {
                        assert!(terminal.feed(part).unwrap().is_empty());
                    }
                }
                let nanos = start.elapsed().as_nanos();
                finished.wait();
                assert_eq!(terminal.history_rows(), history_rows);
                assert_eq!(terminal.unsupported_count(), 0);
                let retained = terminal.history_retained_bytes();
                let cursor = terminal.frame().unwrap().cursor();
                assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (39, 0, false));
                let mut checksum = 14695981039346656037u64;
                let mut hash = |value: u64| checksum = (checksum ^ value).wrapping_mul(1099511628211);
                for first in (0..history_rows).step_by(ROWS) {
                    let count = ROWS.min(history_rows - first);
                    let page = terminal.history_page(first, count).unwrap();
                    for row in 0..count {
                        let cells = &page.row(row).unwrap().cells;
                        hash_row(cells, |col| page.cluster_text(row, col), &mut hash).unwrap();
                    }
                }
                (nanos, checksum, retained)
            }))
            .collect();
        workers.into_iter().map(|worker| worker.join().unwrap()).collect::<Vec<_>>()
    });
    measurements.sort_unstable();
    let (nanos, checksum, retained) = measurements.last().copied().unwrap();
    assert!(measurements.iter().all(|item| (item.1, item.2) == (checksum, retained)));
    let usage = process_history_usage();
    assert_eq!(usage.retained_bytes, 0);
    assert!(usage.peak_retained_bytes <= usage.capacity_bytes);
    println!("{nanos},{checksum:016x},{retained}");
}
