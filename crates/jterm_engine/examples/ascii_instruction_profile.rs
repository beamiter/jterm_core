//! Profile exact #30 zero-history feed cases separately from latency samples.
use jterm_engine::terminal::Terminal;
use std::{env, fs, time::Instant};

fn main() {
    let mut args = env::args().skip(1);
    let source = fs::read(args.next().expect("corpus pathname")).unwrap();
    let hot_row = match args.next().as_deref() {
        Some("hot") => true,
        Some("scroll") => false,
        _ => panic!("expected hot or scroll"),
    };
    let samples: usize = args.next().expect("sample count").parse().unwrap();
    let no_spaces = match args.next().as_deref() {
        None | Some("mixed") => false,
        Some("no-space") => true,
        _ => panic!("expected mixed or no-space"),
    };
    assert!((1..=256).contains(&samples) && args.next().is_none());
    assert_eq!(source.len(), 129_024);
    let mut input = source.clone();
    for row in input.chunks_exact_mut(63) {
        assert_eq!(&row[61..], b"\r\n");
        assert!(row[..61].iter().all(|b| (32..=126).contains(b)));
        if no_spaces {
            for byte in &mut row[..61] {
                if *byte == b' ' {
                    *byte = b'_';
                }
            }
        }
        if hot_row {
            row[62] = b'\r';
        }
    }
    let (row, blank, cursor) = if hot_row { (0, 1, 0) } else { (22, 23, 23) };
    let mut feed_ns = 0u128;
    for _ in 0..samples {
        let mut terminal = Terminal::new(24, 80).unwrap();
        terminal.set_history_row_limit(0);
        let start = Instant::now();
        for bytes in input.chunks(4096) {
            assert!(terminal.feed(bytes).unwrap().is_empty());
        }
        feed_ns += start.elapsed().as_nanos();
        assert_eq!(terminal.history_rows(), 0);
        let frame = terminal.frame().unwrap();
        assert_eq!((frame.rows().len(), frame.cols()), (24, 80));
        assert_eq!(frame.cursor().paint_position(), (cursor, 0));
        let expected = &input[input.len() - 63..input.len() - 2];
        let cells = &frame.rows()[row].cells;
        assert!(cells[..61].iter().zip(expected)
            .all(|(cell, byte)| cell.character == char::from(*byte)));
        assert!(cells[61..].iter().all(|cell| cell.character == ' '));
        assert!(frame.rows()[blank].cells.iter().all(|cell| cell.character == ' '));
    }
    println!("verified mode={} samples={samples} bytes={} history=0", if hot_row { "hot" } else { "scroll" }, input.len());
    println!("feed_ns={feed_ns}");
}
