//! E07 engine parser/grid, frame and exact-copy costs on public Unicode text.
//! Font shaping, fallback, glyph atlases, IME and presentation are separate scopes.

#[path = "support/operation_clock.rs"]
mod operation_clock;

use jterm_engine::terminal::Terminal;
use operation_clock::OperationClock;
use std::{hint::black_box, sync::Arc};

fn fixture(name: &str) -> (Vec<u8>, String) {
    // Exercise common short SGR widths, color planes, and a mixed run.
    let sgr = match name {
        "named" => "32",
        "indexed" => "38;5;143",
        "indexed_bold" => "1;38;5;229",
        "indexed_bg" => "48;5;99",
        "indexed_ul" => "58;5;13",
        "rgb" => "38;2;112;223;4",
        "rgb_pair" => "1;38;2;12;63;124;48;2;7;23;45",
        "several" => "1;3;4;7;35;44",
        _ => "",
    };
    if !sgr.is_empty() {
        let text = "test ";
        let repetitions = 4096 / text.len();
        return (
            format!("\x1b[{sgr}m{text}\x1b[0m")
                .repeat(repetitions)
                .into_bytes(),
            text.repeat(repetitions),
        );
    }
    let text = match name {
        "ascii_code" => "pub fn example() { value + 1 } ",
        "chinese" => "中文终端公开文本 ",
        "chinese_punctuation" => "正在加载，请稍候。已更新（３２）项！",
        "japanese" => "ターミナルで日本語を表示します。",
        "korean" => "터미널에서 한글을 표시합니다. ",
        "cjk_labels" => "构建完成 ok 所用时间 33ms 退出码 success ",
        "cjk_keycaps" => "端口 22 状态 A1\u{fe0f}\u{20e3} ",
        "single_han" => "界 ready. ",
        "single_emoticon" => "🙂 ready. ",
        "single_labels" => "年 2026 月 12 日 31 \u{1f600} ready. \u{20000} ok ",
        "single_isolated" => "界 ready. ",
        "styled_han" => "状态 200",
        "styled_kana" => "タスク ready ",
        "styled_emoji" => "🙂 running ",
        "styled_hangul" => "완료 32ms ",
        "styled_plain" => "安装完成",
        "styled_keycap" => "状态 A1\u{fe0f}\u{20e3} ",
        "styled_ascii" => "status 200 ",
        "combining" => "e\u{301} a\u{308} n\u{303} ",
        "combining_dense" => "a\u{300}o\u{308}e\u{301}n\u{303}",
        "combining_prose" => "Cafe\u{301} de\u{301}ja\u{300} re\u{301}serve\u{301}, the\u{301} a\u{300} volonte\u{301}. ",
        "combining_sparse" => "One Cafe\u{301} per line with an extended plain ASCII description. ",
        "precomposed" => "Café déjà réservé, thé à volonté. ",
        "emoji_variants" => "♥\u{fe0e} ♥\u{fe0f} ☀\u{fe0e} ☀\u{fe0f} ",
        "zwj" => "👩\u{200d}💻 👨\u{200d}👩\u{200d}👧\u{200d}👦 👍🏽 ",
        "flags" => "🇨🇳 🇫🇷 🇯🇵 ",
        "mixed_styles" => "public 中文 e\u{301} ",
        _ => unreachable!(),
    };
    let repetitions = 4096 / text.len();
    let expected = text.repeat(repetitions);
    let input = if name.starts_with("styled_") || matches!(name, "mixed_styles" | "single_isolated")
    {
        format!("\x1b[1;31m{text}\x1b[0m").repeat(repetitions)
    } else {
        expected.clone()
    };
    (input.into_bytes(), expected)
}

fn record(
    name: &str,
    operation: &str,
    sample: usize,
    clock: OperationClock,
    input_bytes: usize,
    copy_bytes: usize,
    terminal: &Terminal,
) {
    let (wall, cpu) = clock.finish();
    println!(
        "{name},{operation},{sample},{wall},{cpu},{input_bytes},{copy_bytes},40,120,{}",
        terminal.history_retained_bytes()
    );
}

