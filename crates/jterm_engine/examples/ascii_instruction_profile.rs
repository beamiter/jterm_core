//! Profile exact #30 zero-history feed cases separately from latency samples.
use jterm_engine::terminal::Terminal;
use std::{env, fs, time::Instant};

fn scheduler_sample() -> [u64; 2] {
    let report = fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    let mut fields = report.split_ascii_whitespace();
    [fields.next().unwrap().parse().unwrap(), fields.next().unwrap().parse().unwrap()]
}

fn main() {
    let mut args = env::args().skip(1);
    let source = fs::read(args.next().expect("corpus pathname")).unwrap();
    let hot_row = match args.next().as_deref() {
        Some("hot") => true,
        Some("scroll") => false,
        _ => panic!("expected hot or scroll"),
    };
    let samples: usize = args.next().expect("sample count").parse().unwrap();
    let (no_spaces, styled) = match args.next().as_deref() {
        None | Some("mixed") => (false, false),
        Some("no-space") => (true, false),
        Some("styled") => (false, true),
        _ => panic!("expected mixed, no-space or styled"),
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
    if styled {
        let mut decorated = Vec::with_capacity(161_792);
        for row in input.chunks_exact(63) {
            decorated.extend_from_slice("\x1b[1mA \x1b[0m界e\u{301}".as_bytes());
            decorated.extend_from_slice(row);
        }
        assert_eq!(decorated.len(), 161_792);
        input = decorated;
    }
    let (row, blank, cursor) = if hot_row { (0, 1, 0) } else { (22, 23, 23) };
    let mut feed_ns = 0u128;
    let scheduler = env::var_os("JTERM_BENCH_SCHEDSTAT").is_some();
    let before = scheduler.then(scheduler_sample);
    for _ in 0..samples {
        let mut terminal = Terminal::new(24, 80).unwrap();
        terminal.set_history_row_limit(0);
        if styled {
            terminal.enable_grapheme_clusters();
        }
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
        let offset = if styled {
            assert_eq!((cells[0].character, cells[1].character), ('A', ' '));
            assert!(cells[0].flags.bold() && cells[1].flags.bold());
            assert_eq!(cells[2].character, '界');
            assert!(cells[2].flags.wide() && cells[3].flags.wide_continuation());
            assert_eq!(frame.cluster_text(row, 4), Some("e\u{301}"));
            assert!(!cells[5].flags.bold());
            5
        } else {
            0
        };
        assert!(cells[offset..offset + 61].iter().zip(expected)
            .all(|(cell, byte)| cell.character == char::from(*byte)));
        assert!(cells[offset + 61..].iter().all(|cell| cell.character == ' '));
        assert!(frame.rows()[blank].cells.iter().all(|cell| cell.character == ' '));
    }
    let after = scheduler.then(scheduler_sample);
    println!("verified mode={} samples={samples} bytes={} history=0", if hot_row { "hot" } else { "scroll" }, input.len());
    println!("feed_ns={feed_ns}");
    if let (Some(before), Some(after)) = (before, after) {
        println!("scheduled_cpu_ns={},runnable_wait_ns={}", after[0] - before[0], after[1] - before[1]);
    }
}
