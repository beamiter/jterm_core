use jterm_engine::{
    frame::{Delta, Limits, Stamp},
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    screen::{ScreenState, VerticalMotion},
    terminal::Terminal,
    RawRowId, WrapMargin,
};

#[test]
fn hosted_physical_resize_publishes_unresolved_wraps_until_the_row_is_rewritten() {
    for cols in [6, 10] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"ABCDEFGHX").unwrap();
        assert_eq!(
            terminal.frame().unwrap().wrap_margin(0),
            WrapMargin::Unknown
        );
        terminal.resize(4, cols).unwrap();
        let resized = terminal.frame().unwrap();
        assert_eq!(resized.wrap_margin(0), WrapMargin::Resized);
        assert_eq!(resized.wrap_margin(1), WrapMargin::Unknown);

        let raw = Delta::new(
            resized.stamp(),
            Stamp {
                revision: resized.stamp().revision + 1,
                ..resized.stamp()
            },
            resized.cursor(),
            vec![(0, resized.rows()[0].clone())],
        );
        let limits = Limits {
            max_rows: 4,
            max_cols: cols,
            max_cells: 4 * cols,
        };
        assert_eq!(
            resized.apply(&raw, limits).unwrap().wrap_margin(0),
            WrapMargin::Resized
        );

        terminal.feed(b"\x1b[2;1H").unwrap();
        let moved = terminal.frame().unwrap();
        assert_eq!(moved.wrap_margin(0), WrapMargin::Resized);
        assert_eq!(
            resized.apply(&resized.delta_to(&moved).unwrap(), limits),
            Ok(moved.clone())
        );

        terminal.feed(b"\x1b[H").unwrap();
        terminal.feed(&b"freshprintX"[..cols + 1]).unwrap();
        let fresh = terminal.frame().unwrap();
        assert_eq!(fresh.wrap_margin(0), WrapMargin::Unknown);
        assert_eq!(
            moved.apply(&moved.delta_to(&fresh).unwrap(), limits),
            Ok(fresh)
        );
    }
}

#[test]
fn hosted_reflow_keeps_known_seams_and_marks_actual_old_width_wraps() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_primary_reflow();
    terminal.feed(b"ABCDEFGHIJK").unwrap();
    terminal.resize(4, 6).unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    assert_eq!(
        terminal.frame().unwrap().wrap_margin(0),
        WrapMargin::Unknown
    );

    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?1049hABCDEFGH").unwrap();
    terminal.resize(4, 10).unwrap();
    assert_eq!(
        terminal.frame().unwrap().wrap_margin(0),
        WrapMargin::Unknown
    );
    terminal.feed(b"X").unwrap();
    let alt = terminal.frame().unwrap();
    assert_eq!(alt.rows()[1].cells[0].character, 'X');
    assert_eq!(alt.wrap_margin(0), WrapMargin::Resized);
}

#[test]
fn hosted_margin_proof_survives_published_delta_and_cursor_reuse() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.resize(3, 6).unwrap();
    terminal.feed(b"\x1b[2J\x1b[H").unwrap();
    terminal.feed("abcde界Z".as_bytes()).unwrap();
    let gap = terminal.frame().unwrap();
    assert_eq!(gap.wrap_margin(0), WrapMargin::SyntheticGap);
    assert_eq!(gap.wrap_margin(3), WrapMargin::Unknown);

    terminal.feed(b"\x1b[2;1H").unwrap();
    let moved = terminal.frame().unwrap();
    let limits = Limits {
        max_rows: 3,
        max_cols: 6,
        max_cells: 18,
    };
    assert!(gap.changed_row_indices(&moved).unwrap().is_empty());
    assert_eq!(
        gap.apply(&gap.delta_to(&moved).unwrap(), limits),
        Ok(moved.clone())
    );
    assert_eq!(moved.wrap_margin(0), WrapMargin::SyntheticGap);

    // A row replacement without proof cannot inherit the old margin bit.
    let raw = Delta::new(
        moved.stamp(),
        Stamp {
            revision: moved.stamp().revision + 1,
            ..moved.stamp()
        },
        moved.cursor(),
        vec![(0, moved.rows()[0].clone())],
    );
    assert_eq!(
        moved.apply(&raw, limits).unwrap().wrap_margin(0),
        WrapMargin::Unknown
    );

    terminal.feed(b"\x1b[2J\x1b[H").unwrap();
    terminal.feed("abcde 界Z".as_bytes()).unwrap();
    let written = terminal.frame().unwrap();
    assert_eq!(written.wrap_margin(0), WrapMargin::WrittenSpace);
    assert_eq!(
        gap.rows()[0].cells[5].character,
        written.rows()[0].cells[5].character
    );
    assert_eq!(moved.changed_row_indices(&written).unwrap(), [0]);
    assert_eq!(
        moved.apply(&moved.delta_to(&written).unwrap(), limits),
        Ok(written)
    );
}

