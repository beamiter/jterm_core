use super::*;
use crate::{native_rich_text::NativeRichRow, row_annotations::RowAnnotations, Color};

fn cell(character: char) -> TerminalCell {
    TerminalCell {
        character,
        ..TerminalCell::default()
    }
}
fn rich(cells: &[TerminalCell], heads: &[(usize, &str)], wrapped: bool) -> ScrollbackLine {
    let mut row = ScrollbackLine::compress_frost_legacy(cells, wrapped);
    let mut annotations = RowAnnotations::default();
    for &(column, text) in heads {
        assert!(text.len() <= crate::native_graphemes::MAX_NATIVE_GRAPHEME_BYTES);
        assert!(annotations.can_store(column, text.len()));
        annotations.set(column, Arc::from(text));
    }
    row.attach_decorations(
        Vec::new(),
        (!annotations.is_empty()).then(|| Arc::new(annotations)),
    );
    row
}
fn text(history: &RetainedHistory<ScrollbackLine>) -> String {
    history
        .iter()
        .map(|row| {
            NativeRichRow::retained(row, crate::MAX_TERMINAL_COLS)
                .unwrap()
                .copy_columns(0..row.reference_content_len(), 1 << 20)
                .unwrap()
        })
        .collect()
}
fn wide() -> [TerminalCell; 2] {
    let mut body = cell('👩');
    body.flags.set_wide(true);
    let mut tail = cell(' ');
    tail.flags.set_wide_continuation(true);
    [body, tail]
}
fn example() -> RetainedHistory<ScrollbackLine> {
    let [body, tail] = wide();
    let mut history = RetainedHistory::with_byte_limit(1 << 20);
    assert!(history.push_back(rich(&[cell('a'), body, tail], &[(1, "👩\u{200d}💻")], true)));
    assert!(history.push_back(rich(&[cell('X'), cell('e')], &[(1, "e\u{301}")], false)));
    history
}
#[test]
fn native_physical_reflow_preserves_heads_across_merge_split_and_repeated_widths() {
    let mut history = example();
    let expected = "a👩\u{200d}💻Xe\u{301}";
    let original = history[0]
        .row_annotations()
        .unwrap()
        .shared_text(1)
        .unwrap()
        .clone();
    for width in [65, 2, 3, 80, 2, 65] {
        assert!(history.reflow_frost_native(width, TerminalCell::default(), 100));
        assert_eq!(text(&history), expected);
        assert!(history.iter().all(|row| row.columns() == width));
        for row in history.iter() {
            let cells = row.decompress();
            for (column, cell) in cells.iter().enumerate() {
                if cell.flags.wide() {
                    assert!(cells
                        .get(column + 1)
                        .is_some_and(|tail| tail.flags.wide_continuation()));
                }
                if cell.flags.wide_continuation() {
                    assert!(column > 0 && cells[column - 1].flags.wide());
                }
            }
        }
    }
    assert!(history
        .iter()
        .any(|row| row
            .row_annotations()
            .is_some_and(|heads| heads.texts().any(|(col, _)| heads
                .shared_text(col)
                .is_some_and(|text| Arc::ptr_eq(text, &original))))));
}
#[test]
fn native_width_one_is_completed_without_losing_two_column_provenance() {
    let mut history = example();
    let ids: Vec<_> = history.iter().map(ScrollbackLine::raw_row_id).collect();
    let bytes = history.retained_bytes();
    assert!(history.reflow_frost_native(1, TerminalCell::default(), 100));
    assert_eq!(
        history
            .iter()
            .map(ScrollbackLine::raw_row_id)
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(history.retained_bytes(), bytes);
    assert_eq!(history[0].columns(), 3);
    assert!(history[0].decompress()[1].flags.wide());
    assert_eq!(text(&history), "a👩\u{200d}💻Xe\u{301}");
    assert!(history.reflow_frost_native(65, TerminalCell::default(), 100));
    assert!(history[0].decompress()[1].flags.wide());
    assert!(history[0].decompress()[2].flags.wide_continuation());
}
#[test]
fn native_annotation_aggregation_splits_with_certified_padding_and_no_text_loss() {
    let cluster = format!("a{}", "\u{301}".repeat(30));
    let row = vec![cell('a'); 32];
    let heads: Vec<_> = (0..32).map(|col| (col, cluster.as_str())).collect();
    let mut history = RetainedHistory::with_byte_limit(1 << 20);
    for index in 0..4 {
        assert!(history.push_back(rich(&row, &heads, index != 3)));
    }
    let expected = cluster.repeat(128);
    for _ in 0..3 {
        assert!(history.reflow_frost_native(128, TerminalCell::default(), 100));
        assert_eq!(history.len(), 3);
        assert_eq!(text(&history), expected);
        for row in history.iter().take(2) {
            assert!(row.is_wrapped);
            let suffix = row.synthetic_copy_suffix_start().unwrap();
            assert_eq!(suffix, 50);
            assert_eq!(
                NativeRichRow::retained(row, 128)
                    .unwrap()
                    .copy_columns(0..128, 4096)
                    .unwrap(),
                cluster.repeat(50)
            );
            assert!(row.row_annotations().unwrap().can_store(0, cluster.len()));
        }
    }
}
#[test]
fn native_physical_reflow_preserves_cell_rendition_and_underline_colors() {
    let mut history = example();
    let mut row = history.pop_front().unwrap();
    let annotations = row.row_annotations().cloned();
    let mut cells = row.decompress();
    cells[1].flags.set_protected(true);
    cells[1].flags.set_concealed(true);
    cells[1].flags.set_blink(true);
    cells[1].background = Color::Blue;
    row = ScrollbackLine::compress_frost_legacy(&cells, true);
    row.attach_decorations(
        vec![crate::UnderlineColorRun {
            start: 1,
            end: 3,
            color: Color::Red,
        }],
        annotations,
    );
    let archived_body = row.decompress()[1];
    // The existing Frost archive codec omits protection; preserve its actual
    // retained rendition without changing that independent legacy policy.
    assert!(!archived_body.flags.protected());
    assert!(history.push_front(row));
    assert!(history.reflow_frost_native(2, TerminalCell::default(), 100));
    let row = history
        .iter()
        .find(|row| {
            row.row_annotations()
                .is_some_and(|a| a.text(0) == Some("👩\u{200d}💻"))
        })
        .unwrap();
    let body = row.decompress()[0];
    assert_eq!(body, archived_body);
    assert!(body.flags.concealed() && body.flags.blink());
    assert_eq!(body.background, Color::Blue);
    assert_eq!(
        row.underline_color_runs(),
        &[crate::UnderlineColorRun {
            start: 0,
            end: 2,
            color: Color::Red
        }]
    );
}
#[test]
fn native_physical_reflow_honors_row_local_and_shared_byte_budgets() {
    let process = Arc::new(HistoryBudget::new(1 << 20));
    let mut history = RetainedHistory::with_process_budget(4096, process.clone());
    let [body, tail] = wide();
    for _ in 0..128 {
        assert!(history.push_back(rich(&[body, tail], &[(0, "👩\u{200d}💻")], true)));
    }
    assert!(history.reflow_frost_native(2, TerminalCell::default(), 3));
    assert_eq!(history.len(), 3);
    assert!(history.retained_bytes() <= 4096);
    assert_eq!(process.usage().retained_bytes, history.retained_bytes());
    assert!(history
        .iter()
        .all(|row| row.row_annotations().unwrap().text(0) == Some("👩\u{200d}💻")));
    drop(history);
    assert_eq!(process.usage().retained_bytes, 0);
}
#[test]
fn native_physical_reflow_rejects_oversized_geometry_before_decoding() {
    let mut history = RetainedHistory::with_byte_limit(1 << 20);
    assert!(history.push_back(rich(
        &vec![cell('X'); crate::MAX_TERMINAL_COLS + 1],
        &[],
        false
    )));
    let id = history[0].raw_row_id();
    let bytes = history.retained_bytes();
    assert!(!history.reflow_frost_native(80, TerminalCell::default(), 100));
    assert_eq!(history[0].raw_row_id(), id);
    assert_eq!(history.retained_bytes(), bytes);
}
#[test]
fn legacy_physical_reflow_still_drops_native_sidecars_and_compacts_width_one() {
    let history = example().reflow_frost_legacy(1, TerminalCell::default(), 100);
    assert!(history
        .iter()
        .all(|row| row.row_annotations().is_none() && row.columns() == 1));
    assert_eq!(text(&history), "a👩Xe");
}

#[test]
fn native_physical_long_logical_line_has_one_source_one_target_and_bounded_tail() {
    let process = Arc::new(HistoryBudget::new(16 << 20));
    let mut history = RetainedHistory::with_process_budget(8 << 20, process.clone());
    for index in 0..2500 {
        assert!(history.push_back(rich(
            &vec![cell('a'); 32],
            &[(0, "a\u{301}")],
            index != 2499
        )));
    }
    FROST_REFLOW_PEAK.with(|peak| peak.set((0, 0, 0)));
    assert!(history.reflow_frost_native(80, TerminalCell::default(), 8));
    assert_eq!(history.len(), 8);
    FROST_REFLOW_PEAK.with(|peak| assert_eq!(peak.get(), (32, 80, 8)));
    assert_eq!(process.usage().retained_bytes, history.retained_bytes());
    assert!(process.usage().peak_retained_bytes <= 16 << 20);
    drop(history);
    assert_eq!(process.usage().retained_bytes, 0);
}
#[test]
fn native_physical_scalar_geometry_matches_legacy_for_supported_widths() {
    for columns in [2, 3, 7, 65] {
        let make = || {
            let [body, tail] = wide();
            let mut h = RetainedHistory::with_byte_limit(1 << 20);
            assert!(h.push_back(rich(&[cell('a'), body, tail], &[], true)));
            assert!(h.push_back(rich(&[cell('X')], &[], false)));
            h
        };
        let legacy = make().reflow_frost_legacy(columns, TerminalCell::default(), 100);
        let mut native = make();
        assert!(native.reflow_frost_native(columns, TerminalCell::default(), 100));
        assert_eq!(
            legacy
                .iter()
                .map(|r| (r.decompress(), r.is_wrapped))
                .collect::<Vec<_>>(),
            native
                .iter()
                .map(|r| (r.decompress(), r.is_wrapped))
                .collect::<Vec<_>>()
        );
        assert_eq!(text(&legacy), text(&native));
    }
}

#[test]
fn native_physical_reflow_cannot_recover_a_head_outside_certified_source_prefix() {
    let [body, tail] = wide();
    let mut line = rich(
        &[cell('a'), body, tail, cell('Z')],
        &[(1, "👩\u{200d}💻")],
        true,
    );
    let hidden = Arc::downgrade(line.row_annotations().unwrap().shared_text(1).unwrap());
    line.set_synthetic_copy_suffix_start(1);
    let mut history = RetainedHistory::with_byte_limit(1 << 20);
    assert!(history.push_back(line));
    assert!(history.push_back(rich(&[cell('Y')], &[], false)));
    assert!(history.reflow_frost_native(65, TerminalCell::default(), 100));
    assert_eq!(text(&history), "aY");
    assert!(hidden.upgrade().is_none());
    assert!(history.iter().all(|row| row.row_annotations().is_none()));
}
