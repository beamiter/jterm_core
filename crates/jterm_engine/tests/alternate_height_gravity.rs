use jterm_engine::{
    frame::CellFrame,
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    protocol_state::ProtocolState,
    screen::{ScreenState, VerticalMotion},
    terminal::Terminal,
    RawRowId, TerminalCell, WrapMargin,
};

const MARKERS: [&str; 4] = ["AAAA1111", "BBBB2222", "CCCC3333", "DDDD4444"];

#[test]
fn frost_opt_in_reports_discard_and_preserves_only_rows_that_survive() {
    for (cursor, discarded) in [(0, 0), (1, 0), (2, 1), (3, 2)] {
        let mut screen = ScreenState::new_frost_legacy(4, 8);
        screen.grid[0][0].character = 'P';
        screen.grid[1][0].character = 'Q';
        screen.cursor_row = 1;
        screen.cursor_col = 4;
        let primary_ids = screen.grid.row_ids().to_vec();
        screen.enter_alternate_screen(true, true, &ProtocolState::default());
        for (index, marker) in MARKERS.iter().enumerate() {
            for (cell, character) in screen.grid[index].iter_mut().zip(marker.chars()) {
                cell.character = character;
            }
        }
        let alternate_ids = screen.grid.row_ids().to_vec();
        screen.cursor_row = cursor;
        screen.cursor_col = 7;
        screen.pending_wrap = true;

        let change = screen.resize_frost_legacy_with_alternate_cursor_gravity(2, 8);
        assert_eq!(change.discarded_alternate_top, discarded);
        assert!(change.geometry.transferred.is_empty());
        assert_eq!(change.geometry.dirty_rows, 0..2);
        assert_eq!(
            screen.grid.row_ids(),
            &alternate_ids[discarded..discarded + 2]
        );
        for index in 0..2 {
            let row: String = screen.grid[index]
                .iter()
                .map(|cell| cell.character)
                .collect();
            assert_eq!(row, MARKERS[discarded + index]);
        }
        assert_eq!(
            (screen.cursor_row, screen.cursor_col),
            (cursor - discarded, 7)
        );
        assert!(screen.pending_wrap);

        screen.leave_alternate_screen(true);
        assert_eq!(screen.grid.row_ids(), &primary_ids[..2]);
        assert_eq!(screen.grid[0][0].character, 'P');
        assert_eq!(screen.grid[1][0].character, 'Q');
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 4));
    }
}

#[test]
fn frost_opt_in_keeps_other_resize_policies() {
    for (alternate, rows, cols) in [
        (false, 2, 8),
        (false, 2, 7),
        (false, 4, 7),
        (false, 5, 8),
        (true, 4, 8),
    ] {
        let make_screen = || {
            let mut screen = ScreenState::new_frost_legacy(4, 8);
            if alternate {
                screen.enter_alternate_screen(true, true, &ProtocolState::default());
            }
            for index in 0..4 {
                screen.grid[index][0].character = char::from(b'A' + index as u8);
            }
            screen.cursor_row = 3;
            screen.cursor_col = 7;
            screen.pending_wrap = true;
            screen
        };
        let mut old = make_screen();
        let mut new = make_screen();
        let old_change = old.resize_frost_legacy(rows, cols);
        let new_change = new.resize_frost_legacy_with_alternate_cursor_gravity(rows, cols);
        assert_eq!(new_change.discarded_alternate_top, 0);
        assert_eq!(
            new_change.geometry.transferred.len(),
            old_change.transferred.len()
        );
        assert_eq!(
            (new.cursor_row, new.cursor_col, new.pending_wrap),
            (old.cursor_row, old.cursor_col, old.pending_wrap)
        );
        for index in 0..rows {
            assert_eq!(new.grid[index], old.grid[index]);
        }
    }

    let mut previous = ScreenState::new_frost_legacy(4, 8);
    previous.enter_alternate_screen(true, true, &ProtocolState::default());
    previous.grid[0][0].character = 'A';
    previous.grid[3][0].character = 'D';
    previous.cursor_row = 3;
    previous.pending_wrap = true;
    let original_ids = previous.grid.row_ids().to_vec();
    assert!(previous.resize_frost_legacy(2, 8).transferred.is_empty());
    assert_eq!(previous.grid.row_ids(), &original_ids[..2]);
    assert_eq!(previous.grid[0][0].character, 'A');
    assert!(!previous.pending_wrap);
}

