use super::*;
use crate::retained_history::{HistoryBudget, RetainedHistory};

fn encoded(line: &ScrollbackLine) -> &[u8] {
    match line.content() {
        ScrollbackContent::Encoded(data) => data,
        ScrollbackContent::Plain(..) => &[],
    }
}

fn cells(width: usize, pens: usize, mode: usize, seed: usize) -> Vec<TerminalCell> {
    let palette = [
        Color::Default,
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Blue,
        Color::BrightWhite,
        Color::BrightMagenta,
        Color::Cyan,
    ];
    let mut result = Vec::new();
    for column in 0..width {
        let pen = column * pens / width;
        let mut flags = StyleFlags([0, 1, 2, 32, 64, 65, 3, 99][(pen + seed) % 8]);
        let character = if column == 0 {
            '│'
        } else if (column + seed) % 7 == 3 {
            ' '
        } else if column % 11 == 4 {
            '─'
        } else {
            char::from(b'a' + ((column + seed) % 26) as u8)
        };
        if character == ' ' {
            let marker = match mode {
                0 => TAB_PADDING_BIT,
                1 => PRINTED_SPACE_BIT,
                2 => 0,
                3 => PRINTED_SPACE_BIT | TAB_PADDING_BIT,
                _ => {
                    if column % 2 == 0 {
                        TAB_PADDING_BIT
                    } else {
                        PRINTED_SPACE_BIT
                    }
                }
            };
            flags.0 |= marker;
        }
        result.push(TerminalCell {
            character,
            foreground: palette[(pen + seed) % 8],
            flags,
            ..TerminalCell::DEFAULT
        });
    }
    result
}

