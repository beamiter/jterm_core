use super::*;
impl TerminalGrid {
    fn scroll_ascii_lines_reference(
        &mut self,
        lines: &[&[u8]],
        scrolled_rows: usize,
        blank: TerminalCell,
        rendition: TerminalCell,
        capture_ascii: bool,
        mut allocate_id: impl FnMut() -> RawRowId,
    ) {
        let count = lines.len() + 1;
        let first = self.rows - count;
        debug_assert!(count <= scrolled_rows);
        debug_assert!(count == scrolled_rows || count == self.rows);
        // Allocate identities in original scroll order, including rows
        // which already left the screen within this batch.
        for _ in count..scrolled_rows {
            allocate_id();
        }
        self.shift_rows_impl::<true>(
            RegionDirection::Up,
            0..=self.rows - 1,
            count,
            blank,
            RegionWrapPolicy::MoveWithRows,
            allocate_id,
        );
        self.record_batched_line_shifts(scrolled_rows);
        let certify = capture_ascii
            && self.cols <= usize::from(u16::MAX)
            && blank == TerminalCell::default()
            && rendition == TerminalCell::default();
        if certify {
            self.archive_certificates.resize(self.rows, None);
        }
        let all_rows = lines.iter().copied().chain(std::iter::once(&[][..]));
        for (row, bytes) in (first..self.rows).zip(all_rows) {
            if bytes.len() == self.cols {
                self.margin_origin[row] = MarginOrigin::Unknown;
            }
            let offset = self.cells.physical_offset(row * self.cols);
            let (target, padding) =
                self.cells.storage[offset..offset + self.cols].split_at_mut(bytes.len());
            Self::write_ascii_cells::<false>(
                target,
                bytes,
                rendition,
                self.track_printed_spaces,
                char::from,
            );
            GridCells::clear_cells(padding, blank);
            if !self.archive_content_ends.is_empty() {
                self.archive_content_ends[row] = if blank == TerminalCell::DEFAULT {
                    bytes.len()
                } else {
                    self.cols
                };
            }
            // The input scanner already proved these bytes printable ASCII.
            // A graphic end makes the physical and reflow prefixes identical.
            // Keep explicit trailing-space cases on the general archive path.
            if certify && bytes.len() <= 128 && bytes.last().is_some_and(|&byte| byte != b' ') {
                let space_flags = if !bytes.contains(&b' ') {
                    0
                } else if self.track_printed_spaces {
                    ARCHIVE_PRINTED_SPACES
                } else {
                    ARCHIVE_PLAIN_DRAWN_SPACES
                };
                self.archive_certificates[row] = Some(ArchiveCertificate::Prefix(ArchivePrefix {
                    narrow_utf8: false,
                    text_len: bytes.len() as u16,
                    space_flags,
                    span_count: 0,
                    records: [[0; 2]; 8],
                }));
            }
        }
    }
}
fn exact(a: &TerminalGrid, b: &TerminalGrid) {
    assert_eq!(a.cells.start, b.cells.start);
    assert_eq!(a.cells.storage, b.cells.storage);
    assert_eq!(a.row_ids, b.row_ids);
    assert_eq!(a.identity_revision, b.identity_revision);
    assert_eq!(a.row_wrapped, b.row_wrapped);
    assert_eq!(a.cursor_wrapped, b.cursor_wrapped);
    assert!(a.margin_origin == b.margin_origin);
    assert_eq!(a.resized_wrap_boundaries, b.resized_wrap_boundaries);
    assert_eq!(a.fresh_copy_rows, b.fresh_copy_rows);
    assert_eq!(a.underline_colors, b.underline_colors);
    assert_eq!(
        format!("{:?}", a.annotations),
        format!("{:?}", b.annotations)
    );
    assert_eq!(
        format!("{:?}", a.copy_padding),
        format!("{:?}", b.copy_padding)
    );
    for grid in [a, b] {
        for (row, &end) in grid.archive_content_ends.iter().enumerate() {
            assert!(grid[row][end..]
                .iter()
                .all(|cell| *cell == TerminalCell::DEFAULT));
        }
    }
    for row in 0..a.rows {
        let x = a.archive_row_compact(row, false, &mut Vec::new());
        let y = b.archive_row_compact(row, false, &mut Vec::new());
        assert_eq!(x.decompress(), y.decompress());
        assert_eq!(x.retained_bytes(), y.retained_bytes());
        assert_eq!(format!("{:?}", x.data), format!("{:?}", y.data));
    }
}
fn mutate(grid: &mut TerminalGrid, round: usize) {
    let rows = grid.rows;
    let cols = grid.cols;
    match round % 6 {
        0 => {
            grid.cells_mut()[cols - 1].character = 'Z';
        }
        1 => {
            for row in grid.iter_mut() {
                row[cols - 1].character = 'X';
            }
        }
        2 => {
            grid[rows - 1][cols - 1].character = 'Q';
        }
        3 => {
            grid.resize(rows, cols + 3, TerminalCell::DEFAULT);
            grid.resize(rows, cols, TerminalCell::DEFAULT);
        }
        4 => {
            grid[0][0].character = '界';
            grid[0][0].flags.set_wide(true);
            grid[0][1].flags.set_wide_continuation(true);
            grid.set_cluster_text(0, 0, "界\u{301}");
            grid.set_underline_color(0, 0..cols, Color::Rgb(11, 22, 33));
        }
        _ => {
            grid.shift_rows(
                RegionDirection::Down,
                0..=rows - 1,
                1,
                TerminalCell::DEFAULT,
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
        }
    }
}
#[test]
fn recycled_padding_matches_full_clear_through_ring_mutations_and_resize() {
    for rows in [1, 2, 4, 40, 64, 65, 80] {
        for cols in [8, 24, 120] {
            for track in [false, true] {
                for capture in [false, true] {
                    let mut a = TerminalGrid::new(rows, cols);
                    a.track_printed_spaces = track;
                    if capture {
                        a.track_archive_content_ends(true, true);
                    }
                    let mut b = a.clone();
                    let mut next_a = 1;
                    let mut next_b = 1;
                    for round in 0..18 {
                        let count = match round % 4 {
                            0 => rows,
                            1 => 1,
                            2 => rows.min(3),
                            _ => rows,
                        };
                        let scrolled = count + usize::from(round % 4 == 3) * 3;
                        let owned: Vec<Vec<u8>> = (0..count - 1)
                            .map(|index| {
                                let len = (index * 7 + round * 11) % (cols + 1);
                                let mut v = vec![b'A' + (index % 26) as u8; len];
                                if round % 3 == 0 && !v.is_empty() {
                                    *v.last_mut().unwrap() = b' ';
                                }
                                v
                            })
                            .collect();
                        let lines: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
                        let mut blank = TerminalCell::DEFAULT;
                        if round % 5 == 0 {
                            blank.background = Color::Rgb(9, 19, 29);
                        }
                        let mut pen = TerminalCell::DEFAULT;
                        if round % 3 == 0 {
                            pen.foreground = Color::Rgb(31, 71, 119);
                            pen.flags.set_bold(true);
                        }
                        a.scroll_ascii_lines(&lines, scrolled, blank, pen, capture, || {
                            let id = RawRowId::new(next_a);
                            next_a += 1;
                            id
                        });
                        b.scroll_ascii_lines_reference(
                            &lines,
                            scrolled,
                            blank,
                            pen,
                            capture,
                            || {
                                let id = RawRowId::new(next_b);
                                next_b += 1;
                                id
                            },
                        );
                        exact(&a, &b);
                        assert_eq!(next_a, next_b);
                        mutate(&mut a, round);
                        mutate(&mut b, round);
                        exact(&a, &b);
                    }
                }
            }
        }
    }
}
