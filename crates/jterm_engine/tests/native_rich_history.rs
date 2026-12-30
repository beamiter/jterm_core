//! Explicit Ember rich route only. No production frontend opts in here.
use jterm_engine::{
    csi_transaction::CsiTransactionEffect,
    ember_csi::{EmberCsiEffect, EmberCsiHost},
    graphic_write::GraphicStep,
    native_graphemes::{NativeGraphemeInput, WidthChange, WriteOutcome},
    native_rich_text::{CopyError, NativeRichRow},
    native_terminal::{NativeEffect, NativeProfile, NativeTerminal, NativeTerminalHost},
    parser::{Event, Parser, ParserLimits, ParserProfile},
    protocol_state::ProtocolState,
    retained_history::{HistoryBudget, RetainedHistory, RetainedRow},
    screen::{RowMutation, ScreenState, VerticalMotion},
    RawRowId, ScrollbackLine, TerminalGrid,
};
use std::{num::NonZeroU64, sync::Arc};
use unicode_width::UnicodeWidthChar;
fn scope() -> NonZeroU64 {
    NonZeroU64::new(1).unwrap()
}
struct Host {
    vt: NativeTerminal,
    next: u64,
    history: RetainedHistory<ScrollbackLine>,
    row_limit: usize,
    retired: Vec<RawRowId>,
    rejected: usize,
    mutations: Vec<RowMutation>,
    permit_edge: bool,
}
impl Host {
    fn new(cols: usize, limit: usize, budget: Arc<HistoryBudget>) -> Self {
        let screen = ScreenState::with_grids(
            TerminalGrid::with_row_ids(2, cols, RawRowId::allocate_process_unique),
            TerminalGrid::with_row_ids(2, cols, RawRowId::allocate_process_unique),
        );
        let mut protocol = ProtocolState::default();
        protocol.modes_mut().insert(7);
        Self {
            vt: NativeTerminal::adopt(
                NativeProfile::Ember,
                screen,
                protocol,
                Parser::with_bounded_profile(
                    ParserLimits {
                        pending_bytes: 4096,
                        kitty_recovery_bytes: 1024,
                    },
                    ParserProfile::EmberV1,
                )
                .unwrap(),
            ),
            next: 1,
            history: RetainedHistory::with_process_budget(4096, budget),
            row_limit: limit,
            retired: vec![],
            rejected: 0,
            mutations: vec![],
            permit_edge: false,
        }
    }
    fn vertical(&mut self, motion: VerticalMotion) {
        let changed =
            self.vt
                .screen
                .vertical_motion(motion, true, RawRowId::allocate_process_unique);
        if let Some(region) = changed.region {
            for removed in region.removed {
                if let Some(row) = removed.captured {
                    assert_eq!(row.raw_row_id(), removed.row_id);
                    if !self.history.retain_latest(row, self.row_limit, |old| {
                        self.retired.push(old.raw_row_id())
                    }) {
                        self.rejected += 1;
                        self.retired.push(removed.row_id);
                    }
                }
            }
        }
    }
    fn controls(&mut self, input: &mut NativeGraphemeInput, bytes: &[u8]) {
        input.invalidate();
        NativeTerminal::feed_ember(self, bytes, None);
    }
    fn text(&mut self, input: &mut NativeGraphemeInput, text: &str, partition: usize) {
        let chunks: Vec<&[u8]> = match partition {
            0 => vec![text.as_bytes()],
            1 => text
                .char_indices()
                .map(|(i, c)| &text.as_bytes()[i..i + c.len_utf8()])
                .collect(),
            _ => text.as_bytes().chunks(1).collect(),
        };
        for chunk in chunks {
            NativeTerminal::drive(
                self,
                chunk,
                |h| &mut h.vt,
                |h, step| {
                    if let Some(event) = step.event {
                        match event {
                            Event::Print(ch) => assert!(!matches!(
                                NativeTerminal::write_ember_grapheme(h, input, scope(), ch)
                                    .unwrap(),
                                WriteOutcome::NeedsPlacement(_)
                            )),
                            Event::Ascii(bytes) => {
                                for &ch in bytes {
                                    assert!(matches!(
                                        NativeTerminal::write_ember_grapheme(
                                            h,
                                            input,
                                            scope(),
                                            char::from(ch)
                                        )
                                        .unwrap(),
                                        WriteOutcome::Scalar
                                    ));
                                }
                            }
                            other => panic!("literal fixture event {other:?}"),
                        }
                    }
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .unwrap();
        }
    }
    fn copy_id(
        &self,
        id: RawRowId,
        columns: std::ops::Range<usize>,
        bytes: usize,
    ) -> Option<Result<String, CopyError>> {
        let row = self.history.iter().find(|row| row.raw_row_id() == id)?;
        Some(
            NativeRichRow::retained(row, 1024)
                .unwrap()
                .copy_columns(columns, bytes),
        )
    }
}
impl NativeTerminalHost for Host {
    fn native_terminal(&mut self) -> &mut NativeTerminal {
        &mut self.vt
    }
    fn permits_frost_edge_growth(&self, row: RawRowId) -> bool {
        self.permit_edge && self.vt.screen.grid.raw_row_id(self.vt.screen.cursor_row) == Some(row)
    }
    fn native_effect(&mut self, e: NativeEffect<'_>) {
        match e {
            NativeEffect::Reset => {
                let rows = self.vt.screen.grid.rows();
                let cols = self.vt.screen.grid.cols();
                self.vt.screen = ScreenState::with_grids(
                    TerminalGrid::with_row_ids(rows, cols, RawRowId::allocate_process_unique),
                    TerminalGrid::with_row_ids(rows, cols, RawRowId::allocate_process_unique),
                );
                self.vt.protocol = ProtocolState::default();
                self.vt.protocol.modes_mut().insert(7);
                self.history.clear();
            }
            NativeEffect::Graphic(GraphicStep::Wrap) => self.vertical(VerticalMotion::Wrap),
            NativeEffect::Vertical(motion) => self.vertical(motion),
            NativeEffect::Graphic(
                GraphicStep::Written { mutation, .. } | GraphicStep::Composed(mutation),
            ) => self.mutations.push(mutation),
            _ => {}
        }
    }
}
impl EmberCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState, &mut u64) {
        (&mut self.vt.screen, &mut self.vt.protocol, &mut self.next)
    }
    fn csi_effect(&mut self, e: EmberCsiEffect<'_>) {
        if matches!(
            e,
            EmberCsiEffect::Transaction(CsiTransactionEffect::EraseSavedLines)
        ) {
            self.retired
                .extend(self.history.iter().map(ScrollbackLine::raw_row_id));
            self.history.clear();
        }
    }
    fn focused(&self) -> bool {
        true
    }
    fn allow_alt_archive(&self) -> bool {
        false
    }
    fn color_scheme_report(&self) -> u8 {
        1
    }
    fn graphic_width(ch: char) -> usize {
        ch.width().unwrap_or(0)
    }
    fn allocate_row_id(_: &mut u64) -> RawRowId {
        RawRowId::allocate_process_unique()
    }
}
#[test]
fn original_bytes_survive_native_write_scroll_archive_and_physical_copy() {
    for partition in 0..3 {
        let budget = Arc::new(HistoryBudget::new(8192));
        let mut h = Host::new(4, 4, budget.clone());
        let mut input = NativeGraphemeInput::default();
        let original = "Ae\u{301}👩\u{200d}💻";
        h.text(&mut input, original, partition);
        let id = h.vt.screen.grid.row_id(0);
        assert_eq!(
            h.mutations
                .iter()
                .map(|m| m.printed.clone().unwrap())
                .collect::<Vec<_>>(),
            vec![0..1, 1..2, 1..2, 2..4, 2..4, 2..4],
            "host receives every scalar/extension ownership footprint in order"
        );
        assert!(h.mutations.iter().all(|m| m.row_id == id));
        assert_eq!(h.vt.screen.cursor_col, 2);
        assert!(h.vt.screen.pending_wrap);
        let live = NativeRichRow::live(&h.vt.screen.grid, 0, 4).unwrap();
        assert_eq!(live.copy_columns(0..4, original.len()).unwrap(), original);
        assert_eq!(live.copy_columns(2..3, 64).unwrap(), "👩\u{200d}💻");
        assert_eq!(live.copy_columns(3..4, 64).unwrap(), "");
        h.controls(&mut input, b"\r\n");
        h.text(&mut input, "👍🏽B", partition);
        h.controls(&mut input, b"\r\n");
        assert_eq!(h.copy_id(id, 0..4, 64).unwrap().unwrap(), original);
        let row = &h.history[0];
        let stored = NativeRichRow::retained(row, 4).unwrap();
        assert_eq!(stored.row_id(), id);
        assert_eq!(stored.columns(), 4);
        assert!(!stored.wrapped());
        assert_eq!(stored.copy_columns(2..4, 64).unwrap(), "👩\u{200d}💻");
        assert_eq!(stored.copy_columns(3..4, 0).unwrap(), "");
        assert_eq!(
            stored.copy_columns(0..4, original.len() - 1),
            Err(CopyError::ByteBudget)
        );
        assert_eq!(
            stored.copy_columns(std::ops::Range { start: 3, end: 1 }, 64),
            Err(CopyError::InvalidRange)
        );
        assert!(matches!(
            NativeRichRow::retained(row, 3),
            Err(CopyError::ColumnBudget)
        ));
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..3, 64)
                .unwrap(),
            "👍🏽B"
        );
        let scalar = ScrollbackLine::compress(&row.decompress(), row.is_wrapped);
        assert!(
            RetainedRow::retained_bytes(row)
                > RetainedRow::retained_bytes(&scalar) + original.len()
        );
        assert_eq!(budget.usage().retained_bytes, h.history.retained_bytes());
        input.invalidate();
        h.vt.screen
            .resize_geometry(2, 2, 0, RawRowId::allocate_process_unique)
            .unwrap();
        assert_eq!(
            h.copy_id(id, 0..4, 64).unwrap().unwrap(),
            original,
            "retained columns remain original after live resize"
        );
        let retained_before = budget.usage().retained_bytes;
        let copied = h.copy_id(id, 0..4, 64).unwrap().unwrap();
        h.controls(&mut input, b"\x1b[3J");
        assert!(h.history.is_empty());
        assert!(h.retired.contains(&id));
        assert!(h.copy_id(id, 0..4, 64).is_none());
        assert_eq!(budget.usage().retained_bytes, 0);
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        println!("JTERM_NATIVE_RICH_HISTORY partition={partition} original_hex={} copied_hex={} archive_columns=4 retained_before={retained_before} retained_after={} retired=true",hex(original.as_bytes()),hex(copied.as_bytes()),budget.usage().retained_bytes);
    }
}
#[test]
fn autowrap_carries_annotations_and_eviction_retires_the_original_row() {
    let budget = Arc::new(HistoryBudget::new(8192));
    let mut h = Host::new(3, 1, budget.clone());
    let mut input = NativeGraphemeInput::default();
    h.text(&mut input, "e\u{301}AB", 2);
    let id = h.vt.screen.grid.row_id(0);
    h.text(&mut input, "👩\u{200d}💻XY", 2);
    assert_eq!(h.history.len(), 1);
    assert_eq!(h.copy_id(id, 0..3, 64).unwrap().unwrap(), "e\u{301}AB");
    assert!(NativeRichRow::retained(&h.history[0], 3).unwrap().wrapped());
    h.controls(&mut input, b"\r\n");
    h.text(&mut input, "Z", 0);
    h.controls(&mut input, b"\r\n");
    assert_eq!(h.history.len(), 1);
    assert!(h.retired.contains(&id));
    assert!(h.copy_id(id, 0..3, 64).is_none());
    assert_eq!(budget.usage().retained_bytes, h.history.retained_bytes());
    drop(h);
    assert_eq!(budget.usage().retained_bytes, 0);
}
#[test]
fn history_budget_refusal_and_live_erase_do_not_leak_cluster_bytes() {
    let budget = Arc::new(HistoryBudget::new(1));
    let mut h = Host::new(4, 4, budget.clone());
    let mut input = NativeGraphemeInput::default();
    h.text(&mut input, "e\u{301}", 0);
    let rejected_id = h.vt.screen.grid.row_id(0);
    h.controls(&mut input, b"\r\n\r\n");
    assert_eq!(h.rejected, 1);
    assert!(h.retired.contains(&rejected_id));
    assert!(h.copy_id(rejected_id, 0..1, 8).is_none());
    assert!(h.history.is_empty());
    assert_eq!(budget.usage().retained_bytes, 0);
    h.text(&mut input, "e\u{301}", 0);
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..1, 8)
            .unwrap(),
        "e\u{301}"
    );
    h.controls(&mut input, b"\rX");
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..1, 16)
            .unwrap(),
        "X"
    );
    h.controls(&mut input, b"\r");
    h.text(&mut input, "e\u{301}", 2);
    h.controls(&mut input, b"\r\x1b[2K");
    assert!(!NativeRichRow::live(&h.vt.screen.grid, 1, 4)
        .unwrap()
        .copy_columns(0..4, 16)
        .unwrap()
        .contains('\u{301}'));
}
#[test]
fn width_changes_remain_explicit_and_ordinary_ember_stays_scalar_nfc() {
    let budget = Arc::new(HistoryBudget::new(8192));
    let mut h = Host::new(4, 4, budget);
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b[1;2H");
    NativeTerminal::write_ember(&mut h, '中');
    h.controls(&mut input, b"\r");
    assert!(matches!(
        NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '✈').unwrap(),
        WriteOutcome::Scalar
    ));
    let result =
        NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}').unwrap();
    assert!(
        matches!(result,WriteOutcome::NeedsPlacement(ref p) if p.text()=="✈\u{fe0f}" && p.width_change()==WidthChange::Grow)
    );
    assert_eq!(h.vt.screen.cursor_col, 1);
    input.invalidate();
    h.controls(&mut input, b"\re\xcc\x81");
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 4)
            .unwrap()
            .copy_columns(0..1, 8)
            .unwrap(),
        "é"
    );
}

