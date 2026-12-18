//! E05 production-budget history operations on fixed public Unicode fixtures.

#[path = "support/operation_clock.rs"]
mod operation_clock;

use jterm_engine::{
    history_reflow::{HistoryAnchor, HistoryLayout},
    history_search::{HistorySearch, HistorySearchProgress},
    retained_history::{process_history_usage, RETAINED_HISTORY_BYTES},
    terminal::Terminal,
};
use operation_clock::OperationClock;
use std::{hint::black_box, sync::Arc};

const SEARCH_BYTES: usize = 256 * 1024;
const ABSENT: &str = "absent-needle-7ed7606e";
const PRESENT: &str = "present-token";

fn line(index: usize, mixed_style: bool) -> (String, String) {
    let prefix = format!("row={index:07} present-token ");
    let text = match index % 8 {
        0 => format!("{prefix}public ascii 0123456789"),
        1 => format!("{prefix}explicit spaces   "),
        2 => format!("{prefix}中文 e\u{301} a\u{308}"),
        3 => format!("{prefix}👩\u{200d}💻 👍🏽 🇨🇳 ♥\u{fe0f} ♥\u{fe0e}"),
        4 => format!("{prefix}hyperlink"),
        5 => format!(
            "{prefix}soft-wrap {} 中文 e\u{301} 👩\u{200d}💻 END   ",
            "ab ".repeat(80)
        ),
        6 => format!("{prefix}styled public text"),
        _ => format!("{prefix}mixed 中文 flag 🇨🇳 e\u{301}"),
    };
    let encoded = match index % 8 {
        4 => format!("\x1b]8;;https://example.org/public\x07{text}\x1b]8;;\x07"),
        0 | 1 | 6 if mixed_style => {
            let (label, remainder) = text.split_at(prefix.len() + 6);
            format!("\x1b[1;38;2;171;121;51m{label}\x1b[0m{remainder}")
        }
        6 => format!("\x1b[1;31m{text}\x1b[0m"),
        _ => text.clone(),
    };
    (encoded, text)
}

struct Fixture {
    terminal: Terminal,
    copy_start: HistoryAnchor,
    copy_end: HistoryAnchor,
    expected_copy: String,
    input_bytes: usize,
}

fn fixture(lines: usize, mixed_style: bool) -> Fixture {
    let mut terminal = Terminal::new(40, 120).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.enable_primary_reflow();
    terminal.set_history_row_limit(lines.saturating_mul(2));
    let mut witness = None;
    let mut input_bytes = 0;
    for index in 0..lines {
        let (encoded, text) = line(index, mixed_style);
        let start = terminal.primary_cursor_anchor().unwrap();
        terminal.feed(encoded.as_bytes()).unwrap();
        if index % 8 == 5 {
            witness = Some((start, terminal.primary_cursor_anchor().unwrap(), text));
        }
        terminal.feed(b"\r\n").unwrap();
        input_bytes += encoded.len() + 2;
    }
    // Retain the entire final witness in history instead of the mutable grid.
    for _ in 0..40 {
        terminal.feed(b"\r\n").unwrap();
    }
    let (copy_start, copy_end, expected_copy) = witness.unwrap();
    assert!(terminal.retains_history_anchor(copy_start));
    assert!(terminal.retains_history_anchor(copy_end));
    assert_eq!(
        terminal.primary_text_range(copy_start, copy_end).unwrap(),
        expected_copy
    );
    assert!(terminal.history_retained_bytes() <= RETAINED_HISTORY_BYTES);
    Fixture {
        terminal,
        copy_start,
        copy_end,
        expected_copy,
        input_bytes,
    }
}

