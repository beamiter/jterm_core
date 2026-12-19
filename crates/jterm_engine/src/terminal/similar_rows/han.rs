//! Replace a fixed-width Han scalar only after validating both physical cells.
//! ASCII differences keep the existing compact edit representation.

use super::*;

// These references are borrowed only while comparing one already painted row.
struct RowSource<'a> {
    template: &'a [u8],
    next: &'a [u8],
    columns: &'a [u8; MAX_BYTES],
    width: u8,
    cells: &'a [TerminalCell],
    annotations: Option<&'a RowAnnotations>,
}

#[derive(Default)]
struct HanEdits {
    pairs: [(u8, u16); MAX_CHANGES],
    len: usize,
}

impl HanEdits {
    #[inline]
    fn compare(
        template: &[u8],
        next: &[u8],
        columns: &[u8; MAX_BYTES],
        width: u8,
        cells: &[TerminalCell],
        annotations: Option<&RowAnnotations>,
    ) -> Option<Self> {
        let source = RowSource {
            template,
            next,
            columns,
            width,
            cells,
            annotations,
        };
        let mut changes = Self::default();
        let mut checked_end = 0;
        visit_differences(template, next, |index| {
            // Differences arrive in ascending byte order. The first change
            // in a Han scalar validates its whole triple, even across words.
            if index >= checked_end {
                if template[index].is_ascii() {
                    changes.push(columns[index], u16::from(next[index]), 1, width)?;
                } else {
                    checked_end = changes.push_han(index, &source)?;
                }
            }
            Some(())
        })?;
        Some(changes)
    }

    #[inline(never)]
    fn push_han(&mut self, index: usize, source: &RowSource<'_>) -> Option<usize> {
        let mut first = index;
        while first != 0 && source.template[first] & 0xc0 == 0x80 {
            first -= 1;
        }
        let marker = source.columns[first];
        if marker == FIXED || marker & 0x80 == 0 {
            return None;
        }
        let column = usize::from(marker & 0x7f);
        let (old, old_width) = graphemes::palette_graphic(source.template.get(first..first + 3)?)?;
        let (new, new_width) = graphemes::palette_graphic(source.next.get(first..first + 3)?)?;
        if old_width != 2 || new_width != 2 {
            return None;
        }
        // Check the actual pair after all first-row dispatches. A later selector
        // or combining mark can have added text or changed the provisional cell.
        let head = source.cells.get(column)?;
        if head.character != old
            || !head.flags.wide()
            || !source.cells.get(column + 1)?.flags.wide_continuation()
            || source
                .annotations
                .is_some_and(|line| line.text(column).is_some() || line.text(column + 1).is_some())
        {
            return None;
        }
        self.push(column as u8, new as u16, 2, source.width)?;
        Some(first + 3)
    }

    #[inline]
    fn push(&mut self, col: u8, glyph: u16, cells: usize, width: u8) -> Option<()> {
        if col >= width
            || usize::from(col) + cells > usize::from(width)
            || (cells == 1 && !(0x21..=0x7e).contains(&glyph))
            || (cells == 2 && !(0x4e00..=0x9fff).contains(&glyph))
        {
            return None;
        }
        *self.pairs.get_mut(self.len)? = (col, glyph);
        self.len += 1;
        Some(())
    }
}

#[inline(never)]
pub(super) fn record_columns(
    columns: &mut [u8],
    text: &[u8],
    end_col: usize,
    start_boundary: bool,
    end_boundary: bool,
) -> bool {
    if text.is_empty() || end_col > 128 {
        return false;
    }
    // A partial run or an adjacent UTF-8 scalar stays immutable. The high bit
    // distinguishes Han heads from ASCII columns; 255 remains the fixed marker.
    if start_boundary
        && end_boundary
        && text.len() % 3 == 0
        && matches!(text[0], 0xe4..=0xe9)
        && text
            .chunks_exact(3)
            .all(|triple| graphemes::palette_graphic(triple).is_some_and(|(_, width)| width == 2))
    {
        let count = text.len() / 3;
        if let Some(first_col) = end_col.checked_sub(2 * count) {
            for index in 0..count {
                columns[index * 3] = 0x80 | (first_col + index * 2) as u8;
            }
            return true;
        }
    }
    false
}

