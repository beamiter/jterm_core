use super::*;

fn seeded(text: &[u8], track_spaces: bool) -> TerminalGrid {
    let mut grid = TerminalGrid::with_row_ids(4, 160, RawRowId::allocate_process_unique);
    grid.track_printed_spaces = track_spaces;
    grid.scroll_ascii_lines(
        &[text],
        2,
        TerminalCell::default(),
        TerminalCell::default(),
        true,
        RawRowId::allocate_process_unique,
    );
    grid
}

fn assert_archives_match(grid: &TerminalGrid) {
    let mut scanned = grid.clone();
    scanned.archive_certificates.clear();
    scanned.archive_content_ends.clear();
    for row in 0..grid.rows() {
        let fast = grid.archive_row_compact(row, true, &mut Vec::new());
        let slow = scanned.archive_row_compact(row, true, &mut Vec::new());
        if let Some(plain) = grid.plain_archive(row) {
            check_plain(&plain.into_line(), &slow);
        }
        assert_eq!(fast.decompress(), slow.decompress(), "row {row}");
        assert_eq!(fast.archive_flags, slow.archive_flags, "row {row}");
        assert_eq!(
            fast.reflow_content_len, slow.reflow_content_len,
            "row {row}"
        );
        assert_eq!(
            fast.reflow_wide_continuations,
            slow.reflow_wide_continuations
        );
        assert_eq!(fast.raw_row_id, slow.raw_row_id);
        assert_eq!(fast.retained_bytes(), slow.retained_bytes());
        assert_eq!(fast.search_text(), slow.search_text());
        assert_eq!(
            fast.synthetic_copy_suffix_start(),
            slow.synthetic_copy_suffix_start()
        );
    }
}

#[test]
fn styled_leading_span_archives_with_default_suffix_and_exact_geometry() {
    let text = b"41: matching phrase in a source file with several recorded spaces";
    let mut cells = vec![TerminalCell::default(); 120];
    for (column, &byte) in text.iter().enumerate() {
        let cell = &mut cells[column];
        cell.character = char::from(byte);
        if column < 3 {
            cell.foreground = Color::Green;
        } else if (4..12).contains(&column) {
            cell.foreground = Color::Red;
            cell.flags.set_bold(true);
        }
        if byte == b' ' {
            cell.flags.mark_untracked_drawn_space();
        }
    }
    let active = &cells[..text.len()];
    for wrapped in [false, true] {
        let mut rejected_spans = false;
        let archived = ScrollbackLine::archive_styled_ascii(
            active,
            cells.len() as u16,
            wrapped,
            false,
            &active[0],
            &mut rejected_spans,
        )
        .unwrap();
        assert!(rejected_spans);
        let regular = ScrollbackLine::compress_with_policy(&cells, wrapped, false, None, true);
        let legacy = ScrollbackLine::compress_with_policy(&cells, wrapped, false, None, false);
        let expected = compact_ascii_spans::encode(active, false).unwrap();
        for line in [&archived, &regular] {
            let ScrollbackContent::Encoded(data) = line.content() else {
                panic!("expected styled spans");
            };
            assert_eq!(data, expected.as_ref());
            assert_eq!(line.decompress(), legacy.decompress());
            assert_eq!(line.reflow_content_len, legacy.reflow_content_len);
            assert_eq!(
                line.reflow_wide_continuations,
                legacy.reflow_wide_continuations
            );
            assert_eq!(line.is_wrapped, wrapped);
        }
        assert_eq!(archived.retained_bytes(), regular.retained_bytes());
    }
}