fn search(terminal: &Terminal, query: &str, first_only: bool) -> (usize, usize, u64) {
    let mut cursor = HistorySearch::new(query.into(), SEARCH_BYTES).unwrap();
    let mut steps = 0;
    let mut matches = 0;
    let mut max_slice_cpu_ns = 0;
    loop {
        let clock = OperationClock::start();
        let progress = black_box(cursor.step(terminal).unwrap());
        max_slice_cpu_ns = max_slice_cpu_ns.max(clock.finish().1);
        steps += 1;
        match progress {
            HistorySearchProgress::Match(found) => {
                assert_eq!(&found.text[found.range], query);
                matches += 1;
                if first_only {
                    break;
                }
            }
            HistorySearchProgress::More => {}
            HistorySearchProgress::End => break,
        }
        assert!(
            steps <= terminal.history_rows() * 3 + 1,
            "search made no bounded progress"
        );
    }
    (steps, matches, max_slice_cpu_ns)
}

fn run(lines: usize, smoke: bool, mixed_style: bool) {
    let corpus = if mixed_style {
        "mixed_style_public"
    } else {
        "mixed_public"
    };
    let setup = OperationClock::start();
    let mut fixture = fixture(lines, mixed_style);
    let (setup_wall, setup_cpu) = setup.finish();
    let samples = if smoke { 10 } else { 100 };
    let mut narrow = false;
    for sample in 0..samples {
        let mut steps = 1;
        let mut matches = 0;
        let mut page_bytes = 0;
        let mut max_slice_cpu_ns = 0;
        // Prime a retained viewport before measuring the hot path.
        if sample % 10 == 1 {
            let layout = fixture.terminal.history_layout_for_viewport().unwrap();
            let first = layout.len().saturating_sub(40);
            black_box(
                fixture
                    .terminal
                    .projected_history_viewport_page(&layout, first, 40)
                    .unwrap(),
            );
        }
        let clock = OperationClock::start();
        let operation = match sample % 10 {
            0 => {
                fixture.terminal.release_history_viewport();
                let layout = fixture.terminal.history_layout().unwrap();
                let first = layout.len().saturating_sub(40);
                let page = fixture
                    .terminal
                    .projected_history_page(&layout, first, 40)
                    .unwrap();
                page_bytes = page.retained_delivery_bytes();
                black_box(page);
                "cold_projection"
            }
            1 => {
                let layout = fixture.terminal.history_layout_for_viewport().unwrap();
                let first = layout.len().saturating_sub(40);
                let page = fixture
                    .terminal
                    .projected_history_viewport_page(&layout, first, 40)
                    .unwrap();
                page_bytes = page.retained_delivery_bytes();
                black_box(page);
                "hot_projection"
            }
            2 => {
                narrow = !narrow;
                fixture
                    .terminal
                    .resize(40, if narrow { 80 } else { 120 })
                    .unwrap();
                let layout = fixture.terminal.history_layout().unwrap();
                let visual = layout.row_at(fixture.copy_start);
                let mapped = layout.anchor_at(visual).unwrap();
                assert!(mapped <= fixture.copy_start);
                assert!(fixture.terminal.retains_history_anchor(fixture.copy_start));
                "resize_and_anchor"
            }
            3 => {
                (steps, matches, max_slice_cpu_ns) = search(&fixture.terminal, PRESENT, true);
                assert_eq!(matches, 1);
                "search_present"
            }
            4 => {
                (steps, matches, max_slice_cpu_ns) = search(&fixture.terminal, ABSENT, false);
                assert_eq!(matches, 0);
                "search_absent"
            }
            5 => {
                let mut cancelled = HistorySearch::new(ABSENT.into(), SEARCH_BYTES).unwrap();
                black_box(cancelled.step(&fixture.terminal).unwrap());
                drop(cancelled);
                (steps, matches, max_slice_cpu_ns) = search(&fixture.terminal, PRESENT, true);
                assert_eq!(matches, 1);
                "cancel_and_replace"
            }
            6 | 7 => {
                let copied = fixture
                    .terminal
                    .primary_text_range(fixture.copy_start, fixture.copy_end)
                    .unwrap();
                assert_eq!(copied.as_bytes(), fixture.expected_copy.as_bytes());
                page_bytes = copied.len();
                black_box(copied);
                "exact_soft_wrap_copy"
            }
            8 => {
                let mut cursor = HistorySearch::new(ABSENT.into(), SEARCH_BYTES).unwrap();
                let slice = OperationClock::start();
                assert!(matches!(
                    cursor.step(&fixture.terminal).unwrap(),
                    HistorySearchProgress::More
                ));
                max_slice_cpu_ns = slice.finish().1;
                "search_slice"
            }
            _ => {
                let layout = fixture.terminal.history_layout_for_viewport().unwrap();
                let visual = layout.row_at(fixture.copy_start);
                assert!(layout.anchor_at(visual).unwrap() <= fixture.copy_start);
                assert!(fixture.terminal.retains_history_anchor(fixture.copy_start));
                "anchor_mapping"
            }
        };
        let (wall_ns, cpu_ns) = clock.finish();
        let extent = fixture.terminal.history_extent();
        let usage = process_history_usage();
        assert!(fixture.terminal.history_retained_bytes() <= RETAINED_HISTORY_BYTES);
        let operation_sample = if matches!(sample % 10, 6 | 7) {
            sample / 10 * 2 + sample % 10 - 6
        } else {
            sample / 10
        };
        println!("{lines},{corpus},{operation},{operation_sample},{wall_ns},{cpu_ns},{steps},{matches},{},{},{RETAINED_HISTORY_BYTES},{},{},{page_bytes},{},{},{max_slice_cpu_ns},{},{setup_wall},{setup_cpu},{sample}",
            fixture.terminal.history_rows(), fixture.terminal.history_retained_bytes(),
            extent.start, extent.end, usage.retained_bytes, usage.peak_retained_bytes, fixture.input_bytes);
    }
}