impl Terminal {
    #[inline(never)]
    pub(super) fn try_scroll_han_rows(
        &mut self,
        input: &[u8],
        end: usize,
        stride: usize,
        width: usize,
        columns: &[u8; MAX_BYTES],
    ) -> usize {
        let screen = &self.vt.screen;
        let row = screen.cursor_row;
        let mut lines = smallvec::SmallVec::<[HanEdits; MAX_LINES - 1]>::new();
        let cells = &screen.grid[row];
        let annotations = screen.grid.row_annotations(row).map(Arc::as_ref);
        for next in input[stride..]
            .chunks_exact(stride)
            .take(row.min(MAX_LINES) - 1)
        {
            let Some(edits) = HanEdits::compare(
                &input[..stride],
                next,
                columns,
                width as u8,
                cells,
                annotations,
            ) else {
                break;
            };
            lines.push(edits);
        }
        let Some(last) = lines.last() else { return end };
        let last_char = last.pairs[..last.len].last().and_then(|&(column, glyph)| {
            let glyph_width = if glyph >= 0x4e00 { 2 } else { 1 };
            if usize::from(column) + glyph_width == width {
                char::from_u32(u32::from(glyph))
            } else {
                None
            }
        });
        let consumed = self.commit_similar_rows(lines.len() + 1, stride, end, last_char);
        self.vt.screen.grid.scroll_similar_rows(
            width,
            self.history_row_limit != 0,
            lines.iter().map(|line| &line.pairs[..line.len]),
            || RowSources::allocate(&mut self.row_sources),
        );
        consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(character: char, column: usize) -> Vec<TerminalCell> {
        let mut row = vec![TerminalCell::default(); 128];
        row[column].character = character;
        row[column].flags.set_wide(true);
        row[column + 1].flags.set_wide_continuation(true);
        row
    }

    #[test]
    fn han_complete_scalars_cross_every_word_and_tail_boundary() {
        if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        for padding in (0..24).chain([125, 126, 127, 128, 255, 506, 507]) {
            let mut template = vec![b'A'; padding];
            template.extend_from_slice("一\r\n".as_bytes());
            let mut columns = [FIXED; MAX_BYTES];
            columns[padding] = 0x80 | 5;
            let row = cells('一', 5);
            for index in 0..3 {
                for byte in 0..=255u8 {
                    let mut next = template.clone();
                    next[padding + index] = byte;
                    let actual = HanEdits::compare(&template, &next, &columns, 128, &row, None);
                    if next == template {
                        assert_eq!(actual.unwrap().len, 0);
                    } else if let Some((character, 2)) =
                        graphemes::palette_graphic(&next[padding..padding + 3])
                    {
                        let actual = actual.expect("a complete fixed-width scalar is admitted");
                        assert_eq!(actual.len, 1);
                        assert_eq!(actual.pairs[0], (5, character as u16));
                    } else {
                        assert!(
                            actual.is_none(),
                            "invalid scalar at {padding}+{index}={byte}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn multiple_byte_changes_skip_only_the_verified_han_scalar() {
        if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        // The first scalar differs in every byte. The next differs only
        // at the last byte, followed immediately by a changed ASCII cell.
        for padding in 0..16 {
            let prefix = "x".repeat(padding);
            let template = format!("{prefix}一一A");
            let mut next = format!("{prefix}鿿丁B").into_bytes();
            let mut columns = [FIXED; MAX_BYTES];
            columns[padding] = 0x80 | 5;
            columns[padding + 3] = 0x80 | 7;
            columns[padding + 6] = 9;
            let mut row = cells('一', 5);
            row[7].character = '一';
            row[7].flags.set_wide(true);
            row[8].flags.set_wide_continuation(true);
            let compare = |bytes: &[u8]| {
                HanEdits::compare(template.as_bytes(), bytes, &columns, 128, &row, None)
            };
            let edits = compare(&next).unwrap();
            assert_eq!(
                &edits.pairs[..edits.len],
                &[(5, '鿿' as u16), (7, '丁' as u16), (9, b'B' as u16)]
            );
            next[padding + 3] = 0xff;
            assert!(compare(&next).is_none());
        }
    }

    #[test]
    fn han_edits_reject_annotations_split_pairs_and_out_of_row_heads() {
        if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        let template = "一\r\n".as_bytes();
        let next = "鿿\r\n".as_bytes();
        let mut columns = [FIXED; MAX_BYTES];
        columns[0] = 0x80 | 5;
        let row = cells('一', 5);
        assert!(HanEdits::compare(template, next, &columns, 128, &row, None).is_some());
        let annotated = RowAnnotations::with_text(5, Arc::<str>::from("一\u{fe0f}"));
        assert!(HanEdits::compare(
            template,
            next,
            &columns,
            128,
            &row,
            Some(annotated.as_ref())
        )
        .is_none());
        let annotated = RowAnnotations::with_text(6, Arc::<str>::from("x"));
        assert!(HanEdits::compare(
            template,
            next,
            &columns,
            128,
            &row,
            Some(annotated.as_ref())
        )
        .is_none());
        assert!(HanEdits::compare(template, next, &columns, 6, &row, None).is_none());
        for variant in 0..3 {
            let mut altered = row.clone();
            match variant {
                0 => altered[5].flags.set_wide(false),
                1 => altered[6].flags.set_wide_continuation(false),
                _ => altered[5].character = '丁',
            }
            assert!(HanEdits::compare(template, next, &columns, 128, &altered, None).is_none());
        }
        for column in [0, 126] {
            let mut columns = [FIXED; MAX_BYTES];
            columns[0] = 0x80 | column;
            assert!(HanEdits::compare(
                template,
                next,
                &columns,
                128,
                &cells('一', usize::from(column)),
                None
            )
            .is_some());
        }
    }

    #[test]
    fn han_column_records_require_closed_complete_runs_and_bounded_edits() {
        if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        for start in [false, true] {
            for end in [false, true] {
                for length in 0..=6 {
                    let mut columns = [FIXED; MAX_BYTES];
                    record_columns(
                        &mut columns[10..10 + length],
                        &"一丁".as_bytes()[..length],
                        4,
                        start,
                        end,
                    );
                    if start && end && matches!(length, 3 | 6) {
                        assert_ne!(columns[10], FIXED);
                    } else {
                        assert!(columns.iter().all(|&value| value == FIXED));
                    }
                }
            }
        }
        for text in [
            "一\u{fe0f}",
            "一\u{e0100}",
            "一\u{301}",
            "\u{600}一",
            "一\u{200d}",
            "一a",
        ] {
            let mut columns = [FIXED; MAX_BYTES];
            record_columns(&mut columns[..text.len()], text.as_bytes(), 16, true, true);
            assert!(columns.iter().all(|&value| value == FIXED), "{text:?}");
        }
        for count in [MAX_CHANGES, MAX_CHANGES + 1] {
            let template = format!("{}\r\n", "一".repeat(count));
            let next = format!("{}\r\n", "鿿".repeat(count));
            let mut columns = [FIXED; MAX_BYTES];
            let mut row = vec![TerminalCell::default(); 128];
            for column in 0..count {
                columns[column * 3] = 0x80 | (2 * column) as u8;
                row[2 * column].character = '一';
                row[2 * column].flags.set_wide(true);
                row[2 * column + 1].flags.set_wide_continuation(true);
            }
            let edits = HanEdits::compare(
                template.as_bytes(),
                next.as_bytes(),
                &columns,
                128,
                &row,
                None,
            );
            if count == MAX_CHANGES {
                assert_eq!(edits.unwrap().len, count);
            } else {
                assert!(edits.is_none());
            }
        }
    }
}
