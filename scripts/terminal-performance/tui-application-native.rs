//! Public row/cluster projection for the libvte Unicode component comparison.
use jterm_engine::{frame::Row, terminal::Terminal};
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
    for (column, value) in heads {
        println!("H {number} {column} {}", hex(&value));
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 4 {
        return Err("usage: native PAYLOAD REPEATS HISTORY_LIMIT".into());
    }
    let payload = fs::read(&args[1])?;
    let repeats: usize = args[2].parse()?;
    let history_limit: usize = args[3].parse()?;
    if payload.is_empty() || repeats == 0 || history_limit > 1024 {
        return Err("invalid inputs".into());
    }
    let mut terminal = Terminal::new(40, 120)?;
    terminal.enable_grapheme_clusters();
    terminal.enable_window_updates();
    terminal.enable_native_keyboard_reporting();
    terminal.enable_history_preserving_resize();
    terminal.enable_hosted_device_answers();
    terminal.enable_underline_colors();
    terminal.set_history_row_limit(history_limit);
    let start = Instant::now();
    for _ in 0..repeats {
        for part in payload.chunks(4096) {
            terminal.feed(part)?;
        }
    }
    let elapsed = start.elapsed().as_nanos();
    let frame = terminal.frame()?;
    let cursor = frame.cursor();
    let count = terminal.history_rows();
    println!(
        "M {elapsed} NA {} {} {count} 120 40",
        cursor.row, cursor.col
    );
    println!("P {}", u8::from(cursor.pending_wrap));
    println!("S {}", u8::from(terminal.alternate_screen_active()));
    println!("U {}", terminal.unsupported_count());
    let answer = terminal.feed(b"\x1b[?2027$p")?;
    let enabled = match answer.as_slice() {
        b"\x1b[?2027;1$y" => 1,
        b"\x1b[?2027;2$y" => 0,
        _ => return Err("unexpected grapheme mode answer".into()),
    };
    println!("G {enabled}");
    if count != 0 {
        let page = terminal.history_page(0, count)?;
        for number in 0..count {
            row(
                number,
                page.row(number).ok_or("missing history row")?,
                |column| page.cluster_text(number, column),
            );
        }
    }
    for (number, cells) in frame.rows().iter().enumerate() {
        row(count + number, cells, |column| {
            frame.cluster_text(number, column)
        });
    }
    Ok(())
}
