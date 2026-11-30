//! Test transport for the real Hosted Terminal. No terminal semantics live here.
//! Compile against an independently built, locked engine rlib (see run.py).
use jterm_engine::terminal::Terminal;
use std::fmt::Write as _;
use std::io::{self, BufRead};

fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").unwrap();
    }
    output
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 {
        return Err("odd hex input".into());
    }
    (0..text.len())
        .step_by(2)
        .map(|index| {
            text.get(index..index + 2)
                .ok_or_else(|| "invalid hex boundary".to_owned())
                .and_then(|pair| u8::from_str_radix(pair, 16).map_err(|e| e.to_string()))
        })
        .collect()
}

fn quoted(text: &str) -> String {
    let mut result = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\u{0}'..='\u{1f}' => write!(result, "\\u{:04x}", ch as u32).unwrap(),
            _ => result.push(ch),
        }
    }
    result.push('"');
    result
}

fn number(fields: &mut std::str::SplitWhitespace<'_>) -> Result<usize, String> {
    fields
        .next()
        .ok_or_else(|| "missing number".into())
        .and_then(|value| value.parse::<usize>().map_err(|e| e.to_string()))
}

fn execute(line: &str) -> Result<String, String> {
    let mut fields = line.split_whitespace();
    let id = fields.next().ok_or("missing id")?;
    let rows = number(&mut fields)?;
    let cols = number(&mut fields)?;
    let profile = fields.next().ok_or("missing profile")?;
    let fragmentation = fields.next().ok_or("missing fragmentation")?;
    let sr = number(&mut fields)?;
    let sc = number(&mut fields)?;
    let er = number(&mut fields)?;
    let ec = number(&mut fields)?;
    let mut terminal = Terminal::new(rows, cols)?;
    terminal.enable_grapheme_clusters();
    match profile {
        "physical" => {}
        "aether" => terminal.enable_history_preserving_resize(),
        "reflow" => terminal.enable_primary_reflow(),
        "embedded-reflow" => {
            terminal.enable_history_preserving_resize();
            terminal.track_printed_spaces();
            terminal.enable_primary_reflow();
        }
        _ => return Err("unknown Hosted profile".into()),
    }
    if !matches!(fragmentation, "whole" | "byte") {
        return Err("unknown fragmentation".into());
    }
    for operation in fields {
        if let Some(payload) = operation.strip_prefix('W') {
            let bytes = unhex(payload)?;
            if fragmentation == "byte" {
                for byte in bytes {
                    terminal.feed(&[byte])?;
                }
            } else {
                terminal.feed(&bytes)?;
            }
        } else if let Some(size) = operation.strip_prefix('R') {
            let (rows, cols) = size.split_once('x').ok_or("missing resize separator")?;
            terminal.resize(
                rows.parse::<usize>().map_err(|e| e.to_string())?,
                cols.parse::<usize>().map_err(|e| e.to_string())?,
            )?;
        } else {
            return Err("unknown operation".into());
        }
    }
    let reply = terminal.feed(b"\x1b[6n")?;
    let frame = terminal.frame()?;
    let mut retained = Vec::new();
    terminal
        .write_retained_text(&mut retained)
        .map_err(|e| e.to_string())?;
    let mut output = format!(
        "{{\"id\":{},\"profile\":{},\"fragmentation\":{},\"selection\":{{\"start\":[{sr},{sc}],\"end\":[{er},{ec}]}},\"cpr_hex\":{},\"retained_hex\":{},\"history_rows\":{},\"unsupported_count\":{},\"frame\":{{\"cols\":{},\"screen\":{},\"rows\":[",
        quoted(id), quoted(profile), quoted(fragmentation), quoted(&hex(&reply)),
        quoted(&hex(&retained)), terminal.history_rows(), terminal.unsupported_count(),
        frame.cols(), quoted(if terminal.alternate_screen_active() { "alternate" } else { "primary" }),
    );
    for (row_index, row) in frame.rows().iter().enumerate() {
        if row_index > 0 {
            output.push(',');
        }
        output.push('[');
        for (column, cell) in row.cells.iter().enumerate() {
            if column > 0 {
                output.push(',');
            }
            let fallback = cell.character.to_string();
            let text = frame.cluster_text(row_index, column).unwrap_or(&fallback);
            let width = if cell.flags.wide_continuation() {
                0
            } else if cell.flags.wide() {
                2
            } else {
                1
            };
            write!(output, "{{\"text\":{},\"width\":{width}}}", quoted(text)).unwrap();
        }
        output.push(']');
    }
    output.push_str("],\"row_wrapped\":[");
    for (index, row) in frame.rows().iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        write!(output, "{}", row.wrapped).unwrap();
    }
    output.push_str("],\"wrap_copy_ends\":[");
    for index in 0..frame.rows().len() {
        if index > 0 {
            output.push(',');
        }
        #[cfg(copy_suffix)]
        let suffix = frame.synthetic_copy_suffix_start(index);
        #[cfg(not(copy_suffix))]
        let suffix: Option<usize> = None;
        match suffix {
            Some(value) => write!(output, "{value}").unwrap(),
            None => output.push_str("null"),
        }
    }
    output.push_str("],\"margin_gaps\":[");
    let gaps = terminal.live_margin_gaps();
    for index in 0..frame.rows().len() {
        if index > 0 {
            output.push(',');
        }
        if index < 128 && gaps & (1u128 << index) != 0 {
            write!(output, "{}", frame.cols() - 1).unwrap();
        } else {
            output.push_str("null");
        }
    }
    output.push_str("]}}");
    Ok(output)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for line in io::stdin().lock().lines() {
        let line = line?;
        println!("{}", execute(&line)?);
    }
    Ok(())
}