fn compare_all(actual: &ScrollbackLine, expected: &ScrollbackLine) {
    let wanted = expected.decompress();
    assert_eq!(actual.decompress(), wanted);
    let mut scratch = Vec::new();
    actual.decompress_into(&mut scratch);
    assert_eq!(scratch, wanted);
    assert_eq!(
        actual.decode_search_row(actual.columns(), 4096),
        expected.decode_search_row(expected.columns(), 4096)
    );
    assert_eq!(actual.search_text(), expected.search_text());
    assert_eq!(actual.reflow_content_len(), expected.reflow_content_len());
    assert_eq!(
        actual.reference_content_len(),
        expected.reference_content_len()
    );
    assert_eq!(actual.drawn_space_end(), expected.drawn_space_end());
    assert_eq!(
        actual.reflow_wide_continuations(),
        expected.reflow_wide_continuations()
    );
    assert_eq!(actual.is_wrapped, expected.is_wrapped);
    if compact_wide::has_packed_tag(encoded(actual)) || foreground_runs::is_short(encoded(actual)) {
        for end in [0, 1, actual.columns() / 2, actual.columns()] {
            assert_eq!(
                actual.paint_cells_in(0..end).unwrap().as_ref(),
                &wanted[..end]
            );
        }
    }
    if let Some(search) = actual.wide_search_text() {
        let columns = search.columns();
        assert_eq!(
            search.text().chars().collect::<Vec<_>>(),
            wanted[..columns]
                .iter()
                .map(|c| c.character)
                .collect::<Vec<_>>()
        );
        let tail = search.trailing_text_cells().collect::<Vec<_>>();
        let expected_tail = wanted[..columns]
            .iter()
            .enumerate()
            .rev()
            .map(|(col, cell)| {
                (
                    col,
                    cell.character,
                    cell.flags.wide_continuation(),
                    cell.flags.printed_space(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(tail, expected_tail);
    }
}

#[test]
fn spaces_columns_search_and_legacy_parity() {
    let mut hits = 0;
    for width in 1..=128 {
        for pens in 1..=8.min(width) {
            for mode in 0..5 {
                for seed in 0..4 {
                    let mut input = cells(width, pens, mode, seed);
                    input.resize(width + 9, TerminalCell::DEFAULT);
                    for wrapped in [false, true] {
                        for preserve_blink in [false, true] {
                            let actual = ScrollbackLine::compress_with_policy(
                                &input,
                                wrapped,
                                preserve_blink,
                                None,
                                true,
                            );
                            let expected = ScrollbackLine::compress_with_policy(
                                &input,
                                wrapped,
                                preserve_blink,
                                None,
                                false,
                            );
                            compare_all(&actual, &expected);
                            assert!(actual.retained_bytes() <= expected.retained_bytes());
                            hits += usize::from(encoded(&actual).starts_with(&[0, b'S', 10]));
                        }
                    }
                }
            }
        }
    }
    assert!(
        hits > 1000,
        "the generated corpus must actually exercise V10"
    );
}

fn raw_row(data: &[u8], tracked: bool) -> ScrollbackLine {
    let mut wanted = vec![TerminalCell::DEFAULT; 4];
    for (col, ch) in ['│', 'a', ' ', 'b'].into_iter().enumerate() {
        wanted[col].character = ch;
        wanted[col].foreground = if col < 2 { Color::Green } else { Color::Red };
        wanted[col].flags = StyleFlags(if col < 2 { 1 } else { 64 });
        if ch == ' ' {
            wanted[col].flags.0 |= if tracked {
                PRINTED_SPACE_BIT
            } else {
                TAB_PADDING_BIT
            };
        }
    }
    let mut line = ScrollbackLine::compress(&wanted, false);
    line.data = CompressedLineData::encoded_slice(data);
    line
}

fn rejects(data: &[u8]) {
    for tracked in [false, true] {
        let line = raw_row(data, tracked);
        assert!(line.wide_search_text().is_none(), "{data:?}");
        assert!(line.compact_copy_text(data).is_none(), "{data:?}");
        if data.len() < 3 {
            continue;
        }
        assert!(line.decode_search_row(4, 4096).is_none(), "{data:?}");
        if !compact_wide::has_tag(data) && !foreground_runs::is_short(data) {
            continue;
        }
        assert!(
            line.decompress().iter().all(|cell| cell.character == ' '
                && cell.foreground == Color::Default
                && cell.background == Color::Default),
            "{data:?}"
        );
        assert!(line.paint_cells_in(0..4).is_none());
        line.visit_search_cells(|_, _| panic!("invalid row emitted a cell"));
        line.visit_text_runs(|_| panic!("invalid row emitted a text run"));
    }
}

#[test]
fn short_ascii_rows_reject_controls_and_incomplete_or_overlapping_runs() {
    for tag in [8, 9] {
        let valid = [0, b'S', tag, 4, 0, 2, b'a', b'b', b' ', b'd', 1, 1, 3, 2];
        let line = raw_row(&valid, tag == 9);
        assert_eq!(line.compact_copy_text(&valid), Some(("ab d", 0)));
        if tag == 9 {
            assert!(raw_row(&valid, false).compact_copy_text(&valid).is_none());
        }
        for end in 0..valid.len() {
            rejects(&valid[..end]);
        }
        for (index, value) in [
            (3, 3),
            (4, 1),
            (5, 1),
            (6, 0),
            (7, 27),
            (8, 127),
            (9, 128),
            (10, 3),
            (11, 15),
            (12, 2),
            (12, 4),
        ] {
            let mut bad = valid;
            bad[index] = value;
            rejects(&bad);
        }
    }
}

#[test]
fn clipped_runs_cover_box_boundaries_and_drawn_spaces_beyond_the_payload() {
    for tracked in [false, true] {
        let mut input = cells(79, 5, usize::from(tracked), 2);
        input[78].character = 'x';
        input[78].flags.0 &= !(TAB_PADDING_BIT | PRINTED_SPACE_BIT);
        input.resize(98, TerminalCell::DEFAULT);
        let mut line = ScrollbackLine::compress_with_policy(&input, false, false, None, true);
        assert!(encoded(&line).starts_with(&foreground_runs::NARROW));
        assert!(line.compact_copy_text(encoded(&line)).is_some());
        if !tracked {
            input[95].flags.mark_untracked_drawn_space();
            line = ScrollbackLine::compress_with_policy(&input, false, false, None, true);
            assert!(encoded(&line).starts_with(&foreground_runs::NARROW));
            assert_eq!(line.drawn_space_end(), 96);
            assert!(line.compact_copy_text(encoded(&line)).is_none());
        }
        for start in 0..=input.len() {
            for end in start..=input.len() {
                assert_eq!(
                    line.paint_cells_in(start..end).unwrap().as_ref(),
                    &input[start..end]
                );
            }
        }
    }
}

#[test]
fn narrow_runs_with_ascii_labels_and_two_byte_scalars_preserve_column_offsets() {
    for text in [
        "name: café Δοκιμή цвет",
        "Ελληνικά abc│─Ж tail",
        "├── café",
        "abc Слово",
    ] {
        for tracked in [false, true] {
            let mut grid = TerminalGrid::new(1, 80);
            let width = text.chars().count();
            for (column, character) in text.chars().enumerate() {
                let cell = &mut grid[0][column];
                cell.character = character;
                cell.foreground = if column < 3 {
                    Color::Green
                } else {
                    Color::BrightRed
                };
                if character == ' ' {
                    cell.flags.0 |= if tracked {
                        PRINTED_SPACE_BIT
                    } else {
                        TAB_PADDING_BIT
                    };
                }
            }
            let line = grid.archive_row_compact(0, false, &mut Vec::new());
            let bytes = encoded(&line);
            assert!(
                bytes.starts_with(&foreground_runs::NARROW),
                "{text}: {bytes:?}"
            );
            assert_eq!(line.compact_copy_text(bytes), Some((text, 80 - width)));
            compare_all(&line, &ScrollbackLine::compress(&grid[0], false));
            for start in 0..=width {
                for end in start..=width + 1 {
                    assert_eq!(
                        line.paint_cells_in(start..end).unwrap().as_ref(),
                        &grid[0][start..end]
                    );
                }
            }
        }
    }
}

#[test]
fn truncation_and_invalid_headers_are_atomic() {
    let a = 0x1000u16 | (3 << 7) | 1;
    let b = 0x8000u16 | (2 << 7) | 3;
    let mut valid = vec![0, b'S', 10, 4, 0, 2];
    valid.extend(a.to_le_bytes());
    valid.extend(b.to_le_bytes());
    valid.extend("│a b".as_bytes());
    for tracked in [false, true] {
        let line = raw_row(&valid, tracked);
        assert!(line.wide_search_text().is_some());
        assert_eq!(line.decompress()[2].flags.printed_space(), tracked);
        assert!(!line.decompress()[0].flags.printed_space());
        assert!(!line.decompress()[3].flags.printed_space());
    }
    for end in 0..valid.len() {
        rejects(&valid[..end]);
    }
    for (index, replacement) in [
        (3, 0),
        (3, 129),
        (4, 1),
        (5, 0),
        (5, 9),
        (6, 4),
        (8, 0),
        (8, 2),
    ] {
        let mut bad = valid.clone();
        bad[index] = replacement;
        rejects(&bad);
    }
    for foreground in 17..32 {
        let mut bad = valid.clone();
        bad[6..8].copy_from_slice(&(0x1000u16 | (foreground << 7) | 1).to_le_bytes());
        rejects(&bad);
    }
    for text in [
        "│a\nb",
        "界a b",
        "│a\u{301}",
        "│a\u{7f}b",
        "│a🙂b",
        "│a b ",
        "éa\u{301}b",
        "Жa\u{483}b",
        "éa\u{9b}b",
        "Δa\u{ad}b",
    ] {
        let mut bad = valid[..10].to_vec();
        bad.extend(text.as_bytes());
        rejects(&bad);
    }
    for index in 10..valid.len() {
        let mut bad = valid.clone();
        bad[index] = 0xff;
        rejects(&bad);
    }
}

#[test]
fn packed_palette_head_and_truncation_remain_validated() {
    // V6 stores explicit flags for each pen. Two pens need one bit per column.
    let mut valid = vec![0, b'S', 6, 4, 0, 2];
    valid.extend([3, 0, 1, 0, 0, 0]);
    valid.extend([2, 0, 64, 8, 0, 0]);
    valid.push(0b1100);
    valid.extend("│a b".as_bytes());
    for end in 0..valid.len() {
        rejects(&valid[..end]);
    }
    let normal = compact_wide::decode(&valid, 4, ARCHIVE_PRINTED_SPACES)
        .unwrap()
        .cells()
        .collect::<Vec<_>>();
    assert!(!normal[0].flags.printed_space());
    assert!(normal[2].flags.printed_space());
    // V6 flags belong to each explicit palette record. The fourth scalar
    // therefore keeps its raw printed bit. Only V10 infers flags by glyph.
    assert!(normal[3].flags.printed_space());
    for (index, replacement) in [
        (0, 1),
        (2, 11),
        (3, 0),
        (3, 129),
        (5, 0),
        (5, 13),
        (6, 19),
        (9, 128),
        (18, 0xff),
    ] {
        let mut bad = valid.clone();
        bad[index] = replacement;
        rejects(&bad);
    }
}

#[test]
fn inline_decorated_rows_obey_persistent_budget() {
    for limit in [1, 71, 72, 127, 256, 1024, 4096] {
        let process = Arc::new(HistoryBudget::new(limit));
        {
            let mut history = RetainedHistory::with_process_budget(limit, Arc::clone(&process));
            for n in 0..200 {
                let mut input = cells(8 + n % 120, 1 + n % 8, n % 2, n);
                input.resize(input.len() + 9, TerminalCell::DEFAULT);
                let mut row =
                    ScrollbackLine::compress_with_policy(&input, false, false, None, true);
                if n % 3 == 0 {
                    row.attach_decorations(
                        vec![UnderlineColorRun {
                            start: 0,
                            end: 2,
                            color: Color::Blue,
                        }],
                        Some(RowAnnotations::with_text(1, Arc::<str>::from("e\u{301}"))),
                    );
                }
                history.retain_latest_line(row, 1 + n % 23);
                let sum = history
                    .iter()
                    .map(ScrollbackLine::retained_bytes)
                    .sum::<usize>();
                assert_eq!(history.retained_bytes(), sum);
                assert_eq!(process.usage().retained_bytes, sum);
                assert!(sum <= limit);
                assert!(process.usage().peak_retained_bytes <= limit);
            }
        }
        assert_eq!(process.usage().retained_bytes, 0);
    }
}

#[test]
fn encoded_storage_keeps_the_bytes_and_charges_exactly_at_the_inline_limit() {
    for len in 1..=INLINE_ENCODED_BYTES + 16 {
        let data: Vec<_> = (0..len).map(|n| n as u8).collect();
        for stored in [
            CompressedLineData::encoded_slice(&data),
            CompressedLineData::encoded(data.clone().into_boxed_slice()),
        ] {
            assert_eq!(
                stored.heap_bytes(),
                if len <= INLINE_ENCODED_BYTES { 0 } else { len }
            );
            let mut line = ScrollbackLine::compress(&[TerminalCell::DEFAULT; 50], false);
            line.data = stored;
            assert_eq!(encoded(&line), data);
            let annotations = RowAnnotations::with_text(0, Arc::<str>::from("e\u{301}"));
            let charge = annotations.retained_bytes();
            line.attach_decorations(Vec::new(), Some(annotations));
            assert_eq!(encoded(&line), data);
            assert_eq!(
                line.retained_bytes(),
                size_of::<ScrollbackLine>() + charge + len
            );
        }
    }
}

#[test]
fn short_foreground_records_validate_every_bit_pattern() {
    let colors = [
        Color::Default,
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::White,
        Color::BrightBlack,
        Color::BrightRed,
        Color::BrightGreen,
        Color::BrightYellow,
        Color::BrightBlue,
        Color::BrightMagenta,
        Color::BrightCyan,
        Color::BrightWhite,
    ];
    for raw in 0..=u16::MAX {
        let length = usize::from(raw & 127) + 1;
        let foreground = usize::from((raw >> 7) & 31);
        let mut data = vec![0, b'S', 8, length as u8, 0, 1];
        data.extend((0..length).map(|i| if i == 0 { b' ' } else { b'x' }));
        data.extend_from_slice(&raw.to_le_bytes());
        for tracked in [false, true] {
            data[2] = if tracked { 9 } else { 8 };
            let flags = if tracked { ARCHIVE_PRINTED_SPACES } else { 0 };
            let decoded = compact_ascii_spans::decode(&data, length, flags);
            assert_eq!(decoded.is_some(), foreground <= 16);
            if let Some(row) = decoded {
                let mut cells = row.cells();
                let first = cells.next().unwrap();
                let mut expected = StyleFlags::default();
                expected.set_bold(raw & 0x1000 != 0);
                expected.set_italic(raw & 0x2000 != 0);
                expected.set_inverse(raw & 0x4000 != 0);
                expected.set_dim(raw & 0x8000 != 0);
                assert_eq!(first.foreground, colors[foreground]);
                assert_eq!(first.background, Color::Default);
                if let Some(next) = cells.next() {
                    assert_eq!(next.flags, expected);
                }
                expected.set_printed_space(tracked);
                assert_eq!(first.flags, expected);
            }
        }
    }
}
