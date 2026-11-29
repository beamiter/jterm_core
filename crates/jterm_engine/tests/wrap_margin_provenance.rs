use jterm_engine::{
    frame::{Delta, Limits, Stamp},
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    screen::{ScreenState, VerticalMotion},
    terminal::Terminal,
    RawRowId, WrapMargin,
};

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
