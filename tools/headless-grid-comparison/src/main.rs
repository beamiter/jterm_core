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

fn alacritty(input: &[u8]) -> u128 {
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
    let history = LINES - ROWS + 1;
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
    check(LINES - 1, Line((ROWS - 2) as i32));
    elapsed
}

#[allow(dead_code)]
#[path = "../../../crates/jterm_engine/examples/grid_feed_pilot.rs"]
mod jterm;

fn main() {
    let path = env::args().nth(1).expect("exact corpus artifact path");
    let input = fs::read(path).expect("read fixed corpus before timing");
    assert_eq!(input.len(), 129_024);
    for _ in 0..3 {
        jterm::sample(&input);
        alacritty(&input);
    }
    let mut records = Vec::new();
    for pair in 0..SAMPLES {
        let (jt, al) = if pair % 2 == 0 {
            (jterm::sample(&input).0, alacritty(&input))
        } else {
            let al = alacritty(&input);
            (jterm::sample(&input).0, al)
        };
        records.push((pair, jt, al));
    }
    println!("pair,input_bytes,jterm_ns,alacritty_ns,retained_rows");
    for (pair, jt, al) in records {
        println!("{pair},{},{jt},{al},{}", input.len(), LINES - ROWS + 1);
    }
}
