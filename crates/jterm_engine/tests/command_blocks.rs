use jterm_engine::{
    block_contract::{CompletedBlockOutcome, CompletionProvenance},
    command_blocks::{OutputUnavailable, MAX_OUTPUT_BYTES},
    terminal::{Terminal, MAX_FEED_BYTES},
};

const START: &[u8] =
    b"\x1b]133;A\x07PROMPT\x1b]133;B\x07ECHOED COMMAND\r\n\x1b]133;C;id=one;session_id=local-one;seq=1;started_at_ms=101;cmdline_url=printf%20sample;cwd_url=%2Ftmp\x07";
const END: &[u8] = b"\x1b]133;D;7;id=one;session_id=other;seq=999;started_at_ms=999\x1b\\";

#[test]
fn concealed_output_is_blank_in_plain_captures_across_parser_splits() {
    let output = concat!(
        "before \x1b]8;;https://concealed.test/file\x1b\\",
        "\x1b[8m./隐藏.txt\x1b[28m\x1b]8;;\x1b\\",
        " \x1b]8;;https://visible.test/path\x1b\\",
        "\x1b[1mshown\x1b[0m\x1b]8;;\x1b\\\r\n"
    );
    let packet = [START, output.as_bytes(), END].concat();
    let expected = format!("before {} shown\n", " ".repeat("./隐藏.txt".len()));
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(8, 80).unwrap();
        terminal.enable_hyperlinks(|_, target| target.starts_with("https://"));
        terminal.observe_command_blocks();
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let block = &terminal.completed_command_blocks().unwrap()[0];
        let text = block.output.as_ref().unwrap();
        assert_eq!(text, &expected, "split {split}");
        let annotations = block.output_annotations.as_ref().unwrap();
        assert!(annotations.valid_for(text));
        assert_eq!(annotations.links.len(), 1);
        assert_eq!(annotations.links[0].target, "https://visible.test/path");
        assert_eq!(&text[annotations.links[0].bytes.clone()], "shown");
        assert_eq!(annotations.spans.len(), 2);
        assert!(annotations.spans[0].style.flags.concealed());
        assert!(annotations.spans[1].style.flags.bold());
        assert_eq!(&text[annotations.spans[1].bytes.clone()], "shown");
        assert_eq!(block.output_omitted_bytes, 0);
        let source = block.output_source.as_ref().unwrap();
        assert_eq!(source.bytes.end - source.bytes.start, output.len() as u64);
    }
}

#[test]
fn concealed_output_stays_blank_when_annotation_or_text_budgets_are_exhausted() {
    use jterm_engine::archived_text::MAX_ARCHIVE_SPANS;
    let fragmented = "\x1b[31mx\x1b[32my".repeat(MAX_ARCHIVE_SPANS);
    let hidden = "\x1b[8m./hidden-file\x1b[28m";
    let oversized = "x".repeat(MAX_OUTPUT_BYTES);
    for (prefix, suffix) in [
        (fragmented.as_str(), ""),
        ("", fragmented.as_str()),
        (oversized.as_str(), ""),
    ] {
        let mut terminal = Terminal::new(8, 80).unwrap();
        terminal.observe_command_blocks();
        terminal.feed(START).unwrap();
        for part in [prefix, hidden, suffix, "\x1b[0m\r\nvisible"] {
            for chunk in part.as_bytes().chunks(MAX_FEED_BYTES) {
                terminal.feed(chunk).unwrap();
            }
        }
        terminal.feed(END).unwrap();
        let block = &terminal.completed_command_blocks().unwrap()[0];
        let text = block.output.as_ref().unwrap();
        assert!(!text.contains("hidden-file"));
        assert!(text.contains(&" ".repeat("./hidden-file".len())));
        assert!(text.ends_with("\nvisible"));
        assert!(block.output_annotations.is_none());
        assert_eq!(
            block.output_omitted_bytes,
            (prefix.len() + suffix.len() + "./hidden-file\nvisible".len())
                .saturating_sub(MAX_OUTPUT_BYTES)
        );
    }
}

#[test]
fn inhibited_alternate_controls_preserve_literal_primary_output_at_every_split() {
    let output = b"A\x1b[?1046;1049l\x1b[?1049hB\x1b[?1048;1049l\x1b[?1046s\
                   \x1b[?47;1046hC\x1b[?1046r\x1b[?1046$pD";
    let packet = [START, output, END].concat();
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(6, 40).unwrap();
        terminal.observe_command_blocks();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, b"\x1b[?1046;1$y");
        assert!(!terminal.alternate_screen_active());
        let records = terminal.completed_command_blocks().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].output.as_deref(), Ok("ABCD"), "split {split}");
        assert_eq!(
            records[0].output_source.as_ref().unwrap().bytes,
            START.len() as u64..(START.len() + output.len()) as u64
        );
    }
}