#[test]
fn opt_in_write_consumes_single_shift_once_and_keeps_scalar_rep_source() {
    let budget = Arc::new(HistoryBudget::new(8192));
    let mut h = Host::new(8, 4, budget);
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b*0\x1bN");
    assert!(matches!(
        NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), 'q').unwrap(),
        WriteOutcome::Scalar
    ));
    assert!(matches!(
        NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), 'q').unwrap(),
        WriteOutcome::Scalar
    ));
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 8)
            .unwrap()
            .copy_columns(0..2, 16)
            .unwrap(),
        "─q"
    );
    assert_eq!(h.vt.screen.last_printed_char, Some('q'));
}

#[test]
fn explicit_rich_reader_does_not_silently_upgrade_frost_legacy_archive() {
    let budget = Arc::new(HistoryBudget::new(8192));
    let mut h = Host::new(8, 4, budget);
    let mut input = NativeGraphemeInput::default();
    h.text(&mut input, "e\u{301}", 2);
    let legacy = h.vt.screen.archive_frost_legacy_row(0);
    assert_eq!(
        NativeRichRow::retained(&legacy, 8)
            .unwrap()
            .copy_columns(0..1, 16)
            .unwrap(),
        "e"
    );
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 8)
            .unwrap()
            .copy_columns(0..1, 16)
            .unwrap(),
        "e\u{301}"
    );
}

