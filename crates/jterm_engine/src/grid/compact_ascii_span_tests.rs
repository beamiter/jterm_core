use super::*;

fn mixed_row(space_mode: u8) -> Vec<TerminalCell> {
    let mut cells = Vec::new();
    for (index, text) in [
        "worker wrote page ",
        "NOTICE with a new sequence ",
        "and returned to the queue ",
    ]
    .into_iter()
    .enumerate()
    {
        let mut pen = TerminalCell::default();
        if index == 1 {
            pen.foreground = Color::Rgb(173, 122, 51);
            pen.background = Color::Indexed(32);
            pen.hyperlink_id = HyperlinkId::from_raw(300);
            pen.flags.set_bold(true);
            pen.flags.set_blink(true);
            pen.flags.set_overline(true);
            pen.flags.set_protected(true);
        } else if index == 2 {
            pen.foreground = Color::Cyan;
            pen.flags.set_concealed(true);
            pen.flags.set_underline(UnderlineStyle::Curly);
        }
        cells.extend(text.chars().map(|character| {
            let mut cell = TerminalCell { character, ..pen };
            if character == ' ' {
                set_copy_space_flags_for_test(&mut cell.flags, space_mode);
            }
            cell
        }));
    }
    cells.resize(96, TerminalCell::default());
    cells[89].flags.mark_untracked_drawn_space();
    cells
}

fn compressed_data(line: &ScrollbackLine) -> &[u8] {
    let ScrollbackContent::Encoded(data) = line.content() else {
        panic!("mixed rendition must use encoded storage");
    };
    data
}

#[test]
fn mixed_ascii_spans_match_legacy_decoded_cells_and_text() {
    for space_mode in 0..4 {
        for preserve_blink in [false, true] {
            let cells = mixed_row(space_mode);
            let legacy =
                ScrollbackLine::compress_with_policy(&cells, true, preserve_blink, None, false);
            let compact =
                ScrollbackLine::compress_with_policy(&cells, true, preserve_blink, None, true);
            assert!(compressed_data(&compact).starts_with(&[0, b'S', 3]));
            assert!(compact.retained_bytes() * 2 < legacy.retained_bytes());
            assert_eq!(compact.reflow_content_len(), legacy.reflow_content_len());
            assert_eq!(compact.drawn_space_end(), legacy.drawn_space_end());

            let expected = legacy.decompress();
            assert_eq!(compact.decompress(), expected);
            let mut decoded = vec![TerminalCell::default(); 128];
            compact.decompress_into(&mut decoded);
            assert_eq!(decoded, expected);
            for columns in [0..0, 0..96, 14..31, 43..62, 66..94, 89..90, 96..96] {
                assert_eq!(
                    compact.ascii_cells_in(columns.clone()).as_deref(),
                    Some(&expected[columns])
                );
            }

            let stored = compact.search_encoded_bytes();
            assert!(compact.decode_search_row(95, stored).is_none());
            assert!(compact.decode_search_row(96, stored - 1).is_none());
            assert_eq!(
                compact.decode_search_row(96, stored),
                legacy.decode_search_row(96, legacy.search_encoded_bytes())
            );
            let search_cells = |line: &ScrollbackLine| {
                let mut output = Vec::new();
                line.visit_search_cells(|column, cell| output.push((column, cell)));
                output
            };
            let text_runs = |line: &ScrollbackLine| {
                let mut output = Vec::new();
                line.visit_text_runs(|run| {
                    for column in run.column..run.column + run.count {
                        output.push((
                            column,
                            run.character,
                            run.printed_space,
                            run.wide_continuation,
                        ));
                    }
                });
                output
            };
            assert_eq!(search_cells(&compact), search_cells(&legacy));
            assert_eq!(text_runs(&compact), text_runs(&legacy));
            assert_eq!(compact.search_text(), legacy.search_text());
        }
    }
}

#[test]
fn mixed_ascii_spans_fall_back_for_dense_or_better_rle_rows() {
    let dense: Vec<_> = "0123456789abcdefghijklmnopqrstuvwxyz"
        .chars()
        .enumerate()
        .map(|(index, character)| TerminalCell {
            character,
            foreground: if index % 2 == 0 {
                Color::Red
            } else {
                Color::Blue
            },
            ..TerminalCell::default()
        })
        .collect();
    let mut runs = vec![dense[0]; 48];
    runs.extend([dense[1]; 48]);
    for cells in [dense, runs] {
        let legacy = ScrollbackLine::compress(&cells, false);
        let candidate = ScrollbackLine::compress_with_policy(&cells, false, false, None, true);
        assert_eq!(compressed_data(&candidate), compressed_data(&legacy));
    }
}

#[test]
fn staged_admission_counts_identical_text_across_pen_edges() {
    // The equal adjacent c glyphs across the pen change need separate
    // records. At 34 columns, V3 reaches the seven-record legacy bound.
    for (prefix, admitted) in [("aaaaabbbbbcccc", true), ("aaaaaaaaaaabbbbbcccc", false)] {
        let cells: Vec<_> = prefix
            .chars()
            .map(|character| TerminalCell {
                character,
                ..TerminalCell::default()
            })
            .chain("cccddddeeeeFFF".chars().map(|character| TerminalCell {
                character,
                foreground: Color::Rgb(31, 65, 90),
                ..TerminalCell::default()
            }))
            .collect();
        let scalar = compact_ascii_spans::encode(&cells, true);
        let staged =
            compact_ascii_spans::encode_with_flags(&cells, true).map(|(bytes, _, _)| bytes);
        assert_eq!(staged.is_some(), admitted);
        assert_eq!(staged, scalar);
    }
}

