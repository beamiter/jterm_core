//! Isolate one-line Hosted ingestion, capture and bare grid scrolling.
use jterm_engine::{
    grid::{TerminalCell, TerminalGrid},
    screen::{RegionDirection, ScreenState, VerticalMotion},
    terminal::Terminal,
    RawRowId,
};
use std::{hint::black_box, time::Instant};

const N: usize = 4000;

fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(14695981039346656037u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(1099511628211)
    })
}

fn hosted(trial: &str, rows: usize, cols: usize, case: &str, capture: bool) {
    let mut t = Terminal::new(rows, cols).unwrap();
    if case == "alternate" {
        t.feed(b"\x1b[?1049h").unwrap();
    }
    if case == "no_history" {
        t.set_history_row_limit(0);
    }
    t.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
    let packets: Vec<Vec<u8>> = (0..N)
        .map(|i| match case {
            "crlf_only" => b"\r\n".to_vec(),
            "position_only" => format!("\x1b[{rows};1H").into_bytes(),
            "cup_line" => format!("\x1b[{rows};1H\r\nline {i:08}").into_bytes(),
            _ => format!("\r\nline {i:08}").into_bytes(),
        })
        .collect();
    let mut frame = t.frame().unwrap();
    let held = frame.clone();
    let held_cells = held.rows()[0].cells.to_vec();
    let mut feed_ns = 0;
    let mut capture_ns = 0;
    let start = Instant::now();
    for packet in &packets {
        let at = Instant::now();
        black_box(t.feed(black_box(packet)).unwrap());
        feed_ns += at.elapsed().as_nanos();
        if capture {
            let at = Instant::now();
            let next = black_box(t.frame().unwrap());
            capture_ns += at.elapsed().as_nanos();
            black_box(&frame);
            frame = next;
        }
    }
    let total = start.elapsed().as_nanos();
    let text = t.visible_text();
    let end = t.frame().unwrap();
    let cursor = end.cursor();
    assert_eq!(cursor.row, rows - 1);
    assert_eq!(
        cursor.col,
        if matches!(case, "crlf_only" | "position_only") {
            0
        } else {
            13
        }
    );
    assert!(!cursor.pending_wrap);
    let written = !matches!(case, "crlf_only" | "position_only");
    let line = |i: usize| {
        if written {
            format!("line {i:08}")
        } else {
            String::new()
        }
    };
    assert_eq!(text.lines().count(), rows);
    for (i, row) in text.lines().enumerate() {
        assert_eq!(row.trim_end(), line(N - rows + i));
    }
    let saved = !matches!(case, "alternate" | "no_history" | "position_only");
    assert_eq!(t.history_rows(), if saved { 1024 } else { 0 });
    for offset in (0..t.history_rows()).step_by(128) {
        let page = t.history_page(offset, 128).unwrap();
        let last = N - rows - offset;
        let expected = (last - 128..last).map(line).collect::<Vec<_>>().join("\n");
        assert_eq!(page.text, expected);
    }
    assert_eq!(held.rows()[0].cells.as_ref(), held_cells.as_slice());
    println!("{trial},{case},{rows},{cols},{capture},{N},{total},{feed_ns},{capture_ns},{},{},{},{:016x}",
        cursor.row,cursor.col,t.history_rows(),digest(text.as_bytes()));
}
// Exercise the public screen calls used by native hosts. History
// admission, PTYs, GUI callbacks and command observation are excluded.
fn native(trial: &str, rows: usize, cols: usize, case: &str) {
    let mut id = 0;
    let mut allocate = || {
        id += 1;
        RawRowId::new(id)
    };
    let mut screen = ScreenState::with_grids(
        TerminalGrid::with_row_ids(rows, cols, &mut allocate),
        TerminalGrid::new(rows, cols),
    );
    screen.cursor_row = rows - 1;
    let mut removed_ids = 0u64;
    let start = Instant::now();
    for i in 0..N {
        let effect = if case == "vertical" {
            screen
                .vertical_motion(VerticalMotion::LineFeed, true, &mut allocate)
                .region
                .unwrap()
        } else {
            if case == "legacy" {
                black_box(screen.archive_frost_legacy_row(0));
            }
            screen
                .scroll_region_one(RegionDirection::Up, 0, rows - 1, false, &mut allocate)
                .unwrap()
        };
        removed_ids += black_box(&effect).removed[0].row_id.get().unwrap();
        screen.grid.get_mut(rows - 1, 0).character = char::from(b'a' + (i % 26) as u8);
    }
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(removed_ids, (N * (N + 1) / 2) as u64);
    let mut bytes = Vec::new();
    for r in 0..rows {
        let byte = b'a' + ((N - rows + r) % 26) as u8;
        assert_eq!(screen.grid[r][0].character, char::from(byte));
        assert!(screen.grid[r][1..]
            .iter()
            .all(|c| *c == TerminalCell::default()));
        assert_eq!(screen.grid.row_id(r).get(), Some((N + r + 1) as u64));
        bytes.push(byte);
    }
    println!(
        "{trial},{case},{rows},{cols},false,{N},{elapsed},{elapsed},0,{},0,0,{:016x}",
        rows - 1,
        digest(&bytes)
    );
}

fn main() {
    let trial = std::env::args().nth(1).unwrap_or_else(|| "0".into());
    println!("trial,case,rows,cols,capture,iterations,total_ns,feed_ns,capture_ns,cursor_row,cursor_col,history_rows,text_digest");
    for (rows, cols) in [(55, 155), (128, 256)] {
        for case in [
            "cup_line",
            "line",
            "crlf_only",
            "alternate",
            "no_history",
            "position_only",
        ] {
            for capture in [false, true] {
                hosted(&trial, rows, cols, case, capture);
            }
        }
        for case in ["region", "vertical", "legacy"] {
            native(&trial, rows, cols, case);
        }
        let mut grid = TerminalGrid::new(rows, cols);
        let start = Instant::now();
        for _ in 0..N {
            grid.scroll_up_by(black_box(1), TerminalCell::default());
        }
        let elapsed = start.elapsed().as_nanos();
        assert!(grid
            .iter()
            .all(|r| r.iter().all(|c| *c == TerminalCell::default())));
        println!(
            "{trial},grid,{rows},{cols},false,{N},{elapsed},{elapsed},0,0,0,0,0000000000000000"
        );
    }
}