#[test]
fn blank_neighbor_growth_preserves_pending_wrap_and_single_archive() {
    for cluster in ["🇨🇳", "✈\u{fe0f}"] {
        for partition in 0..3 {
            let budget = Arc::new(HistoryBudget::new(8192));
            let mut h = Host::new(4, 4, budget);
            let mut input = NativeGraphemeInput::default();
            let original = format!("AB{cluster}");
            h.text(&mut input, &original, partition);
            assert!(h.vt.screen.pending_wrap);
            assert_eq!(h.vt.screen.cursor_col, 2);
            assert_eq!(
                NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                    .unwrap()
                    .copy_columns(0..4, 64)
                    .unwrap(),
                original
            );
            h.text(&mut input, "X", partition);
            assert!(h.history.is_empty());
            assert_eq!(h.vt.screen.cursor_row, 1);
            assert_eq!(h.vt.screen.cursor_col, 1);
            h.controls(&mut input, b"\r\n");
            assert_eq!(h.history.len(), 1);
            assert_eq!(
                NativeRichRow::retained(&h.history[0], 4)
                    .unwrap()
                    .copy_columns(0..4, 64)
                    .unwrap(),
                original
            );
        }
    }
}

#[test]
fn last_column_vs16_wraps_once_preserving_original_rows_and_utf8() {
    for partition in 0..3 {
        for bottom in [false, true] {
            let budget = Arc::new(HistoryBudget::new(8192));
            let mut h = Host::new(4, 4, budget.clone());
            let mut input = NativeGraphemeInput::default();
            h.text(&mut input, "TOP", 0);
            if bottom {
                h.controls(&mut input, b"\r\n");
            } else {
                h.controls(&mut input, b"\r");
            }
            // The provisional scalar temporarily displaces this original cell.
            let row = usize::from(bottom);
            h.vt.screen.grid.get_mut(row, 3).character = 'Z';
            let departure = h.vt.screen.grid.raw_row_id(row).unwrap();
            let outgoing = h.vt.screen.grid.raw_row_id(0).unwrap();
            h.text(&mut input, "ABC✈\u{fe0f}", partition);
            assert_eq!(h.history.len(), usize::from(bottom));
            if bottom {
                assert_eq!(h.history[0].raw_row_id(), outgoing);
                assert_eq!(h.copy_id(outgoing, 0..3, 64).unwrap().unwrap(), "TOP");
            }
            let departure_row = if bottom { 0 } else { row };
            assert_eq!(h.vt.screen.grid.raw_row_id(departure_row), Some(departure));
            assert_eq!(
                NativeRichRow::live(&h.vt.screen.grid, departure_row, 4)
                    .unwrap()
                    .copy_columns(0..4, 64)
                    .unwrap(),
                "ABCZ"
            );
            let placed = h.vt.screen.grid.raw_row_id(1).unwrap();
            assert_eq!(
                (
                    h.vt.screen.cursor_row,
                    h.vt.screen.cursor_col,
                    h.vt.screen.pending_wrap
                ),
                (1, 2, false)
            );
            assert_eq!(
                NativeRichRow::live(&h.vt.screen.grid, 1, 4)
                    .unwrap()
                    .copy_columns(0..2, 64)
                    .unwrap(),
                "✈\u{fe0f}"
            );
            assert_eq!(
                NativeRichRow::live(&h.vt.screen.grid, 1, 4)
                    .unwrap()
                    .copy_columns(1..2, 64)
                    .unwrap(),
                ""
            );
            h.controls(&mut input, b"\r\n\r\n");
            assert_eq!(
                h.copy_id(placed, 0..2, 64).unwrap().unwrap().as_bytes(),
                "✈\u{fe0f}".as_bytes()
            );
            assert_eq!(h.copy_id(departure, 0..4, 64).unwrap().unwrap(), "ABCZ");
            h.history.clear();
            assert_eq!(budget.usage().retained_bytes, 0);
        }
    }
}