fn main() {
    if std::env::args().any(|arg| matches!(arg.as_str(), "-h" | "--help")) {
        println!("Usage: unicode_operation_baseline [--smoke] [--cjk | --wide-ascii | --styled-wide | --marks | --sgr]");
        println!("  --sgr    Compare named, indexed and RGB colors on short ASCII labels");
        println!("  --smoke  Run two samples per corpus instead of one hundred");
        return;
    }
    let smoke = std::env::args().any(|argument| argument == "--smoke");
    let samples = if smoke { 2 } else { 100 };
    println!("corpus,operation,sample,nanoseconds,thread_cpu_ns,input_bytes,expected_copy_bytes,rows,cols,retained_history_bytes");
    let corpora: &[&str] = if std::env::args().any(|argument| argument == "--cjk") {
        &["chinese", "chinese_punctuation", "japanese", "korean"]
    } else if std::env::args().any(|argument| argument == "--wide-ascii") {
        &[
            "cjk_labels",
            "cjk_keycaps",
            "single_han",
            "single_emoticon",
            "single_labels",
            "single_isolated",
        ]
    } else if std::env::args().any(|argument| argument == "--styled-wide") {
        &[
            "styled_han",
            "styled_kana",
            "styled_emoji",
            "styled_hangul",
            "styled_plain",
            "styled_keycap",
            "styled_ascii",
        ]
    } else if std::env::args().any(|argument| argument == "--sgr") {
        &[
            "named",
            "indexed",
            "indexed_bold",
            "indexed_bg",
            "indexed_ul",
            "rgb",
            "rgb_pair",
            "several",
        ]
    } else if std::env::args().any(|argument| argument == "--marks") {
        &[
            "combining",
            "combining_dense",
            "combining_prose",
            "combining_sparse",
            "precomposed",
        ]
    } else {
        &[
            "ascii_code",
            "chinese",
            "combining",
            "emoji_variants",
            "zwj",
            "flags",
            "mixed_styles",
        ]
    };
    for &name in corpora {
        let (input, expected) = fixture(name);
        for sample in 0..samples {
            let mut terminal = Terminal::new(40, 120).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            terminal.enable_primary_reflow();
            let start = terminal.primary_cursor_anchor().unwrap();
            let clock = OperationClock::start();
            black_box(terminal.feed(black_box(&input)).unwrap());
            record(
                name,
                "feed_cold",
                sample,
                clock,
                input.len(),
                expected.len(),
                &terminal,
            );
            let end = terminal.primary_cursor_anchor().unwrap();
            assert_eq!(
                terminal.history_rows(),
                0,
                "fixture must remain inside the live grid"
            );

            let clock = OperationClock::start();
            let frame = black_box(terminal.frame().unwrap());
            record(
                name,
                "frame_capture",
                sample,
                clock,
                input.len(),
                expected.len(),
                &terminal,
            );
            let clock = OperationClock::start();
            let repeated = black_box(terminal.frame().unwrap());
            record(
                name,
                "frame_reuse",
                sample,
                clock,
                input.len(),
                expected.len(),
                &terminal,
            );
            assert!(Arc::ptr_eq(&frame.shared_rows(), &repeated.shared_rows()));

            let clock = OperationClock::start();
            let copied = black_box(terminal.primary_text_range(start, end).unwrap());
            record(
                name,
                "copy_exact",
                sample,
                clock,
                input.len(),
                expected.len(),
                &terminal,
            );
            assert_eq!(
                copied.as_bytes(),
                expected.as_bytes(),
                "Unicode copy changed original scalar bytes"
            );

            terminal.feed(b"\x1b[2J\x1b[H").unwrap();
            let clock = OperationClock::start();
            black_box(terminal.feed(black_box(&input)).unwrap());
            record(
                name,
                "feed_warm",
                sample,
                clock,
                input.len(),
                expected.len(),
                &terminal,
            );
            let end = terminal.primary_cursor_anchor().unwrap();
            assert_eq!(terminal.primary_text_range(start, end).unwrap(), expected);
        }
    }
}
