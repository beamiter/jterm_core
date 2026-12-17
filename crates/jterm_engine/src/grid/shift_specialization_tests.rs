use super::*;
fn seeded(rows: usize, cols: usize) -> TerminalGrid {
    let mut g = TerminalGrid::new(rows, cols);
    g.track_archive_content_ends(true, false);
    g.capture_revision = 17;
    g.frame_base_revision = 11;
    g.row_changes.resize(rows, 0);
    g.cursor_wrapped.resize(rows, false);
    g.fresh_copy_rows.resize(rows, false);
    g.copy_padding.resize_with(rows, || None);
    g.resized_wrap_boundaries.resize(rows, None);
    for row in 0..rows {
        g.row_ids[row] = RawRowId::new(row as u64 + 1);
        if cols > 0 && row + 1 < rows {
            g[row].fill(TerminalCell {
                character: 'a',
                foreground: Color::Rgb(11, 22, 33),
                ..TerminalCell::DEFAULT
            });
            if cols > 1 {
                g[row][0].character = '界';
                g[row][0].flags.set_wide(true);
                g[row][1].character = ' ';
                g[row][1].flags.set_wide_continuation(true);
                g.set_cluster_text(row, 0, "界\u{fe00}");
            }
            g.set_underline_color(row, 0..cols, Color::Rgb(33, 55, 77));
            g.row_wrapped[row] = row % 2 == 0;
            g.cursor_wrapped[row] = true;
            g.margin_origin[row] = if row % 2 == 0 {
                MarginOrigin::WideGap
            } else {
                MarginOrigin::Unknown
            };
            if row % 2 == 0 {
                g.resized_wrap_boundaries[row] = Some(0);
            }
        }
    }
    if rows > 0 {
        let row = rows - 1;
        g.fresh_copy_rows[row] = true;
        g.copy_padding[row] = Some(Arc::new(CopyPadding {
            growth_start: 0,
            copy_floor: cols,
            cells: vec![true; cols],
        }));
    }
    g
}
fn exact(a: &TerminalGrid, b: &TerminalGrid) {
    assert_eq!(a.cells.start, b.cells.start);
    assert_eq!(a.cells.storage, b.cells.storage);
    assert_eq!(a.row_ids, b.row_ids);
    assert_eq!(a.identity_revision, b.identity_revision);
    assert_eq!(a.row_wrapped, b.row_wrapped);
    assert_eq!(a.cursor_wrapped, b.cursor_wrapped);
    assert!(a.margin_origin == b.margin_origin);
    assert_eq!(a.archive_content_ends, b.archive_content_ends);
    assert_eq!(a.archive_certificates, b.archive_certificates);
    assert_eq!(a.row_changes, b.row_changes);
    assert_eq!(a.last_row_change, b.last_row_change);
    assert_eq!(a.scroll_origins, b.scroll_origins);
    assert_eq!(a.scroll_origins_revision, b.scroll_origins_revision);
    assert_eq!(a.fresh_copy_rows, b.fresh_copy_rows);
    assert_eq!(a.resized_wrap_boundaries, b.resized_wrap_boundaries);
    assert_eq!(a.underline_colors, b.underline_colors);
    assert_eq!(
        format!("{:?}", a.copy_padding),
        format!("{:?}", b.copy_padding)
    );
    assert_eq!(
        format!("{:?}", a.annotations),
        format!("{:?}", b.annotations)
    );
}
#[test]
fn specialized_shift_matches_generic_transport_for_all_routing_edges() {
    for rows in [0, 1, 2, 4, 40] {
        for cols in [0, 1, 2, 12, 120] {
            let initial = seeded(rows, cols);
            let mut exhausted = 0..=0;
            exhausted.next();
            let regions = [
                0..=rows.saturating_sub(1),
                1..=rows.saturating_sub(1),
                0..=rows,
                RangeInclusive::new(1, 0),
                0..=usize::MAX,
                exhausted,
            ];
            for region in regions {
                for direction in [RegionDirection::Up, RegionDirection::Down] {
                    for count in [0, 1, 2, usize::MAX] {
                        for policy in [
                            RegionWrapPolicy::MoveWithRows,
                            RegionWrapPolicy::KeepPhysicalIndices,
                        ] {
                            let mut a = initial.clone();
                            let mut b = initial.clone();
                            let mut na = 100;
                            let mut nb = 100;
                            for _ in 0..5 {
                                let x = a.shift_rows(
                                    direction,
                                    region.clone(),
                                    count,
                                    TerminalCell::DEFAULT,
                                    policy,
                                    || {
                                        na += 1;
                                        RawRowId::new(na)
                                    },
                                );
                                let y = b.shift_rows_general::<false, false>(
                                    direction,
                                    region.clone(),
                                    count,
                                    TerminalCell::DEFAULT,
                                    policy,
                                    || {
                                        nb += 1;
                                        RawRowId::new(nb)
                                    },
                                );
                                assert_eq!(x, y);
                                assert_eq!(na, nb);
                                exact(&a, &b);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn copied_grid_fill_matches_typed_fill_and_every_metadata_reset() {
    let pens = [
        TerminalCell::DEFAULT,
        TerminalCell {
            character: ' ',
            foreground: Color::Rgb(1, 2, 3),
            background: Color::Indexed(233),
            flags: StyleFlags(0x157),
            hyperlink_id: HyperlinkId::from_raw(17),
        },
        TerminalCell {
            character: '界',
            foreground: Color::BrightRed,
            background: Color::Rgb(98, 76, 54),
            flags: StyleFlags(u16::MAX),
            hyperlink_id: HyperlinkId::from_raw(u16::MAX),
        },
        TerminalCell {
            character: '🙂',
            ..TerminalCell::DEFAULT
        },
    ];
    for (rows, cols) in [
        (0, 0),
        (1, 0),
        (1, 1),
        (1, 127),
        (1, 128),
        (1, 129),
        (2, 127),
        (3, 129),
        (40, 120),
        (41, 121),
    ] {
        for rotate in [false, true] {
            let mut initial = seeded(rows, cols);
            if rotate && rows > 1 {
                initial.shift_rows(
                    RegionDirection::Up,
                    0..=rows - 1,
                    1,
                    TerminalCell::DEFAULT,
                    RegionWrapPolicy::MoveWithRows,
                    || RawRowId::UNTRACKED,
                );
            }
            for pen in pens {
                let mut actual = initial.clone();
                let mut expected = initial.clone();
                actual.fill_cells(pen);
                expected.cells_mut().fill(pen);
                if pen == TerminalCell::DEFAULT {
                    expected.archive_content_ends.fill(0);
                }
                expected
                    .margin_origin
                    .fill(TerminalGrid::new_margin_origin(pen));
                expected.resized_wrap_boundaries.clear();
                exact(&actual, &expected);
                assert!(actual.cells.storage.iter().all(|&cell| cell == pen));
                actual.fill_cells(TerminalCell::DEFAULT);
                expected.cells_mut().fill(TerminalCell::DEFAULT);
                expected.archive_content_ends.fill(0);
                expected
                    .margin_origin
                    .fill(TerminalGrid::new_margin_origin(TerminalCell::DEFAULT));
                expected.resized_wrap_boundaries.clear();
                exact(&actual, &expected);
            }
        }
    }
}

#[test]
fn scroll_origins_match_explicit_sources_across_mixed_moves_and_new_bases() {
    for height in [1usize, 2, 7, 128] {
        let mut grid = seeded(height, 8);
        let mut expected: Vec<_> = (0..height).map(Some).collect();
        let mut base = grid.frame_base_revision;
        for step in 0..48 {
            if step == 19 || step == 32 {
                base += 1;
                grid.set_frame_base_revision(base);
                expected = (0..height).map(Some).collect();
            }
            let whole = step < 3 || step % 3 == 0 || step >= 32;
            let top = if whole { 0 } else { height / 3 };
            let end = if whole {
                height
            } else {
                (height - height / 4).max(top + 1)
            };
            let count = match step {
                0..=8 | 19..=26 => 1 + step % 2,
                35 => height,
                _ => [1, 2, height, usize::MAX][step % 4],
            }
            .min(end - top);
            let direction = if step < 3 || step % 2 == 0 || step >= 32 {
                RegionDirection::Up
            } else {
                RegionDirection::Down
            };
            let (source, target, blanks) = match direction {
                RegionDirection::Up => (top + count..end, top, end - count..end),
                RegionDirection::Down => (top..end - count, top + count, top..top + count),
            };
            expected.copy_within(source, target);
            expected[blanks].fill(None);
            grid.shift_rows(
                direction,
                top..=end - 1,
                count,
                TerminalCell::DEFAULT,
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
            let origins = grid.scroll_origins(base).unwrap();
            assert_eq!(
                (0..height)
                    .map(|r| origins.source(r, height))
                    .collect::<Vec<_>>(),
                expected,
                "height={height} step={step}"
            );
            if !(3..32).contains(&step) {
                assert!(origins.explicit.is_empty());
            }
        }
        grid.resize(height + 1, 9, TerminalCell::DEFAULT);
        assert!(grid.scroll_origins(base).is_none());
        grid.set_frame_base_revision(base + 1);
        grid.scroll_up_by(1, TerminalCell::DEFAULT);
        let origins = grid.scroll_origins(base + 1).unwrap();
        assert_eq!(
            (0..height + 1)
                .map(|r| origins.source(r, height + 1))
                .collect::<Vec<_>>(),
            (1..height + 1).map(Some).chain([None]).collect::<Vec<_>>()
        );
    }
}

#[test]
fn full_up_one_clear_matches_generic_for_every_tracked_prefix() {
    for rows in [1usize, 2, 128] {
        for cols in [1usize, 8, 155] {
            for prefix in [0, 1, cols / 2, cols] {
                for blank in [
                    TerminalCell::DEFAULT,
                    TerminalCell {
                        background: Color::Indexed(17),
                        ..TerminalCell::DEFAULT
                    },
                ] {
                    let mut actual = TerminalGrid::new(rows, cols);
                    actual.track_archive_content_ends(true, true);
                    for row in 0..rows {
                        if prefix != 0 {
                            actual.row_cells_mut(row, 0..prefix).fill(TerminalCell {
                                character: 'x',
                                ..TerminalCell::DEFAULT
                            });
                        }
                    }
                    let mut expected = actual.clone();
                    for turn in 0..rows + 2 {
                        actual.shift_rows_general::<false, true>(
                            RegionDirection::Up,
                            0..=rows - 1,
                            1,
                            blank,
                            RegionWrapPolicy::MoveWithRows,
                            || RawRowId::UNTRACKED,
                        );
                        expected.shift_rows_general::<false, false>(
                            RegionDirection::Up,
                            0..=rows - 1,
                            1,
                            blank,
                            RegionWrapPolicy::MoveWithRows,
                            || RawRowId::UNTRACKED,
                        );
                        exact(&actual, &expected);
                        assert!(
                            actual[rows - 1].iter().all(|c| *c == blank),
                            "rows={rows} cols={cols} prefix={prefix} turn={turn}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn archive_tail_blocks_never_skip_a_nondefault_cell() {
    let blank = TerminalCell::DEFAULT;
    for width in [7, 8, 9, 16, 31, 155, 256] {
        let mut row = vec![blank; width];
        for index in 0..width {
            for last in [
                TerminalCell {
                    character: 'x',
                    ..blank
                },
                TerminalCell {
                    foreground: Color::Rgb(0, 0, 0),
                    ..blank
                },
                TerminalCell {
                    background: Color::Indexed(0),
                    ..blank
                },
                TerminalCell {
                    flags: StyleFlags(PRINTED_SPACE_BIT),
                    ..blank
                },
                TerminalCell {
                    flags: StyleFlags(TAB_PADDING_BIT),
                    ..blank
                },
                TerminalCell {
                    flags: StyleFlags(PROTECTED_BIT),
                    ..blank
                },
                TerminalCell {
                    flags: StyleFlags(BLINK_BIT),
                    ..blank
                },
                TerminalCell {
                    hyperlink_id: HyperlinkId::from_raw(1),
                    ..blank
                },
            ] {
                row[index] = last;
                let left = ScrollbackLine::archive_without_default_tail_blocks(&row);
                assert!(left.len() > index && left.len() - index <= ARCHIVE_ERASE_BLOCK_CELLS);
                row[index] = blank;
            }
        }
    }
}
