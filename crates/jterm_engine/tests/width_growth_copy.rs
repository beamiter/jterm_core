use jterm_engine::terminal::Terminal;

fn retained_text(terminal: &Terminal) -> String {
    let mut text = Vec::new();
    terminal.write_retained_text(&mut text).unwrap();
    String::from_utf8(text).unwrap()
}

#[test]
fn newly_allocated_suffix_has_exact_copy_occupancy_after_edits() {
    // Independent xterm398 receipts: jterm-growth-padding/oracle.json. Explicit
    // spaces and erased/inserted blanks are distinct from allocated padding.
    let cases = [
        ("ABCDEFGH", "", "ABCDEFGHX", Some(8)),
        ("ABCDEF  ", "", "ABCDEF  X", Some(8)),
        ("ABCDEF界", "", "ABCDEF界X", Some(8)),
        ("ABCDEFGH", "\x1b[32;1;9;1;9$x", "ABCDEFGH X", Some(9)),
        ("ABCDEFGH", "\x1b[90;1;9;1;9$x", "ABCDEFGHZX", Some(9)),
        ("ABCDEFGH", "\x1b[90;1;8;1;8$x", "ABCDEFGZX", Some(8)),
        ("ABCDEFGH", "\x1b[1;9;1;10$z", "ABCDEFGH  X", None),
        ("ABCDEFGH", "\x1b7\x1b[X\x1b8", "ABCDEFG X", Some(8)),
        ("ABCDEFGH", "\x1b7\x1b[9G\x1b[X\x1b8", "ABCDEFGH X", Some(9)),
        ("ABCDEFGH", "\x1b7\x1b[9G\x1b[@\x1b8", "ABCDEFGH X", Some(9)),
        ("ABCDEFGH", "\x1b7\x1b[9G\x1b[P\x1b8", "ABCDEFGHX", Some(8)),
    ];
    for (graphic, edit, expected, suffix) in cases {
        for reflow in [false, true] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_grapheme_clusters();
                terminal.track_printed_spaces();
                if reflow {
                    terminal.enable_primary_reflow();
                }
                let setup = format!("\x1b[?1049h{graphic}");
                feed(&mut terminal, setup.as_bytes(), fragmented);
                let original = terminal.frame().unwrap();
                terminal.resize(4, 10).unwrap();
                // A suffix is a copy seam proof, never a pending cursor proof.
                assert_eq!(
                    terminal.frame().unwrap().synthetic_copy_suffix_start(0),
                    None
                );
                feed(&mut terminal, edit.as_bytes(), fragmented);
                feed(&mut terminal, b"X", fragmented);
                let frame = terminal.frame().unwrap();
                assert_eq!(
                    frame.synthetic_copy_suffix_start(0),
                    suffix,
                    "{graphic:?} {edit:?}"
                );
                assert_eq!(retained_text(&terminal), expected, "{graphic:?} {edit:?}");
                assert!(frame.rows()[0].wrapped);
                assert_eq!(frame.rows()[0].cells.len(), 10);
                assert_eq!(frame.rows()[1].cells[0].character, 'X');
                assert_eq!(original.rows()[0].cells.len(), 8);
                assert_eq!(original.synthetic_copy_suffix_start(0), None);
                terminal.feed(b"\x1b[?1049l").unwrap();
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}

fn feed(terminal: &mut Terminal, bytes: &[u8], fragmented: bool) {
    if fragmented {
        for byte in bytes {
            terminal.feed(&[*byte]).unwrap();
        }
    } else {
        terminal.feed(bytes).unwrap();
    }
}

#[test]
fn growth_proof_moves_with_rows_and_survives_saved_cursor_without_undoing_edits() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?1049hABCDEFGH\x1b7").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"\x1b[10GZ\x1b[10G\x1b[P\x1b8X").unwrap();
    // Deleting the explicit last-column glyph exposes the earlier allocated
    // blank again. A single monotonically advanced suffix cannot retain this.
    assert_eq!(retained_text(&terminal), "ABCDEFGHX");
    let before = terminal.frame().unwrap();
    assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
    terminal.feed(b"\x1b[T").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(after.synthetic_copy_suffix_start(0), None);
    assert_eq!(after.synthetic_copy_suffix_start(1), Some(8));
    assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
}

#[test]
fn pre_growth_unknown_lr_tail_keeps_its_existing_copy_contract() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("\x1b[?47h\x1b#8\x1b[2J\x1b[?47l\x1b[?47h\x1b[?69h\x1b[3;6s\x1b[1;3HAB界".as_bytes())
        .unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"X").unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        Some(8)
    );
    // An alternate reentered after a full cell replacement certifies only new cols9–10. It does not infer whether old
    // cols7–8 were undrawn or genuine spaces (xterm omits undrawn old tails).
    assert_eq!(retained_text(&terminal), "  AB界  X");
}