#[test]
fn forced_alternate_exit_with_a_live_cursor_keeps_the_screen_operation_fallback() {
    for setup in [b"\x1b[?1046l".as_slice(), b"\x1b[?1046r"] {
        let mut terminal = Terminal::new(6, 40).unwrap();
        terminal.observe_command_blocks();
        terminal.feed(b"\x1b[?1046l\x1b[?1046s\x1b[?1046h").unwrap();
        terminal.feed(START).unwrap();
        terminal.feed(b"before\x1b[?1049h\x1b[1;1HALT").unwrap();
        assert!(terminal.alternate_screen_active());
        terminal.feed(setup).unwrap();
        assert!(!terminal.alternate_screen_active());
        terminal.feed(b"after").unwrap();
        terminal.feed(END).unwrap();
        let records = terminal.completed_command_blocks().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].output, Err(OutputUnavailable::ScreenOperation));
    }
}

#[test]
fn submitting_a_line_revokes_recall_until_the_next_complete_prompt() {
    let mut terminal = Terminal::new(3, 16).unwrap();
    terminal.observe_command_blocks();
    terminal.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07").unwrap();
    assert_eq!(terminal.command_prompt_generation(), Some(1));
    terminal.observe_prompt_input(b"printf hello");
    assert!(terminal.command_prompt_ready());
    assert_eq!(terminal.command_prompt_generation(), Some(1));
    terminal.observe_prompt_input(b"\r");
    assert!(!terminal.command_prompt_ready());
    assert_eq!(terminal.command_prompt_generation(), None);
    terminal
        .feed(b"\x1b]133;C;id=one;cmdline_url=printf%20hello\x07hello\r\n")
        .unwrap();
    assert!(terminal.command_running());
    terminal.feed(b"\x1b[?1049h").unwrap();
    assert!(terminal.alternate_screen_active());
    assert_eq!(terminal.command_prompt_generation(), None);
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert!(!terminal.alternate_screen_active());
    terminal.feed(END).unwrap();
    assert!(!terminal.command_running());
    assert_eq!(terminal.completed_command_blocks().unwrap().len(), 1);
    terminal.feed(b"\x1b]133;A\x07$ ").unwrap();
    assert!(!terminal.command_prompt_ready());
    terminal.feed(b"\x1b]133;B\x07").unwrap();
    assert!(terminal.command_prompt_ready());
    assert_eq!(terminal.command_prompt_generation(), Some(2));
}

#[test]
fn real_feed_markers_survive_every_fragment_boundary_without_capturing_prompt_or_styles() {
    let packet = [
        START,
        b"\x1b]7;file://localhost/tmp\x1b\\\x1b]1337;CurrentDir=/tmp\x07",
        "\x1b[31m输出\x1b[0m\r\nsecond\r\n".as_bytes(),
        END,
        b"\x1b]133;A\x07NEXT PROMPT",
    ]
    .concat();
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 8).unwrap();
        terminal.observe_command_blocks();
        for bytes in [&packet[..split], &packet[split..]] {
            assert!(terminal.feed(bytes).unwrap().is_empty());
        }
        let blocks = terminal.completed_command_blocks().unwrap();
        assert_eq!(blocks.len(), 1);
        let block = &blocks[0];
        assert_eq!(block.sequence, 1);
        assert_eq!(block.shell_sequence, Some(1));
        let metadata = block.start_metadata();
        assert_eq!(metadata.id.as_deref(), Some("one"));
        assert_eq!(metadata.session_id.as_deref(), Some("local-one"));
        assert_eq!(metadata.seq, Some(1));
        assert_eq!(metadata.started_at_ms, Some(101));
        assert_eq!(block.execution_id, "one");
        assert_eq!(block.command, "printf sample");
        assert_eq!(block.cwd.as_deref(), Some("/tmp"));
        assert_eq!(block.output, Ok("输出\nsecond\n".into()));
        assert_eq!(block.outcome, CompletedBlockOutcome::Failed(7));
        assert_eq!(block.provenance, CompletionProvenance::ShellReported);
        let source = block.output_source.as_ref().unwrap();
        let end = packet.len() - END.len() - b"\x1b]133;A\x07NEXT PROMPT".len();
        assert_eq!(source.bytes, START.len() as u64..end as u64);
        assert_eq!((source.start_event, source.end_event), (3, 4));
        assert_eq!(source.start_size, (8, 3));
        assert_eq!(source.end_size, (8, 3));
        assert!(!source.resized);
    }
}

