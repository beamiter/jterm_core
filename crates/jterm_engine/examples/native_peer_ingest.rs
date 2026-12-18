//! Timed input only. The final scan attests that replay processed the cells.
use jterm_engine::{grid::TerminalCell, terminal::Terminal, Color};
use std::{
    env, fs,
    io::{self, Write},
    time::Instant,
};

const ROWS: usize = 40;
const COLS: usize = 120;
const CHUNK: usize = 4096;

fn hash_row<'a>(
    cells: &[TerminalCell],
    cluster: impl Fn(usize) -> Option<&'a str>,
    hash: &mut impl FnMut(u64),
    rendition: bool,
) -> Result<(), &'static str> {
    if cells.len() != COLS {
        return Err("unexpected row width");
    }
    for (col, cell) in cells.iter().enumerate() {
        if cell.flags.wide_continuation() {
            hash(2);
            if rendition {
                hash_rendition(cell, hash);
            }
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
        if rendition {
            hash_rendition(cell, hash);
            continue;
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

fn color_value(color: Color) -> u64 {
    let palette = [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::White,
        Color::BrightBlack,
        Color::BrightRed,
        Color::BrightGreen,
        Color::BrightYellow,
        Color::BrightBlue,
        Color::BrightMagenta,
        Color::BrightCyan,
        Color::BrightWhite,
    ];
    match color {
        Color::Default => 0,
        Color::Rgb(r, g, b) => 257 + u64::from(u32::from_be_bytes([0, r, g, b])),
        Color::Indexed(index) => 1 + u64::from(index),
        color => 1 + palette.iter().position(|entry| *entry == color).unwrap() as u64,
    }
}

fn hash_rendition(cell: &TerminalCell, hash: &mut impl FnMut(u64)) {
    for flag in [
        cell.flags.bold(),
        cell.flags.italic(),
        cell.flags.dim(),
        cell.flags.blink(),
        cell.flags.inverse(),
        cell.flags.concealed(),
        cell.flags.strikethrough(),
    ] {
        hash(u64::from(flag));
    }
    hash(cell.flags.underline() as u64);
    hash(color_value(cell.foreground));
    hash(color_value(cell.background));
}

fn dump_row<'a>(
    space: &str,
    row: usize,
    cells: &[TerminalCell],
    cluster: impl Fn(usize) -> Option<&'a str>,
    output: &mut impl Write,
) -> io::Result<()> {
    for (column, cell) in cells.iter().enumerate() {
        let width = if cell.flags.wide_continuation() {
            2
        } else {
            u8::from(cell.flags.wide())
        };
        write!(output, "{space},{row},{column},{width},")?;
        if width != 2 {
            if let Some(text) = cluster(column) {
                for (index, character) in text.chars().enumerate() {
                    if index != 0 {
                        write!(output, ".")?;
                    }
                    write!(output, "{:x}", u32::from(character))?;
                }
            } else {
                let character = if cell.character == '\0' {
                    ' '
                } else {
                    cell.character
                };
                write!(output, "{:x}", u32::from(character))?;
            }
        }
        for flag in [
            cell.flags.bold(),
            cell.flags.italic(),
            cell.flags.dim(),
            cell.flags.blink(),
            cell.flags.inverse(),
            cell.flags.concealed(),
            cell.flags.strikethrough(),
        ] {
            write!(output, ",{}", u8::from(flag))?;
        }
        writeln!(
            output,
            ",{},{},{}",
            cell.flags.underline() as u8,
            color_value(cell.foreground),
            color_value(cell.background)
        )?;
    }
    Ok(())
}

fn resize_parity(payload: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(ROWS, COLS)?;
    terminal.enable_primary_reflow();
    terminal.set_history_row_limit(1024);
    terminal.feed(payload)?;
    assert_eq!(terminal.unsupported_count(), 0);
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (stage, width) in [COLS, 80, COLS].into_iter().enumerate() {
        if stage != 0 { terminal.resize(ROWS, width)?; }
        let layout = terminal.history_layout()?;
        let frame = terminal.frame()?;
        writeln!(output, "#stage,{stage},{width},{}", layout.len())?;
        let cursor = frame.cursor();
        writeln!(output, "#cursor,{},{},{}", cursor.row, cursor.col, u8::from(cursor.pending_wrap))?;
        for start in (0..layout.len()).step_by(ROWS) {
            let count = ROWS.min(layout.len() - start);
            let page = terminal.projected_history_page(&layout, start, count)?;
            for row in 0..count {
                let line = page.row(row).ok_or("missing projected row")?;
                assert!(line.cells.len() <= width);
                // Projected history is sparse: its omitted right tail is
                // unstyled blank view padding, not copied terminal text.
                let mut physical = line.cells.to_vec();
                physical.resize(width, TerminalCell::default());
                writeln!(output, "#wrap,history,{},{}", start + row, u8::from(line.wrapped))?;
                dump_row("history", start + row, &physical, |col| page.cluster_text(row, col), &mut output)?;
            }
        }
        for (row, line) in frame.rows().iter().enumerate() {
            assert_eq!(line.cells.len(), width);
            writeln!(output, "#wrap,active,{row},{}", u8::from(line.wrapped))?;
            dump_row("active", row, &line.cells, |col| frame.cluster_text(row, col), &mut output)?;
        }
    }
    output.flush()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    if args.len() == 3 && args[1] == "--resize-parity" {
        return resize_parity(&fs::read(&args[2])?);
    }
    let dump = args
        .get(4)
        .is_some_and(|value| value == "--dump-rendition-v1");
    let rendition = args.get(4).is_some_and(|value| value == "--rendition-v1") || dump;
    if args.len() != 4 && !(args.len() == 5 && rendition) {
        return Err(
            "usage: native_peer_ingest PAYLOAD REPEATS EXPECTED_HISTORY_ROWS [--rendition-v1 | --dump-rendition-v1]"
                .into(),
        );
    }
    let payload = fs::read(&args[1])?;
    let repeats: usize = args[2].parse()?;
    let history_rows: usize = args[3].parse()?;
    if payload.is_empty() || repeats == 0 || history_rows > 1024 {
        return Err("invalid input length, repeat count or history count".into());
    }
    let mut terminal = Terminal::new(ROWS, COLS)?;
    terminal.enable_grapheme_clusters();
    if env::var_os("JTERM_BENCH_UNDERLINE_COLORS").is_some_and(|value| value == "1") {
        terminal.enable_underline_colors();
    }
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
    if dump {
        let mut output = io::BufWriter::new(io::stdout().lock());
        writeln!(
            output,
            "#cursor,{},{},{}",
            cursor.row,
            cursor.col,
            u8::from(cursor.pending_wrap)
        )?;
        writeln!(output, "space,row,col,width,scalars,bold,italic,dim,blink,inverse,concealed,strike,underline,fg,bg")?;
        let mut remaining = history_rows;
        while remaining != 0 {
            let count = ROWS.min(remaining);
            remaining -= count;
            let page = terminal.history_page(remaining, count)?;
            for row in 0..count {
                let cells = &page.row(row).ok_or("missing retained row")?.cells;
                // history_page offsets count backwards from the live screen.
                let logical_row = history_rows - remaining - count + row;
                dump_row(
                    "history",
                    logical_row,
                    cells,
                    |col| page.cluster_text(row, col),
                    &mut output,
                )?;
            }
        }
        for (row, line) in frame.rows().iter().enumerate() {
            dump_row(
                "active",
                row,
                &line.cells,
                |col| frame.cluster_text(row, col),
                &mut output,
            )?;
        }
        output.flush()?;
        return Ok(());
    }
    let mut checksum = 14695981039346656037u64;
    let mut hash = |value: u64| checksum = (checksum ^ value).wrapping_mul(1099511628211);
    let mut remaining = history_rows;
    while remaining != 0 {
        let count = ROWS.min(remaining);
        remaining -= count;
        let page = terminal.history_page(remaining, count)?;
        for row in 0..count {
            let cells = &page.row(row).ok_or("missing retained row")?.cells;
            hash_row(
                cells,
                |col| page.cluster_text(row, col),
                &mut hash,
                rendition,
            )?;
        }
    }
    for (row, line) in frame.rows().iter().enumerate() {
        hash_row(
            &line.cells,
            |col| frame.cluster_text(row, col),
            &mut hash,
            rendition,
        )?;
    }
    println!(
        "{nanos},{},{},{},{checksum:016x},{peak_rss_kib}",
        cursor.row,
        cursor.col,
        u8::from(cursor.pending_wrap),
    );
    Ok(())
}
