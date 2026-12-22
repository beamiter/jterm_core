// Isolated release diagnostic. Baseline stock engine only; never ship as a unit gate.
use jterm_engine::terminal::Terminal;
use std::{hint::black_box, time::Instant};

fn seed(lines: usize, rich: bool) -> Terminal {
    let mut terminal = Terminal::new(29, 120).unwrap();
    terminal.enable_primary_reflow();
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(lines + 64);
    let tail = "x".repeat(100);
    // Chunk setup separately, outside timing and below engine input limits.
    let mut input = String::new();
    for line in 0..lines {
        if rich {
            input.push_str(&format!("\x1b[1;35m{line:06} 界e\u{301}\x1b[0m{tail}\r\n"));
        } else {
            input.push_str(&format!("{line:06} {tail}\r\n"));
        }
        if input.len() >= 32 * 1024 {
            terminal.feed(input.as_bytes()).unwrap();
            input.clear();
        }
    }
    input.push_str("TAIL_BOUNDARY");
    terminal.feed(input.as_bytes()).unwrap();
    black_box(terminal.frame().unwrap());
    terminal
}

#[test]
#[ignore = "isolated release timing diagnostic, not a production threshold"]
fn stock_width_round_trip_first_frame() {
    let groups = [(400, false), (400, true), (20000, false), (20000, true)];
    // Four counters: resize processing and first frame materialization per width.
    let mut samples = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for pass in 0..33 {
        for relative in 0..groups.len() {
            let group = (relative + pass) % groups.len();
            let (lines, rich) = groups[group];
            let mut terminal = seed(lines, rich);
            let history_before = terminal.history_rows();
            assert!(history_before >= lines - 29);
            let start = Instant::now();
            terminal.resize(29, 80).unwrap();
            let narrow = Instant::now();
            black_box(terminal.frame().unwrap());
            let painted_narrow = Instant::now();
            terminal.resize(29, 120).unwrap();
            let wide = Instant::now();
            black_box(terminal.frame().unwrap());
            let painted_wide = Instant::now();
            assert!(terminal.visible_text().contains("TAIL_BOUNDARY"));
            assert!(terminal.history_rows() >= history_before);
            if pass > 0 {
                let values = [(narrow - start).as_nanos(), (painted_narrow - narrow).as_nanos(),
                              (wide - painted_narrow).as_nanos(), (painted_wide - wide).as_nanos()];
                samples[group].push(values);
                println!("WIDTH_STOCK group={group} lines={lines} rich={rich} sample={pass} values_ns={values:?} history_before={history_before} history_after={}", terminal.history_rows());
            }
        }
    }
    for (group, rows) in samples.iter().enumerate() {
        assert_eq!(rows.len(), 32);
        for stage in 0..4 {
            let mut times = rows.iter().map(|row| row[stage]).collect::<Vec<_>>();
            times.sort_unstable();
            let median = (times[15] + times[16]) / 2;
            println!("WIDTH_STOCK_SUMMARY group={group} stage={stage} n=32 median_ns={median} p95_nearest_rank_ns={}", times[30]);
        }
    }
}