#[test]
fn edge_growth_nonblank_destination_retry_and_ris_are_non_destructive() {
    let budget = Arc::new(HistoryBudget::new(8192));
    let mut h = Host::new(4, 4, budget);
    let mut input = NativeGraphemeInput::default();
    h.vt.screen.grid.get_mut(1, 0).character = 'Q';
    h.text(&mut input, "ABC✈", 0);
    let ids = (
        h.vt.screen.grid.raw_row_id(0),
        h.vt.screen.grid.raw_row_id(1),
    );
    for _ in 0..2 {
        assert!(matches!(
            NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}').unwrap(),
            WriteOutcome::NeedsPlacement(_)
        ));
        assert_eq!(h.vt.screen.grid.get(1, 0).character, 'Q');
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..4, 64)
                .unwrap(),
            "ABC✈"
        );
        assert_eq!(
            (
                h.vt.screen.grid.raw_row_id(0),
                h.vt.screen.grid.raw_row_id(1)
            ),
            ids
        );
        assert!(h.history.is_empty());
    }
    h.controls(&mut input, b"\x1bc");
    h.text(&mut input, "ABC✈\u{fe0f}", 2);
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "✈\u{fe0f}"
    );
    assert!(!h
        .vt
        .screen
        .grid
        .row_slice(0)
        .unwrap()
        .iter()
        .any(|c| c.character == 'Q'));
}

#[test]
fn production_feed_edge_vs16_preserves_bytes_at_every_utf8_partition() {
    for partition in 0..3 {
        let budget = Arc::new(HistoryBudget::new(8192));
        let mut h = Host::new(4, 4, budget);
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        let bytes = "TOP\r\nABC✈\u{fe0f}".as_bytes();
        let chunks: Vec<&[u8]> = match partition {
            0 => vec![bytes],
            1 => bytes.chunks(3).collect(),
            _ => bytes.chunks(1).collect(),
        };
        for chunk in chunks {
            let report =
                NativeTerminal::feed_ember_graphemes(&mut h, chunk, None, &mut input, &mut owner);
            assert_eq!(report, Default::default());
        }
        assert_eq!(h.history.len(), 1);
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 1, 4)
                .unwrap()
                .copy_columns(0..2, 64)
                .unwrap(),
            "✈\u{fe0f}"
        );
    }
}

