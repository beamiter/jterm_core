use jterm_engine::{
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    retained_history::RetainedHistory,
    screen::{ScreenState, VerticalMotion},
    ScrollbackLine, TerminalCell, WrapMargin,
};

fn archived_path(space: bool, uncertain: bool) -> RetainedHistory<ScrollbackLine> {
    let mut screen = ScreenState::new_frost_legacy(3, 17);
    if uncertain {
        screen.erase_span(0, 16, 17, false);
    }
    screen
        .write_frost_legacy_ascii_in_row(b"[x](<./docs/", true)
        .unwrap();
    let tail = if space {
        "中文 手册.md>)"
    } else {
        "中文手册.md>)"
    };
    for glyph in tail.chars() {
        let mut write = GraphicWrite::new(
            GraphicProfile::FrostLegacy,
            &screen,
            glyph,
            true,
            false,
            |character| if character.is_ascii() { 1 } else { 2 },
        );
        while let Some(step) = write.step(&mut screen) {
            if matches!(step, GraphicStep::Wrap) {
                assert_eq!(
                    screen.frost_legacy_vertical_cursor_motion(VerticalMotion::Wrap),
                    None
                );
            }
        }
    }
    assert_eq!(
        screen.grid.wrap_margin(0),
        match (space, uncertain) {
            (true, _) => WrapMargin::WrittenSpace,
            (false, true) => WrapMargin::Unknown,
            (false, false) => WrapMargin::SyntheticGap,
        }
    );
    let mut history = RetainedHistory::default();
    for row in 0..2 {
        assert!(history.push_back(screen.grid.archive_frost_legacy_row(row)));
    }
    history
}

fn reference_text(history: &RetainedHistory<ScrollbackLine>) -> String {
    history
        .iter()
        .flat_map(|row| {
            row.decompress()
                .into_iter()
                .take(row.reference_content_len())
        })
        .filter(|cell| !cell.flags.wide_continuation())
        .map(|cell| cell.character)
        .collect()
}

#[test]
fn frost_history_normalization_preserves_reciprocal_file_names() {
    for (space, expected) in [
        (false, "[x](<./docs/中文手册.md>)"),
        (true, "[x](<./docs/中文 手册.md>)"),
    ] {
        let mut history = archived_path(space, false);
        assert_eq!(history[0].reflow_content_len(), 16);
        assert_eq!(history[0].reference_content_len(), 16 + usize::from(space));
        for columns in [30, 17, 16, 19, 30] {
            history = history.reflow_frost_legacy(columns, TerminalCell::default(), 32);
            assert_eq!(reference_text(&history), expected, "width {columns}");
            assert!(history
                .iter()
                .all(|row| !row.has_uncertain_reference_boundary()));
            if columns == 17 {
                assert_eq!(history[0].synthetic_margin_gap(), (!space).then_some(16));
                assert_eq!(history[0].decompress()[16].is_written_space(), space);
            }
        }
    }
}

#[test]
fn unknown_source_boundary_remains_fenced_after_join_and_eviction() {
    let mut history = archived_path(false, true);
    let other = [TerminalCell {
        character: 'x',
        ..TerminalCell::default()
    }];
    assert!(history.push_back(ScrollbackLine::compress_frost_legacy(&other, false)));
    assert!(history[0].has_uncertain_reference_boundary());
    history = history.reflow_frost_legacy(30, TerminalCell::default(), 32);
    assert_eq!(history.len(), 2);
    assert!(!history[0].is_wrapped);
    assert!(history[0].has_uncertain_reference_boundary());
    assert!(!history[1].has_uncertain_reference_boundary());

    history = history.reflow_frost_legacy(8, TerminalCell::default(), 2);
    assert_eq!(history.len(), 2);
    assert!(history[0].has_uncertain_reference_boundary());
    assert!(!history[1].has_uncertain_reference_boundary());

    let mut truncated = archived_path(false, false);
    truncated.truncate(1);
    let truncated = truncated.reflow_frost_legacy(30, TerminalCell::default(), 32);
    assert!(!truncated[0].is_wrapped);
    assert!(truncated[0].has_uncertain_reference_boundary());
}
