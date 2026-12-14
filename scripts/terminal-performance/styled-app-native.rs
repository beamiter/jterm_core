//! Public row/cluster projection for the libvte Unicode component comparison.
use jterm_engine::{frame::Row, grid::TerminalCell, terminal::Terminal, Color};
use std::{env, fs, time::Instant};

fn hex(text: &str) -> String {
    text.as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn row<'a>(number: usize, row: &Row, cluster: impl Fn(usize) -> Option<&'a str>) {
    let mut text = String::new();
    let mut heads = Vec::new();
    for (column, cell) in row.cells.iter().enumerate() {
        if cell.flags.wide_continuation() {
            continue;
        }
        let scalar = if cell.character == '\0' {
            ' '
        } else {
            cell.character
        };
        let value = cluster(column)
            .map(str::to_owned)
            .unwrap_or_else(|| scalar.to_string());
        text.push_str(&value);
        if !value.is_empty() && value != " " {
            heads.push((column, value));
        }
    }
    println!("R {number} {}", hex(text.trim_end_matches(' ')));
    for (column, cell) in row.cells.iter().enumerate() {
        println!("K {number} {column} {}", color(cell.background));
        if !cell.flags.wide_continuation()
            && matches!(cell.character, ' ' | '\0')
            && rendition_flags(cell) & (0x700 | 0x40 | 0x10) != 0
        {
            println!(
                "V {number} {column} {} {} {}",
                rendition_flags(cell),
                color(cell.foreground),
                color(cell.background)
            );
        }
    }
    for (column, value) in heads {
        println!("H {number} {column} {}", hex(&value));
        let cell = &row.cells[column];
        let flags = rendition_flags(cell);
        println!(
            "T {number} {column} {flags} {} {}",
            color(cell.foreground),
            color(cell.background)
        );
    }
}
fn rendition_flags(cell: &TerminalCell) -> u64 {
    let mut result = 0u64;
    for (bit, value) in [
        cell.flags.bold(),
        cell.flags.italic(),
        cell.flags.dim(),
        cell.flags.blink(),
        cell.flags.inverse(),
        cell.flags.concealed(),
        cell.flags.strikethrough(),
    ]
    .into_iter()
    .enumerate()
    {
        result |= u64::from(value) << bit;
    }
    result | ((cell.flags.underline() as u64) << 8)
}

fn color(value: Color) -> u64 {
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
    match value {
        Color::Default => 0,
        Color::Indexed(index) => 1 + u64::from(index),
        Color::Rgb(red, green, blue) => 257 + u64::from(u32::from_be_bytes([0, red, green, blue])),
        value => {
            1 + palette
                .iter()
                .position(|entry| *entry == value)
                .expect("named palette color") as u64
        }
    }
}

#[repr(C)]
struct ProcessTime {
    seconds: std::os::raw::c_long,
    nanos: std::os::raw::c_long,
}
unsafe extern "C" {
    fn clock_gettime(clock: std::os::raw::c_int, value: *mut ProcessTime) -> std::os::raw::c_int;
}
fn process_cpu_ns() -> std::io::Result<u128> {
    // Linux CLOCK_PROCESS_CPUTIME_ID. This diagnostic targets Linux GTK peers.
    let mut value = ProcessTime {
        seconds: 0,
        nanos: 0,
    };
    if unsafe { clock_gettime(2, &mut value) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(value.seconds as u128 * 1_000_000_000 + value.nanos as u128)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    let usage =
        "usage: native PAYLOAD REPEATS HISTORY_LIMIT [--tracked|--transcript] [--columns=N] [--rows=N]";
    let mut tracked = false;
    let mut transcript = false;
    let mut columns = None;
    let mut rows = None;
    for option in args.get(4..).ok_or(usage)? {
        match option.as_str() {
            "--tracked" | "--transcript" if !tracked => {
                tracked = true;
                transcript = option == "--transcript";
            }
            flag if rows.is_none() && flag.starts_with("--rows=") => {
                rows = Some(
                    flag.strip_prefix("--rows=")
                        .ok_or(usage)?
                        .parse::<usize>()?,
                );
            }
            flag if columns.is_none() => {
                columns = Some(
                    flag.strip_prefix("--columns=")
                        .ok_or(usage)?
                        .parse::<usize>()?,
                );
            }
            _ => return Err(usage.into()),
        }
    }
    let payload = fs::read(&args[1])?;
    let repeats: usize = args[2].parse()?;
    let history_limit: usize = args[3].parse()?;
    if payload.is_empty() || repeats == 0 || history_limit > 1024 {
        return Err("invalid inputs".into());
    }
    let columns = columns.unwrap_or(120);
    let rows = rows.unwrap_or(40);
    let mut terminal = if columns == 120 {
        Terminal::new(rows, columns)?
    } else {
        Terminal::new_host_viewport(rows, columns)?
    };
    terminal.enable_grapheme_clusters();
    if tracked {
        terminal.enable_primary_reflow();
        terminal.enable_underline_colors();
        terminal.observe_command_blocks();
        terminal.enable_hyperlinks(|_, _| true);
        terminal.enable_hosted_device_answers();
    }
    if transcript {
        terminal.track_transcript_rows();
    }
    terminal.set_history_row_limit(history_limit);
    let start = Instant::now();
    let cpu_start = process_cpu_ns()?;
    for _ in 0..repeats {
        for part in payload.chunks(4096) {
            terminal.feed(part)?;
        }
    }
    let elapsed = start.elapsed().as_nanos();
    let cpu_elapsed = process_cpu_ns()? - cpu_start;
    if terminal.unsupported_count() != 0 {
        eprintln!("UNSUPPORTED {}", terminal.unsupported_count());
        std::process::exit(2);
    }
    let frame = terminal.frame()?;
    let cursor = frame.cursor();
    let count = terminal.history_rows();
    println!(
        "M {elapsed} {cpu_elapsed} {} {} {count} {columns} {rows}",
        cursor.row, cursor.col
    );
    println!("P {}", u8::from(cursor.pending_wrap));
    if transcript {
        let history = terminal.history_extent();
        for row in history.start..history.end + rows as u64 {
            let point = jterm_engine::history_reflow::HistoryAnchor { row, column: 0 };
            let anchor = terminal
                .transcript_source_at(point)
                .ok_or("missing transcript row")?;
            if terminal.locate_transcript_source(anchor) != Some(point) {
                return Err("transcript anchor mismatch".into());
            }
            println!("A {row} {}", anchor.row.get().ok_or("untracked row")?);
        }
    }
    let mut remaining = count;
    let mut output_row = 0;
    while remaining != 0 {
        let rows = remaining.min(rows);
        remaining -= rows;
        let page = terminal.history_page(remaining, rows)?;
        for number in 0..rows {
            row(
                output_row,
                page.row(number).ok_or("missing retained row")?,
                |column| page.cluster_text(number, column),
            );
            output_row += 1;
        }
    }
    for (number, cells) in frame.rows().iter().enumerate() {
        row(count + number, cells, |column| {
            frame.cluster_text(number, column)
        });
    }
    Ok(())
}
