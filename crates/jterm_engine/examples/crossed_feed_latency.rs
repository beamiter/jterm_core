//! Factor SGR and wide/combining text at equal displayed prefix width.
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
    let layout = args.next().expect("layout");
    let (unicode, styled) = match layout.as_str() {
        "ascii-plain" => (false, false),
        "ascii-bold" => (false, true),
        "unicode-plain" => (true, false),
        "unicode-bold" => (true, true),
        _ => panic!("unexpected layout"),
    };
    let chunk_size = match args.next().as_deref() {
        Some("single-byte") => 1,
        None => 4096,
        _ => panic!("unexpected chunk policy"),
    };
    assert!((1..=256).contains(&samples) && args.next().is_none());
    assert_eq!(source.len(), 129_024);
    let mut input = Vec::new();
    for row in source.chunks_exact(63) {
        assert_eq!(&row[61..], b"\r\n");
        assert!(row[..61].iter().all(|b| (32..=126).contains(b)));
        if styled {
            input.extend_from_slice(b"\x1b[1m");
        }
        input.extend_from_slice(b"A ");
        if styled {
            input.extend_from_slice(b"\x1b[0m");
        }
        input.extend_from_slice(if unicode {
            "界e\u{301}".as_bytes()
        } else {
            b"abc"
        });
        input.extend_from_slice(&row[..61]);
        input.extend_from_slice(if hot_row { b"\r\r" } else { b"\r\n" });
    }
    assert_eq!(input.len(), 2048 * (63 + if unicode { 8 } else { 5 } + if styled { 8 } else { 0 }));
    let (row, blank, cursor) = if hot_row { (0, 1, 0) } else { (22, 23, 23) };
    let mut trials = Vec::with_capacity(samples);
    for _ in 0..samples {
        let mut terminal = Terminal::new(24, 80).unwrap();
        terminal.set_history_row_limit(0);
        terminal.enable_grapheme_clusters();
        let start = Instant::now();
        for bytes in input.chunks(chunk_size) {
            assert!(terminal.feed(bytes).unwrap().is_empty());
        }
        trials.push(start.elapsed().as_nanos());
        assert_eq!(terminal.history_rows(), 0);
        let frame = terminal.frame().unwrap();
        assert_eq!((frame.rows().len(), frame.cols()), (24, 80));
        assert_eq!(frame.cursor().paint_position(), (cursor, 0));
        let expected = &source[source.len() - 63..source.len() - 2];
        let cells = &frame.rows()[row].cells;
        assert_eq!((cells[0].character, cells[1].character), ('A', ' '));
        assert_eq!((cells[0].flags.bold(), cells[1].flags.bold()), (styled, styled));
        assert!(cells[2..].iter().all(|cell| !cell.flags.bold()));
        if unicode {
            assert_eq!(cells[2].character, '界');
            assert!(cells[2].flags.wide() && cells[3].flags.wide_continuation());
            assert_eq!(frame.cluster_text(row, 4), Some("e\u{301}"));
        } else {
            for (cell, character) in cells[2..5].iter().zip("abc".chars()) {
                assert_eq!(cell.character, character);
                assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
            }
        }
        assert!(cells[5..66]
            .iter()
            .zip(expected)
            .all(|(cell, byte)| cell.character == char::from(*byte)));
        assert!(cells[66..].iter().all(|cell| cell.character == ' '));
        assert!(frame.rows()[blank].cells.iter().all(|cell| cell.character == ' '));
    }
    println!("verified layout={layout} mode={} samples={samples} bytes={} history=0", if hot_row { "hot" } else { "scroll" }, input.len());
    for ns in trials {
        println!("feed_ns {ns}");
    }
}