fn viewport_eviction(smoke: bool, hold_reader: bool) {
    println!("retained_rows,corpus,operation,sample,wall_ns,thread_cpu_ns,visual_rows,anchor_row,visual_anchor,lookup_thread_cpu_ns");
    let samples = if smoke { 16 } else { 1000 };
    for rows in [1024usize, 16_384, 49_152] {
        for (corpus, line, physical_rows) in [
            ("hard_breaks", "ordinary public terminal output 0123456789\r\n", 1),
            ("soft_wraps", "longer public terminal output repeated beyond one physical row and continued with an explicit ending\r\n", 2),
        ] {
            let mut terminal = Terminal::new(40, 80).unwrap();
            terminal.set_history_row_limit(rows);
            let input = line.repeat(64);
            for _ in 0..(rows + 64).div_ceil(64 * physical_rows) {
                terminal.feed(input.as_bytes()).unwrap();
            }
            assert_eq!(terminal.history_rows(), rows);
            let written = terminal.history_extent();
            let mut anchor = None;
            let mut reader: Option<Arc<HistoryLayout>> = None;
            for sample in 0..samples {
                // Commit exactly one physical row. In the wrapped corpus the
                // eviction alternately cuts a logical line and a hard break.
                terminal.feed(b"\r\n").unwrap();
                let expected_extent = written.start + sample as u64 + 1..written.end + sample as u64 + 1;
                assert_eq!(terminal.history_extent(), expected_extent);
                let clock = OperationClock::start();
                let layout = if hold_reader {
                    terminal.history_layout().unwrap()
                } else {
                    terminal.history_layout_for_viewport().unwrap()
                };
                let (wall, cpu) = clock.finish();
                if let Some(previous) = &reader {
                    assert_eq!(previous.anchor_at(0).unwrap().row, expected_extent.start - 1);
                }
                let visual_rows = layout.len();
                let lookup_rows: [usize; 32] =
                    std::array::from_fn(|index| (sample * 97 + index * 1511) % visual_rows);
                let clock = OperationClock::start();
                let mapped = lookup_rows.map(|row| {
                    let anchor = black_box(layout.anchor_at(row).unwrap());
                    black_box(layout.row_at(anchor))
                });
                let (_, lookup_cpu) = clock.finish();
                assert_eq!(mapped, lookup_rows);
                // Check a fixed source anchor as rows evict around it. Verify
                // a cold rebuild once per cohort, outside the timed samples.
                let anchor = *anchor.get_or_insert_with(|| layout.anchor_at(rows / 2).unwrap());
                let visual_anchor = layout.row_at(anchor);
                if terminal.retains_history_anchor(anchor) {
                    assert_eq!(layout.anchor_at(visual_anchor), Some(anchor));
                } else {
                    assert_eq!(visual_anchor, 0);
                }
                if sample == samples - 1 {
                    terminal.release_history_viewport();
                    let saved: Vec<_> = (0..visual_rows).map(|row| layout.anchor_at(row)).collect();
                    drop(layout);
                    drop(reader.take());
                    let rebuilt = terminal.history_layout().unwrap();
                    assert_eq!(rebuilt.len(), visual_rows);
                    assert!((0..visual_rows).all(|row| rebuilt.anchor_at(row) == saved[row]));
                } else if hold_reader {
                    reader = Some(layout);
                }
                let operation = if sample == 0 { "cold" } else { "refresh" };
                println!("{rows},{corpus},{operation},{sample},{wall},{cpu},{visual_rows},{},{visual_anchor},{lookup_cpu}", anchor.row);
            }
            terminal.release_history_viewport();
        }
    }
}

