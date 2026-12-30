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
    const USAGE: &str = "usage: native PAYLOAD REPEATS HISTORY_LIMIT [--profile default|vte]";
    let profile = match args.get(4..) {
        Some([]) => "default",
        Some([option, name]) if option == "--profile" => name.as_str(),
        _ => return Err(USAGE.into()),
    };
    let payload = fs::read(&args[1])?;
    let repeats: usize = args[2].parse()?;
    let history_limit: usize = args[3].parse()?;
    if payload.is_empty() || repeats == 0 || history_limit > 1024 {
        return Err("invalid inputs".into());
    }
    let mut terminal = Terminal::new(40, 120)?;
    match profile {
        "default" => terminal.enable_grapheme_clusters(),
        "vte" => terminal.enable_vte_compatibility(),
        _ => return Err("unknown profile".into()),
    }
    terminal.set_history_row_limit(history_limit);
    let start = Instant::now();
    for _ in 0..repeats {
        for part in payload.chunks(4096) {
            terminal.feed(part)?;
        }
    }
    let elapsed = start.elapsed().as_nanos();
    if terminal.unsupported_count() != 0 {
        eprintln!("UNSUPPORTED {}", terminal.unsupported_count());
        std::process::exit(2);
    }
    let frame = terminal.frame()?;
    let cursor = frame.cursor();
    let count = terminal.history_rows();
    println!(
        "M {elapsed} NA {} {} {count} 120 40",
        cursor.row, cursor.col
    );
    println!("P {}", u8::from(cursor.pending_wrap));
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
