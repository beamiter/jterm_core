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
fn query_series(smoke: bool, short: bool) {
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
    let short_inputs = [
        "界", "读", "错", "字", "搜", "表", "新", "页", "ERR", "GET", "404", "502", "503", "中",
        "文", "e\u{301}", "ing", "^", "!", "é", "ø", "Ω", "Я", "ش", "\u{301}",
    ];
    let inputs: &[&str] = if short { &short_inputs } else { inputs };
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

// Distinct request IDs keep the final bytes of each row independent. Search
// the same log in both orders to exercise changes in index coverage.
fn log_series(smoke: bool, shared_prefix: bool) {
    let rows = if smoke { 512 } else { 32_000 };
    query_header();
    for (corpus, initial) in [
        ("long_first", ["request failed", "!"]),
        ("short_first", ["!", "trace=0000000000000000"]),
    ] {
        let mut t = Terminal::new(1, 120).unwrap();
        t.set_history_row_limit(rows);
        for i in 1..=rows {
            let id = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            t.feed(
                format!(
                    "row={i:07} INFO response=200 trace={id:016x} span={:016x} parent={:016x}\r\n",
                    id.rotate_left(17),
                    id.rotate_right(31)
                )
                .as_bytes(),
            )
            .unwrap();
        }
        assert_eq!(t.history_rows(), rows);
        let prefix_probes = [
            "response=ERR",
            "response=200 trace=?",
            "response=200 trace=失败",
            "response=200 trace=0123456789abcdef!",
            "row=0000009 WARN",
            "INFO response=200 trace=!",
            "INFO response=200 trace=0000000000000000",
            "row=0000033 INFO response=200",
            "INFO response=200",
        ];
        let probes = [
            "ERR",
            "GET",
            "PUT",
            "IO",
            "?",
            "%",
            "!",
            "404",
            "502",
            "Í",
            "新",
            "row=0000033",
            "INFO",
            "response=201",
            "trace=",
            "id",
        ];
        let probes: &[&str] = if shared_prefix {
            &prefix_probes
        } else {
            &probes
        };
        for (index, query) in initial
            .into_iter()
            .chain(probes.iter().copied())
            .enumerate()
        {
            time_query(&t, corpus, index, query);
        }
    }
    assert_eq!(process_history_usage().retained_bytes, 0);
}

// A timestamped log starts each new line with '2'. A query ending in '2'
// or '202' could straddle that boundary only if the line was soft-wrapped.
// Compare the same probes with and without one new row between searches.
fn rolling_log_series(smoke: bool, shifted: bool) {
    let rows = if smoke { 512 } else { 32_000 };
    query_header();
    for (corpus, append) in [("stable", false), ("rolling", true)] {
        let mut t = Terminal::new(1, 120).unwrap();
        t.set_history_row_limit(rows);
        let feed = |t: &mut Terminal, i: usize| {
            let id = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            // Keep row widths constant while moving one separator
            // through twelve different columns of the same block.
            let field = if shifted {
                let offset = i % 12;
                format!("{}:{} ", "a".repeat(offset), "b".repeat(20 - offset))
            } else {
                String::new()
            };
            t.feed(
                format!(
                    "2026-12-29T04:00:00Z INFO row={i:07} status=200 worker=1 {field}trace={id:016x}\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        };
        for i in 1..=rows {
            feed(&mut t, i);
        }
        for (index, query) in [
            "missing record",
            "status=502",
            "errno=2",
            "status=202",
            "request id=2",
            "version=2",
            "retry=2",
            "status=503",
            "errno=3",
            "request id=3",
            "row=0000132",
            "status=200",
        ]
        .into_iter()
        .enumerate()
        {
            if append && index > 0 {
                feed(&mut t, rows + index);
            }
            assert_eq!(t.history_rows(), rows);
            time_query(&t, corpus, index, query);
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

// Page jumps exercise materialization rather than repeated cache hits.
// Narrower widths split or join the original annotation coordinates.
fn viewport_pages(smoke: bool) {
    let iterations = if smoke { 8 } else { 1024 };
    println!("corpus,columns,iterations,page_rows,wall_ns,thread_cpu_ns,clusters,delivery_bytes");
    for (corpus, fragment) in [
        ("ascii", "status"),
        ("mixed", "e\u{301} café"),
        (
            "combining",
            "e\u{301}a\u{308}o\u{302}i\u{301}u\u{308}n\u{303}",
        ),
        ("emoji", "👩\u{200d}💻👍🏽🇨🇳"),
    ] {
        let mut terminal = Terminal::new(40, 120).unwrap();
        terminal.enable_grapheme_clusters();
        for index in 0..240 {
            let line = format!("{index:04} {}\r\n", fragment.repeat(16));
            terminal.feed(line.as_bytes()).unwrap();
        }
        for columns in [120, 67] {
            terminal.resize(40, columns).unwrap();
            let layout = terminal.history_layout_for_viewport().unwrap();
            let read = |i: usize| {
                terminal
                    .projected_history_viewport_rows(&layout, (i % 4) * 40, 40)
                    .unwrap()
            };
            let page = read(3);
            let clusters: usize = (0..page.row_count)
                .map(|i| page.row_clusters(i).count())
                .sum();
            assert_eq!(page.row_count, 40);
            assert_eq!(clusters == 0, corpus == "ascii");
            let clock = OperationClock::start();
            for i in 0..iterations {
                black_box(read(i));
            }
            let (wall, cpu) = clock.finish();
            println!(
                "{corpus},{columns},{iterations},40,{wall},{cpu},{clusters},{}",
                page.retained_delivery_bytes()
            );
        }
    }
}

// Alternate between two viewport origins. A retained previous page must
// keep its original rows when the next viewport is delivered.
fn viewport_scroll(smoke: bool) {
    println!("corpus,rows,delta,held,iterations,wall_ns,thread_cpu_ns,delivery_bytes,signature");
    for (corpus, unit) in [
        ("ascii", "main.rs:9912 error!"),
        ("mixed", "界 e\u{301} ❄️ 🙂 🎁"),
        (
            "styled",
            "\x1b[32mPASS\x1b[0m ✅ ok \x1b[34mfile.rs\x1b[0m ",
        ),
    ] {
        let mut t = Terminal::new(4, 120).unwrap();
        t.enable_grapheme_clusters();
        for i in 0..360 {
            t.feed(format!("{i:05} {}\r\n", unit.repeat(5)).as_bytes())
                .unwrap();
        }
        let layout = t.history_layout_for_viewport().unwrap();
        for rows in [16, 40, 128] {
            for delta in [0, 1, 3, 8, rows] {
                for held in [false, true] {
                    let start = |i: usize| 5 + (i % 2) * delta;
                    let read = |i| {
                        t.projected_history_viewport_rows(&layout, start(i), rows)
                            .unwrap()
                    };
                    for i in 0..4 {
                        let page = read(i);
                        let fresh = t.projected_history_page(&layout, start(i), rows).unwrap();
                        assert_eq!(page.row_count, rows);
                        assert_eq!(page.selection_text(0, 0, rows, 0).unwrap(), fresh.text);
                        for row in 0..rows {
                            assert_eq!(page.row(row), fresh.row(row));
                            assert!(page.row_clusters(row).eq(fresh.row_clusters(row)));
                        }
                    }
                    let iterations = if smoke {
                        8
                    } else if delta == rows {
                        144
                    } else if delta == 0 {
                        2048
                    } else {
                        768
                    };
                    let mut signature = 0u64;
                    let initial = read(0);
                    let bytes = initial.retained_delivery_bytes();
                    let mut previous = held.then_some(initial);
                    let clock = OperationClock::start();
                    for i in 0..iterations {
                        let page = black_box(read(i + 1));
                        signature = signature
                            .wrapping_mul(17)
                            .wrapping_add(page.row(0).unwrap().cells[4].character as u64);
                        if held {
                            previous = Some(page);
                        }
                    }
                    let (wall, cpu) = clock.finish();
                    black_box(previous);
                    println!("{corpus},{rows},{delta},{held},{iterations},{wall},{cpu},{bytes},{signature}");
                }
            }
        }
    }
}

// Keep page capture and the boundary checksum outside the measured loop.
fn copy_pages(smoke: bool, selection: bool) {
    let repetitions = if smoke { 2 } else { 64 };
    let output = if selection { "text" } else { "boundary" };
    println!("rows,cols,corpus,sample,repetitions,wall_ns,thread_cpu_ns,{output}_checksum");
    for (rows, cols) in [(40, 120), (128, 256)] {
        for corpus in [
            "ascii",
            "padded",
            "one_wide",
            "one_cluster",
            "one_wrap",
            "mixed",
            "wide",
            "clusters",
        ] {
            let mut terminal = Terminal::new(2, cols).unwrap();
            terminal.enable_grapheme_clusters();
            let plain = "x".repeat(cols - 8);
            let wide = "界🦀".repeat((cols - 8) / 4);
            let clusters = "e\u{301}".repeat(cols / 2);
            let wrapped = "x".repeat(cols + 8);
            for row in 0..rows {
                let line = match corpus {
                    "padded" => "status: running",
                    "one_wide" if row == rows - 1 => &wide,
                    "one_cluster" if row == rows / 2 => &clusters,
                    "one_wrap" if row == rows / 2 => &wrapped,
                    "mixed" if row % 8 == 2 => &wide,
                    "mixed" if row % 8 == 4 => &clusters,
                    "wide" => &wide,
                    "clusters" => &clusters,
                    _ => &plain,
                };
                terminal.feed(line.as_bytes()).unwrap();
                terminal.feed(b"\r\n").unwrap();
            }
            terminal.feed(b"\r\n").unwrap();
            let page = terminal.history_page(0, rows).unwrap();
            assert_eq!(page.row_count, rows);
            if selection {
                assert_eq!(page.selection_text(0, 0, rows, 0).unwrap(), page.text);
                let measure = |name: &str, range: (usize, usize, usize, usize), reps: usize| {
                    let (r, c, end_row, end_col) = range;
                    let copy = || {
                        black_box(&page)
                            .selection_text(r, c, end_row, end_col)
                            .unwrap()
                    };
                    let checksum = copy().bytes().fold(0u64, |acc, byte| {
                        acc.wrapping_mul(31).wrapping_add(u64::from(byte))
                    });
                    for sample in 0..if smoke { 2 } else { 9 } {
                        let clock = OperationClock::start();
                        for _ in 0..reps {
                            black_box(copy());
                        }
                        let (wall, cpu) = clock.finish();
                        println!("{rows},{cols},{name},{sample},{reps},{wall},{cpu},{checksum}");
                    }
                };
                measure(corpus, (0, 0, rows, 0), repetitions);
                if matches!(corpus, "ascii" | "clusters") {
                    let end = if corpus == "ascii" {
                        cols - 8
                    } else {
                        cols / 2
                    };
                    measure(&format!("{corpus}_head"), (0, 0, 0, 8), repetitions * 64);
                    measure(
                        &format!("{corpus}_tail"),
                        (0, end - 8, 0, end),
                        repetitions * 64,
                    );
                }
                continue;
            }
            let expected = page.copy_offsets_utf16().unwrap();
            assert_eq!(
                *expected.last().unwrap().last().unwrap() as usize,
                page.text.encode_utf16().count()
            );
            let checksum = expected.iter().flatten().fold(0u64, |acc, &value| {
                acc.wrapping_mul(31).wrapping_add(u64::from(value))
            });
            for sample in 0..if smoke { 2 } else { 9 } {
                let clock = OperationClock::start();
                for _ in 0..repetitions {
                    black_box(black_box(&page).copy_offsets_utf16().unwrap());
                }
                let (wall, cpu) = clock.finish();
                println!("{rows},{cols},{corpus},{sample},{repetitions},{wall},{cpu},{checksum}");
            }
        }
    }
}

// Reuse the destination to measure formatting, excluding PTY population.
// Preserve an independent copy of the expected bytes before applying SGR.
fn retained_text(smoke: bool) {
    let rows = if smoke { 64 } else { 1024 };
    let iterations = if smoke { 2 } else { 32 };
    println!("corpus,rows,iterations,wall_ns,thread_cpu_ns,bytes");
    for (corpus, fragment, styled) in [
        ("plain", "status ok ", false),
        ("sparse", "build complete ", false),
        ("styled", "build complete ", true),
        ("unicode", "préparation ", false),
        (
            "dense",
            "e\u{301}a\u{308}o\u{302}i\u{301}u\u{308}n\u{303}",
            false,
        ),
        ("wide", "界 e\u{301} 🙂 ", true),
    ] {
        let suffix = if matches!(corpus, "sparse" | "styled" | "unicode") {
            "cafe\u{301}.rs"
        } else {
            "done"
        };
        let body = fragment.repeat(6);
        let mut terminal = Terminal::new(8, 120).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.set_history_row_limit(rows);
        let mut expected = String::new();
        for i in 0..rows {
            let line = format!("{i:05} {body}{suffix}");
            expected.push_str(&line);
            expected.push('\n');
            if styled {
                terminal.feed(b"\x1b[32m").unwrap();
            }
            terminal.feed(line.as_bytes()).unwrap();
            terminal.feed(b"\x1b[m\r\n").unwrap();
        }
        let mut output = Vec::new();
        terminal.write_retained_text(&mut output).unwrap();
        assert!(output == expected.as_bytes(), "{corpus}");
        let clock = OperationClock::start();
        for _ in 0..iterations {
            output.clear();
            terminal.write_retained_text(&mut output).unwrap();
            black_box(&output);
        }
        let (wall, cpu) = clock.finish();
        assert!(output == expected.as_bytes(), "{corpus}");
        println!("{corpus},{rows},{iterations},{wall},{cpu},{}", output.len());
    }
}

fn main() {
    let smoke = std::env::args().any(|argument| argument == "--smoke");
    if std::env::args().any(|argument| argument == "--retained-text") {
        retained_text(smoke);
        return;
    }
    let shifted = std::env::args().any(|argument| argument == "--shifted-log-series");
    if shifted || std::env::args().any(|argument| argument == "--rolling-log-series") {
        rolling_log_series(smoke, shifted);
        return;
    }
    let shared_prefix = std::env::args().any(|argument| argument == "--log-prefix-series");
    if shared_prefix || std::env::args().any(|argument| argument == "--log-series") {
        log_series(smoke, shared_prefix);
        return;
    }
    if std::env::args().any(|argument| argument == "--viewport-scroll") {
        viewport_scroll(smoke);
        return;
    }
    let selection = std::env::args().any(|arg| arg == "--selection-text");
    if selection || std::env::args().any(|arg| arg == "--copy-offsets") {
        copy_pages(smoke, selection);
        return;
    }
    if std::env::args().any(|arg| arg == "--viewport-pages") {
        viewport_pages(smoke);
        return;
    }
    let short = std::env::args().any(|argument| argument == "--short-series");
    if short || std::env::args().any(|argument| argument == "--query-series") {
        query_series(smoke, short);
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