#[test]
fn disabled_observation_and_replaced_or_unmatched_records_stay_inert() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.feed(&[START, END].concat()).unwrap();
    assert!(terminal.completed_command_blocks().is_none());
    terminal.observe_command_blocks();
    let stream = [
        b"\x1b]133;C;id=one;command=bare\x07\x1b]133;D;0;id=one\x07".as_slice(),
        START,
        b"\x1b]133;D;0;id=two\x07",
        END,
        START,
        b"\x1b]133;A\x07",
        END,
        b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=one;command=x;cmd_truncated=1\x07",
        END,
    ];
    terminal.feed(&stream.concat()).unwrap();
    assert!(terminal.completed_command_blocks().unwrap().is_empty());

    terminal
        .feed(&[START, b"\x1b]133;D;id=one\x07"].concat())
        .unwrap();
    let record = &terminal.completed_command_blocks().unwrap()[0];
    assert_eq!(record.outcome, CompletedBlockOutcome::Unknown);
    assert_eq!(record.output, Ok(String::new()));
}

#[test]
fn fullscreen_cursor_rewrites_and_large_outputs_leave_bounded_status_records() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.observe_command_blocks();
    for output in [
        b"prefix\x1b[?47hPRIVATE\x1b[?47lpostfix".as_slice(),
        b"overwrite\rnew",
        b"overwrite\x1b[2Knew",
    ] {
        terminal.feed(&[START, output, END].concat()).unwrap();
    }
    terminal.feed(START).unwrap();
    terminal.resize(3, 9).unwrap();
    terminal.feed(END).unwrap();
    assert!(terminal
        .completed_command_blocks()
        .unwrap()
        .iter()
        .all(|block| block.output == Err(OutputUnavailable::ScreenOperation)));

    terminal.feed(START).unwrap();
    let oversized = vec![b'x'; MAX_OUTPUT_BYTES + 1];
    for chunk in oversized.chunks(MAX_FEED_BYTES) {
        terminal.feed(chunk).unwrap();
    }
    terminal.feed(END).unwrap();
    let records = terminal.completed_command_blocks().unwrap();
    let resized = records[3].output_source.as_ref().unwrap();
    assert_eq!(resized.start_size, (8, 3));
    assert_eq!(resized.end_size, (9, 3));
    assert!(resized.resized);
    let limited = &records[4];
    assert_eq!(limited.output.as_ref().unwrap().as_bytes(), &oversized[1..]);
    assert_eq!(limited.output_omitted_bytes, 1);
    let bytes = &limited.output_source.as_ref().unwrap().bytes;
    assert_eq!(bytes.end - bytes.start, oversized.len() as u64);
    for _ in 0..10 {
        terminal.feed(&[START, b"text", END].concat()).unwrap();
    }
    let retained = terminal.completed_command_blocks().unwrap();
    assert_eq!(retained.len(), 8);
    assert_eq!(retained.front().unwrap().sequence, 8);
    assert_eq!(retained.back().unwrap().sequence, 15);
    assert!(retained
        .iter()
        .all(|block| block.output.as_deref() == Ok("text")));
}

#[test]
fn long_outputs_retain_the_exact_utf8_tail_across_feeds_and_reset_at_completion() {
    let mut terminal = Terminal::new(5, 100).unwrap();
    terminal.observe_command_blocks();
    let exact = "x".repeat(MAX_OUTPUT_BYTES);
    terminal.feed(START).unwrap();
    terminal.feed(b"\x1b[31m").unwrap();
    for chunk in exact.as_bytes().chunks(MAX_FEED_BYTES) {
        terminal.feed(chunk).unwrap();
    }
    terminal.feed(b"\x1b[0m").unwrap();
    terminal.feed(END).unwrap();
    let full = &terminal.completed_command_blocks().unwrap()[0];
    assert_eq!(full.output.as_ref().unwrap(), &exact);
    assert_eq!(full.output_omitted_bytes, 0);
    assert!(full.output_annotations.as_ref().unwrap().valid_for(&exact));

    let rows = "build step\r\n".repeat(50_000);
    let tail = format!("{}完成\n", "x".repeat(MAX_OUTPUT_BYTES - 8));
    let payload = format!("{rows}\x1b[32m中{}\x1b[0m", tail.replace('\n', "\r\n"));
    for chunk in [MAX_FEED_BYTES, 4093] {
        terminal.feed(START).unwrap();
        for bytes in payload.as_bytes().chunks(chunk) {
            terminal.feed(bytes).unwrap();
        }
        terminal.feed(END).unwrap();
        let block = terminal.completed_command_blocks().unwrap().back().unwrap();
        assert_eq!(block.output.as_ref().unwrap(), &tail);
        assert_eq!(
            block.output_omitted_bytes,
            50_000 * "build step\n".len() + "中".len()
        );
        assert!(block.output_annotations.is_none());
    }

    terminal.feed(START).unwrap();
    for chunk in exact.as_bytes().chunks(MAX_FEED_BYTES) {
        terminal.feed(chunk).unwrap();
    }
    terminal.feed(b"overflow\x1b[2Krewrite").unwrap();
    terminal.feed(END).unwrap();
    terminal.feed(&[START, b"next", END].concat()).unwrap();
    let blocks = terminal.completed_command_blocks().unwrap();
    assert_eq!(blocks[3].output, Err(OutputUnavailable::ScreenOperation));
    assert_eq!(blocks[3].output_omitted_bytes, 0);
    assert_eq!(blocks[4].output.as_deref(), Ok("next"));
    assert_eq!(blocks[4].output_omitted_bytes, 0);
}