fn query_header() {
    println!("corpus,rows,bytes,query_index,query_hex,wall_ns,thread_cpu_ns,steps,found,revision,offset,total_rows,row_count,start,end,text_hex,extent_start,extent_end");
}

// Measure creation and steps through the first match or end. Emit the full
// result window as hex after stopping the clock, including empty miss fields.
fn time_query(t: &Terminal, corpus: &str, index: usize, query: &str) {
    use std::fmt::Write;
    let clock = OperationClock::start();
    let mut cursor = HistorySearch::new(query.to_owned(), SEARCH_BYTES).unwrap();
    let mut steps = 0usize;
    let result = loop {
        steps += 1;
        assert!(steps <= t.history_rows() + 1);
        match black_box(cursor.step(t).unwrap()) {
            HistorySearchProgress::Match(found) => break Some(found),
            HistorySearchProgress::End => break None,
            HistorySearchProgress::More => {}
        }
    };
    let (wall, cpu) = clock.finish();
    let hex = |text: &str| {
        let mut out = String::with_capacity(2 * text.len());
        for byte in text.bytes() {
            write!(out, "{byte:02x}").unwrap();
        }
        out
    };
    print!(
        "{corpus},{},{},{index},{},{wall},{cpu},{steps},",
        t.history_rows(),
        t.history_retained_bytes(),
        hex(query)
    );
    if let Some(hit) = result {
        assert_eq!(&hit.text[hit.range.clone()], query);
        print!(
            "1,{},{},{},{},{},{},{}",
            hit.revision,
            hit.offset,
            hit.total_rows,
            hit.row_count,
            hit.range.start,
            hit.range.end,
            hex(&hit.text)
        );
    } else {
        print!("0,0,0,0,0,0,0,");
    }

    let extent = t.history_extent();
    println!(",{},{}", extent.start, extent.end);
}