#[test]
fn checked_mixed_ascii_spans_reject_malformed_rows() {
    let flags = ARCHIVE_PRINTED_SPACES;
    let bytes = [
        0, b'S', 3, 4, 0, 2, b'a', b' ', b'b', b'c', // Header and text
        2, 0, 2, 0, 0, 0, 0, 8, 0, 0, // First span: red, literal space
        4, 0, 3, 0, 0, 0, 0, 0, 0, 0, // Second span: green
    ];
    let mut line = ScrollbackLine::compress(&[TerminalCell::default(); 8], false);
    line.archive_flags = flags;
    line.data = CompressedLineData::Encoded(bytes.into());
    assert!(line.decode_search_row(8, bytes.len()).is_some());
    assert!(compact_ascii_spans::decode(&bytes, 3, flags).is_none());
    for end in 1..bytes.len() {
        line.data = CompressedLineData::Encoded(bytes[..end].into());
        assert!(
            line.decode_search_row(8, bytes.len()).is_none(),
            "prefix {end}"
        );
    }
    for (index, replacement) in [
        (5, 1),
        (5, 9),
        (6, 0x7f),
        (10, 0),
        (12, 19),
        (15, 1),
        (20, 2),
        (20, 5),
    ] {
        let mut corrupt = bytes;
        corrupt[index] = replacement;
        line.data = CompressedLineData::Encoded(corrupt.into());
        assert!(
            line.decode_search_row(8, bytes.len()).is_none(),
            "byte {index}"
        );
        assert_eq!(line.decompress(), vec![TerminalCell::default(); 8]);
        line.visit_search_cells(|_, _| panic!("invalid span row exposed a partial cell"));
        line.visit_text_runs(|_| panic!("invalid span row exposed a partial text run"));
    }
    let mut extra = Vec::from(bytes);
    extra.push(0);
    assert!(compact_ascii_spans::decode(&extra, 8, flags).is_none());
}

#[test]
fn styled_archive_keeps_canonical_bytes_and_charge_after_padding() {
    for space_mode in 0..4 {
        let mut pen = TerminalCell {
            foreground: Color::Rgb(5, 150, 200),
            background: Color::Indexed(17),
            hyperlink_id: HyperlinkId::from_raw(31),
            ..TerminalCell::default()
        };
        pen.flags.set_overline(true);
        pen.flags.set_concealed(true);
        pen.flags.set_blink(true);
        let mut mixed = Vec::new();
        for (text, pen) in [
            ("worker-prefix", TerminalCell::default()),
            (
                "long colored span with a link and many deliberate spaces for the bitmap",
                pen,
            ),
            ("default-suffix", TerminalCell::default()),
        ] {
            mixed.extend(text.chars().map(|character| {
                let mut cell = TerminalCell { character, ..pen };
                if character == ' ' {
                    set_copy_space_flags_for_test(&mut cell.flags, space_mode);
                }
                cell
            }));
        }
        let mut repeated = vec![
            TerminalCell {
                character: 'a',
                ..TerminalCell::default()
            };
            36
        ];
        repeated.extend(
            [TerminalCell {
                character: 'a',
                ..pen
            }; 36],
        );
        repeated.extend(
            [TerminalCell {
                character: 'a',
                ..TerminalCell::default()
            }; 16],
        );
        for (active, uses_spans) in [(mixed, true), (repeated, false)] {
            let mut padded = active.clone();
            padded.resize(active.len() + 27, TerminalCell::default());
            for (wrapped, blink) in [(false, false), (false, true), (true, false), (true, true)] {
                let full =
                    ScrollbackLine::compress_with_policy(&active, wrapped, blink, None, true);
                let padded =
                    ScrollbackLine::compress_with_policy(&padded, wrapped, blink, None, true);
                let canonical = compressed_data(&full);
                assert_eq!(canonical.starts_with(&[0, b'S', 3]), uses_spans);
                assert_eq!(compressed_data(&padded), canonical);
                assert_eq!(padded.retained_bytes(), full.retained_bytes());
                assert_eq!(padded.reflow_content_len(), full.reflow_content_len());
                assert_eq!(padded.drawn_space_end(), full.drawn_space_end());
                assert_eq!(
                    padded.reflow_wide_continuations,
                    full.reflow_wide_continuations
                );
                assert_eq!(padded.has_uncertain_reference_boundary(), wrapped);
                let mut decoded = full.decompress();
                decoded.resize(padded.columns(), TerminalCell::default());
                assert_eq!(padded.decompress(), decoded);
            }
        }
    }
}

#[test]
fn compact_span_space_mask_matches_every_source_column() {
    for width in 32..=128 {
        let mut cells: Vec<_> = (0..width)
            .map(|column| {
                let space = column % 5 <= 1 || column + 1 == width;
                let mut cell = TerminalCell {
                    character: if space {
                        ' '
                    } else {
                        char::from(b'a' + (column % 26) as u8)
                    },
                    foreground: if column < width / 2 {
                        Color::Default
                    } else {
                        Color::Rgb(30, 60, 90)
                    },
                    ..TerminalCell::DEFAULT
                };
                if space {
                    if column < width / 2 {
                        cell.flags.mark_untracked_drawn_space();
                    } else {
                        cell.flags.set_printed_space(true);
                    }
                }
                cell
            })
            .collect();
        for flip in [false, true] {
            if flip {
                cells.reverse();
            }
            let (encoded, _, mask) = compact_ascii_spans::encode_with_flags(&cells, false).unwrap();
            assert_eq!(Some(encoded), compact_ascii_spans::encode(&cells, false));
            let expected = cells.iter().enumerate().fold(0, |bits, (column, cell)| {
                bits | (u128::from(cell.flags.untracked_drawn_space()) << column)
            });
            assert_eq!(mask, expected, "width {width}, reverse {flip}");
        }
    }
}