#[test]
fn vs15_contraction_restores_tail_metadata_selection_and_original_utf8() {
    for partition in 0..3 {
        for start in [0, 2] {
            let budget = Arc::new(HistoryBudget::new(8192));
            let mut h = Host::new(4, 4, budget.clone());
            let mut input = NativeGraphemeInput::default();
            let tail = start + 1;
            h.controls(
                &mut input,
                format!("\x1b[1;{}H\x1b[48;2;12;34;56m\x1b[1\"q", tail + 1).as_bytes(),
            );
            h.text(&mut input, "e\u{301}", 0);
            h.controls(&mut input, b"\x1b[0m\x1b[0\"q");
            let original = *h.vt.screen.grid.get(0, tail);
            assert!(original.flags.protected());
            assert_eq!(original.background, jterm_engine::Color::Rgb(12, 34, 56));
            h.controls(&mut input, format!("\x1b[1;{}H", start + 1).as_bytes());
            let row_id = h.vt.screen.grid.raw_row_id(0).unwrap();
            h.text(&mut input, "⌚\u{fe0e}", partition);
            assert_eq!(*h.vt.screen.grid.get(0, tail), original);
            assert_eq!(
                NativeRichRow::live_cluster(&h.vt.screen.grid, 0, tail),
                Some("e\u{301}")
            );
            assert_eq!(
                (
                    h.vt.screen.cursor_row,
                    h.vt.screen.cursor_col,
                    h.vt.screen.pending_wrap
                ),
                (0, start + 1, false)
            );
            assert!(!h.vt.screen.grid.get(0, start).flags.wide());
            assert!(!h.vt.screen.grid.get(0, tail).flags.wide_continuation());
            let row = NativeRichRow::live(&h.vt.screen.grid, 0, 4).unwrap();
            assert_eq!(
                row.copy_columns(start..start + 1, 64).unwrap().as_bytes(),
                "⌚\u{fe0e}".as_bytes()
            );
            assert_eq!(row.copy_columns(tail..tail + 1, 64).unwrap(), "e\u{301}");
            assert_eq!(
                row.copy_columns(start..tail + 1, 64).unwrap(),
                "⌚\u{fe0e}e\u{301}"
            );
            h.controls(&mut input, b"\r\n\r\n");
            assert_eq!(
                h.copy_id(row_id, start..tail + 1, 64).unwrap().unwrap(),
                "⌚\u{fe0e}e\u{301}"
            );
            h.history.clear();
            assert_eq!(budget.usage().retained_bytes, 0);
        }
    }
}

#[test]
fn contraction_stale_tail_and_ris_do_not_replay_old_checkpoint() {
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.text(&mut input, "⌚", 0);
    h.vt.screen.grid.get_mut(0, 1).background = jterm_engine::Color::Rgb(9, 8, 7);
    assert!(NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0e}').is_err());
    assert_eq!(
        h.vt.screen.grid.get(0, 1).background,
        jterm_engine::Color::Rgb(9, 8, 7)
    );
    h.controls(&mut input, b"\x1bc");
    h.text(&mut input, "⌚\u{fe0e}", 2);
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 4)
            .unwrap()
            .copy_columns(0..1, 64)
            .unwrap(),
        "⌚\u{fe0e}"
    );
    assert_eq!(
        *h.vt.screen.grid.get(0, 1),
        jterm_engine::TerminalCell::default()
    );
}

#[test]
fn ember_right_margin_vs15_contracts_before_wrap_in_every_byte_partition() {
    let bytes = "⌚\u{fe0e}X".as_bytes();
    // Each bit inserts a feed boundary after that byte, including inside
    // either UTF-8 scalar. Zero is one feed, all bits set is bytewise.
    for cuts in 0..(1usize << (bytes.len() - 1)) {
        let mut host = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        let feed = NativeTerminal::feed_ember_graphemes;
        // Keep an archived line and a styled neighbour under the temporary
        // wide tail. The final X must overwrite only the first cell of row 2.
        let setup = b"OLD\r\n\r\n\x1b[2;2H\x1b[31mQ\x1b[0m\x1b[1;1HABC";
        assert_eq!(
            feed(&mut host, setup, None, &mut input, &mut owner),
            Default::default()
        );
        let screen = &host.vt.screen;
        assert_eq!((screen.cursor_row, screen.cursor_col), (0, 3));
        assert!(!screen.pending_wrap);
        let ids = screen.grid.row_ids().to_vec();
        let neighbour = *screen.grid.get(1, 1);
        assert_eq!(neighbour.character, 'Q');
        assert_eq!(host.history.len(), 1);
        let archived = host.history[0].raw_row_id();
        let charge = host.history.retained_bytes();

        let mut start = 0;
        for end in 1..=bytes.len() {
            if end < bytes.len() && cuts & (1 << (end - 1)) == 0 {
                continue;
            }
            assert_eq!(
                feed(&mut host, &bytes[start..end], None, &mut input, &mut owner),
                Default::default(),
                "cuts={cuts:06b} range={start}..{end}"
            );
            start = end;
        }

        let screen = &host.vt.screen;
        assert_eq!(
            (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
            (1, 1, false),
            "cuts={cuts:06b}"
        );
        assert_eq!(screen.grid.row_ids(), ids);
        assert!(screen.grid.row_wrapped[0]);
        assert!(!screen.grid.get(0, 3).flags.wide());
        assert_eq!(
            NativeRichRow::live_cluster(&screen.grid, 0, 3),
            Some("⌚\u{fe0e}")
        );
        assert_eq!(
            NativeRichRow::live(&screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..4, 64)
                .unwrap(),
            "ABC⌚\u{fe0e}"
        );
        assert_eq!(screen.grid.get(1, 0).character, 'X');
        assert_eq!(*screen.grid.get(1, 1), neighbour);
        assert_eq!(host.history.len(), 1);
        assert_eq!(host.history[0].raw_row_id(), archived);
        assert_eq!(host.history.retained_bytes(), charge);
        assert_eq!(
            NativeRichRow::retained(&host.history[0], 4)
                .unwrap()
                .copy_columns(0..3, 64)
                .unwrap(),
            "OLD"
        );
    }
}

#[test]
fn contraction_production_feed_keeps_original_selector_in_all_byte_partitions() {
    for chunk_size in [100, 3, 1] {
        let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        for chunk in "⌚\u{fe0e}".as_bytes().chunks(chunk_size) {
            assert_eq!(
                NativeTerminal::feed_ember_graphemes(&mut h, chunk, None, &mut input, &mut owner),
                Default::default()
            );
        }
        assert_eq!(h.vt.screen.cursor_col, 1);
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..1, 64)
                .unwrap(),
            "⌚\u{fe0e}"
        );
    }
}