// The first miss includes the cost of reading a fresh archive. Subsequent
// searches use distinct literals. Keep result serialization out of the timer.
fn query_series(smoke: bool) {
    let inputs = &[
        "absent-needle-7ed7606e",
        "timeout waiting for response",
        "build agent missing",
        "not-found",
        "diagnostics",
        "2579284570284524",
        "runtime error",
        "compilation failed",
        "中文测试查询",
        "👩\u{200d}🔬 未找到",
        "abc12345",
        "界面：未连接",
        "unavailable",
        "WARNING",
        "grep:",
        "故障",
        "short",
        "search",
        "404",
        "deadbeef",
        "row=0006100",
        "row=0011100",
        "row=0021005",
        "row=0029783",
        "present-token",
        "explicit spaces",
        "e\u{301} a\u{308}",
        "👩\u{200d}💻 END",
        "aaaaaaaaaaaaaaaaaaaaaa",
        "public ascii 0123456789",
        "present-tokem",
        "界\u{301}",
        "QQQQQQQ",
        "🔴error",
    ];
    query_header();
    for style in [false, true] {
        let fixture = fixture(if smoke { 500 } else { 30_000 }, style);
        let t = &fixture.terminal;
        let corpus = if style { "mixed_style" } else { "mixed" };
        for (index, &query) in inputs.iter().enumerate() {
            time_query(t, corpus, index, query);
        }
    }
    assert_eq!(process_history_usage().retained_bytes, 0);
}

fn stream_line(corpus: &str, i: usize, rng: &mut u64) -> String {
    let label = format!("row={i:07} ");
    let row = match corpus {
        "short" => format!("{label}ok"),
        "log" => format!(
            "{label}INFO worker={} queue=slow event=http_request ok 200 elapsed=0.042",
            i % 19
        ),
        "repeat" => concat!(
            "message received. user connected. successful response, ",
            "ready for next change. keep waiting."
        )
        .to_owned(),
        "cjk" => format!("{label}{}", "文字输入输出".repeat(8)),
        "clusters" => format!(
            "{label}INFO worker={} 目标消息 e\u{301} a\u{308} 😀 ✍\u{fe0f} 👩\u{200d}💻 成功",
            i % 37
        ),
        "wrap" => format!("{label}{} end", "abcd efghij klmnop ".repeat(15)),
        "entropy" => {
            let mut text = label;
            for _ in 0..88 {
                *rng ^= *rng << 13;
                *rng ^= *rng >> 7;
                *rng ^= *rng << 17;
                text.push((32 + (*rng % 95) as u8) as char);
            }
            text
        }
        _ => unreachable!(),
    };
    row + "\r\n"
}

// Compare identical queries on an unchanged archive and during continuous
// eviction. Each burst is fed before timing the next fresh cursor.
fn stream_series(smoke: bool, append: bool) {
    let retained = if smoke { 512 } else { 32_000 };
    let lines = retained + 20;
    query_header();
    for corpus in [
        "short", "log", "repeat", "entropy", "cjk", "clusters", "wrap",
    ] {
        let mut t = Terminal::new(20, 120).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.set_history_row_limit(retained);
        let mut rng = 0x0613_51c0_4521_f4c7;
        let mut input = String::with_capacity(9 * 1024);
        for i in 0..lines {
            input.push_str(&stream_line(corpus, i, &mut rng));
            if input.len() >= 8192 {
                t.feed(input.as_bytes()).unwrap();
                input.clear();
            }
        }
        t.feed(input.as_bytes()).unwrap();
        let mut next = lines;
        let older = format!("row={:07}", lines - retained / 4);
        let recent = format!("row={:07}", lines - 40);
        let probes = [
            (0, "absent-needle-7ed7606e"),
            (1, "timeout waiting for response"),
            (1, "missing artifact"),
            (1, "unavailable request"),
            (1, "中文未找到"),
            (1, "search: no such pattern"),
            (1, "status=permission_denied"),
            (1, "error reading file"),
            (1, "✍\u{fe0f} 👩\u{200d}💻"),
            (5, "文字输入输出"),
            (13, older.as_str()),
            (37, "request timeout"),
            (64, "grep:"),
            (65, "INFO worker="),
            (2, recent.as_str()),
            (31, "successful response"),
            (7, "efghij klmnop abcd"),
            (4, "connection closed"),
        ];
        for (index, (burst, query)) in probes.into_iter().enumerate() {
            if append {
                for _ in 0..burst {
                    t.feed(stream_line(corpus, next, &mut rng).as_bytes())
                        .unwrap();
                    next += 1;
                }
            }
            assert!(t.history_retained_bytes() <= RETAINED_HISTORY_BYTES);
            time_query(&t, corpus, index, query);
        }
    }
    assert_eq!(process_history_usage().retained_bytes, 0);
}


