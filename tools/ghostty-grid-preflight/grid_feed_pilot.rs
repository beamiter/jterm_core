//! Headless release pilot: parser plus real grid/scrollback mutation, not view projection.
use jterm_engine::terminal::Terminal;
use std::time::Instant;

const ROWS: usize = 24;
const COLS: usize = 80;
const LINES: usize = 2048;
const CHUNK: usize = 4096;
const SAMPLES: usize = 32;

fn line(i: usize) -> String {
    format!("jterm-bench-{i:05} ASCII 0123456789 abcdefghijklmnopqrstuvwxyz")
}

fn corpus() -> Vec<u8> {
    let mut input = Vec::new();
    for i in 0..LINES {
        input.extend_from_slice(line(i).as_bytes());
        input.extend_from_slice(b"\r\n");
    }
    input
}

pub(crate) fn sample(input: &[u8]) -> (u128, usize) {
    sample_lines(input, LINES)
}

pub(crate) fn sample_lines(input: &[u8], lines: usize) -> (u128, usize) {
    sample_history(input, lines, true)
}

pub(crate) fn sample_history(input: &[u8], lines: usize, retain_history: bool) -> (u128, usize) {
    sample_mode(input, lines, retain_history, false)
}

pub(crate) fn sample_mode(
    input: &[u8], lines: usize, retain_history: bool, hot_row: bool,
) -> (u128, usize) {
    assert!(!hot_row || !retain_history);
    assert_eq!(input.len(), lines * (line(0).len() + 2));
    let mut terminal = Terminal::new(ROWS, COLS).unwrap();
    terminal.set_history_row_limit(if retain_history { LINES + ROWS } else { 0 });

    let start = Instant::now();
    for bytes in input.chunks(CHUNK) {
        assert!(terminal.feed(bytes).unwrap().is_empty());
    }
    let elapsed_ns = start.elapsed().as_nanos();

    // Validate equivalent work before publishing any timing row.
    let history = if retain_history { lines - ROWS + 1 } else { 0 };
    assert_eq!(terminal.history_rows(), history);
    if retain_history {
        for i in [0, history / 2, history - 1] {
            let page = terminal.history_page(history - 1 - i, 1).unwrap();
            let expected = line(i);
            assert_eq!(
                page.selection_text(0, 0, 0, expected.len()).unwrap(),
                expected
            );
        }
    }
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.cols(), COLS);
    assert_eq!(frame.rows().len(), ROWS);
    let (content_row, blank_row, cursor_y) = if hot_row { (0, 1, 0) } else { (ROWS - 2, ROWS - 1, ROWS - 1) };
    assert_eq!(frame.cursor().paint_position(), (cursor_y, 0));
    let last = line(lines - 1);
    let actual: String = frame.rows()[content_row].cells[..last.len()]
        .iter()
        .map(|cell| cell.character)
        .collect();
    assert_eq!(actual, last);
    assert!(
        frame.rows()[blank_row]
            .cells
            .iter()
            .all(|cell| cell.character == ' ')
    );
    (elapsed_ns, history)
}

fn main() {
    let input = corpus();
    if std::env::args().nth(1).as_deref() == Some("--corpus") {
        use std::io::Write;
        std::io::stdout().lock().write_all(&input).unwrap();
        return;
    }
    for _ in 0..3 {
        sample(&input);
    }
    println!("sample,input_bytes,feed_ns,retained_rows");
    for i in 0..SAMPLES {
        let (ns, rows) = sample(&input);
        println!("{i},{},{ns},{rows}", input.len());
    }
}