#[test]
fn contraction_without_independent_original_footprint_remains_explicit() {
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b[1;2H");
    h.text(&mut input, "中", 0);
    h.controls(&mut input, b"\r");
    h.text(&mut input, "⌚", 0);
    let before = h.vt.screen.grid.row_slice(0).unwrap().to_vec();
    for _ in 0..2 {
        assert!(matches!(
            NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0e}').unwrap(),
            WriteOutcome::NeedsPlacement(_)
        ));
        assert_eq!(h.vt.screen.grid.row_slice(0).unwrap(), before.as_slice());
        assert_eq!(h.vt.screen.cursor_col, 2);
    }
}

#[test]
fn interleaved_contraction_and_margin_growth_keep_independent_transactions() {
    for chunk_size in [100, 3, 1] {
        let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        let first = h.vt.screen.grid.raw_row_id(0).unwrap();
        for chunk in "⌚\u{fe0e}AB✈\u{fe0f}⌚\u{fe0e}"
            .as_bytes()
            .chunks(chunk_size)
        {
            assert_eq!(
                NativeTerminal::feed_ember_graphemes(&mut h, chunk, None, &mut input, &mut owner),
                Default::default()
            );
        }
        let second = h.vt.screen.grid.raw_row_id(1).unwrap();
        assert_eq!(
            (
                h.vt.screen.cursor_row,
                h.vt.screen.cursor_col,
                h.vt.screen.pending_wrap
            ),
            (1, 3, false)
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..3, 64)
                .unwrap(),
            "⌚\u{fe0e}AB"
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 1, 4)
                .unwrap()
                .copy_columns(0..3, 64)
                .unwrap(),
            "✈\u{fe0f}⌚\u{fe0e}"
        );
        h.controls(&mut input, b"\r\n\r\n");
        assert_eq!(h.copy_id(first, 0..3, 64).unwrap().unwrap(), "⌚\u{fe0e}AB");
        assert_eq!(
            h.copy_id(second, 0..3, 64).unwrap().unwrap(),
            "✈\u{fe0f}⌚\u{fe0e}"
        );
    }
}

#[test]
fn nowrap_last_column_hosted_and_ember_scalar_placement_oracles() {
    for chunk in [100, 1] {
        let mut hosted = jterm_engine::terminal::Terminal::new(2, 4).unwrap();
        hosted.enable_grapheme_clusters();
        for bytes in "\x1b[?7lABC✈\u{fe0f}".as_bytes().chunks(chunk) {
            hosted.feed(bytes).unwrap();
        }
        let frame = hosted.frame().unwrap();
        let chars: String = frame.rows()[0].cells.iter().map(|c| c.character).collect();
        println!(
            "HOSTED_NOWRAP chunk={chunk} cells={chars:?} cursor={:?} pending={} text={:?}",
            frame.cursor().paint_position(),
            frame.cursor().pending_wrap,
            frame.cluster_text(0, 2)
        );
        assert_eq!(chars, "AB✈ ");
        assert_eq!(frame.cluster_text(0, 2), Some("✈\u{fe0f}"));
        assert!(frame.rows()[0].cells[2].flags.wide());
        assert!(frame.rows()[0].cells[3].flags.wide_continuation());
        assert_eq!(frame.cursor().paint_position(), (0, 2));
        assert!(frame.cursor().pending_wrap);
        assert_eq!(hosted.history_extent(), 0..0);
    }
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b[?7lABC");
    NativeTerminal::write_ember(&mut h, '中');
    assert_eq!(h.vt.screen.grid.get(0, 2).character, '中');
    assert!(h.vt.screen.grid.get(0, 3).flags.wide_continuation());
    println!(
        "EMBER_DECLARED_NOWRAP cursor={:?} history={}",
        (
            h.vt.screen.cursor_row,
            h.vt.screen.cursor_col,
            h.vt.screen.pending_wrap
        ),
        h.history.len()
    );
}
#[test]
fn nowrap_nonblank_left_remains_explicit_and_unchanged() {
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b[?7l");
    h.text(&mut input, "ABC✈", 0);
    assert!(matches!(
        NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}').unwrap(),
        WriteOutcome::NeedsPlacement(_)
    ));
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 4)
            .unwrap()
            .copy_columns(0..4, 64)
            .unwrap(),
        "ABC✈"
    );
    println!("NATIVE_NOWRAP_NEGATIVE selector_not_retained=true cells=ABC_airplane history=0");
}

