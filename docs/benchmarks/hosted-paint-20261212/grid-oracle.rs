use super::*;

fn source(tracked: bool, foreground: Color) -> TerminalGrid {
    let mut g = TerminalGrid::with_row_ids(12, 128, RawRowId::allocate_process_unique);
    g.track_archive_content_ends(true, true);
    g.track_printed_spaces = tracked;
    let text: Vec<_> = (0..80)
        .map(|i| {
            if i < 4 {
                b'0'
            } else if i % 13 == 0 {
                b' '
            } else {
                b'a' + (i % 26) as u8
            }
        })
        .collect();
    let mut pen = TerminalCell {
        foreground,
        background: Color::Rgb(9, 17, 29),
        ..TerminalCell::DEFAULT
    };
    pen.flags.set_bold(true);
    pen.flags.set_blink(true);
    pen.flags.set_protected(true);
    g.overwrite_ascii(
        11,
        0,
        &text,
        pen,
        TerminalCell::DEFAULT,
        AsciiOverwritePolicy::SharedScreen,
    );
    let mut wide = pen;
    wide.character = '界';
    g.overwrite_graphic(
        11,
        24,
        2,
        wide,
        TerminalCell::DEFAULT,
        WideContinuationProtection::FromLead,
    );
    g.set_cluster_text(11, 18, &format!("{}\u{301}", char::from(text[18])));
    g.set_cluster_text(11, 24, "界\u{fe00}");
    g.set_underline_color(11, 7..28, Color::Rgb(20, 40, 60));
    let edits = [[(1, b'1')], [(1, b'2')], [(1, b'3')], [(1, b'4')]];
    g.scroll_similar_rows(
        80,
        true,
        edits.iter().map(|r| &r[..]),
        RawRowId::allocate_process_unique,
    );
    g
}

fn exact(a: &ScrollbackLine, b: &ScrollbackLine) {
    assert_eq!(a.decompress(), b.decompress());
    assert_eq!(a.search_text(), b.search_text());
    assert_eq!(
        a.decode_search_row(256, 8192),
        b.decode_search_row(256, 8192)
    );
    assert_eq!(a.reflow_content_len, b.reflow_content_len);
    assert_eq!(a.reflow_wide_continuations, b.reflow_wide_continuations);
    assert_eq!(a.reflow_wide_count, b.reflow_wide_count);
    assert_eq!(a.archive_flags, b.archive_flags);
    assert_eq!(a.is_wrapped, b.is_wrapped);
    assert_eq!(a.retained_bytes(), b.retained_bytes());
    assert_eq!(a.raw_row_id(), b.raw_row_id());
    assert_eq!(a.underline_color_runs(), b.underline_color_runs());
    assert_eq!(
        format!("{:?}", a.row_annotations()),
        format!("{:?}", b.row_annotations())
    );
    assert_eq!(
        a.synthetic_copy_suffix_start(),
        b.synthetic_copy_suffix_start()
    );
    for end in [0, a.columns() / 2, a.columns()] {
        assert_eq!(a.paint_cells_in(0..end), b.paint_cells_in(0..end));
    }
}

fn compare(g: &TerminalGrid, cache: &mut WideArchiveCache) {
    let mut conservative = g.clone();
    conservative.archive_certificates.clear();
    conservative.archive_content_ends.clear();
    for preserve in [false, true, false] {
        for margin in [false, true] {
            for row in (0..g.rows()).rev() {
                let a = if preserve {
                    g.archive_revivable_row(row, margin, &mut Vec::new(), cache)
                } else {
                    g.archive_row_compact_cached(row, margin, &mut Vec::new(), cache)
                };
                let mut cold = WideArchiveCache::default();
                let b = if preserve {
                    conservative.archive_revivable_row(row, margin, &mut Vec::new(), &mut cold)
                } else {
                    conservative.archive_row_compact_cached(row, margin, &mut Vec::new(), &mut cold)
                };
                exact(&a, &b);
            }
        }
    }
}

