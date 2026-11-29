//! Fixed-size Hosted adapter for the terminal-family reference fixtures.
use jterm_engine::terminal::Terminal;
use std::fmt::Write as _;
use std::io::{self, BufRead};

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut term = Terminal::new(10, 40)?;
    term.enable_grapheme_clusters();
    term.enable_primary_reflow();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let (name, payload) = line.split_once(' ').ok_or("missing fixture fields")?;
        let bytes = (0..payload.len())
            .step_by(2)
            .map(|i| {
                payload
                    .get(i..i + 2)
                    .ok_or("odd hex")
                    .and_then(|s| u8::from_str_radix(s, 16).map_err(|_| "non-hex"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        term.feed(&bytes)?;
        let reply = term.feed(b"\x1b[6n")?;
        let frame = term.frame()?;
        let mut text = String::new();
        for (i, row) in frame.rows().iter().enumerate() {
            let end = row
                .cells
                .iter()
                .rposition(|c| !c.is_reflow_trimmable_blank())
                .map_or(0, |n| n + 1);
            for (j, cell) in row.cells[..end].iter().enumerate() {
                if cell.flags.wide_continuation() {
                    continue;
                }
                if let Some(cluster) = frame.cluster_text(i, j) {
                    text.push_str(cluster);
                } else {
                    text.push(cell.character);
                }
            }
            text.push('\n');
        }
        println!(
            "{} {} {} {}",
            name,
            hex(&reply),
            hex(text.as_bytes()),
            term.unsupported_count()
        );
    }
    Ok(())
}
