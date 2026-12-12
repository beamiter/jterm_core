//! Measure a client reading the visible screen or exporting retained text
//! while the terminal receives 4096-byte packets. The witness mode checks
//! the public frame against visible text at every packet boundary.
#[path = "../../crates/jterm_engine/examples/support/operation_clock.rs"]
mod operation_clock;
use jterm_engine::{
    frame::{CellFrame, Limits},
    terminal::Terminal,
};
use operation_clock::OperationClock;
use std::{
    env, fs,
    hint::black_box,
    io::{self, Write},
    time::Instant,
};

fn record(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(&(bytes.len() as u64).to_le_bytes())?;
    out.write_all(bytes)
}

fn project(t: &Terminal, out: &mut impl Write) -> io::Result<()> {
    let visible = t.visible_text();
    let mut retained = Vec::new();
    t.write_retained_text(&mut retained)?;
    record(out, visible.as_bytes())?;
    record(out, &retained)?;
    out.write_all(&(t.history_retained_bytes() as u64).to_le_bytes())?;
    Ok(())
}

fn check_frame(t: &Terminal, previous: Option<&CellFrame>, next: &CellFrame) {
    let mut expected = String::new();
    for (row, line) in next.rows().iter().enumerate() {
        if row != 0 {
            expected.push('\n');
        }
        for (column, cell) in line.cells.iter().enumerate() {
            if let Some(text) = next.cluster_text(row, column) {
                expected.push_str(text);
            } else {
                expected.push(cell.character);
            }
        }
    }
    assert_eq!(expected, t.visible_text());
    if let Some(old) = previous {
        if old.stamp() == next.stamp() {
            assert_eq!(*old, *next);
        } else {
            let delta = old.delta_to(next).unwrap();
            let limits = Limits {
                max_rows: 40,
                max_cols: 120,
                max_cells: 4800,
            };
            assert_eq!(old.apply(&delta, limits).unwrap(), *next);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        return Err("usage: observe INPUT REPEATS MODE STRIDE".into());
    }
    let data = fs::read(&args[1])?;
    let repeats = args[2].parse::<usize>()?;
    let mode = args[3].as_str();
    let stride = args[4].parse::<usize>()?;
    if data.is_empty()
        || repeats == 0
        || stride == 0
        || !matches!(mode, "witness" | "visible" | "export" | "delta" | "feed")
    {
        return Err("invalid observation arguments".into());
    }
    if mode == "witness" && stride != 1 {
        return Err("witness requires stride 1".into());
    }
    let mut terminal = Terminal::new(40, 120)?;
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(360);
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut previous: Option<CellFrame> = None;
    let mut export = Vec::new();
    let mut packets = 0;
    let mut total = 0;
    let mut samples = Vec::with_capacity((data.len().div_ceil(4096) * repeats) / stride);
    let start = OperationClock::start();
    for _ in 0..repeats {
        for packet in data.chunks(4096) {
            if !terminal.feed(packet)?.is_empty() {
                return Err("unexpected reply".into());
            }
            packets += 1;
            if mode == "feed" || packets % stride != 0 {
                continue;
            }
            let mark = Instant::now();
            match mode {
                "visible" => total += black_box(terminal.visible_text()).len(),
                "export" => {
                    export.clear();
                    terminal.write_retained_text(&mut export)?;
                    total += black_box(&export).len();
                }
                "delta" => {
                    let current = black_box(terminal.frame()?);
                    if let Some(old) = previous
                        .as_ref()
                        .filter(|old| old.stamp() != current.stamp())
                    {
                        total += black_box(old.delta_to(&current).unwrap()).rows.len();
                    }
                    previous = Some(current);
                }
                "witness" => {
                    let current = terminal.frame()?;
                    check_frame(&terminal, previous.as_ref(), &current);
                    project(&terminal, &mut out)?;
                    previous = Some(current);
                    continue;
                }
                _ => unreachable!(),
            }
            samples.push(mark.elapsed().as_nanos());
        }
    }
    let (wall, cpu) = start.finish();
    if terminal.unsupported_count() != 0 {
        return Err("unsupported terminal event".into());
    }
    if mode != "witness" {
        if mode != "feed" && samples.is_empty() {
            return Err("no observations".into());
        }
        samples.sort_unstable();
        let percentile = |n: usize| {
            samples
                .get((samples.len() * n).div_ceil(100).saturating_sub(1))
                .copied()
                .unwrap_or(0)
        };
        writeln!(
            out,
            "M {wall} {cpu} {packets} {} {} {} {total}",
            samples.len(),
            percentile(50),
            percentile(95)
        )?;
        project(&terminal, &mut out)?;
    }
    out.flush()?;
    Ok(())
}