#[test]
fn nowrap_blank_left_growth_matches_cells_preserving_ember_cursor_profile_and_utf8() {
    for chunk in [100, 3, 1] {
        let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        let row = h.vt.screen.grid.raw_row_id(0).unwrap();
        for bytes in "\x1b[?7lAB\x1b[1;4H✈\u{fe0f}".as_bytes().chunks(chunk) {
            assert_eq!(
                NativeTerminal::feed_ember_graphemes(&mut h, bytes, None, &mut input, &mut owner),
                Default::default()
            );
        }
        assert_eq!(
            (
                h.vt.screen.cursor_row,
                h.vt.screen.cursor_col,
                h.vt.screen.pending_wrap
            ),
            (0, 2, false)
        );
        assert_eq!(h.vt.screen.grid.raw_row_id(0), Some(row));
        assert!(h.history.is_empty());
        assert!(h.vt.screen.grid.get(0, 2).flags.wide());
        assert!(h.vt.screen.grid.get(0, 3).flags.wide_continuation());
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..4, 64)
                .unwrap(),
            "AB✈\u{fe0f}"
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(3..4, 64)
                .unwrap(),
            ""
        );
        h.controls(&mut input, b"\r\n\r\n");
        assert_eq!(h.copy_id(row, 0..4, 64).unwrap().unwrap(), "AB✈\u{fe0f}");
    }
}
#[test]
fn nowrap_left_alias_or_boundary_never_replays_a_stale_footprint() {
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b[?7lAB\x1b[1;4H");
    h.text(&mut input, "✈", 0);
    h.vt.screen.grid.get_mut(0, 2).character = 'Q';
    assert!(NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}').is_err());
    assert_eq!(h.vt.screen.grid.get(0, 2).character, 'Q');
    assert_eq!(h.vt.screen.grid.get(0, 3).character, '✈');
    h.controls(&mut input, b"\r");
    h.text(&mut input, "X", 0);
    assert_eq!(h.vt.screen.grid.get(0, 0).character, 'X');
    assert_eq!(h.vt.screen.grid.get(0, 2).character, 'Q');
}

#[test]
fn nowrap_annotation_alias_cannot_be_rolled_back_or_retried() {
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"\x1b[?7lAB\x1b[1;4H");
    h.text(&mut input, "✈", 0);
    // Simulate a different writer changing a row annotation outside this head,
    // returning the cursor to its old location without invalidating this input.
    let mut other = NativeGraphemeInput::default();
    h.vt.screen.cursor_col = 0;
    h.text(&mut other, "e\u{301}", 0);
    h.vt.screen.cursor_col = 3;
    h.vt.screen.pending_wrap = false;
    for _ in 0..2 {
        assert!(
            NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}').is_err()
        );
        assert_eq!(
            NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 0),
            Some("e\u{301}")
        );
        assert_eq!(h.vt.screen.grid.get(0, 3).character, '✈');
    }
}

#[test]
fn occupied_narrow_neighbor_hosted_and_one_shot_ember_oracles() {
    for chunk in [100, 1] {
        let mut t = jterm_engine::terminal::Terminal::new(2, 4).unwrap();
        t.enable_grapheme_clusters();
        for b in "AZCD\r✈\u{fe0f}".as_bytes().chunks(chunk) {
            t.feed(b).unwrap();
        }
        let f = t.frame().unwrap();
        let cells: String = f.rows()[0].cells.iter().map(|c| c.character).collect();
        assert_eq!(cells, "✈ CD");
        assert_eq!(f.cluster_text(0, 0), Some("✈\u{fe0f}"));
        println!(
            "HOSTED_OCCUPIED chunk={chunk} cells={cells:?} text={:?}",
            f.cluster_text(0, 0)
        );
    }
    let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
    let mut input = NativeGraphemeInput::default();
    h.controls(&mut input, b"AZCD\r");
    NativeTerminal::write_ember(&mut h, '中');
    assert_eq!(h.vt.screen.grid.get(0, 0).character, '中');
    assert!(h.vt.screen.grid.get(0, 1).flags.wide_continuation());
    assert_eq!(h.vt.screen.grid.get(0, 2).character, 'C');
    assert_eq!(h.vt.screen.grid.get(0, 3).character, 'D');
    println!(
        "EMBER_ONE_SHOT_OCCUPIED footprint=0..2 suffix=CD cursor={}",
        h.vt.screen.cursor_col
    );
}
#[test]
fn occupied_independent_narrow_neighbor_is_exactly_the_normal_wide_footprint() {
    for partition in 0..3 {
        let budget = Arc::new(HistoryBudget::new(8192));
        let mut h = Host::new(4, 4, budget.clone());
        let mut input = NativeGraphemeInput::default();
        h.controls(
            &mut input,
            b"\x1b[48;2;12;34;56m\x1b[1\"qAZCD\x1b[0m\x1b[0\"q\r",
        );
        let outside = h.vt.screen.grid.row_slice(0).unwrap()[2..4].to_vec();
        let id = h.vt.screen.grid.raw_row_id(0).unwrap();
        assert!(h.vt.screen.grid.get(0, 1).flags.protected());
        h.text(&mut input, "✈\u{fe0f}", partition);
        assert_eq!(h.vt.screen.grid.raw_row_id(0), Some(id));
        assert_eq!(h.vt.screen.grid.row_slice(0).unwrap()[2..4], outside);
        assert!(h.vt.screen.grid.get(0, 0).flags.wide());
        assert!(h.vt.screen.grid.get(0, 1).flags.wide_continuation());
        assert!(!h.vt.screen.grid.get(0, 1).flags.protected()); // ordinary writes replace protection, like one-shot native wide
        assert_eq!(h.mutations.last().unwrap().printed, Some(0..2));
        assert_eq!(h.mutations.last().unwrap().changed, 0..2);
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..4, 64)
                .unwrap(),
            "✈\u{fe0f}CD"
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(1..2, 64)
                .unwrap(),
            ""
        );
        h.controls(&mut input, b"\r\n\r\n");
        assert_eq!(h.copy_id(id, 0..4, 64).unwrap().unwrap(), "✈\u{fe0f}CD");
        h.history.clear();
        assert_eq!(budget.usage().retained_bytes, 0);
    }
}
#[test]
fn occupied_neighbor_production_feed_and_erase_cleanup() {
    for chunk in [100, 3, 1] {
        let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        for bytes in "AZCD\r✈\u{fe0f}".as_bytes().chunks(chunk) {
            assert_eq!(
                NativeTerminal::feed_ember_graphemes(&mut h, bytes, None, &mut input, &mut owner),
                Default::default()
            );
        }
        h.controls(&mut input, b"\r\x1b[2K");
        assert_eq!(NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 0), None);
        assert!(!NativeRichRow::live(&h.vt.screen.grid, 0, 4)
            .unwrap()
            .copy_columns(0..4, 64)
            .unwrap()
            .contains('\u{fe0f}'));
    }
}
#[test]
fn wide_head_or_tail_neighbor_never_expands_the_two_cell_footprint() {
    for start in [0, 2] {
        let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        let mut input = NativeGraphemeInput::default();
        h.controls(&mut input, b"\x1b[1;2H\x1b[1\"q");
        h.text(&mut input, "中", 0);
        h.controls(
            &mut input,
            format!("\x1b[0\"q\x1b[1;{}H", start + 1).as_bytes(),
        );
        h.text(&mut input, "✈", 0);
        let before = h.vt.screen.grid.row_slice(0).unwrap().to_vec();
        for _ in 0..2 {
            assert!(matches!(
                NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}')
                    .unwrap(),
                WriteOutcome::NeedsPlacement(_)
            ));
            assert_eq!(h.vt.screen.grid.row_slice(0).unwrap(), before.as_slice());
        }
    }
}
#[test]
fn occupied_neighbor_alias_and_annotation_alias_do_not_rollback_new_content() {
    for annotation in [false, true] {
        let mut h = Host::new(4, 4, Arc::new(HistoryBudget::new(8192)));
        let mut input = NativeGraphemeInput::default();
        h.controls(&mut input, b"AZCD\r");
        h.text(&mut input, "✈", 0);
        if annotation {
            let mut other = NativeGraphemeInput::default();
            h.vt.screen.cursor_col = 2;
            h.text(&mut other, "e\u{301}", 0);
            h.vt.screen.cursor_col = 1;
        } else {
            h.vt.screen.grid.get_mut(0, 1).character = 'Q';
        }
        for _ in 0..2 {
            assert!(
                NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}')
                    .is_err()
            );
            if annotation {
                assert_eq!(
                    NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 2),
                    Some("e\u{301}")
                );
            } else {
                assert_eq!(h.vt.screen.grid.get(0, 1).character, 'Q');
            }
        }
    }
}