fn resize_stages() {
    let mut f = fixture(360, true);
    let original = f.terminal.history_layout().unwrap();
    let oldest = original.anchor_at(0).unwrap();
    // Check all retained source rows through the copy witness in bounded spans.
    // The public primary-text API deliberately rejects one large range.
    let mut endpoints = vec![oldest];
    for row in ((oldest.row + 16)..f.copy_end.row).step_by(16) {
        endpoints.push(HistoryAnchor { row, column: 0 });
    }
    endpoints.push(f.copy_end);
    let exact: Vec<_> = endpoints.windows(2).map(|pair| {
        f.terminal.primary_text_range(pair[0], pair[1]).unwrap()
    }).collect();
    assert!(exact[0].contains("row=0000000 present-token"));
    println!("cycle,width,resize_wall_ns,resize_cpu_ns,viewport_wall_ns,viewport_cpu_ns,rows,retained_bytes,viewport_delivery_bytes");
    for cycle in 0..32 {
        for cols in [80, 120] {
            f.terminal.release_history_viewport();
            let resize = OperationClock::start();
            f.terminal.resize(40, cols).unwrap();
            let (resize_wall, resize_cpu) = resize.finish();
            let pull = OperationClock::start();
            let layout = f.terminal.history_layout_for_viewport().unwrap();
            let page = f.terminal.projected_history_viewport_page(
                &layout, layout.len().saturating_sub(40), 40
            ).unwrap();
            let page = black_box(page);
            let (view_wall, view_cpu) = pull.finish();
            let page_bytes = page.retained_delivery_bytes();
            drop(page);
            assert_eq!(layout.anchor_at(0).unwrap(), oldest);
            for (pair, expected) in endpoints.windows(2).zip(&exact) {
                assert_eq!(&f.terminal.primary_text_range(pair[0], pair[1]).unwrap(), expected);
            }
            assert_eq!(f.terminal.primary_text_range(f.copy_start, f.copy_end).unwrap(), f.expected_copy);
            println!(
                "{cycle},{cols},{resize_wall},{resize_cpu},{view_wall},{view_cpu},{},{},{}",
                layout.len(), f.terminal.history_retained_bytes(), page_bytes
            );
        }
    }
}

fn main() {
    if std::env::args().any(|arg| arg == "--resize-stages") {
        resize_stages();
        return;
    }
    let smoke = std::env::args().any(|argument| argument == "--smoke");
    if std::env::args().any(|argument| argument == "--query-series") {
        query_series(smoke);
        return;
    }
    let append = std::env::args().any(|arg| arg == "--append-series");
    if append || std::env::args().any(|arg| arg == "--stable-series") {
        stream_series(smoke, append);
        return;
    }
    if std::env::args().any(|argument| argument == "--viewport-eviction") {
        let hold_reader = std::env::args().any(|argument| argument == "--viewport-held");
        viewport_eviction(smoke, hold_reader);
        return;
    }
    let mixed_style = std::env::args().any(|argument| argument == "--mixed-style");
    println!("input_lines,corpus,operation,sample,nanoseconds,thread_cpu_ns,steps,matches,retained_rows,retained_bytes,history_budget_bytes,extent_start,extent_end,page_bytes,process_history_current_bytes,process_history_peak_bytes,max_search_slice_cpu_ns,input_bytes,setup_wall_ns,setup_cpu_ns,sequence");
    let volumes: &[usize] = if mixed_style {
        &[10_000]
    } else if smoke {
        &[100, 1_000, 10_000]
    } else {
        &[10_000, 100_000, 1_000_000]
    };
    for &lines in volumes {
        run(lines, smoke, mixed_style);
    }
    assert_eq!(
        process_history_usage().retained_bytes,
        0,
        "fixture history charge survived release"
    );
}