#[test]
fn native_graphic_wrap_records_only_certified_margin() {
    for profile in [GraphicProfile::FrostLegacy, GraphicProfile::Ember] {
        let prefix = [b"abcde".as_slice(), b"abcde ".as_slice()];
        for (index, prefix) in prefix.into_iter().enumerate() {
            let mut screen = ScreenState::new(3, 6);
            screen.erase_screen();
            screen.cursor_row = 0;
            screen.cursor_col = 0;
            screen.write_ascii_in_row(prefix, true).unwrap();
            let mut glyph = GraphicWrite::new(profile, &screen, '界', true, false, |_| 2);
            assert!(matches!(glyph.step(&mut screen), Some(GraphicStep::Wrap)));
            assert_eq!(screen.grid.wrap_margin(0), WrapMargin::Unknown);
            match profile {
                GraphicProfile::FrostLegacy => assert_eq!(
                    screen.frost_legacy_vertical_cursor_motion(VerticalMotion::Wrap),
                    None
                ),
                GraphicProfile::Ember => {
                    screen.vertical_motion(VerticalMotion::Wrap, false, || RawRowId::UNTRACKED);
                }
            }
            assert!(matches!(
                glyph.step(&mut screen),
                Some(GraphicStep::Written { .. })
            ));
            if index == 0 {
                assert_eq!(screen.grid.wrap_margin(0), WrapMargin::SyntheticGap);
                let archived = screen.grid.archive_frost_legacy_row(0);
                assert_eq!(archived.synthetic_margin_gap(), Some(5));
            } else {
                assert_eq!(screen.grid.wrap_margin(0), WrapMargin::WrittenSpace);
                assert!(screen.grid.archive_frost_legacy_row(0).decompress()[5].is_written_space());
            }
        }
    }
}

#[test]
fn hard_line_does_not_acquire_soft_wrap_proof() {
    let mut terminal = Terminal::new(3, 6).unwrap();
    terminal.feed("abcde \r\n界Z".as_bytes()).unwrap();
    assert_eq!(
        terminal.frame().unwrap().wrap_margin(0),
        WrapMargin::Unknown
    );
}

#[test]
fn frost_resize_preserves_proven_margin_on_unedited_rows() {
    let mut screen = ScreenState::new_frost_legacy(3, 8);
    screen.resize_frost_legacy(3, 6);
    screen
        .write_frost_legacy_ascii_in_row(b"abcde", true)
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
    assert_eq!(screen.grid.wrap_margin(0), WrapMargin::SyntheticGap);

    screen.resize_frost_legacy(4, 6);
    assert_eq!(screen.grid.wrap_margin(0), WrapMargin::SyntheticGap);
    screen.erase_span(0, 5, 6, false);
    screen.resize_frost_legacy(5, 6);
    assert_eq!(screen.grid.wrap_margin(0), WrapMargin::Unknown);
}