#[test]
fn all_width_production_transactions_and_typed_retry_then_real_ris() {
    for chunk_size in [1000, 3, 1] {
        let budget = Arc::new(HistoryBudget::new(8192));
        let mut h = Host::new(8, 8, budget.clone());
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        // An annotated neighbour stays an explicit unsupported placement; retry
        // cannot consume its original bytes or partially replace its cells.
        h.controls(&mut input, b"\x1b[1;2H");
        h.text(&mut input, "e\u{301}", 0);
        h.controls(&mut input, b"\r");
        h.text(&mut input, "✈", 0);
        for _ in 0..2 {
            assert!(matches!(
                NativeTerminal::write_ember_grapheme(&mut h, &mut input, scope(), '\u{fe0f}')
                    .unwrap(),
                WriteOutcome::NeedsPlacement(_)
            ));
            assert_eq!(
                NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 1),
                Some("e\u{301}")
            );
        }
        let prior_scope = owner;
        assert_eq!(
            NativeTerminal::feed_ember_graphemes(&mut h, b"\x1bc", None, &mut input, &mut owner),
            Default::default()
        );
        assert_ne!(owner, prior_scope);
        let row0 = h.vt.screen.grid.raw_row_id(0).unwrap();
        let row1 = h.vt.screen.grid.raw_row_id(1).unwrap();
        for bytes in "AZCDEFGH\r✈\u{fe0f}\x1b[1;8H✈\u{fe0f}⌚\u{fe0e}\x1b[?7l\x1b[2;8H✈\u{fe0f}"
            .as_bytes()
            .chunks(chunk_size)
        {
            assert_eq!(
                NativeTerminal::feed_ember_graphemes(&mut h, bytes, None, &mut input, &mut owner),
                Default::default()
            );
        }
        assert_eq!(
            (
                h.vt.screen.cursor_row,
                h.vt.screen.cursor_col,
                h.vt.screen.pending_wrap
            ),
            (1, 6, false)
        );
        assert!(h.history.is_empty());
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 8)
                .unwrap()
                .copy_columns(0..8, 64)
                .unwrap(),
            "✈\u{fe0f}CDEFGH"
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 1, 8)
                .unwrap()
                .copy_columns(0..3, 64)
                .unwrap(),
            "✈\u{fe0f}⌚\u{fe0e}"
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 1, 8)
                .unwrap()
                .copy_columns(6..8, 64)
                .unwrap(),
            "✈\u{fe0f}"
        );
        h.controls(&mut input, b"\r\n\r\n");
        assert_eq!(
            h.copy_id(row0, 0..8, 64).unwrap().unwrap(),
            "✈\u{fe0f}CDEFGH"
        );
        assert_eq!(
            h.copy_id(row1, 0..3, 64).unwrap().unwrap(),
            "✈\u{fe0f}⌚\u{fe0e}"
        );
        assert_eq!(h.copy_id(row1, 6..8, 64).unwrap().unwrap(), "✈\u{fe0f}");
        h.history.clear();
        assert_eq!(budget.usage().retained_bytes, 0);
    }
}