#[test]
fn primary_physical_growth_does_not_acquire_alternate_padding_proof() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"ABCDEFGHX").unwrap();
    terminal.resize(4, 10).unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        None
    );
}

#[test]
fn erasing_after_a_shrink_only_recertifies_padding_still_on_screen() {
    for screen in ["", "\x1b[?47h", "\x1b[?1047h", "\x1b[?1049h"] {
        for erase in ["\x1b[K", "\x1b[?K", "\x1b[J", "\x1b[?J", "\x1b[2X"] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.track_printed_spaces();
                terminal
                    .feed(format!("{screen}ABCDEFGH").as_bytes())
                    .unwrap();
                terminal.resize(4, 10).unwrap();
                let wider = terminal.frame().unwrap();
                terminal.resize(4, 4).unwrap();
                feed(
                    &mut terminal,
                    format!("\x1b[3G{erase}").as_bytes(),
                    fragmented,
                );
                let erased = terminal.frame().unwrap();
                assert_eq!(erased.synthetic_copy_suffix_start(0), None);
                assert_eq!(retained_text(&terminal), "AB");

                // Reaching the new edge and growing again certifies only
                // the new columns, even when a real space precedes them.
                terminal.feed(b"C ").unwrap();
                terminal.resize(4, 6).unwrap();
                terminal.feed(b"X").unwrap();
                let frame = terminal.frame().unwrap();
                assert_eq!(frame.synthetic_copy_suffix_start(0), Some(4));
                assert_eq!(retained_text(&terminal), "ABC X");
                assert_eq!(wider.rows()[0].cells[7].character, 'H');
                assert_eq!(erased.rows()[0].cells[2].character, ' ');
            }
        }
    }
}

#[test]
fn metadata_only_edit_publishes_an_immutable_delta() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.track_printed_spaces();
    terminal.feed(b"\x1b[?1049hABCDEFGH").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"X").unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[32;1;9;1;9$x").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
    assert_eq!(after.synthetic_copy_suffix_start(0), Some(9));
    assert!(before.changed_row_indices(&after).unwrap().contains(&0));
    let delta = before.delta_to(&after).unwrap();
    let receiver = before
        .apply(
            &delta,
            jterm_engine::frame::Limits {
                max_rows: 4,
                max_cols: 10,
                max_cells: 40,
            },
        )
        .unwrap();
    assert_eq!(receiver.synthetic_copy_suffix_start(0), Some(9));
    assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
}