#[test]
fn r4_hot_proofs_match_cold_oracle_after_structural_and_sidecar_changes() {
    for tracked in [false, true] {
        for color in [
            Color::Default,
            Color::Green,
            Color::Indexed(197),
            Color::Rgb(13, 79, 211),
        ] {
            let g = source(tracked, color);
            let mut cache = WideArchiveCache::default();
            compact_wide::CERTIFIED_PATCH_SCANS.with(|n| n.set(0));
            for _ in 0..8 {
                for row in 6..11 {
                    let a = g.archive_row_compact_cached(row, true, &mut Vec::new(), &mut cache);
                    let b = g.archive_row_compact(row, true, &mut Vec::new());
                    exact(&a, &b);
                }
            }
            compact_wide::CERTIFIED_PATCH_SCANS.with(|n| assert!(n.get() > 0));
            for operation in 0..15 {
                let mut branch = g.clone();
                match operation {
                    0 => {
                        branch.fill_hosted_rectangular_span(
                            8,
                            12..30,
                            TerminalCell {
                                character: 'x',
                                foreground: Color::Red,
                                ..TerminalCell::DEFAULT
                            },
                            Color::Blue,
                        );
                    }
                    1 => {
                        branch.erase_selective_rectangular_span(8, 18..29, true);
                    }
                    2 => {
                        branch.apply_rectangular_rendition(
                            8,
                            7..33,
                            false,
                            RectangularRendition::compile(&[1, 4, 7, 8], true, true),
                            true,
                        );
                    }
                    3 => {
                        branch.copy_rectangular_row(
                            7,
                            6..40,
                            8,
                            10,
                            &mut RectangularCopyScratch::default(),
                            true,
                        );
                    }
                    4 => {
                        branch.shift_rectangular_rows(
                            RegionDirection::Down,
                            6..11,
                            8..48,
                            2,
                            TerminalCell::DEFAULT,
                        );
                    }
                    5 => {
                        branch.shift_rectangular_cells_with_wrap_policy(
                            8,
                            8..80,
                            3,
                            true,
                            TerminalCell::DEFAULT,
                            false,
                        );
                    }
                    6 => {
                        branch.insert_blank_cells(
                            8,
                            25,
                            4,
                            TerminalCell::DEFAULT,
                            WideCellEditPolicy::RepairSplitPairs,
                        );
                    }
                    7 => {
                        branch.delete_cells(
                            8,
                            23,
                            4,
                            TerminalCell::DEFAULT,
                            WideCellEditPolicy::RepairSplitPairs,
                        );
                    }
                    8 => {
                        branch.set_underline_color(8, 2..71, Color::Rgb(99, 3, 101));
                    }
                    9 => {
                        branch.erase_annotations(8, 0..80);
                    }
                    10 => {
                        branch.resize(15, 31, TerminalCell::DEFAULT);
                        branch.resize(12, 128, TerminalCell::DEFAULT);
                    }
                    11 => {
                        branch.fill_cells(TerminalCell {
                            character: ' ',
                            foreground: Color::Rgb(3, 5, 7),
                            ..TerminalCell::DEFAULT
                        });
                    }
                    12 => {
                        branch.record_hosted_wrap(8, true);
                        branch.mark_resized_wrap_boundary(8);
                    }
                    13 => {
                        branch.certify_width_growth_padding(81, 7..10);
                    }
                    _ => {
                        branch.shift_rows(
                            RegionDirection::Up,
                            3..=11,
                            3,
                            TerminalCell::DEFAULT,
                            RegionWrapPolicy::KeepPhysicalIndices,
                            RawRowId::allocate_process_unique,
                        );
                    }
                }
                compare(&branch, &mut cache);
                // Reusing the original source after a divergent clone must
                // revalidate whichever template shape the branch installed.
                compare(&g, &mut cache);
            }
        }
    }
}