#[test]
fn uneven_ascii_runs_do_not_double_the_retained_output_budget() {
    let mut terminal = Terminal::new(5, 100).unwrap();
    terminal.observe_command_blocks();
    let bytes = "a".repeat(MAX_OUTPUT_BYTES + 79);
    terminal.feed(START).unwrap();
    for chunk in bytes.as_bytes().chunks(4093) {
        terminal.feed(chunk).unwrap();
    }
    terminal.feed(END).unwrap();
    let record = &terminal.completed_command_blocks().unwrap()[0];
    let text = record.output.as_ref().unwrap();
    assert_eq!(text, &bytes[79..]);
    assert_eq!(record.output_omitted_bytes, 79);
    assert!(text.capacity() <= MAX_OUTPUT_BYTES);
}

#[test]
fn repeated_size_preserves_the_active_command_output() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.observe_command_blocks();
    terminal.feed(&[START, b"first\r\n"].concat()).unwrap();
    terminal.resize(3, 8).unwrap();
    terminal.feed(&[b"second\r\n", END].concat()).unwrap();
    let record = &terminal.completed_command_blocks().unwrap()[0];
    assert_eq!(record.output, Ok("first\nsecond\n".into()));
    assert!(!record.output_source.as_ref().unwrap().resized);
}

#[test]
fn sanctioned_alternate_excursion_preserves_only_main_output_across_every_feed_split() {
    let bytes = [
        START,
        b"PRE\r\n\x1b[?1049h\x1b[2JSECRET\x1b]133;D;99;id=one\x07\x1b[?1049lPOST\r\n",
        END,
    ]
    .concat();
    for split in 0..=bytes.len() {
        let mut terminal = Terminal::new(4, 20).unwrap();
        terminal.observe_command_blocks();
        terminal.feed(&bytes[..split]).unwrap();
        terminal.feed(&bytes[split..]).unwrap();
        let blocks = terminal.completed_command_blocks().unwrap();
        assert_eq!(blocks.len(), 1, "split {split}");
        assert_eq!(blocks[0].output, Ok("PRE\nPOST\n".into()), "split {split}");
        assert_eq!(blocks[0].outcome, CompletedBlockOutcome::Failed(7));
    }
}

#[test]
fn non_saving_alternate_and_main_screen_operations_remain_unavailable() {
    for output in [
        b"PRE\x1b[?47hSECRET\x1b[?47lPOST".as_slice(),
        b"PRE\x1b[?1047hSECRET\x1b[?1047lPOST",
        b"PRE\x1b[2KPOST",
        b"PRE\rREWRITE",
        b"PRE\x1b[?1049hSECRET\x1b[?47lPOST",
    ] {
        let mut terminal = Terminal::new(4, 20).unwrap();
        terminal.observe_command_blocks();
        terminal.feed(&[START, output, END].concat()).unwrap();
        assert_eq!(
            terminal.completed_command_blocks().unwrap()[0].output,
            Err(OutputUnavailable::ScreenOperation)
        );
    }
}

#[test]
fn real_vim9_cursor_saved_excursion_retains_main_tags_not_the_fullscreen_ui() {
    let mut terminal = Terminal::new(24, 80).unwrap();
    terminal.observe_command_blocks();
    terminal.feed(START).unwrap();
    terminal.feed(b"BLOCK_PRE_TAG\r\n").unwrap();
    for chunk in include_bytes!("fixtures/vim9-command-alt-excursion.bin").chunks(7) {
        terminal.feed(chunk).unwrap();
    }
    terminal.feed(b"BLOCK_POST_TAG\r\n").unwrap();
    terminal.feed(END).unwrap();
    let blocks = terminal.completed_command_blocks().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(
        blocks[0].output,
        Ok("BLOCK_PRE_TAG\nBLOCK_POST_TAG\n".into())
    );
    assert_eq!(blocks[0].outcome, CompletedBlockOutcome::Failed(7));
}