#[test]
fn ech_reaching_the_physical_right_edge_recertifies_erased_columns() {
    // Actual xterm398: growth-ech-edge/oracle.json. Unlike partial ECH,
    // ClearRight through the page edge makes the cleared suffix undrawn.
    let cases = [
        ("ABCDEFGH", "\x1b7\x1b[9G\x1b[2X\x1b8", "ABCDEFGHX", Some(8)),
        (
            "ABCDEFGH",
            "\x1b7\x1b[9G  \x1b[9G\x1b[2X\x1b8",
            "ABCDEFGHX",
            Some(8),
        ),
        (
            "ABCDEFGH",
            "\x1b7\x1b[9G\x1b[65535X\x1b8",
            "ABCDEFGHX",
            Some(8),
        ),
        ("ABCDEFGH", "\x1b7\x1b[9G\x1b[X\x1b8", "ABCDEFGH X", Some(9)),
        ("ABCDEFGH", "\x1b[1;9;1;10$z", "ABCDEFGH  X", None),
        (
            "ABCDEFGH",
            "\x1b7\x1b[9G  \x1b[9G\x1b[?2X\x1b8",
            "ABCDEFGH  X",
            None,
        ),
        // Actual xterm also drops old cols7–8 when the erase reaches them.
        ("ABCDEF  ", "\x1b7\x1b[7G\x1b[4X\x1b8", "ABCDEFX", Some(6)),
    ];
    for (graphic, action, expected, endpoint) in cases {
        for reflow in [false, true] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.track_printed_spaces();
                if reflow {
                    terminal.enable_primary_reflow();
                }
                terminal
                    .feed(format!("\x1b[?1049h{graphic}").as_bytes())
                    .unwrap();
                terminal.resize(4, 10).unwrap();
                feed(&mut terminal, action.as_bytes(), fragmented);
                terminal.feed(b"X").unwrap();
                assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
                let frame = terminal.frame().unwrap();
                assert_eq!(frame.synthetic_copy_suffix_start(0), endpoint, "{action:?}");
                assert_eq!(retained_text(&terminal), expected, "{action:?}");
                assert!(frame.rows()[0].cells[8..]
                    .iter()
                    .all(|cell| cell.character == ' '));
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}

#[test]
fn legacy_alternate_el0_recertifies_grown_bce_blanks_like_ech() {
    // xterm398 next-el0/oracle.json and el0-colored/oracle.json. Mode47/1047
    // do not clear the old alternate, but width growth still proves new cells.
    for mode in [47, 1047, 1049] {
        for colored in [false, true] {
            for explicit in [false, true] {
                for command in ["\x1b[K", "\x1b[0K", "\x1b[2X"] {
                    for reflow in [false, true] {
                        for fragmented in [false, true] {
                            let mut terminal = Terminal::new(4, 8).unwrap();
                            terminal.track_printed_spaces();
                            if reflow {
                                terminal.enable_primary_reflow();
                            }
                            let setup = format!(
                                "\x1b[?{mode}hABCDEFGH{}",
                                if colored { "\x1b[31;44m" } else { "" }
                            );
                            terminal.feed(setup.as_bytes()).unwrap();
                            terminal.resize(4, 10).unwrap();
                            let action = format!(
                                "\x1b7\x1b[9G{}{command}\x1b8X",
                                if explicit { "  \x1b[9G" } else { "" }
                            );
                            feed(&mut terminal, action.as_bytes(), fragmented);
                            let frame = terminal.frame().unwrap();
                            assert_eq!(
                                frame.synthetic_copy_suffix_start(0),
                                Some(8),
                                "{mode} {command:?}"
                            );
                            let text = retained_text(&terminal);
                            if colored {
                                // Compare the copied logical line. BCE can also
                                // retain empty lines below the selected text.
                                let mut lines = text.lines();
                                assert_eq!(lines.next(), Some("ABCDEFGHX"), "{mode} {command:?}");
                                assert!(lines.all(str::is_empty), "{text:?}");
                            } else {
                                assert_eq!(text, "ABCDEFGHX", "{mode} {command:?}");
                            }
                            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
                            for cell in &frame.rows()[0].cells[8..] {
                                assert_eq!(cell.character, ' ');
                                assert_eq!(
                                    cell.foreground,
                                    if colored {
                                        jterm_engine::Color::Red
                                    } else {
                                        jterm_engine::Color::Default
                                    }
                                );
                                assert_eq!(
                                    cell.background,
                                    if colored {
                                        jterm_engine::Color::Blue
                                    } else {
                                        jterm_engine::Color::Default
                                    }
                                );
                            }
                            assert_eq!(frame.rows()[1].cells[0].character, 'X');
                            assert_eq!(terminal.history_rows(), 0);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn el0_does_not_infer_unerased_old_columns_or_change_selective_erase() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.track_printed_spaces();
    terminal.feed(b"\x1b[?47hABCDEF  ").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"\x1b7\x1b[8G\x1b[K\x1b8X").unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        Some(7)
    );
    assert_eq!(retained_text(&terminal), "ABCDEF X");

    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.track_printed_spaces();
    terminal.feed(b"\x1b[?47hABCDEFGH").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal
        .feed(b"\x1b7\x1b[9G\x1b[1\"q  \x1b[9G\x1b[?K\x1b8X")
        .unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        None
    );
    assert_eq!(retained_text(&terminal), "ABCDEFGH  X");

    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"ABCDEFGH").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"\x1b[9G\x1b[K").unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        None
    );
}

#[test]
fn display_end_erase_recertifies_erased_width_growth() {
    // Actual xterm398 copy: ED0 retains the old text up to the saved wrap.
    for mode in [47, 1049] {
        for colored in [false, true] {
            for explicit in [false, true] {
                for command in ["\x1b[J", "\x1b[0J", "\x1b[?J"] {
                    for fragmented in [false, true] {
                        let mut terminal = Terminal::new(4, 8).unwrap();
                        terminal.track_printed_spaces();
                        let setup = format!(
                            "\x1b[?{mode}hABCDEFGH{}",
                            if colored { "\x1b[31;44m" } else { "" }
                        );
                        terminal.feed(setup.as_bytes()).unwrap();
                        terminal.resize(4, 10).unwrap();
                        let action = format!(
                            "\x1b7\x1b[9G{}{command}\x1b8X",
                            if explicit { "  \x1b[9G" } else { "" }
                        );
                        feed(&mut terminal, action.as_bytes(), fragmented);
                        let frame = terminal.frame().unwrap();
                        assert_eq!(frame.synthetic_copy_suffix_start(0), Some(8));
                        let copy = retained_text(&terminal);
                        let mut lines = copy.lines();
                        assert_eq!(lines.next(), Some("ABCDEFGHX"), "{mode} {command:?}");
                        assert!(lines.all(str::is_empty), "{copy:?}");
                        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
                        assert_eq!(frame.rows()[1].cells[0].character, 'X');
                        assert_eq!(terminal.history_rows(), 0);
                    }
                }
            }
        }
    }
}

#[test]
fn selective_end_erases_certify_only_the_successful_trailing_run() {
    // The last protected blank still occupies its column. It can prevent the
    // preceding erased cell from being omitted when copying across the wrap.
    for (write_spaces, endpoint, expected) in [
        ("\x1b[9G \x1b[0\"q\x1b[10G ", Some(9), "ABCDEFGH X"),
        ("\x1b[10G \x1b[0\"q\x1b[9G ", None, "ABCDEFGH  X"),
        ("\x1b[9G  ", None, "ABCDEFGH  X"),
    ] {
        for command in ["\x1b[?J", "\x1b[?K"] {
            for colored in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.track_printed_spaces();
                terminal.feed(b"\x1b[?47hABCDEFGH").unwrap();
                if colored {
                    terminal.feed(b"\x1b[31;44m").unwrap();
                }
                terminal.resize(4, 10).unwrap();
                // Save the protected rendition along with the deferred wrap.
                let action = format!("\x1b[1\"q\x1b7{write_spaces}\x1b[9G{command}\x1b8X");
                terminal.feed(action.as_bytes()).unwrap();
                let frame = terminal.frame().unwrap();
                assert_eq!(frame.synthetic_copy_suffix_start(0), endpoint, "{action:?}");
                let copy = retained_text(&terminal);
                let mut lines = copy.lines();
                assert_eq!(lines.next(), Some(expected), "{action:?}");
                assert!(lines.all(str::is_empty), "{copy:?}");
                assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}

#[test]
fn erase_to_physical_right_certifies_erased_old_columns_and_the_empty_anchor() {
    // Xterm398 retains the protected/untouched prefix and one anchor cell
    // when the saved wrap is restored after erasing the entire source.
    for (prefix, column, command, endpoint, expected) in [
        ("ABCDEF  ", 7, "\x1b[J", 6, "ABCDEFX"),
        ("ABCDEF  ", 7, "\x1b[K", 6, "ABCDEFX"),
        ("ABCDEFGH", 1, "\x1b[J", 1, " X"),
        ("ABCDEFGH", 1, "\x1b[K", 1, " X"),
        ("ABCDEFGH", 1, "\x1b[10X", 1, " X"),
        ("ABCDEFGH", 9, "\x1b[2J", 1, " X"),
    ] {
        for colored in [false, true] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.track_printed_spaces();
            let setup = format!(
                "\x1b[?47h{prefix}{}",
                if colored { "\x1b[31;44m" } else { "" }
            );
            terminal.feed(setup.as_bytes()).unwrap();
            terminal.resize(4, 10).unwrap();
            let action = format!("\x1b7\x1b[{column}G{command}\x1b8X");
            terminal.feed(action.as_bytes()).unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(
                frame.synthetic_copy_suffix_start(0),
                Some(endpoint),
                "{action:?}"
            );
            let copy = retained_text(&terminal);
            let mut lines = copy.lines();
            assert_eq!(lines.next(), Some(expected), "{action:?}");
            assert!(lines.all(str::is_empty), "{copy:?}");
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}

#[test]
fn hosted_clear_display_preserves_one_blank_for_a_restored_wrap_without_resize() {
    for start in ["", "\x1b[?47h", "\x1b[?1049h"] {
        for colored in [false, true] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.track_printed_spaces();
            let setup = format!(
                "{start}ABCDEFGH{}\x1b7\x1b[2J",
                if colored { "\x1b[31;44m" } else { "" }
            );
            terminal.feed(setup.as_bytes()).unwrap();
            assert_eq!(
                terminal.frame().unwrap().synthetic_copy_suffix_start(0),
                None,
                "a clear does not create a wrap"
            );
            terminal.feed(b"\x1b8X").unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(frame.synthetic_copy_suffix_start(0), Some(1));
            let copy = retained_text(&terminal);
            let mut lines = copy.lines();
            assert_eq!(lines.next(), Some(" X"), "{start:?} {colored}");
            assert!(lines.all(str::is_empty), "{copy:?}");
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
        }
    }
}
