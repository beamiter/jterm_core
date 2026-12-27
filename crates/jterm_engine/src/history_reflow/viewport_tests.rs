use super::*;

fn scroll_row(index: usize) -> HistoryCopyRow {
    let cell = TerminalCell {
        character: char::from(b'a' + index as u8),
        hyperlink_id: HyperlinkId::from_raw(index as u16 + 1),
        ..TerminalCell::default()
    };
    HistoryCopyRow {
        row: Row {
            cells: Arc::from(vec![cell; index + 1]),
            wrapped: false,
        },
        underline_colors: None,
        annotations: None,
        hyperlink_ids: None,
        synthetic_gap: None,
        synthetic_copy_suffix: None,
    }
}

#[test]
fn short_scroll_moves_only_the_unshared_viewport_and_updates_link_charges() {
    let budget = Arc::new(RetainedBytesBudget::new(1 << 20));
    let mut cache = HistoryViewportCache::default();
    // Row link summaries are collected on the first overlapping read.
    assert!(!cache.read(3..15, scroll_row, true, &budget).1);
    let (page, ready) = cache.read(3..15, |_| panic!("already decoded"), true, &budget);
    assert!(ready);
    let storage = page.as_ptr();
    drop(page);
    let mut previous = 3..15;
    for first in [4, 7, 3, 2, 10, 2, 6] {
        let range = first..first + 12;
        let mut reads = Vec::new();
        let (page, ready) = cache.read(
            range.clone(),
            |index| {
                reads.push(index);
                scroll_row(index)
            },
            true,
            &budget,
        );
        assert!(ready);
        assert_eq!(storage, page.as_ptr());
        assert!(reads
            .into_iter()
            .eq(range.clone().filter(|i| !previous.contains(i))));
        assert_eq!(
            budget.usage().retained_bytes,
            history_rows_retained_bytes(&page)
        );
        for (index, row) in range.clone().zip(page.iter()) {
            assert_eq!(row.row, scroll_row(index).row);
            assert_eq!(
                row.hyperlink_ids.as_deref().unwrap(),
                &[HyperlinkId::from_raw(index as u16 + 1)]
            );
        }
        previous = range;
    }
    let old = cache
        .read(previous, |_| panic!("already decoded"), true, &budget)
        .0;
    let new = cache.read(7..19, scroll_row, true, &budget).0;
    assert!(!Arc::ptr_eq(&old, &new));
    assert_eq!(old[0].row, scroll_row(6).row);
    assert_eq!(new[0].row, scroll_row(7).row);
    assert!(Arc::ptr_eq(&old[1].row.cells, &new[0].row.cells));
    drop(cache);
    assert_eq!(budget.usage().retained_bytes, 0);
}

#[test]
fn short_scroll_above_the_budget_preserves_the_original_cached_viewport() {
    for (original, shifted) in [(0..5, 2..7), (2..7, 0..5)] {
        let row = |index: usize| {
            if original.contains(&index) {
                scroll_row(index)
            } else {
                scroll_row(index + 12)
            }
        };
        let originals: Vec<_> = original.clone().map(row).collect();
        let capacity = history_rows_retained_bytes(&originals);
        let budget = Arc::new(RetainedBytesBudget::new(capacity));
        let mut cache = HistoryViewportCache::default();
        let storage = cache.read(original.clone(), row, false, &budget).0.as_ptr();
        let mut reads = Vec::new();
        let larger = cache
            .read(
                shifted.clone(),
                |i| {
                    reads.push(i);
                    row(i)
                },
                false,
                &budget,
            )
            .0;
        assert!(reads
            .into_iter()
            .eq(shifted.clone().filter(|i| !original.contains(i))));
        assert!(larger
            .iter()
            .zip(shifted)
            .all(|(item, i)| item.row == row(i).row));
        assert_eq!(budget.usage().retained_bytes, capacity);
        let again = cache
            .read(original, |_| panic!("original cached rows"), false, &budget)
            .0;
        assert_eq!(again.as_ptr(), storage);
        assert!(again.iter().zip(&originals).all(|(a, b)| a.row == b.row));
    }
}

#[test]
fn viewport_reference_mask_reads_only_incoming_rows_on_equal_height_scrolls() {
    let mut mask = ReferenceBoundaries::default();
    let uncertain = |row: usize| row % 5 == 0 || row % 11 == 3;
    for height in [0, 1, 8, 40, 127, 128, 129] {
        let mut previous: Option<Range<usize>> = None;
        for first in [0, 0, 1, 2, 1, 0, 7, 15, 127, 0, 128, 5, 6, 6] {
            let range = first..first + height;
            let covered = first..first + height.min(128);
            let mut reads = Vec::new();
            let bits = mask.read(range, |row| {
                reads.push(row);
                uncertain(row)
            });
            let expected = covered
                .clone()
                .filter(|&row| uncertain(row))
                .fold(0u128, |bits, row| bits | (1 << (row - first)));
            assert_eq!(bits, expected, "page {covered:?}");
            if let Some(old) = previous {
                assert!(reads
                    .into_iter()
                    .eq(covered.clone().filter(|row| !old.contains(row))));
            }
            previous = Some(covered);
        }
    }
}
