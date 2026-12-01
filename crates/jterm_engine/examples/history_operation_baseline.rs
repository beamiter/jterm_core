//! E05 production-budget history operations on fixed public Unicode fixtures.

#[path = "support/operation_clock.rs"]
mod operation_clock;

use jterm_engine::{
    history_reflow::HistoryAnchor,
    history_search::{HistorySearch, HistorySearchProgress},
    retained_history::{process_history_usage, RETAINED_HISTORY_BYTES},
    terminal::Terminal,
};
use operation_clock::OperationClock;
use std::hint::black_box;

const SEARCH_BYTES: usize = 256 * 1024;
const ABSENT: &str = "absent-needle-7ed7606e";
const PRESENT: &str = "present-token";

fn line(index: usize) -> (String, String) {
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

fn fixture(lines: usize) -> Fixture {
    let mut terminal = Terminal::new(40, 120).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.enable_primary_reflow();
    terminal.set_history_row_limit(lines.saturating_mul(2));
    let mut witness = None;
    let mut input_bytes = 0;
    for index in 0..lines {
        let (encoded, text) = line(index);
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

fn run(lines: usize, smoke: bool) {
    let setup = OperationClock::start();
    let mut fixture = fixture(lines);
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
        println!("{lines},mixed_public,{operation},{operation_sample},{wall_ns},{cpu_ns},{steps},{matches},{},{},{RETAINED_HISTORY_BYTES},{},{},{page_bytes},{},{},{max_slice_cpu_ns},{},{setup_wall},{setup_cpu},{sample}",
            fixture.terminal.history_rows(), fixture.terminal.history_retained_bytes(),
            extent.start, extent.end, usage.retained_bytes, usage.peak_retained_bytes, fixture.input_bytes);
    }
}

fn main() {
    let smoke = std::env::args().any(|argument| argument == "--smoke");
    println!("input_lines,corpus,operation,sample,nanoseconds,thread_cpu_ns,steps,matches,retained_rows,retained_bytes,history_budget_bytes,extent_start,extent_end,page_bytes,process_history_current_bytes,process_history_peak_bytes,max_search_slice_cpu_ns,input_bytes,setup_wall_ns,setup_cpu_ns,sequence");
    for lines in if smoke {
        [100, 1000, 10000]
    } else {
        [10000, 100000, 1000000]
    } {
        run(lines, smoke);
    }
    assert_eq!(
        process_history_usage().retained_bytes,
        0,
        "fixture history charge survived release"
    );
}
