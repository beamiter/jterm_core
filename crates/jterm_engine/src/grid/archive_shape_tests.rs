use super::*;

#[test]
fn archive_shape_ids_stop_before_wrapping() {
    let counter = AtomicU64::new(u64::MAX - 2);
    assert_eq!(next_archive_shape(&counter), Some(u64::MAX - 2));
    assert_eq!(next_archive_shape(&counter), Some(u64::MAX - 1));
    assert_eq!(next_archive_shape(&counter), None);
    assert_eq!(next_archive_shape(&counter), None);
    assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
}

fn seeded(foreground: Color) -> TerminalGrid {
    let mut grid = TerminalGrid::new(12, 96);
    grid.track_archive_content_ends(true, true);
    let text =
        b"0000 archive snapshots retain every foreground and background while fields change.";
    let pen = TerminalCell {
        foreground,
        background: Color::Rgb(7, 11, 19),
        ..TerminalCell::DEFAULT
    };
    grid.overwrite_ascii(
        11,
        0,
        text,
        pen,
        TerminalCell::DEFAULT,
        AsciiOverwritePolicy::SharedScreen,
    );
    let changes = [[(1, b'1')], [(1, b'2')], [(1, b'3')]];
    grid.scroll_similar_rows(text.len(), true, changes.iter().map(|row| &row[..]), || {
        RawRowId::UNTRACKED
    });
    grid
}

fn same(grid: &TerminalGrid, cache: &mut WideArchiveCache) {
    for row in 0..grid.rows() {
        let expected = grid.archive_row_compact(row, true, &mut Vec::new());
        let actual = grid.archive_row_compact_cached(row, true, &mut Vec::new(), cache);
        assert_eq!(actual.decompress(), expected.decompress(), "row {row}");
        assert_eq!(actual.search_text(), expected.search_text(), "row {row}");
        assert_eq!(
            actual.retained_bytes(),
            expected.retained_bytes(),
            "row {row}"
        );
        assert_eq!(actual.reflow_content_len, expected.reflow_content_len);
        assert_eq!(
            actual.reflow_wide_continuations,
            expected.reflow_wide_continuations
        );
        assert_eq!(actual.archive_flags, expected.archive_flags);
    }
}

#[test]
fn similar_archive_proof_uses_the_existing_certificate_footprint() {
    assert_eq!(size_of::<ArchiveCertificate>(), size_of::<ArchivePrefix>());
    assert_eq!(
        size_of::<Option<ArchiveCertificate>>(),
        size_of::<Option<ArchivePrefix>>()
    );
    let mut grid = seeded(Color::Rgb(13, 79, 211));
    let identity = grid.archive_certificates[7].unwrap().shape();
    assert_ne!(identity, 0);
    for certificate in &grid.archive_certificates[8..11] {
        assert_eq!(certificate.unwrap().shape(), identity);
    }
    let mut cache = WideArchiveCache::default();
    compact_wide::CERTIFIED_PATCH_SCANS.with(|hits| hits.set(0));
    for _ in 0..4 {
        same(&grid, &mut cache);
    }
    compact_wide::CERTIFIED_PATCH_SCANS.with(|hits| assert!(hits.get() > 0));
    for direction in [RegionDirection::Up, RegionDirection::Down] {
        grid.shift_rows(
            direction,
            1..=11,
            2,
            TerminalCell::DEFAULT,
            RegionWrapPolicy::MoveWithRows,
            || RawRowId::UNTRACKED,
        );
        same(&grid, &mut cache);
    }
    cache.retain_within(0);
    same(&grid, &mut cache);
}

#[test]
fn similar_rows_outside_the_mask_still_scroll_without_a_proof() {
    let mut grid = TerminalGrid::new(4, 150);
    grid[3][..149].fill(TerminalCell {
        character: 'R',
        ..TerminalCell::default()
    });
    let edits = [[(148, b'1')], [(148, b'2')]];
    grid.scroll_similar_rows(149, true, edits.iter().map(|edits| &edits[..]), || {
        RawRowId::UNTRACKED
    });
    assert_eq!(grid[0][148].character, 'R');
    assert_eq!(grid[1][148].character, '1');
    assert_eq!(grid[2][148].character, '2');
    assert!(grid.archive_certificates.iter().all(Option::is_none));
    same(&grid, &mut WideArchiveCache::default());
}

