use jterm_engine::terminal::Terminal;

#[test]
fn uni002_hosted_grapheme_columns_and_copy_are_partition_independent() {
    // Widths and copied bytes are specified independently for each fixture.
    let fixtures = [
        ("e\u{301}", 'e', 1),
        ("👩\u{200d}💻", '👩', 2),
        ("👍🏽", '👍', 2),
        ("🇨🇳", '🇨', 2),
        ("👩🏽\u{200d}💻", '👩', 2),
        ("✈\u{fe0f}", '✈', 2),
    ];

    for (cluster, head, width) in fixtures {
        let original = format!("A{cluster}Z");
        let bytes = original.as_bytes();
        let expected_reply = format!("\x1b[1;{}R", width + 3);
        let check = |cuts: &[usize]| {
            let mut terminal = Terminal::new(3, 12).unwrap();
            terminal.enable_grapheme_clusters();
            let mut start = 0;
            for end in cuts.iter().copied().chain(std::iter::once(bytes.len())) {
                assert!(terminal.feed(&bytes[start..end]).unwrap().is_empty());
                start = end;
            }

            let frame = terminal.frame().unwrap();
            let cells = &frame.rows()[0].cells;
            assert_eq!(frame.cursor().paint_position(), (0, width + 2));
            assert_eq!(cells[0].character, 'A');
            assert_eq!(cells[1].character, head);
            assert_eq!(cells[1].flags.wide(), width == 2);
            assert_eq!(frame.cluster_text(0, 1), Some(cluster));
            if width == 2 {
                assert!(cells[2].flags.wide_continuation());
                assert_eq!(frame.cluster_text(0, 2), None);
            }
            assert_eq!(cells[width + 1].character, 'Z');
            assert_eq!(
                terminal.feed(b"\x1b[6n").unwrap(),
                expected_reply.as_bytes()
            );

            let mut live = Vec::new();
            terminal.write_retained_text(&mut live).unwrap();
            assert_eq!(live, bytes);
            terminal.feed(b"\x1b[3;1H\n").unwrap();
            let history = terminal.history_page(0, 1).unwrap();
            assert_eq!(history.selection_text(0, 0, 1, 0).unwrap(), original);
            assert_eq!(history.selection_text(0, 1, 0, 1 + width).unwrap(), cluster);
            if width == 2 {
                assert_eq!(history.selection_text(0, 2, 0, 3).unwrap(), "");
            }
        };

        check(&[]);
        check(
            &original
                .char_indices()
                .skip(1)
                .map(|(i, _)| i)
                .collect::<Vec<_>>(),
        );
        check(&(1..bytes.len()).collect::<Vec<_>>());
        for cut in 1..bytes.len() {
            check(&[cut]);
        }
    }
}