#[test]
fn frost_opt_in_moves_wrap_provenance_with_its_original_rows() {
    for (prefix, expected_margin) in [
        (b"abcde".as_slice(), WrapMargin::SyntheticGap),
        (b"abcde ".as_slice(), WrapMargin::WrittenSpace),
    ] {
        let mut screen = ScreenState::new_frost_legacy(4, 6);
        screen.enter_alternate_screen(true, true, &ProtocolState::default());
        screen.erase_screen();
        screen.cursor_row = 2;
        screen
            .write_frost_legacy_ascii_in_row(prefix, true)
            .unwrap();
        let mut glyph = GraphicWrite::new(
            GraphicProfile::FrostLegacy,
            &screen,
            '界',
            true,
            false,
            |_| 2,
        );
        assert!(matches!(glyph.step(&mut screen), Some(GraphicStep::Wrap)));
        assert_eq!(
            screen.frost_legacy_vertical_cursor_motion(VerticalMotion::Wrap),
            None
        );
        assert!(matches!(
            glyph.step(&mut screen),
            Some(GraphicStep::Written { .. })
        ));
        assert_eq!(screen.grid.wrap_margin(2), expected_margin);
        let source_ids = screen.grid.row_ids()[2..].to_vec();
        let source_rows = [screen.grid[2].to_vec(), screen.grid[3].to_vec()];

        let change = screen.resize_frost_legacy_with_alternate_cursor_gravity(2, 6);
        assert_eq!(change.discarded_alternate_top, 2);
        assert!(change.geometry.transferred.is_empty());
        assert_eq!(screen.grid.row_ids(), &source_ids);
        assert_eq!(screen.grid.wrap_margin(0), expected_margin);
        assert_eq!(&screen.grid[0], &source_rows[0]);
        assert_eq!(&screen.grid[1], &source_rows[1]);
    }
}

#[test]
fn frost_opt_in_continues_native_narrow_and_wide_deferred_wraps() {
    for (cursor, rows, cols, expected_source, expected_continuation) in [
        (0, 2, 8, 0, 1),
        (3, 2, 8, 0, 1),
        (3, 5, 8, 3, 4),
        (0, 4, 6, 0, 1),
        (0, 4, 10, 0, 1),
        (3, 2, 7, 0, 1),
        (3, 2, 10, 0, 1),
        (3, 5, 10, 3, 4),
    ] {
        for wide in [false, true] {
            let mut screen = ScreenState::new_frost_legacy(4, 8);
            screen.grid[0][0].character = 'P';
            screen.grid[1][0].character = 'Q';
            let primary = screen.grid.row_ids().to_vec();
            screen.enter_alternate_screen(true, true, &ProtocolState::default());
            screen.cursor_row = cursor;
            let printed = if wide {
                b"ABCDEF".as_slice()
            } else {
                b"ABCDEFGH"
            };
            screen
                .write_frost_legacy_ascii_in_row(printed, true)
                .unwrap();
            if wide {
                let mut glyph = GraphicWrite::new(
                    GraphicProfile::FrostLegacy,
                    &screen,
                    '界',
                    true,
                    false,
                    |_| 2,
                );
                assert!(matches!(
                    glyph.step(&mut screen),
                    Some(GraphicStep::Written { .. })
                ));
            }
            let source_id = screen.grid.row_ids()[cursor];
            let mut source = screen.grid[cursor].to_vec();
            source.resize(cols, TerminalCell::default());
            if wide && cols == 7 {
                source[6] = TerminalCell::default();
            }
            assert!(screen.pending_wrap);
            let cursor_col = screen.cursor_col;

            let effect = screen.resize_frost_legacy_with_alternate_cursor_gravity(rows, cols);
            let discard = cursor.saturating_sub(rows - 1);
            assert_eq!(effect.discarded_alternate_top, discard);
            assert!(effect.geometry.transferred.is_empty());
            assert_eq!(screen.cursor_col, cursor_col.min(cols - 1));
            assert_eq!(screen.grid.row_ids()[cursor - discard], source_id);
            let mut next = GraphicWrite::new(
                GraphicProfile::FrostLegacy,
                &screen,
                'X',
                true,
                false,
                |_| 1,
            );
            assert!(matches!(next.step(&mut screen), Some(GraphicStep::Wrap)));
            if let Some(direction) =
                screen.frost_legacy_vertical_cursor_motion(VerticalMotion::Wrap)
            {
                let shift = screen
                    .scroll_region_one(
                        direction,
                        0,
                        rows - 1,
                        false,
                        RawRowId::allocate_process_unique,
                    )
                    .unwrap();
                assert_eq!(shift.removed.len(), 1);
                assert!(shift.removed[0].captured.is_none());
            }
            assert!(matches!(
                next.step(&mut screen),
                Some(GraphicStep::Written { .. })
            ));
            assert_eq!(screen.grid.row_ids()[expected_source], source_id);
            assert_eq!(&screen.grid[expected_source], &source);
            if cols != 8 {
                assert_eq!(
                    screen.grid.wrap_margin(expected_source),
                    WrapMargin::Resized
                );
                let archived = screen.grid.archive_frost_legacy_row(expected_source);
                assert_eq!(archived.raw_row_id(), source_id);
                assert!(archived.has_uncertain_reference_boundary());
            }
            assert_eq!(screen.grid[expected_continuation][0].character, 'X');
            assert!(!screen.pending_wrap);
            screen.leave_alternate_screen(true);
            assert_eq!(screen.grid.row_ids()[..2], primary[..2]);
            assert_eq!(screen.grid[0][0].character, 'P');
            assert_eq!(screen.grid[1][0].character, 'Q');
        }
    }
}

