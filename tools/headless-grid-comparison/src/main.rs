use alacritty_terminal::{
    event::VoidListener,
    grid::Dimensions,
    index::{Column, Line},
    term::{Config, Term},
    vte::ansi,
};
use std::{env, fs, time::Instant};

const ROWS: usize = 24;
const COLS: usize = 80;
const LINES: usize = 2048;
const CHUNK: usize = 4096;
const SAMPLES: usize = 32;

struct Size;

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        ROWS
    }

    fn screen_lines(&self) -> usize {
        ROWS
    }

    fn columns(&self) -> usize {
        COLS
    }
}

fn row_text(i: usize) -> String {
    format!("jterm-bench-{i:05} ASCII 0123456789 abcdefghijklmnopqrstuvwxyz")
}

fn alacritty(input: &[u8], lines: usize) -> u128 {
    let mut terminal = Term::new(
        Config {
            scrolling_history: LINES + ROWS,
            ..Config::default()
        },
        &Size,
        VoidListener,
    );
    let mut parser: ansi::Processor = ansi::Processor::new();
    let start = Instant::now();
    for chunk in input.chunks(CHUNK) {
        parser.advance(&mut terminal, chunk);
    }
    let elapsed = start.elapsed().as_nanos();

    let grid = terminal.grid();
    let history = lines - ROWS + 1;
    assert_eq!(grid.history_size(), history);
    assert_eq!(grid.columns(), COLS);
    assert_eq!(grid.screen_lines(), ROWS);
    assert_eq!(grid.cursor.point.line, Line((ROWS - 1) as i32));
    assert_eq!(grid.cursor.point.column, Column(0));
    let check = |logical: usize, physical: Line| {
        let expected = row_text(logical);
        let actual: String = (0..expected.len())
            .map(|column| grid[physical][Column(column)].c)
            .collect();
        assert_eq!(actual, expected);
    };
    for i in [0, history / 2, history - 1] {
        check(i, Line(i as i32 - history as i32));
    }
    check(lines - 1, Line((ROWS - 2) as i32));
    elapsed
}

#[allow(dead_code)]
#[path = "../../../crates/jterm_engine/examples/grid_feed_pilot.rs"]
mod jterm;

fn main() {
    let path = env::args().nth(1).expect("exact corpus artifact path");
    let input = fs::read(path).expect("read fixed corpus before timing");
    assert_eq!(input.len(), 129_024);
    if env::args().nth(2).as_deref() == Some("--history-boundary") {
        history_boundary(&input);
        return;
    }
    for _ in 0..3 {
        jterm::sample(&input);
        alacritty(&input, LINES);
    }
    let mut records = Vec::new();
    for pair in 0..SAMPLES {
        let (jt, al) = if pair % 2 == 0 {
            (jterm::sample(&input).0, alacritty(&input, LINES))
        } else {
            let al = alacritty(&input, LINES);
            (jterm::sample(&input).0, al)
        };
        records.push((pair, jt, al));
    }
    println!("pair,input_bytes,jterm_ns,alacritty_ns,retained_rows");
    for (pair, jt, al) in records {
        println!("{pair},{},{jt},{al},{}", input.len(), LINES - ROWS + 1);
    }
}

fn history_boundary(input: &[u8]) {
    let row_bytes = row_text(0).len() + 2;
    let sizes = [2023, 2024];
    let sample = |case: usize, reverse: bool| {
        let lines = sizes[case];
        let bytes = &input[..lines * row_bytes];
        assert_eq!(bytes.len().div_ceil(CHUNK), 32);
        let (jt, al) = if reverse {
            let al = alacritty(bytes, lines);
            (jterm::sample_lines(bytes, lines).0, al)
        } else {
            (jterm::sample_lines(bytes, lines).0, alacritty(bytes, lines))
        };
        (lines, bytes.len(), jt, al)
    };
    for round in 0..4 {
        for slot in 0..2 {
            sample(slot ^ (round / 2), round % 2 != 0);
        }
    }
    let mut receipts = Vec::new();
    for round in 0..SAMPLES {
        for slot in 0..2 {
            let case = slot ^ ((round / 2) % 2);
            let reverse = round % 2 != 0;
            let (lines, bytes, jt, al) = sample(case, reverse);
            receipts.push((round, slot, reverse, lines, bytes, jt, al));
        }
    }
    println!("pair,slot,first,input_lines,input_bytes,jterm_ns,alacritty_ns,retained_rows");
    for (pair, slot, reverse, lines, bytes, jt, al) in receipts {
        let first = if reverse { "Alacritty" } else { "JTerm" };
        println!(
            "{pair},{slot},{first},{lines},{bytes},{jt},{al},{}",
            lines - ROWS + 1
        );
    }
}
