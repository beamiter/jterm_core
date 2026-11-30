// Injected, unchanged, as one cfg(test) module in a private frontend copy.
// There is deliberately no replacement parser, grid, resize or copy algorithm.
use crate::terminal::{Selection, SelectionMode, TerminalState};
use serde_json::{json, Value};
use std::io::Write;

fn integer(value: &Value, field: &str) -> usize {
    usize::try_from(value[field].as_u64().expect(field)).expect(field)
}

fn point(value: &Value) -> (usize, usize) {
    let pair = value.as_array().expect("selection point must be an array");
    assert_eq!(pair.len(), 2, "selection point must have two coordinates");
    (
        usize::try_from(pair[0].as_u64().expect("row")).expect("row"),
        usize::try_from(pair[1].as_u64().expect("column")).expect("column"),
    )
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 15)] as char);
    }
    out
}

fn observe_case(case: &Value, fragmentation: &str) -> Value {
    let mut terminal = TerminalState::new(integer(case, "cols"), integer(case, "rows"));
    for operation in case["operations"].as_array().expect("operations") {
        if let Some(text) = operation.get("write") {
            let bytes = text.as_str().expect("write string").as_bytes();
            if fragmentation == "byte" {
                for byte in bytes.chunks(1) {
                    terminal.process_input(byte);
                }
            } else {
                terminal.process_input(bytes);
            }
        } else if let Some(resize) = operation.get("resize") {
            let (rows, cols) = point(resize);
            terminal.on_resize(cols, rows);
        } else {
            panic!("unsupported corpus operation");
        }
    }
    let (cols, rows) = terminal.get_dimensions();
    let selection = &case["selection"];
    let start = point(&selection["start"]);
    let end = point(&selection["end"]);
    let offset = |(row, col): (usize, usize)| {
        assert!(
            row <= rows && col <= cols && (row != rows || col == 0),
            "selection outside current frame"
        );
        row.checked_mul(cols)
            .and_then(|n| n.checked_add(col))
            .expect("selection arithmetic")
    };
    let first = offset(start);
    let last = offset(end);
    assert_ne!(first, last, "empty half-open selection");
    let low = first.min(last);
    let high = first.max(last) - 1;
    let low_point = (low / cols, low % cols);
    let high_point = (high / cols, high % cols);
    let (anchor, active) = if first < last {
        (low_point, high_point)
    } else {
        (high_point, low_point)
    };
    let history_rows = terminal.scrollback.len();
    terminal.selection = Some(Selection {
        anchor: (history_rows + anchor.0, anchor.1),
        active: (history_rows + active.0, active.1),
        mode: SelectionMode::Normal,
    });
    let copied = terminal.copy_selection();
    let grid_rows: Vec<String> = (0..rows)
        .map(|row| {
            terminal.vt.screen.grid[row]
                .iter()
                .filter(|cell| !cell.flags.wide_continuation())
                .map(|cell| cell.character)
                .collect()
        })
        .collect();
    json!({
        "id": case["id"],
        "status": if copied.is_some() { "observed" } else { "no_selection" },
        "copy_hex": copied.as_ref().map(|text| hex(text.as_bytes())),
        "copy_utf8_bytes": copied.as_ref().map(String::len),
        "fragmentation": fragmentation,
        "rows": rows, "cols": cols,
        "history_rows": history_rows,
        "screen": if terminal.vt.screen.use_alt_buffer { "alternate" } else { "primary" },
        "cursor": [terminal.vt.screen.cursor_row, terminal.vt.screen.cursor_col],
        "pending_wrap": terminal.vt.screen.pending_wrap,
        "grid_text": grid_rows,
        "row_wrapped": terminal.vt.screen.grid.row_wrapped,
        "request_selection": selection,
        "request_coordinates": "half-open physical cells in visible grid",
        "applied_selection": { "anchor": [history_rows + anchor.0, anchor.1], "active": [history_rows + active.0, active.1] },
        "applied_coordinates": "inclusive physical cells in production absolute raw rows",
        "scope": "production TerminalState::new/process_input/on_resize/copy_selection; raw selection; no GUI projection or native clipboard"
    })
}

#[test]
fn record_corpus() {
    let corpus_path =
        std::env::var("JTERM_DIFFERENTIAL_CORPUS").expect("JTERM_DIFFERENTIAL_CORPUS");
    let output_path =
        std::env::var("JTERM_DIFFERENTIAL_OBSERVATIONS").expect("JTERM_DIFFERENTIAL_OBSERVATIONS");
    let fragmentation = std::env::var("JTERM_DIFFERENTIAL_FRAGMENTATION")
        .expect("JTERM_DIFFERENTIAL_FRAGMENTATION");
    assert!(matches!(fragmentation.as_str(), "whole" | "byte"));
    let corpus: Value = serde_json::from_slice(&std::fs::read(corpus_path).expect("read corpus"))
        .expect("parse corpus");
    assert_eq!(corpus["schema_version"], 1);
    let cases = corpus["cases"].as_array().expect("cases");
    assert!(!cases.is_empty(), "empty corpus is not acceptance");
    let mut output = std::io::BufWriter::new(
        std::fs::File::create(output_path).expect("create observation file"),
    );
    for case in cases {
        let observation = std::panic::catch_unwind(|| observe_case(case, &fragmentation)).unwrap_or_else(|panic| {
            let message = panic.downcast_ref::<String>().map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("non-string frontend panic");
            json!({"id":case["id"], "status":"runtime_error", "error":message, "fragmentation":fragmentation})
        });
        serde_json::to_writer(&mut output, &observation).expect("write observation");
        output
            .write_all(b"\n")
            .expect("write observation delimiter");
        output.flush().expect("flush observation");
    }
}