#[test]
fn frost_marks_existing_wrapped_rows_until_their_contents_are_replaced() {
    for cols in [6, 10] {
        let mut screen = ScreenState::new_frost_legacy(5, 8);
        screen.enter_alternate_screen(true, true, &ProtocolState::default());
        screen.cursor_row = 2;
        screen
            .write_frost_legacy_ascii_in_row(b"ABCDEFGH", true)
            .unwrap();
        assert!(screen.take_pending_wrap(true));
        assert_eq!(
            screen.frost_legacy_vertical_cursor_motion(VerticalMotion::Wrap),
            None
        );
        screen.write_frost_legacy_ascii_in_row(b"X", true).unwrap();
        let source = screen.grid.row_ids()[2];
        assert_eq!(screen.grid.wrap_margin(2), WrapMargin::Unknown);
        assert!(!screen.pending_wrap);

        let change = screen.resize_frost_legacy_with_alternate_cursor_gravity(3, cols);
        assert_eq!(change.discarded_alternate_top, 1);
        assert_eq!(screen.grid.row_ids()[1], source);
        assert_eq!(screen.grid.wrap_margin(1), WrapMargin::Resized);
        screen.resize_frost_legacy_with_alternate_cursor_gravity(4, cols);
        assert_eq!(screen.grid.wrap_margin(1), WrapMargin::Resized);

        screen.cursor_row = 1;
        screen.cursor_col = cols - 1;
        screen.write_frost_legacy_ascii_in_row(b"Z", true).unwrap();
        assert_eq!(screen.grid.wrap_margin(1), WrapMargin::Resized);

        screen.set_cursor_position(2, 1);
        screen
            .write_frost_legacy_ascii_in_row(&b"freshprint"[..cols], true)
            .unwrap();
        assert!(screen.take_pending_wrap(true));
        assert_eq!(
            screen.frost_legacy_vertical_cursor_motion(VerticalMotion::Wrap),
            None
        );
        assert_eq!(screen.grid.row_ids()[1], source);
        assert_eq!(screen.grid.wrap_margin(1), WrapMargin::Unknown);
        let fresh = screen.grid.archive_frost_legacy_row(1);
        assert!(!fresh.has_uncertain_reference_boundary());
    }
}