#[test]
fn similar_archive_proof_retires_on_edit_resize_and_clone_branch() {
    let source = seeded(Color::Rgb(13, 79, 211));
    let mut cache = WideArchiveCache::default();
    for _ in 0..4 {
        same(&source, &mut cache);
    }
    for edit in [
        |grid: &mut TerminalGrid| grid.get_mut(8, 1).character = ' ',
        |grid: &mut TerminalGrid| grid.get_mut(8, 1).foreground = Color::Rgb(13, 79, 212),
        |grid: &mut TerminalGrid| grid.get_mut(8, 1).background = Color::Default,
        |grid: &mut TerminalGrid| grid.get_mut(8, 1).flags.set_bold(true),
        |grid: &mut TerminalGrid| grid[8][1].hyperlink_id = HyperlinkId::from_raw(5),
        |grid: &mut TerminalGrid| {
            grid.set_cluster_text(8, 1, "1\u{301}");
        },
    ] {
        let mut branch = source.clone();
        edit(&mut branch);
        assert!(branch.archive_certificates[8].is_none());
        assert_ne!(source.archive_certificates[8].unwrap().shape(), 0);
        same(&branch, &mut cache);
        same(&source, &mut cache);
    }
    let mut branch = source.clone();
    branch.resize(15, 97, TerminalCell::DEFAULT);
    assert!(branch.archive_certificates.is_empty());
    same(&branch, &mut cache);
    branch.resize(12, 96, TerminalCell::DEFAULT);
    same(&branch, &mut cache);
    let mut branch = source.clone();
    branch.cells_mut()[8 * 96 + 1].foreground = Color::Green;
    assert!(branch.archive_certificates.is_empty());
    same(&branch, &mut cache);
}

#[test]
fn similar_archive_proofs_cannot_alias_across_grids_or_cache_reuse() {
    let first = seeded(Color::Rgb(13, 79, 211));
    let second = seeded(Color::Rgb(211, 79, 13));
    assert_ne!(
        first.archive_certificates[7].unwrap().shape(),
        second.archive_certificates[7].unwrap().shape()
    );
    let mut cache = WideArchiveCache::default();
    for _ in 0..12 {
        same(&first, &mut cache);
        same(&second, &mut cache);
    }
}

#[test]
fn replay_archive_requires_the_complete_row_and_expires_on_repaint() {
    let mut grid = TerminalGrid::with_row_ids(6, 96, RawRowId::allocate_process_unique);
    grid.track_archive_content_ends(true, true);
    let mut pen = TerminalCell {
        foreground: Color::Green,
        ..TerminalCell::DEFAULT
    };
    pen.flags.set_bold(true);
    let cells: Vec<_> = (0..64)
        .map(|i| TerminalCell {
            character: char::from(b'a' + i % 26),
            ..pen
        })
        .collect();
    let token = TerminalGrid::archive_token().unwrap();
    let mut cache = WideArchiveCache::default();
    let mut scratch = Vec::new();
    for row in [0, 2, 5] {
        grid.replay_utf8(row, 0, ReplayedRow::new(&cells, None, Some(token), None));
        assert!(
            matches!(grid.archive_certificates[row],Some(ArchiveCertificate::Replay(id)) if id==token)
        );
        let fast = grid.archive_row_compact_cached(row, true, &mut scratch, &mut cache);
        assert_eq!(fast.raw_row_id(), grid.row_id(row));
        assert_eq!(fast.decompress(), grid[row]);
        assert!(cache
            .replay_row(u64::from_le_bytes(token), &cells)
            .is_some());
    }
    let mut copy = grid.clone();
    copy.get_mut(2, 37).character = 'X';
    copy.row_wrapped[5] = true;
    copy.shift_rows(
        RegionDirection::Down,
        1..=4,
        1,
        TerminalCell::default(),
        RegionWrapPolicy::MoveWithRows,
        RawRowId::allocate_process_unique,
    );
    same(&copy, &mut cache);
    same(&grid, &mut cache);

    let changes = [[(1, b'G')], [(2, b'H')]];
    grid.scroll_similar_rows(
        cells.len(),
        true,
        changes.iter().map(|changes| &changes[..]),
        RawRowId::allocate_process_unique,
    );
    assert_ne!(grid[2][1], grid[3][1]);
    same(&grid, &mut cache);
    grid.resize(4, 90, TerminalCell::default());
    same(&grid, &mut cache);

    let mut suffix = TerminalGrid::new(2, 96);
    suffix.track_archive_content_ends(true, true);
    suffix.get_mut(0, 92).background = Color::Blue;
    suffix.replay_utf8(0, 0, ReplayedRow::new(&cells, None, Some(token), None));
    assert!(!suffix
        .archive_certificates
        .first()
        .is_some_and(|c| matches!(c, Some(ArchiveCertificate::Replay(_)))));
    same(&suffix, &mut cache);
    cache.set_preserve_blink(true);
    assert!(cache
        .replay_row(u64::from_le_bytes(token), &cells)
        .is_none());
}