#[test]
fn partial_repaints_follow_added_removed_and_unchanged_spaces_at_both_edges() {
    for tracked in [false, true] {
        for len in [32, 33, 63, 64, 95, 120, 127, 128] {
            for edge in [0, len - 8] {
                for middle in [false, true] {
                    let mut old = vec![b'q'; len];
                    if middle {
                        old[len / 2] = b' ';
                    }
                    let mut grid = seeded(&old, tracked);
                    for at in (0..8).chain((0..8).rev()) {
                        let mut next = old.clone();
                        next[edge + at] = b' ';
                        for bytes in [&next, &next, &old] {
                            // Two shifts of two rows return to the same physical
                            // entry and allow a partial repaint of that entry.
                            for text in [&b"unrelated"[..], bytes.as_slice()] {
                                grid.scroll_ascii_lines(
                                    &[text],
                                    2,
                                    TerminalCell::default(),
                                    TerminalCell::default(),
                                    true,
                                    RawRowId::allocate_process_unique,
                                );
                            }
                            assert_eq!(grid[2][edge + at].character, char::from(bytes[edge + at]));
                            assert_archives_match(&grid);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn certified_ascii_archive_matches_scanned_space_and_wrap_metadata() {
    for length in [1, 8, 23, 24, 25, 67, 128] {
        let mut text = vec![b'x'; length];
        for index in (0..length - 1).step_by(5) {
            text[index] = b' ';
        }
        for tracked in [false, true] {
            let mut grid = seeded(&text, tracked);
            assert!(grid.archive_certificates[2].is_some());
            assert_archives_match(&grid);
            grid.row_wrapped[2] = true;
            assert_archives_match(&grid);
        }
    }
}

#[test]
fn certified_ascii_archive_invalidates_on_cell_and_attribute_mutations() {
    let mutations: &[fn(&mut TerminalGrid)] = &[
        |g| g.get_mut(2, 0).character = '界',
        |g| g[2][0].foreground = Color::Red,
        |g| g.cells_mut()[320].character = 'Y',
        |g| g.row_cells_mut(2, 1..4).fill(TerminalCell::default()),
        |g| {
            g.overwrite_ascii(
                2,
                0,
                b"new",
                TerminalCell::default(),
                TerminalCell::default(),
                AsciiOverwritePolicy::SharedScreen,
            )
        },
        |g| {
            g.overwrite_mapped_ascii(
                2,
                0,
                b"qq",
                TerminalCell::default(),
                TerminalCell::default(),
                |_| '─',
            );
        },
        |g| {
            g.overwrite_fixed_run::<1, false>(
                2,
                0,
                &['é', 'é'],
                TerminalCell::default(),
                TerminalCell::default(),
            )
        },
        |g| {
            g.overwrite_fixed_run::<2, false>(
                2,
                0,
                &['界', '🙂'],
                TerminalCell::default(),
                TerminalCell::default(),
            )
        },
        |g| {
            g.insert_blank_cells(
                2,
                0,
                3,
                TerminalCell::default(),
                WideCellEditPolicy::RepairSplitPairs,
            );
        },
        |g| {
            g.delete_cells(
                2,
                0,
                3,
                TerminalCell::default(),
                WideCellEditPolicy::RepairSplitPairs,
            );
        },
        |g| g.remove_cell_from_row(2, 0),
        |g| g.fill_rectangular_span(2, 1..5, TerminalCell::default(), Color::Red),
        |g| g.set_underline_color(2, 0..5, Color::Red),
        |g| {
            g.set_cluster_text(2, 0, "e\u{301}");
        },
        |g| {
            let checkpoint = g.checkpoint_print(2, 0, 1, false);
            g.restore_print(2, checkpoint);
        },
    ];
    for mutate in mutations {
        let mut grid = seeded(b"alpha beta gamma delta archive line", false);
        grid.begin_capture_revision(1);
        grid.begin_capture_revision(2);
        assert!(grid.archive_certificates[2].is_some());
        mutate(&mut grid);
        assert!(grid.row_changed_after(2, 1));
        assert!(grid.archive_certificates.get(2).is_none_or(Option::is_none));
        assert_archives_match(&grid);
    }
}

#[test]
fn certified_ascii_archive_follows_row_shifts_and_retires_on_resize() {
    for direction in [RegionDirection::Up, RegionDirection::Down] {
        for region in [0..=3, 1..=2] {
            for count in [1, 2, 4] {
                let mut grid = seeded(b"alpha beta gamma delta archive line", false);
                for _ in 0..5 {
                    grid.shift_rows(
                        direction,
                        region.clone(),
                        count,
                        TerminalCell::default(),
                        RegionWrapPolicy::MoveWithRows,
                        || RawRowId::UNTRACKED,
                    );
                    assert_archives_match(&grid);
                }
            }
        }
    }
    for (rows, cols) in [(2, 80), (4, 160), (6, 200)] {
        let mut grid = seeded(b"alpha beta gamma delta archive line", false);
        grid.resize(rows, cols, TerminalCell::default());
        assert!(grid.archive_certificates.is_empty());
        assert_archives_match(&grid);
    }
}

#[test]
fn ascii_archive_certification_requires_complete_default_paint_admission() {
    let wide = seeded(&[b'x'; 129], false);
    assert!(wide.archive_certificates[2].is_some());
    assert_archives_match(&wide);
    for text in [vec![b' '; 129], b"trailing space ".to_vec()] {
        let grid = seeded(&text, false);
        assert!(grid.archive_certificates[2].is_none());
        assert_archives_match(&grid);
    }
    for (capture, blank, pen) in [
        (false, TerminalCell::default(), TerminalCell::default()),
        (
            true,
            TerminalCell {
                foreground: Color::Red,
                ..TerminalCell::default()
            },
            TerminalCell::default(),
        ),
        (
            true,
            TerminalCell::default(),
            TerminalCell {
                background: Color::Blue,
                ..TerminalCell::default()
            },
        ),
    ] {
        let mut grid = seeded(b"alpha beta gamma delta archive line", false);
        grid.scroll_ascii_lines(
            &[b"replacement archive line"],
            2,
            blank,
            pen,
            capture,
            RawRowId::allocate_process_unique,
        );
        assert!(grid.archive_certificates[2].is_none());
        assert_archives_match(&grid);
    }
}

#[test]
fn transient_ascii_repaints_never_claim_a_complete_archive() {
    let mut grid = TerminalGrid::new(4, 100);
    let blank = TerminalCell::default();
    let lines: [&[u8]; 3] = [
        b"11234 worker returned from a scheduled job",
        b"21234 worker returned from a scheduled job",
        b"only this row is different    ",
    ];
    grid.scroll_ascii_lines(&[b"abc", b"def", b"ghi"], 4, blank, blank, false, || {
        RawRowId::UNTRACKED
    });
    assert!(grid.ascii_repaints.slots.is_empty());
    for tracked in [false, true, false] {
        grid.track_printed_spaces = tracked;
        for archive in [false, true, false, false, true] {
            grid.track_archive_content_ends(archive, false);
            grid.scroll_ascii_lines(&lines, 4, blank, blank, archive, || RawRowId::UNTRACKED);
            assert_eq!(grid.ascii_repaints.slots.len(), 4);
            for (row, bytes) in lines.iter().enumerate() {
                assert_eq!(grid.plain_archive(row).is_some(), archive);
                assert_eq!(
                    grid[row][..bytes.len()]
                        .iter()
                        .map(|c| c.character as u8)
                        .collect::<Vec<_>>(),
                    *bytes
                );
                assert!(grid[row][bytes.len()..].iter().all(|cell| *cell == blank));
            }
            assert_archives_match(&grid);
        }
    }
}

#[test]
fn known_default_suffix_survives_edits_and_region_row_moves() {
    let mut grid = TerminalGrid::with_row_ids(4, 160, RawRowId::allocate_process_unique);
    let blank = TerminalCell::DEFAULT;
    let styled_blank = TerminalCell {
        foreground: Color::Red,
        ..blank
    };
    grid.track_archive_content_ends(true, true);
    grid.scroll_ascii_lines(
        &[b"short header", b"another line"],
        3,
        blank,
        blank,
        false,
        || RawRowId::UNTRACKED,
    );
    assert_eq!(grid.archive_content_ends, [0, 12, 12, 0]);
    assert_archives_match(&grid);

    grid.overwrite_fixed_run::<2, false>(1, 30, &['界', '🙂'], styled_blank, blank);
    let before_edit = grid.checkpoint_hosted_print(1, 31, 1, false);
    grid.erase_cells(1, 31..32, blank);
    grid.restore_print(1, before_edit);
    grid.apply_rectangular_rendition(
        2,
        62..63,
        true,
        RectangularRendition::compile(&[4], false, true),
        true,
    );
    grid.get_mut(2, 80).foreground = Color::Blue;
    assert_eq!(grid.archive_content_ends, [0, 34, 81, 0]);
    assert_archives_match(&grid);

    grid.shift_rows(
        RegionDirection::Down,
        1..=3,
        1,
        blank,
        RegionWrapPolicy::MoveWithRows,
        || RawRowId::UNTRACKED,
    );
    assert_eq!(grid.archive_content_ends, [0, 0, 34, 81]);
    assert_archives_match(&grid);
    grid.shift_rows(
        RegionDirection::Up,
        0..=3,
        1,
        styled_blank,
        RegionWrapPolicy::MoveWithRows,
        || RawRowId::UNTRACKED,
    );
    assert_eq!(grid.archive_content_ends, [0, 34, 81, 160]);
    assert_archives_match(&grid);

    grid[0][120].character = 'Z';
    assert_archives_match(&grid);
    grid.cells_mut()[159].character = 'Q';
    assert_archives_match(&grid);
    grid.resize(5, 161, blank);
    assert_eq!(grid.archive_content_ends, [161; 5]);
    assert_archives_match(&grid);
    grid.fill_cells(blank);
    assert_eq!(grid.archive_content_ends, [0; 5]);
    grid.track_archive_content_ends(false, false);
    grid.get_mut(0, 110).character = 'Y';
    grid.track_archive_content_ends(true, false);
    assert_eq!(grid.archive_content_ends, [161; 5]);
    assert_archives_match(&grid);
}

#[test]
fn cached_wide_archive_checks_cells_beyond_previous_default_suffix() {
    let mut grid = TerminalGrid::new(2, 96);
    let blank = TerminalCell::DEFAULT;
    grid.track_archive_content_ends(true, true);
    let input = b"12345 mixed letters and a pair of wide glyphs";
    grid.overwrite_ascii(
        0,
        0,
        input,
        blank,
        blank,
        AsciiOverwritePolicy::SharedScreen,
    );
    grid.overwrite_fixed_run::<2, false>(0, input.len(), &['界', '🙂'], blank, blank);
    let mut cache = WideArchiveCache::default();
    for _ in 0..4 {
        let archived = grid.archive_row_compact_cached(0, true, &mut Vec::new(), &mut cache);
        assert_eq!(archived.decompress(), grid[0]);
    }
    // The cell was outside the previous encoded row and its checked prefix.
    grid.get_mut(0, 90).background = Color::Blue;
    let archived = grid.archive_row_compact_cached(0, true, &mut Vec::new(), &mut cache);
    assert_eq!(archived.decompress(), grid[0]);
    assert_eq!(
        archived.retained_bytes(),
        grid.archive_row_compact(0, true, &mut Vec::new())
            .retained_bytes()
    );
}

#[test]
fn revivable_archive_uses_the_current_blink_policy_and_restores_raw_state() {
    let mut grid = TerminalGrid::with_row_ids(2, 96, RawRowId::allocate_process_unique);
    grid.track_archive_content_ends(true, true);
    let blank = TerminalCell::DEFAULT;
    let mut pen = TerminalCell {
        foreground: Color::Rgb(11, 22, 33),
        ..blank
    };
    pen.flags.set_blink(true);
    pen.flags.set_protected(true);
    let text = b"count 012345 and pair of protected wide cells";
    grid.overwrite_ascii(0, 0, text, pen, blank, AsciiOverwritePolicy::SharedScreen);
    grid.overwrite_fixed_run::<2, false>(0, text.len(), &['界', '語'], pen, blank);
    grid.set_hosted_cursor_wrap(0, true);
    assert!(!grid.row_wrapped[0]);

    let mut cache = WideArchiveCache::default();
    let mut scratch = Vec::new();
    for _ in 0..4 {
        let line = grid.archive_row_compact_cached(0, true, &mut scratch, &mut cache);
        assert!(!line.decompress()[0].flags.blink());
    }

    let mut checked = TerminalGrid::new(2, 96);
    let mut decoded = Vec::new();
    for byte in b'0'..=b'5' {
        grid.get_mut(0, 6).character = char::from(byte);
        let line = grid.archive_revivable_row(0, true, &mut scratch, &mut cache);
        assert!(line.decompress()[0].flags.blink());
        assert_eq!(line.raw_row_id(), grid.raw_row_id(0).unwrap());
        assert!(checked.install_revived_archive_row(0, &line, &mut decoded));
        assert_eq!(checked[0], grid[0]);
        assert_eq!(checked.row_wrapped[0], grid.row_wrapped[0]);
        assert!(checked.hosted_cursor_wrapped(0));
    }

    let ordinary = grid.archive_row_compact_cached(0, true, &mut scratch, &mut cache);
    assert!(!ordinary.decompress()[0].flags.blink());
}

fn palette_row() -> TerminalGrid {
    let mut grid = TerminalGrid::with_row_ids(4, 120, RawRowId::allocate_process_unique);
    grid.track_archive_content_ends(true, true);
    let blank = TerminalCell::DEFAULT;
    let line_number = TerminalCell {
        foreground: Color::Green,
        ..blank
    };
    let mut matched = TerminalCell {
        foreground: Color::Red,
        ..blank
    };
    matched.flags.set_bold(true);
    grid.overwrite_palette_ascii(2, 0, b"12", line_number, blank);
    grid.overwrite_ascii(
        2,
        2,
        b"3",
        line_number,
        blank,
        AsciiOverwritePolicy::SharedScreen,
    );
    grid.overwrite_ascii(
        2,
        3,
        b": source ",
        blank,
        blank,
        AsciiOverwritePolicy::SharedScreen,
    );
    grid.overwrite_palette_ascii(2, 12, b"match", matched, blank);
    grid.overwrite_ascii(
        2,
        17,
        b" in archived text",
        blank,
        blank,
        AsciiOverwritePolicy::SharedScreen,
    );
    grid
}

fn assert_styled_certificate_matches_scan(grid: &TerminalGrid, row: usize) {
    let mut scanned = grid.clone();
    scanned.archive_certificates.clear();
    let fast = grid.archive_row_compact(row, true, &mut Vec::new());
    let slow = scanned.archive_row_compact(row, true, &mut Vec::new());
    let ScrollbackContent::Encoded(fast_data) = fast.content() else {
        panic!("expected named spans");
    };
    let ScrollbackContent::Encoded(slow_data) = slow.content() else {
        panic!("expected scanned named spans");
    };
    assert_eq!(fast_data, slow_data);
    assert_eq!(fast.decompress(), slow.decompress());
    assert_eq!(fast.retained_bytes(), slow.retained_bytes());
    assert_eq!(
        fast.reflow_wide_continuations,
        slow.reflow_wide_continuations
    );
    assert_eq!(fast.reflow_content_len, slow.reflow_content_len);
    assert_eq!(fast.raw_row_id(), slow.raw_row_id());
    assert_eq!(fast.archive_flags, slow.archive_flags);
}

#[test]
fn palette_archive_certificate_matches_scan_before_and_after_a_shift() {
    let mut grid = palette_row();
    let cert = grid.archive_certificates[2].unwrap().prefix().unwrap();
    assert_eq!(cert.span_count, 4);
    assert_eq!(
        &cert.records.map(|v| (v[0] & 127) + 1)[..4],
        &[3, 12, 17, 34]
    );
    for wrap in [false, true] {
        grid.row_wrapped[2] = wrap;
        assert_styled_certificate_matches_scan(&grid, 2);
    }
    grid.shift_rows(
        RegionDirection::Up,
        0..=3,
        1,
        TerminalCell::DEFAULT,
        RegionWrapPolicy::MoveWithRows,
        RawRowId::allocate_process_unique,
    );
    assert!(grid.archive_certificates[1].is_some());
    assert_styled_certificate_matches_scan(&grid, 1);
}

#[test]
fn palette_archive_certificate_retires_on_edits_or_unproven_appends() {
    let blank = TerminalCell::DEFAULT;
    for mutation in [
        |grid: &mut TerminalGrid| grid.get_mut(2, 4).character = '界',
        |grid: &mut TerminalGrid| {
            grid.set_cluster_text(2, 1, "1\u{fe0f}");
        },
        |grid: &mut TerminalGrid| {
            let pen = TerminalCell {
                foreground: Color::Rgb(7, 8, 9),
                ..TerminalCell::DEFAULT
            };
            grid.overwrite_ascii(
                2,
                34,
                b" other pen",
                pen,
                TerminalCell::DEFAULT,
                AsciiOverwritePolicy::SharedScreen,
            );
        },
        |grid: &mut TerminalGrid| {
            grid.track_printed_spaces = true;
            grid.overwrite_ascii(
                2,
                34,
                b" now recorded",
                TerminalCell::DEFAULT,
                TerminalCell::DEFAULT,
                AsciiOverwritePolicy::SharedScreen,
            );
        },
    ] {
        let mut grid = palette_row();
        mutation(&mut grid);
        assert!(grid.archive_certificates[2].is_none());
        grid.overwrite_palette_ascii(2, 42, b"new tail", blank, blank);
        assert!(grid.archive_certificates[2].is_none());
        assert_archives_match(&grid);
    }
}

#[test]
fn palette_certificate_extends_same_pen_after_a_drawn_space() {
    let mut grid = palette_row();
    let blank = TerminalCell::DEFAULT;
    let policy = AsciiOverwritePolicy::SharedScreen;
    // Re-enabling history gives existing rows a conservative full-width bound.
    grid.track_archive_content_ends(false, false);
    grid.track_archive_content_ends(true, false);
    assert_eq!(grid.archive_content_ends[2], grid.cols());
    grid.overwrite_ascii(2, 34, b" ", blank, blank, policy);
    grid.overwrite_ascii(2, 35, b"tail", blank, blank, policy);
    let cert = grid.archive_certificates[2].unwrap().prefix().unwrap();
    assert_eq!(
        &cert.records.map(|v| (v[0] & 127) + 1)[..usize::from(cert.span_count)],
        &[3, 12, 17, 39]
    );
    assert_styled_certificate_matches_scan(&grid, 2);
}

#[test]
fn replay_extent_guard_matches_scanned_span_after_mutations() {
    fn verify(g: &TerminalGrid) {
        let mut scanned = g.clone();
        scanned.archive_content_ends.clear();
        for row in 0..g.rows() {
            for start in 0..g.cols() {
                for end in start..=g.cols() {
                    assert_eq!(
                        g.can_replay_utf8_span(row, start..end),
                        scanned.can_replay_utf8_span(row, start..end),
                        "{row}:{start}..{end}"
                    );
                }
            }
        }
    }
    let blank = TerminalCell::DEFAULT;
    for track in [false, true] {
        let mut g = TerminalGrid::with_row_ids(4, 24, RawRowId::allocate_process_unique);
        g.track_printed_spaces = track;
        g.track_archive_content_ends(true, true);
        verify(&g);
        g.scroll_ascii_lines(&[b"abc", b"x y"], 3, blank, blank, false, || {
            RawRowId::UNTRACKED
        });
        verify(&g);
        g.overwrite_fixed_run::<2, false>(1, 6, &['界', '🙂'], blank, blank);
        verify(&g);
        let saved = g.checkpoint_hosted_print(1, 8, 1, false);
        g.erase_cells(1, 8..10, blank);
        verify(&g);
        g.restore_print(1, saved);
        verify(&g);
        for direction in [RegionDirection::Up, RegionDirection::Down] {
            g.shift_rows(
                direction,
                1..=3,
                1,
                blank,
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
            verify(&g);
        }
        g.get_mut(2, 18).foreground = Color::Blue;
        verify(&g);
        g.cells_mut()[1].character = 'Q';
        verify(&g);
        g.resize(5, 26, blank);
        verify(&g);
    }
}

#[test]
fn palette_codes_preserve_the_live_cell_and_the_short_archive_record() {
    let mut seen = [false; 256];
    for code in 0..=16u8 {
        let foreground = match code {
            0 => Color::Default,
            1..=8 => crate::semantics::ANSI_COLORS[usize::from(code - 1)],
            _ => crate::semantics::ANSI_BRIGHT_COLORS[usize::from(code - 9)],
        };
        for mask in 0..8 {
            let mut flags = StyleFlags::default();
            flags.set_bold(mask & 1 != 0);
            flags.set_dim(mask & 2 != 0);
            flags.set_protected(mask & 4 != 0);
            let expected = TerminalCell {
                foreground,
                flags,
                ..TerminalCell::DEFAULT
            };
            let mut pen = PalettePen::from_flags(flags);
            pen.set_color(code);
            assert!(!std::mem::replace(&mut seen[usize::from(pen.0)], true));
            assert_eq!(pen.cell(), expected);
            assert_eq!(pen.colored(), code != 0);
            assert_eq!(pen.bold(), flags.bold());
            assert_eq!(
                Some(pen.record()),
                compact_ascii_spans::foreground_record(&expected, flags, false)
            );
            pen.set_bold();
            pen.set_dim();
            assert!(pen.cell().flags.bold() && pen.cell().flags.dim());
            pen.clear_intensity();
            flags.set_bold(false);
            flags.set_dim(false);
            assert_eq!(pen.cell(), TerminalCell { flags, ..expected });
        }
    }
    assert_eq!(seen.iter().filter(|&&hit| hit).count(), 136);
}

#[test]
fn narrow_palette_certificate_preserves_physical_columns_and_retires_on_edits() {
    if !crate::graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    let mut dim = TerminalCell::DEFAULT;
    dim.flags.set_dim(true);
    let prefix = "├──";
    let tail = "  entries in this directory with a long name";
    let input = format!("{prefix}{tail}");
    let width = 3 + tail.len();
    let spans = [
        PaletteSpan::new(0, prefix.len(), PalettePen::from_flags(dim.flags)).unwrap(),
        PaletteSpan::new(
            prefix.len(),
            tail.len(),
            PalettePen::from_flags(StyleFlags::default()),
        )
        .unwrap(),
    ];
    for tracked in [true, false] {
        let mut grid = TerminalGrid::new(3, 64);
        grid.track_printed_spaces = tracked;
        grid.track_archive_content_ends(true, true);
        grid.write_certified_palette_line(0, input.as_bytes(), &spans, width, false, true);
        assert!(
            grid.archive_certificates[0]
                .unwrap()
                .prefix()
                .unwrap()
                .narrow_utf8
        );
        assert_styled_certificate_matches_scan(&grid, 0);
        grid.track_printed_spaces = !tracked;
        assert_archives_match(&grid);
        grid.overwrite_palette_ascii(0, width, b"!", dim, TerminalCell::DEFAULT);
        assert!(grid.archive_certificates[0].is_none());
        assert_archives_match(&grid);

        let mixed = "├界";
        let span = PaletteSpan::new(0, mixed.len(), PalettePen::from_flags(dim.flags)).unwrap();
        grid.write_certified_palette_line(1, mixed.as_bytes(), &[span], 3, false, true);
        assert!(grid.archive_certificates[1].is_none());
        assert_archives_match(&grid);
    }
}

#[test]
fn short_certified_spans_match_the_general_cell_writer() {
    let mut first = TerminalCell::default();
    first.flags.set_bold(true);
    let mut second = TerminalCell {
        foreground: Color::Blue,
        ..TerminalCell::default()
    };
    second.flags.set_protected(true);
    let mut blue = PalettePen::from_flags(second.flags);
    blue.set_color(5);
    for length in 1..=28 {
        for input in [
            b"  a vector of colored words  ".as_slice(),
            b"                            ",
        ] {
            let text = input[..length].repeat(2);
            let spans = [
                PaletteSpan::new(0, length, PalettePen::from_flags(first.flags)).unwrap(),
                PaletteSpan::new(length, length, blue).unwrap(),
            ];
            let mut grid = TerminalGrid::new(1, 64);
            grid.track_archive_content_ends(true, true);
            grid.write_certified_palette_line(0, &text, &spans, 2 * length, false, true);
            let mut expected = [TerminalCell::DEFAULT; 64];
            TerminalGrid::write_ascii_cells::<false>(
                &mut expected[..length],
                &input[..length],
                first,
                false,
                char::from,
            );
            TerminalGrid::write_ascii_cells::<false>(
                &mut expected[length..2 * length],
                &input[..length],
                second,
                false,
                char::from,
            );
            assert_eq!(&grid[0], &expected, "span length {length}");
        }
    }
}

fn check_plain(actual: &ScrollbackLine, expected: &ScrollbackLine) {
    assert_eq!(actual.decompress(), expected.decompress());
    assert_eq!(actual.search_text(), expected.search_text());
    assert_eq!(actual.reflow_content_len(), expected.reflow_content_len());
    assert_eq!(actual.archive_flags, expected.archive_flags);
    assert_eq!(actual.is_wrapped, expected.is_wrapped);
    assert_eq!(
        actual.reflow_wide_continuations,
        expected.reflow_wide_continuations
    );
    assert_eq!(actual.reflow_wide_count, expected.reflow_wide_count);
    assert_eq!(actual.raw_row_id(), expected.raw_row_id());
    assert_eq!(actual.retained_bytes(), expected.retained_bytes());
    let (ScrollbackContent::Plain(a, t), ScrollbackContent::Plain(b, u)) =
        (actual.content(), expected.content())
    else {
        panic!("expected plain lines")
    };
    assert_eq!((a, t), (b, u));
}

#[test]
fn plain_archive_matches_cold_capture_across_space_and_inline_boundaries() {
    for tracked in [false, true] {
        for len in 1..=128 {
            for trailing in [0, 1, 15.min(len), len / 2, len] {
                let mut text = (0..len)
                    .map(|i| {
                        if i % 9 == 4 {
                            b' '
                        } else {
                            b'a' + (i % 26) as u8
                        }
                    })
                    .collect::<Vec<_>>();
                text[len - trailing..].fill(b' ');
                let mut grid = seeded(&text, tracked);
                let expected =
                    ScrollbackLine::compress_with_policy(&grid[2], false, false, None, true);
                let direct = PlainArchive::direct(&text, 160, tracked, false);
                let actual = direct.into_line();
                check_plain(&actual, &expected);
                let mut old = actual.clone();
                if direct.recycle(&mut old) {
                    check_plain(&old, &expected);
                }
                let mut wanted = expected;
                wanted.set_raw_row_id(grid.row_id(2));
                grid.track_printed_spaces = !tracked;
                check_plain(&grid.plain_archive(2).unwrap().into_line(), &wanted);
            }
        }
    }
}

#[test]
fn plain_wrap_matches_full_width_capture_and_recycling() {
    for tracked in [true, false] {
        for cols in 1..=128 {
            let mut grid = TerminalGrid::new(2, cols);
            grid.track_printed_spaces = tracked;
            let mut retired =
                PlainArchive::direct(&vec![b'X'; cols], cols, tracked, false).into_line();
            for trailing in [0, 1, cols, cols.min(19), 0] {
                let mut bytes = vec![b'x'; cols];
                if cols > 1 {
                    bytes[1] = b' ';
                }
                bytes[cols - trailing..].fill(b' ');
                grid.scroll_ascii_lines(
                    &[&bytes],
                    2,
                    TerminalCell::default(),
                    TerminalCell::default(),
                    true,
                    || RawRowId::UNTRACKED,
                );
                grid.record_hosted_wrap(0, true);
                let expected =
                    ScrollbackLine::compress_with_policy(&grid[0], true, false, None, true);
                let plain = grid.plain_archive(0).unwrap();
                check_plain(&plain.into_line(), &expected);
                let direct = PlainArchive::direct(&bytes, cols, tracked, true);
                check_plain(&direct.into_line(), &expected);
                if !direct.recycle(&mut retired) {
                    retired = direct.into_line();
                }
                check_plain(&retired, &expected);
            }
        }
    }
}

#[test]
fn transient_wide_ascii_preserves_exact_geometry_and_heap_charge() {
    for cols in [129, 143, 144, 145, 160, 192, 255, 256, 300, 399, 400] {
        for tracked in [false, true] {
            let mut grid = TerminalGrid::new(2, cols);
            grid.track_printed_spaces = tracked;
            for tail in [0, 1, 17, cols - 2, cols] {
                let mut row = vec![b'x'; cols];
                for byte in row.iter_mut().step_by(13) {
                    *byte = b' ';
                }
                row[cols - tail..].fill(b' ');
                grid.scroll_ascii_lines(
                    &[&row],
                    2,
                    TerminalCell::default(),
                    TerminalCell::default(),
                    true,
                    || RawRowId::UNTRACKED,
                );
                for wrapped in [false, true] {
                    let expected =
                        ScrollbackLine::compress_with_policy(&grid[0], wrapped, false, None, true);
                    let plain = PlainArchive::direct(&row, cols, tracked, wrapped);
                    let actual = plain.into_line();
                    check_plain(&actual, &expected);
                    let mut recycled = expected.clone();
                    if plain.recycle(&mut recycled) {
                        check_plain(&recycled, &expected);
                    }
                }
            }
        }
    }
}

#[test]
fn wide_plain_lines_keep_the_same_payload_budget_across_partial_scrolls() {
    for (rows, cols) in [(8, 129), (50, 182), (40, 400), (41, 400), (128, 128)] {
        let mut grid = TerminalGrid::new(rows, cols);
        let blank = TerminalCell::default();
        let mut bytes = vec![b'a'; cols];
        for turn in 0..rows + 5 {
            bytes[0] = b'A' + (turn % 26) as u8;
            bytes[cols - 1] = if turn % 3 == 1 { b' ' } else { b'Z' };
            grid.scroll_ascii_lines(&[&bytes], 2, blank, blank, true, || RawRowId::UNTRACKED);
            assert_eq!(
                grid.plain_archive(rows - 2).is_some(),
                rows * cols <= 16 * 1024
            );
        }
        for direction in [RegionDirection::Up, RegionDirection::Down] {
            grid.shift_rows(
                direction,
                2..=rows - 2,
                3,
                blank,
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
            assert_archives_match(&grid);
        }
        let mut cloned = grid.clone();
        cloned.get_mut(3, 2).foreground = Color::Blue;
        assert!(cloned.plain_archive(3).is_none());
        assert_archives_match(&cloned);
        assert_archives_match(&grid);
        grid.resize(3, 120, blank);
        assert!(grid.ascii_repaints.slots.is_empty());
    }
}