fn row(frame: &CellFrame, index: usize) -> String {
    frame.rows()[index]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}
fn setup(filled: usize, cursor: usize) -> String {
    let mut packet = String::from("\x1b[?1049h");
    for (index, marker) in MARKERS.iter().take(filled).enumerate() {
        packet.push_str(&format!("\x1b[{};1H{marker}", index + 1));
    }
    packet.push_str(&format!("\x1b[{cursor};2H"));
    packet
}

#[test]
fn alternate_height_shrink_moves_only_rows_needed_to_keep_the_cursor_visible() {
    // Exact xterm398 row-selection receipts, independent of lower-row content.
    for (cursor, first_source, next_cursor) in [(1, 0, 1), (2, 0, 2), (3, 1, 2), (4, 2, 2)] {
        for filled in [2, 3, 4] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_primary_reflow();
                terminal.track_transcript_rows();
                if fragmented {
                    terminal.observe_command_blocks();
                }
                let packet = setup(filled, cursor);
                if fragmented {
                    for byte in packet.bytes() {
                        terminal.feed(&[byte]).unwrap();
                    }
                } else {
                    terminal.feed(packet.as_bytes()).unwrap();
                }
                let before = terminal.frame().unwrap();
                terminal.resize(2, 8).unwrap();
                let after = terminal.frame().unwrap();
                for index in 0..2 {
                    let source = first_source + index;
                    assert_eq!(
                        row(&after, index),
                        if source < filled {
                            MARKERS[source]
                        } else {
                            "        "
                        }
                    );
                    assert_eq!(after.rows()[index].cells, before.rows()[source].cells);
                }
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    format!(
                        "\x1b[{next_cursor};2R\x1bP1$u{next_cursor};2;1;@;@;@;0;2;@;BBBB\x1b\\"
                    )
                    .as_bytes()
                );
                // Core deliberately keeps alternate rows out of primary history,
                // unlike xterm's observed resize spill into its saved lines.
                terminal.feed(b"\x1b[?1049l").unwrap();
                assert_eq!(terminal.history_rows(), 0);
                assert!(terminal.history_page(0, 1).unwrap().text.is_empty());
            }
        }
    }
}

#[test]
fn alternate_gravity_clips_saved_cursor_coordinates_without_translating_them() {
    for saved in [1, 2, 3, 4] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(setup(4, saved).as_bytes()).unwrap();
        terminal.feed(b"\x1b7\x1b[4;2H").unwrap();
        terminal.resize(2, 8).unwrap();
        terminal.feed(b"\x1b8").unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[{};2R", saved.min(2)).as_bytes()
        );
        let frame = terminal.frame().unwrap();
        assert_eq!(row(&frame, 0), MARKERS[2]);
        assert_eq!(row(&frame, 1), MARKERS[3]);
    }
}

#[test]
fn alternate_gravity_retains_pending_wide_and_narrow_rows_without_archiving() {
    for graphic in ["ABCDEFGH", "ABCDEF界"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal
            .feed(format!("\x1b[?1049h\x1b[4;1H{graphic}").as_bytes())
            .unwrap();
        let before = terminal.frame().unwrap();
        terminal.resize(2, 8).unwrap();
        let after = terminal.frame().unwrap();
        assert!(after.cursor().pending_wrap);
        assert_eq!(after.rows()[1].cells, before.rows()[3].cells);
        assert_eq!(
            terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
            b"\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\"
        );
        terminal.feed(b"X").unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'X');
        terminal.feed(b"\x1b[?1049l").unwrap();
        assert_eq!(terminal.history_rows(), 0);
    }
}

#[test]
fn discarded_top_rows_do_not_strip_retained_cluster_or_underline_annotations() {
    use jterm_engine::Color;
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal
        .feed("\x1b[?1049h\x1b[4;1H\x1b[4;58:5:42me\u{301}".as_bytes())
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.resize(2, 8).unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(after.cluster_text(1, 0), before.cluster_text(3, 0));
    assert_eq!(after.underline_color(1, 0), Some(Color::Indexed(42)));
    assert_eq!(after.rows()[1].cells, before.rows()[3].cells);
}
