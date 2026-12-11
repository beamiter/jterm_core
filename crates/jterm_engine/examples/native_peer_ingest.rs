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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 4 {
        return Err("usage: native_peer_ingest PAYLOAD REPEATS EXPECTED_HISTORY_ROWS".into());
    }
    let payload = fs::read(&args[1])?;
    let repeats: usize = args[2].parse()?;
    let history_rows: usize = args[3].parse()?;
    if payload.is_empty() || repeats == 0 || history_rows > 1024 {
        return Err("invalid input length, repeat count or history count".into());
    }
    let mut terminal = Terminal::new(ROWS, COLS)?;
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(if history_rows == 0 { 0 } else { 1024 });

    let start = Instant::now();
    for _ in 0..repeats {
        for part in payload.chunks(CHUNK) {
            terminal.feed(part)?;
        }
    }
    let nanos = start.elapsed().as_nanos();
    let status = fs::read_to_string("/proc/self/status")?;
    let peak_rss_kib: usize = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.split_whitespace().next())
        .ok_or("missing VmHWM")?
        .parse()?;

    if terminal.unsupported_count() != 0 || terminal.history_rows() != history_rows {
        return Err("unexpected unsupported sequence or retained history".into());
    }
    let frame = terminal.frame()?;
    let cursor = frame.cursor();
    let mut checksum = 14695981039346656037u64;
    let mut hash = |value: u64| checksum = (checksum ^ value).wrapping_mul(1099511628211);
    let mut remaining = history_rows;
    while remaining != 0 {
        let count = ROWS.min(remaining);
        remaining -= count;
        let page = terminal.history_page(remaining, count)?;
        for row in 0..count {
            let cells = &page.row(row).ok_or("missing retained row")?.cells;
            hash_row(cells, |col| page.cluster_text(row, col), &mut hash)?;
        }
    }
    for (row, line) in frame.rows().iter().enumerate() {
        hash_row(&line.cells, |col| frame.cluster_text(row, col), &mut hash)?;
    }
    println!(
        "{nanos},{},{},{},{checksum:016x},{peak_rss_kib}",
        cursor.row,
        cursor.col,
        u8::from(cursor.pending_wrap),
    );
    Ok(())
}
