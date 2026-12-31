use jterm_engine::{
    frost_controls::FrostStateEffect,
    frost_csi::{FrostCsiEffect, FrostCsiHost},
    graphic_write::GraphicStep,
    native_graphemes::NativeGraphemeInput,
    native_rich_text::NativeRichRow,
    native_terminal::{
        FrostEdgeGrowth, NativeEffect, NativeProfile, NativeTerminal, NativeTerminalHost,
    },
    parser::{Parser, ParserLimits, ParserProfile},
    protocol_state::ProtocolState,
    retained_history::{HistoryBudget, RetainedHistory},
    screen::{RegionDirection, ScreenState, VerticalMotion},
    RawRowId, ScrollbackLine, TerminalGrid,
};
use std::sync::Arc;
use unicode_width::UnicodeWidthChar;
struct Host {
    vt: NativeTerminal,
    history: RetainedHistory<ScrollbackLine>,
    rich: bool,
    events: Vec<&'static str>,
    idle_columns: Vec<std::ops::Range<usize>>,
    echo_columns: Vec<std::ops::Range<usize>>,
    changed_columns: Vec<std::ops::Range<usize>>,
    replies: Vec<Vec<u8>>,
    change_during_idle: bool,
    reset_during_idle: bool,
    write_neighbor_during_idle: bool,
    write_neighbor_during_wrap: bool,
    change_current_row_during_idle: bool,
    permit_edge: bool,
}
impl Host {
    fn new(rich: bool) -> Self {
        Self::with_rows(rich, 2)
    }
    fn with_rows(rich: bool, rows: usize) -> Self {
        let mut protocol = ProtocolState::default();
        protocol.modes_mut().insert(7);
        Self {
            vt: NativeTerminal::adopt(
                NativeProfile::FrostLegacy,
                ScreenState::with_grids(
                    TerminalGrid::with_row_ids(rows, 4, RawRowId::allocate_process_unique),
                    TerminalGrid::with_row_ids(rows, 4, RawRowId::allocate_process_unique),
                ),
                protocol,
                Parser::with_bounded_profile(
                    ParserLimits {
                        pending_bytes: 4096,
                        kitty_recovery_bytes: 1024,
                    },
                    ParserProfile::FrostLegacyV1,
                )
                .unwrap(),
            ),
            history: RetainedHistory::with_process_budget(4096, Arc::new(HistoryBudget::new(8192))),
            rich,
            events: vec![],
            idle_columns: vec![],
            echo_columns: vec![],
            changed_columns: vec![],
            replies: vec![],
            change_during_idle: false,
            reset_during_idle: false,
            write_neighbor_during_idle: false,
            write_neighbor_during_wrap: false,
            change_current_row_during_idle: false,
            permit_edge: false,
        }
    }
    fn vertical(&mut self, m: VerticalMotion) {
        if let Some(direction) = self.vt.screen.frost_legacy_vertical_cursor_motion(m) {
            let top = self.vt.screen.scroll_region_top;
            let bottom = self.vt.screen.scroll_region_bottom;
            let line = (direction == RegionDirection::Up && top == 0).then(|| {
                if self.rich {
                    self.vt.screen.archive_frost_rich_text_row(top)
                } else {
                    self.vt.screen.archive_frost_legacy_row(top)
                }
            });
            self.vt
                .screen
                .scroll_region_one(
                    direction,
                    top,
                    bottom,
                    false,
                    RawRowId::allocate_process_unique,
                )
                .unwrap();
            if let Some(line) = line {
                self.history.retain_latest(line, 8, |_| {});
            }
        }
    }
}
impl NativeTerminalHost for Host {
    fn native_terminal(&mut self) -> &mut NativeTerminal {
        &mut self.vt
    }
    fn permits_frost_edge_growth(&self, row: RawRowId) -> bool {
        self.permit_edge && self.vt.screen.grid.raw_row_id(self.vt.screen.cursor_row) == Some(row)
    }
    fn commit_frost_edge_growth(
        &mut self,
        growth: FrostEdgeGrowth<'_>,
    ) -> Result<bool, jterm_engine::native_graphemes::AdmissionError> {
        growth.commit(self)
    }
    fn native_effect(&mut self, e: NativeEffect<'_>) {
        match e {
            NativeEffect::Graphic(GraphicStep::Wrap) => {
                self.events.push("wrap");
                self.vertical(VerticalMotion::Wrap);
                if self.write_neighbor_during_wrap {
                    self.write_neighbor_during_wrap = false;
                    let row = self.vt.screen.cursor_row;
                    let column = self.vt.screen.cursor_col;
                    self.vt.screen.grid.get_mut(row, column + 1).character = 'Q';
                }
            }
            NativeEffect::Graphic(GraphicStep::ObserveIdle { columns, .. }) => {
                self.events.push("idle");
                self.idle_columns.push(columns);
                if self.write_neighbor_during_idle {
                    self.write_neighbor_during_idle = false;
                    let row = self.vt.screen.cursor_row;
                    let column = self.vt.screen.cursor_col;
                    self.vt.screen.grid.get_mut(row, column + 1).character = 'Q';
                }
                if self.change_current_row_during_idle {
                    self.change_current_row_during_idle = false;
                    let row = self.vt.screen.cursor_row;
                    let column = self.vt.screen.grid.cols() - 1;
                    self.vt.screen.grid.get_mut(row, column).character = 'Z';
                }
                if self.reset_during_idle {
                    self.reset_during_idle = false;
                    self.vt = Self::new(self.rich).vt;
                }
                if self.change_during_idle {
                    self.change_during_idle = false;
                    self.vt.screen.grid.get_mut(0, 3).character = 'Z';
                }
            }
            NativeEffect::Graphic(GraphicStep::Written { mutation, columns }) => {
                self.events.push("write");
                self.echo_columns.push(columns);
                self.changed_columns.push(mutation.changed);
            }
            NativeEffect::Graphic(GraphicStep::Composed(_)) => self.events.push("compose"),
            NativeEffect::FrostState(FrostStateEffect::Vertical(m)) => self.vertical(m),
            NativeEffect::Reset | NativeEffect::FrostState(FrostStateEffect::HardReset) => {
                self.events.push("reset");
                self.vt = Self::new(self.rich).vt;
                self.history.clear();
            }
            _ => {}
        }
    }
}
impl FrostCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState) {
        (&mut self.vt.screen, &mut self.vt.protocol)
    }
    fn csi_effect(&mut self, effect: FrostCsiEffect<'_>) {
        match effect {
            FrostCsiEffect::Reply(bytes)
            | FrostCsiEffect::Local {
                effect: jterm_engine::semantics::Effect::Reply(bytes),
                ..
            } => self.replies.push(bytes),
            FrostCsiEffect::Graphic(step) => self.native_effect(NativeEffect::Graphic(step)),
            _ => {}
        }
    }
    fn allow_alt_archive(&self) -> bool {
        false
    }
    fn background_is_dark(&self) -> bool {
        true
    }
    fn graphic_width(ch: char) -> usize {
        ch.width().unwrap_or(0)
    }
}
#[test]
fn frost_stable_write_callback_legacy_archive_and_rich_original_bytes() {
    let mut legacy = Host::new(false);
    NativeTerminal::write_frost(&mut legacy, 'e', true);
    assert_eq!(legacy.events, ["idle", "write"]);
    assert_eq!(legacy.vt.screen.last_printed_char, Some('e'));
    let mut rich = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert!(matches!(
        NativeTerminal::write_frost_grapheme(&mut rich, &mut input, scope, 'e', true).unwrap(),
        jterm_engine::native_graphemes::WriteOutcome::Scalar
    ));
    assert_eq!(rich.events, legacy.events);
    for b in "\u{301}X\r\n\r\n".as_bytes().chunks(1) {
        assert_eq!(
            NativeTerminal::feed_frost_graphemes(&mut rich, b, None, &mut input, &mut scope),
            Default::default()
        );
    }
    assert_eq!(
        NativeRichRow::retained(&rich.history[0], 4)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "e\u{301}X"
    );
    assert!(rich.history.retained_bytes() > 0);
    rich.history.clear();
    assert_eq!(rich.history.retained_bytes(), 0);
}
#[test]
fn frost_stable_width_fixtures_archive_without_enabling_legacy_annotations() {
    for text in ["e\u{301}", "👩\u{200d}💻", "👍🏽"] {
        for size in [100, 3, 1] {
            let mut h = Host::new(true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            for bytes in format!("{text}X\r\n\r\n").as_bytes().chunks(size) {
                assert_eq!(
                    NativeTerminal::feed_frost_graphemes(
                        &mut h, bytes, None, &mut input, &mut scope
                    ),
                    Default::default()
                );
            }
            assert_eq!(
                NativeRichRow::retained(&h.history[0], 4)
                    .unwrap()
                    .copy_columns(0..3, 64)
                    .unwrap()
                    .trim_end(),
                format!("{text}X")
            );
        }
    }
    let mut h = Host::new(false);
    NativeTerminal::feed_frost(&mut h, "e\u{301}X\r\n\r\n".as_bytes(), None);
    assert_eq!(h.history[0].decompress()[0].character, 'é');
    assert_eq!(NativeRichRow::retained_cluster(&h.history[0], 0), None);
}

#[test]
fn text_opt_in_archive_keeps_frost_legacy_blink_codec() {
    let mut h = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert_eq!(
        NativeTerminal::feed_frost_graphemes(
            &mut h,
            "\x1b[5me\u{301}X\r\n\r\n".as_bytes(),
            None,
            &mut input,
            &mut scope
        ),
        Default::default()
    );
    assert!(h.history[0].decompress()[0].flags.blink());
    assert_eq!(
        NativeRichRow::retained_cluster(&h.history[0], 0),
        Some("e\u{301}")
    );
}

#[test]
fn stable_v1_width_changes_return_original_proposal_without_mutating_cells_or_callbacks() {
    use jterm_engine::native_graphemes::{WidthChange, WriteOutcome};
    for (head, selector, change) in [
        ('✈', '\u{fe0f}', WidthChange::Grow),
        ('⌚', '\u{fe0e}', WidthChange::Contract),
    ] {
        for track in [false, true] {
            let mut h = Host::new(true);
            let mut rich = NativeGraphemeInput::default();
            let scope = NativeGraphemeInput::fresh_scope().unwrap();
            assert!(matches!(
                NativeTerminal::write_frost_grapheme(&mut h, &mut rich, scope, head, track)
                    .unwrap(),
                WriteOutcome::Scalar
            ));
            let before = h.vt.screen.grid[0].to_vec();
            let cursor = (
                h.vt.screen.cursor_row,
                h.vt.screen.cursor_col,
                h.vt.screen.pending_wrap,
            );
            let callbacks = h.events.clone();
            let repeat = h.vt.screen.last_printed_char;
            let WriteOutcome::NeedsPlacement(proposal) =
                NativeTerminal::write_frost_grapheme(&mut h, &mut rich, scope, selector, track)
                    .unwrap()
            else {
                panic!("stable-width-v1 must not activate width-changing placement")
            };
            assert_eq!(proposal.text(), format!("{head}{selector}"));
            assert_eq!(proposal.width_change(), change);
            assert_eq!(h.vt.screen.grid[0].to_vec(), before);
            assert_eq!(
                (
                    h.vt.screen.cursor_row,
                    h.vt.screen.cursor_col,
                    h.vt.screen.pending_wrap
                ),
                cursor
            );
            assert_eq!(h.events, callbacks);
            assert_eq!(h.vt.screen.last_printed_char, repeat);
        }
    }
}

#[test]
fn stable_v1_fragmented_feed_reports_width_placement_gap_explicitly() {
    for text in ["✈\u{fe0f}", "⌚\u{fe0e}"] {
        for size in [text.len(), 3, 1] {
            let mut h = Host::new(true);
            let mut rich = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let mut needed = 0;
            for bytes in text.as_bytes().chunks(size) {
                let report = NativeTerminal::feed_frost_graphemes(
                    &mut h, bytes, None, &mut rich, &mut scope,
                );
                assert_eq!(report.unsupported, 0);
                assert!(!report.scope_exhausted);
                needed += report.needs_placement;
            }
            assert_eq!(
                needed, 1,
                "this is an explicit gap, not a completed rich write"
            );
            assert_eq!(NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 0), None);
            assert_eq!(h.events, ["idle", "write"]);
        }
    }
}

#[test]
fn optional_frost_growth_uses_frost_wide_tail_and_full_echo_footprint() {
    use jterm_engine::{
        graphic_write::{GraphicProfile, GraphicWrite},
        native_graphemes::WriteOutcome,
    };
    for track in [false, true] {
        let mut h = Host::new(true);
        let mut ordinary = Host::new(false);
        for target in [&mut h, &mut ordinary] {
            target.vt.screen.current_flags.set_protected(true);
            target.vt.screen.grid.get_mut(0, 2).character = 'N';
            target.vt.screen.grid.get_mut(0, 3).character = 'Z';
        }
        let mut input = NativeGraphemeInput::default();
        let scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert!(matches!(
            NativeTerminal::write_frost_grapheme_in_row_growth(
                &mut h, &mut input, scope, '✈', track
            )
            .unwrap(),
            jterm_engine::native_graphemes::WriteOutcome::Scalar
        ));
        assert!(matches!(
            NativeTerminal::write_frost_grapheme_in_row_growth(
                &mut h, &mut input, scope, '\u{fe0f}', track
            )
            .unwrap(),
            WriteOutcome::Extended
        ));
        let mut write = GraphicWrite::new(
            GraphicProfile::FrostLegacy,
            &ordinary.vt.screen,
            '✈',
            true,
            track,
            |_| 2,
        );
        while let Some(effect) = write.step(&mut ordinary.vt.screen) {
            ordinary.native_effect(NativeEffect::Graphic(effect));
        }
        assert_eq!(
            h.vt.screen.grid[0].to_vec(),
            ordinary.vt.screen.grid[0].to_vec()
        );
        assert_eq!(h.vt.screen.cursor_col, ordinary.vt.screen.cursor_col);
        assert_eq!(h.vt.screen.pending_wrap, ordinary.vt.screen.pending_wrap);
        assert_eq!(h.vt.screen.last_printed_char, Some('✈'));
        assert_eq!(h.echo_columns, [0..1, 0..2]);
        assert_eq!(
            h.idle_columns,
            if track { vec![0..1, 0..2] } else { vec![] }
        );
        assert_eq!(
            NativeRichRow::live(&h.vt.screen.grid, 0, 4)
                .unwrap()
                .copy_columns(0..4, 64)
                .unwrap(),
            "✈\u{fe0f}NZ"
        );
        assert!(h.vt.screen.grid.get(0, 0).flags.protected());
        assert!(
            !h.vt.screen.grid.get(0, 1).flags.protected(),
            "Frost tail protection comes from its blank, not Ember lead"
        );
    }
}

#[test]
fn optional_growth_real_feed_is_fragment_invariant_and_archives_original_utf8() {
    for text in ["✈\u{fe0f}", "#\u{fe0f}"] {
        for size in [text.len(), 3, 1] {
            let mut h = Host::new(true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            for bytes in text.as_bytes().chunks(size) {
                assert_eq!(
                    NativeTerminal::feed_frost_graphemes_in_row_growth(
                        &mut h, bytes, None, &mut input, &mut scope
                    ),
                    Default::default()
                );
            }
            NativeTerminal::feed_frost(&mut h, b"\x1b[6n", None);
            assert_eq!(h.replies, [b"\x1b[1;3R".to_vec()]);
            assert_eq!(
                NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 0),
                Some(text)
            );
            NativeTerminal::feed_frost_graphemes_in_row_growth(
                &mut h,
                b"\r\n\r\n",
                None,
                &mut input,
                &mut scope,
            );
            assert_eq!(
                NativeRichRow::retained(&h.history[0], 4)
                    .unwrap()
                    .copy_columns(0..2, 64)
                    .unwrap(),
                text
            );
            assert!(h.history.retained_bytes() > 0);
            h.history.clear();
            assert_eq!(h.history.retained_bytes(), 0);
        }
    }
}

#[test]
fn optional_growth_fails_closed_after_idle_source_mutation_and_keeps_new_content() {
    use jterm_engine::native_graphemes::AdmissionError;
    let mut h = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert!(matches!(
        NativeTerminal::write_frost_grapheme_in_row_growth(&mut h, &mut input, scope, '✈', true)
            .unwrap(),
        jterm_engine::native_graphemes::WriteOutcome::Scalar
    ));
    h.change_during_idle = true;
    assert_eq!(
        NativeTerminal::write_frost_grapheme_in_row_growth(
            &mut h, &mut input, scope, '\u{fe0f}', true
        )
        .unwrap_err(),
        AdmissionError::StaleAnchor
    );
    assert_eq!(h.vt.screen.grid.get(0, 3).character, 'Z');
    assert!(!h.vt.screen.grid.get(0, 0).flags.wide());
    assert_eq!(h.echo_columns.as_slice(), std::slice::from_ref(&(0..1)));
    assert!(NativeTerminal::write_frost_grapheme_in_row_growth(
        &mut h, &mut input, scope, '\u{fe0f}', true
    )
    .is_err());
    assert_eq!(h.vt.screen.grid.get(0, 3).character, 'Z');
}

#[test]
fn optional_growth_leaves_edge_occupied_neighbor_and_contraction_as_typed_proposals() {
    use jterm_engine::native_graphemes::WriteOutcome;
    for case in 0..7 {
        let mut h = Host::new(true);
        let mut input = NativeGraphemeInput::default();
        let scope = NativeGraphemeInput::fresh_scope().unwrap();
        let (head, selector) = if case == 3 {
            ('⌚', '\u{fe0e}')
        } else {
            ('✈', '\u{fe0f}')
        };
        if case == 0 {
            h.vt.screen.cursor_col = 3;
        }
        if case == 1 {
            h.vt.screen.grid.get_mut(0, 1).character = 'N';
        }
        if case == 2 {
            h.vt.screen.insert_mode = true;
        }
        if case == 4 || case == 5 {
            h.vt.screen.cursor_col = if case == 4 { 0 } else { 1 };
            NativeTerminal::write_frost(&mut h, '界', false);
            h.vt.screen.cursor_col = 0;
            h.vt.screen.pending_wrap = false;
        }
        if case == 6 {
            h.vt.screen.cursor_col = 1;
            NativeTerminal::write_frost(&mut h, ' ', false);
            assert!(h.vt.screen.grid.get(0, 1).is_written_space());
            h.vt.screen.cursor_col = 0;
        }

        assert!(matches!(
            NativeTerminal::write_frost_grapheme_in_row_growth(
                &mut h, &mut input, scope, head, true
            )
            .unwrap(),
            jterm_engine::native_graphemes::WriteOutcome::Scalar
        ));
        let before = h.vt.screen.grid[0].to_vec();
        let events = h.events.clone();
        let cursor = (
            h.vt.screen.cursor_row,
            h.vt.screen.cursor_col,
            h.vt.screen.pending_wrap,
        );
        let WriteOutcome::NeedsPlacement(p) = NativeTerminal::write_frost_grapheme_in_row_growth(
            &mut h, &mut input, scope, selector, true,
        )
        .unwrap() else {
            panic!("unsupported geometry must stay a proposal")
        };
        assert_eq!(p.text(), format!("{head}{selector}"));
        assert_eq!(h.vt.screen.grid[0].to_vec(), before);
        assert_eq!(h.events, events);
        assert_eq!(
            (
                h.vt.screen.cursor_row,
                h.vt.screen.cursor_col,
                h.vt.screen.pending_wrap
            ),
            cursor
        );
    }
}

#[test]
fn optional_growth_callback_reset_cannot_restore_the_previous_owner() {
    use jterm_engine::native_graphemes::AdmissionError;
    let mut h = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert!(matches!(
        NativeTerminal::write_frost_grapheme_in_row_growth(&mut h, &mut input, scope, '✈', true)
            .unwrap(),
        jterm_engine::native_graphemes::WriteOutcome::Scalar
    ));
    h.reset_during_idle = true;
    assert_eq!(
        NativeTerminal::write_frost_grapheme_in_row_growth(
            &mut h, &mut input, scope, '\u{fe0f}', true
        )
        .unwrap_err(),
        AdmissionError::StaleAnchor
    );
    assert_eq!(h.vt.screen.grid.get(0, 0).character, ' ');
    assert_eq!(h.vt.screen.last_printed_char, None);
    assert!(NativeTerminal::write_frost_grapheme_in_row_growth(
        &mut h, &mut input, scope, '\u{fe0f}', true
    )
    .is_err());
    assert_eq!(h.vt.screen.grid.get(0, 0).character, ' ');
}

#[test]
fn optional_growth_ris_replaces_scope_and_keeps_following_fragmented_cluster() {
    for size in [100, 3, 1] {
        let mut h = Host::new(true);
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        let old = scope;
        for bytes in "✈\u{fe0f}\x1bc#\u{fe0f}".as_bytes().chunks(size) {
            assert_eq!(
                NativeTerminal::feed_frost_graphemes_in_row_growth(
                    &mut h, bytes, None, &mut input, &mut scope
                ),
                Default::default()
            );
        }
        assert_ne!(old, scope);
        assert_eq!(
            NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 0),
            Some("#\u{fe0f}")
        );
        assert_eq!(h.vt.screen.last_printed_char, Some('#'));
        assert_eq!(h.vt.screen.cursor_col, 2);
    }
}

#[test]
fn optional_growth_keeps_legacy_scalar_rep_source() {
    let mut h = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert_eq!(
        NativeTerminal::feed_frost_graphemes_in_row_growth(
            &mut h,
            "✈\u{fe0f}\x1b[b".as_bytes(),
            None,
            &mut input,
            &mut scope
        ),
        Default::default()
    );
    assert_eq!(h.vt.screen.last_printed_char, Some('✈'));
    assert_eq!(h.vt.screen.cursor_col, 3);
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 4)
            .unwrap()
            .copy_columns(0..3, 64)
            .unwrap(),
        "✈\u{fe0f}✈"
    );
    assert_eq!(h.echo_columns, [0..1, 0..2, 2..3]);
}

fn feed_growth_partition(
    host: &mut Host,
    input: &mut NativeGraphemeInput,
    scope: &mut std::num::NonZeroU64,
    text: &str,
    partition: usize,
) -> jterm_engine::native_graphemes::FeedReport {
    feed_partitioned(
        host,
        input,
        scope,
        text,
        partition,
        NativeTerminal::feed_frost_graphemes_in_row_growth,
    )
}

fn feed_partitioned(
    host: &mut Host,
    input: &mut NativeGraphemeInput,
    scope: &mut std::num::NonZeroU64,
    text: &str,
    partition: usize,
    mut feed: impl FnMut(
        &mut Host,
        &[u8],
        Option<u64>,
        &mut NativeGraphemeInput,
        &mut std::num::NonZeroU64,
    ) -> jterm_engine::native_graphemes::FeedReport,
) -> jterm_engine::native_graphemes::FeedReport {
    let pieces: Vec<&[u8]> = match partition {
        0 => vec![text.as_bytes()],
        1 => text
            .char_indices()
            .map(|(at, ch)| &text.as_bytes()[at..at + ch.len_utf8()])
            .collect(),
        _ => text.as_bytes().chunks(1).collect(),
    };
    let mut total = jterm_engine::native_graphemes::FeedReport::default();
    for piece in pieces {
        let report = feed(host, piece, None, input, scope);
        total.unsupported += report.unsupported;
        total.needs_placement += report.needs_placement;
        total.scope_exhausted |= report.scope_exhausted;
    }
    total
}

#[test]
fn mixed_short_and_long_annotations_survive_history_eviction_and_live_resize() {
    let clusters = ["👨‍👩‍👧‍👦", "👩🏽‍💻", "1️⃣", "🇨🇳"];
    let rows: Vec<_> = (0..24)
        .map(|i| {
            format!(
                "{}{}e\u{301}",
                char::from(b'A' + i),
                clusters[i as usize % 4]
            )
        })
        .collect();
    let mut text = String::new();
    for row in &rows {
        // Create several annotations and replace them before archiving.
        text.push_str("o\u{308}o\u{308}o\u{308}\r\x1b[2K");
        text.push_str(row);
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    for limit in [1024, 2048, 4096] {
        let mut expected = None;
        for partition in 0..3 {
            let budget = Arc::new(HistoryBudget::new(limit));
            let mut h = Host::new(true);
            h.history = RetainedHistory::with_process_budget(4096, budget.clone());
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let report = feed_partitioned(
                &mut h,
                &mut input,
                &mut scope,
                &text,
                partition,
                NativeTerminal::feed_frost_graphemes_reversible_with_wrap,
            );
            assert_eq!(report, Default::default());
            let kept = h.history.len();
            let charge = h.history.retained_bytes();
            assert!((1..=8).contains(&kept));
            assert!(charge > 0 && charge <= limit);
            assert_eq!(budget.usage().retained_bytes, charge);
            assert_eq!(*expected.get_or_insert((kept, charge)), (kept, charge));
            input.invalidate();
            h.vt.screen
                .resize_geometry(2, 2, 0, RawRowId::allocate_process_unique)
                .unwrap();
            for (i, original) in rows[rows.len() - kept..].iter().enumerate() {
                let retained = NativeRichRow::retained(&h.history[i], 4).unwrap();
                assert_eq!(retained.copy_columns(0..4, 64).unwrap(), *original);
                assert_eq!(retained.copy_columns(3..4, 64).unwrap(), "e\u{301}");
            }
            h.history.clear();
            assert_eq!(budget.usage().retained_bytes, 0);
        }
    }
}

#[test]
fn frost_right_margin_vs15_contracts_before_wrap_in_every_byte_partition() {
    let bytes = "⌚\u{fe0e}X".as_bytes();
    // Each bit inserts a feed boundary after that byte, including inside
    // either UTF-8 scalar. Zero is one feed, all bits set is bytewise.
    for cuts in 0..(1usize << (bytes.len() - 1)) {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        let feed = NativeTerminal::feed_frost_graphemes_reversible_with_wrap;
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
fn frost_right_margin_vs15_without_owner_permission_keeps_the_wrapped_placement() {
    for partition in 0..3 {
        let mut host = Host::new(true);
        host.permit_edge = false;
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_late_wrap(
                &mut host,
                &mut input,
                &mut owner,
                "ABC⌚\u{fe0e}X",
                partition,
            ),
            Default::default()
        );
        let screen = &host.vt.screen;
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 2));
        assert_eq!(screen.grid.get(0, 3).character, ' ');
        assert_eq!(
            NativeRichRow::live(&screen.grid, 1, 4)
                .unwrap()
                .copy_columns(0..2, 64)
                .unwrap(),
            "⌚\u{fe0e}X"
        );
        assert!(host.history.is_empty());
        NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
        assert_eq!(host.replies, [b"\x1b[2;3R".to_vec()]);
    }
}

#[test]
fn frost_right_margin_vs15_preserves_callback_edits_on_either_row() {
    for edit_source in [true, false] {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
        let feed = NativeTerminal::feed_frost_graphemes_reversible_with_wrap;
        assert_eq!(
            feed(&mut host, b"ABC", None, &mut input, &mut owner),
            Default::default()
        );
        let ids = host.vt.screen.grid.row_ids().to_vec();
        // Wrap can populate the destination before its ordinary in-row
        // checkpoint. ObserveIdle can instead edit the departed row.
        host.write_neighbor_during_wrap = !edit_source;
        host.change_during_idle = edit_source;
        assert_eq!(
            feed(
                &mut host,
                "⌚\u{fe0e}".as_bytes(),
                None,
                &mut input,
                &mut owner
            ),
            Default::default()
        );
        let screen = &host.vt.screen;
        assert_eq!(screen.grid.row_ids(), ids);
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 1));
        assert_eq!(
            screen.grid.get(0, 3).character,
            if edit_source { 'Z' } else { ' ' }
        );
        assert_eq!(
            screen.grid.get(1, 1).character,
            if edit_source { ' ' } else { 'Q' }
        );
        assert_eq!(
            NativeRichRow::live_cluster(&screen.grid, 1, 0),
            Some("⌚\u{fe0e}")
        );
        assert!(host.history.is_empty());
    }
}

#[test]
fn frost_right_margin_vs15_never_undoes_a_scroll_caused_by_the_wide_head() {
    let mut host = Host::new(true);
    host.permit_edge = true;
    let mut input = NativeGraphemeInput::default();
    let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
    let feed = NativeTerminal::feed_frost_graphemes_reversible_with_wrap;
    assert_eq!(
        feed(&mut host, b"OLD\r\nABC", None, &mut input, &mut owner),
        Default::default()
    );
    let screen = &host.vt.screen;
    assert_eq!(
        (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
        (1, 3, false)
    );
    let outgoing = screen.grid.row_id(0);
    let source = screen.grid.row_id(1);
    assert_eq!(
        feed(&mut host, "⌚".as_bytes(), None, &mut input, &mut owner),
        Default::default()
    );
    assert_eq!(host.history.len(), 1);
    let charge = host.history.retained_bytes();
    let ids = host.vt.screen.grid.row_ids().to_vec();
    assert_eq!(
        feed(
            &mut host,
            "\u{fe0e}X".as_bytes(),
            None,
            &mut input,
            &mut owner
        ),
        Default::default()
    );
    let screen = &host.vt.screen;
    assert_eq!(screen.grid.row_ids(), ids);
    assert_eq!(screen.grid.row_id(0), source);
    assert_eq!(screen.grid.get(0, 3).character, ' ');
    assert_eq!((screen.cursor_row, screen.cursor_col), (1, 2));
    assert_eq!(
        NativeRichRow::live(&screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "⌚\u{fe0e}X"
    );
    assert_eq!(host.history.len(), 1);
    assert_eq!(host.history[0].raw_row_id(), outgoing);
    assert_eq!(host.history.retained_bytes(), charge);
    assert_eq!(
        NativeRichRow::retained(&host.history[0], 4)
            .unwrap()
            .copy_columns(0..3, 64)
            .unwrap(),
        "OLD"
    );
}

#[test]
fn frost_right_margin_vs15_preserves_a_wrap_already_pending_before_the_head() {
    let mut host = Host::new(true);
    host.permit_edge = true;
    let mut input = NativeGraphemeInput::default();
    let mut owner = NativeGraphemeInput::fresh_scope().unwrap();
    let feed = NativeTerminal::feed_frost_graphemes_reversible_with_wrap;
    assert_eq!(
        feed(&mut host, b"ABCDWXYZ", None, &mut input, &mut owner),
        Default::default()
    );
    assert!(host.vt.screen.pending_wrap);
    let outgoing = host.vt.screen.grid.row_id(0);
    let retained = host.vt.screen.grid.row_id(1);
    assert_eq!(
        feed(&mut host, "⌚".as_bytes(), None, &mut input, &mut owner),
        Default::default()
    );
    assert_eq!(host.history.len(), 1);
    let ids = host.vt.screen.grid.row_ids().to_vec();
    let charge = host.history.retained_bytes();
    assert_eq!(
        feed(
            &mut host,
            "\u{fe0e}X".as_bytes(),
            None,
            &mut input,
            &mut owner
        ),
        Default::default()
    );
    let screen = &host.vt.screen;
    assert_eq!((screen.cursor_row, screen.cursor_col), (1, 2));
    assert_eq!(screen.grid.row_ids(), ids);
    assert_eq!(screen.grid.row_id(0), retained);
    assert_eq!(screen.grid.get(0, 3).character, 'Z');
    assert_eq!(host.history.len(), 1);
    assert_eq!(host.history[0].raw_row_id(), outgoing);
    assert_eq!(host.history.retained_bytes(), charge);
    assert_eq!(
        NativeRichRow::live(&screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "⌚\u{fe0e}X"
    );
}

#[test]
fn reversible_penultimate_contraction_restores_the_former_tail() {
    for wrap in [true, false] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            if !wrap {
                host.vt.protocol.modes_mut().remove(&7);
            }
            NativeTerminal::feed_frost(&mut host, b"\x1b[1;4H\x1b[31mQ\x1b[0m\x1b[1;3H", None);
            let neighbor = *host.vt.screen.grid.get(0, 3);
            let row = host.vt.screen.grid.raw_row_id(0);
            host.events.clear();
            host.idle_columns.clear();
            host.echo_columns.clear();
            host.changed_columns.clear();
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            assert_eq!(
                feed_partitioned(
                    &mut host,
                    &mut input,
                    &mut scope,
                    "☕\u{fe0e}",
                    partition,
                    NativeTerminal::feed_frost_graphemes_reversible_in_row,
                ),
                Default::default()
            );
            assert_eq!(host.vt.screen.grid.raw_row_id(0), row);
            assert_eq!(*host.vt.screen.grid.get(0, 3), neighbor);
            assert!(!host.vt.screen.grid.get(0, 2).flags.wide());
            assert_eq!(
                NativeRichRow::live(&host.vt.screen.grid, 0, 4)
                    .unwrap()
                    .copy_columns(2..4, 64)
                    .unwrap(),
                "☕\u{fe0e}Q"
            );
            assert_eq!(host.events, ["idle", "write", "idle", "write"]);
            assert_eq!(host.echo_columns, [2..4, 2..3]);
            assert_eq!(host.changed_columns.last().unwrap(), &(2..4));
            assert_eq!(host.vt.screen.last_printed_char, Some('☕'));
            assert!(!host.vt.screen.pending_wrap);
            assert!(host.history.is_empty());
            NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
            assert_eq!(host.replies, [b"\x1b[1;4R".to_vec()]);
        }
    }
}

#[test]
fn reversible_nowrap_growth_uses_only_an_unwritten_left_cell() {
    for neighbor in ["", "Q", " "] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            host.vt.protocol.modes_mut().remove(&7);
            NativeTerminal::feed_frost(
                &mut host,
                format!("\x1b[2;3H{neighbor}\x1b[2;4H").as_bytes(),
                None,
            );
            let left = *host.vt.screen.grid.get(1, 2);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let report = feed_partitioned(
                &mut host,
                &mut input,
                &mut scope,
                "✈\u{fe0f}",
                partition,
                NativeTerminal::feed_frost_graphemes_reversible_in_row,
            );
            assert_eq!(report.unsupported, 0);
            assert_eq!(report.needs_placement, usize::from(!neighbor.is_empty()));
            assert_eq!(host.vt.screen.cursor_row, 1);
            assert!(!host.vt.screen.pending_wrap);
            assert!(host.history.is_empty());
            assert_eq!(host.vt.screen.last_printed_char, Some('✈'));
            if neighbor.is_empty() {
                assert!(host.vt.screen.grid.get(1, 2).flags.wide());
                assert!(host.vt.screen.grid.get(1, 3).flags.wide_continuation());
                assert_eq!(
                    NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                        .unwrap()
                        .copy_columns(2..4, 64)
                        .unwrap(),
                    "✈\u{fe0f}"
                );
                assert!(NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                    .unwrap()
                    .copy_columns(3..4, 64)
                    .unwrap()
                    .is_empty());
                assert_eq!(host.echo_columns.last().unwrap(), &(2..4));
                NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
                assert_eq!(host.replies, [b"\x1b[2;3R".to_vec()]);
            } else {
                assert_eq!(*host.vt.screen.grid.get(1, 2), left);
                assert_eq!(host.vt.screen.grid.get(1, 3).character, '✈');
                assert_eq!(
                    NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                        .unwrap()
                        .copy_columns(3..4, 64)
                        .unwrap(),
                    "✈"
                );
            }
        }
    }
}

#[test]
fn reversible_contraction_preserves_committed_scroll_and_refuses_callback_writes() {
    let mut host = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    let feed = NativeTerminal::feed_frost_graphemes_reversible_in_row;
    assert_eq!(
        feed(
            &mut host,
            "ABCDWXYZ☕".as_bytes(),
            None,
            &mut input,
            &mut scope
        ),
        Default::default()
    );
    assert_eq!(host.history.len(), 1);
    let history_id = host.history[0].raw_row_id();
    let history_bytes = host.history.retained_bytes();
    let rows = host.vt.screen.grid.row_ids().to_vec();
    host.change_current_row_during_idle = true;
    let refused = feed(
        &mut host,
        "\u{fe0e}".as_bytes(),
        None,
        &mut input,
        &mut scope,
    );
    assert_eq!(refused.unsupported, 1);
    assert_eq!(host.vt.screen.grid.get(1, 3).character, 'Z');
    assert!(host.vt.screen.grid.get(1, 0).flags.wide());
    assert_eq!(
        NativeRichRow::live(&host.vt.screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "☕"
    );
    assert_eq!(host.history[0].raw_row_id(), history_id);
    assert_eq!(host.history.retained_bytes(), history_bytes);
    assert_eq!(host.vt.screen.grid.row_ids(), rows);
    let result = feed(
        &mut host,
        "\x1b[2;1H☕\u{fe0e}".as_bytes(),
        None,
        &mut input,
        &mut scope,
    );
    // An existing wide pair cannot be a reversible original neighbour.
    assert_eq!(result.needs_placement, 1);
    assert_eq!(host.history.len(), 1);
    assert_eq!(host.history[0].raw_row_id(), history_id);
    assert_eq!(host.history.retained_bytes(), history_bytes);
    assert_eq!(host.vt.screen.grid.row_ids(), rows);
}

#[test]
fn reversible_contraction_after_wrap_keeps_the_scrolled_owner_and_rows() {
    let mut host = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    let feed = NativeTerminal::feed_frost_graphemes_reversible_in_row;
    assert_eq!(
        feed(
            &mut host,
            "ABCDWXYZ☕".as_bytes(),
            None,
            &mut input,
            &mut scope
        ),
        Default::default()
    );
    let archived_id = host.history[0].raw_row_id();
    let archived_charge = host.history.retained_bytes();
    let ids = host.vt.screen.grid.row_ids().to_vec();
    assert_eq!(
        feed(
            &mut host,
            "\u{fe0e}X".as_bytes(),
            None,
            &mut input,
            &mut scope
        ),
        Default::default()
    );
    assert_eq!(host.history.len(), 1);
    assert_eq!(host.history[0].raw_row_id(), archived_id);
    assert_eq!(host.history.retained_bytes(), archived_charge);
    assert_eq!(host.vt.screen.grid.row_ids(), ids);
    assert_eq!(
        NativeRichRow::retained(&host.history[0], 4)
            .unwrap()
            .copy_columns(0..4, 64)
            .unwrap(),
        "ABCD"
    );
    assert_eq!(
        NativeRichRow::live(&host.vt.screen.grid, 1, 4)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "☕\u{fe0e}X"
    );
}

#[test]
fn post_wrap_growth_uses_actual_destination_at_all_three_fragment_boundaries() {
    for prefix in ["ABCD", "ABCDWXYZ"] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            assert_eq!(
                feed_growth_partition(
                    &mut host,
                    &mut input,
                    &mut scope,
                    &format!("{prefix}✈\u{fe0f}X"),
                    partition
                ),
                Default::default()
            );
            assert_eq!(
                NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                    .unwrap()
                    .copy_columns(0..3, 64)
                    .unwrap(),
                "✈\u{fe0f}X"
            );
            assert!(host.vt.screen.grid.get(1, 0).flags.wide());
            assert!(host.vt.screen.grid.get(1, 1).flags.wide_continuation());
            assert_eq!(
                host.events.iter().filter(|&&event| event == "wrap").count(),
                prefix.len() / 4
            );
            NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
            assert_eq!(host.replies, [b"\x1b[2;4R".to_vec()]);
            assert_eq!(host.history.len(), usize::from(prefix.len() == 8));
        }
    }
}

#[test]
fn post_wrap_growth_cannot_undo_completed_physical_scroll() {
    for partition in 0..3 {
        let mut host = Host::new(true);
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_growth_partition(&mut host, &mut input, &mut scope, "ABCDWXYZ✈", partition),
            Default::default()
        );
        assert_eq!(host.history.len(), 1);
        let archived_id = host.history[0].raw_row_id();
        let archived_bytes = host.history.retained_bytes();
        let row_ids = host.vt.screen.grid.row_ids().to_vec();
        let row_wraps = host.vt.screen.grid.row_wrapped.clone();
        let preceding_row = host.vt.screen.grid[0].to_vec();
        assert_eq!(
            feed_growth_partition(&mut host, &mut input, &mut scope, "\u{fe0f}X", partition),
            Default::default()
        );
        assert_eq!(host.history.len(), 1);
        assert_eq!(host.history[0].raw_row_id(), archived_id);
        assert_eq!(host.history.retained_bytes(), archived_bytes);
        assert_eq!(
            NativeRichRow::retained(&host.history[0], 4)
                .unwrap()
                .copy_columns(0..4, 64)
                .unwrap(),
            "ABCD"
        );
        assert_eq!(host.vt.screen.grid.row_ids(), row_ids);
        assert_eq!(host.vt.screen.grid.row_wrapped, row_wraps);
        assert_eq!(host.vt.screen.grid[0].to_vec(), preceding_row);
        assert_eq!(
            host.echo_columns
                .iter()
                .rev()
                .take(2)
                .cloned()
                .collect::<Vec<_>>(),
            [2..3, 0..2]
        );
    }
}

#[test]
fn post_wrap_growth_refuses_occupied_and_written_destination_neighbors() {
    for neighbor in ["Q", " ", "界"] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            NativeTerminal::feed_frost(
                &mut host,
                format!("\x1b[2;2H{neighbor}\x1b[1;1H").as_bytes(),
                None,
            );
            let existing = *host.vt.screen.grid.get(1, 1);
            if neighbor == " " {
                assert!(existing.is_written_space());
            }
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let report = feed_growth_partition(
                &mut host,
                &mut input,
                &mut scope,
                "ABCD✈\u{fe0f}",
                partition,
            );
            assert_eq!(report.unsupported, 0);
            assert_eq!(report.needs_placement, 1);
            assert_eq!(*host.vt.screen.grid.get(1, 1), existing);
            assert!(!host.vt.screen.grid.get(1, 0).flags.wide());
        }
    }
}

#[test]
fn post_wrap_and_ordinary_base_idle_keep_the_pre_idle_snapshot() {
    for wrapped in [false, true] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            if wrapped {
                assert_eq!(
                    feed_growth_partition(&mut host, &mut input, &mut scope, "ABCD", partition),
                    Default::default()
                );
            }
            host.write_neighbor_during_idle = true;
            let report =
                feed_growth_partition(&mut host, &mut input, &mut scope, "✈\u{fe0f}", partition);
            assert_eq!(report.unsupported, 1);
            assert_eq!(report.needs_placement, 0);
            let row = usize::from(wrapped);
            assert_eq!(host.vt.screen.grid.get(row, 1).character, 'Q');
            assert!(!host.vt.screen.grid.get(row, 0).flags.wide());
        }
    }
}

#[test]
fn post_wrap_callback_neighbor_is_refused_before_the_idle_write() {
    for partition in 0..3 {
        let mut host = Host::new(true);
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_growth_partition(&mut host, &mut input, &mut scope, "ABCDWXYZ", partition),
            Default::default()
        );
        host.write_neighbor_during_wrap = true;
        let report =
            feed_growth_partition(&mut host, &mut input, &mut scope, "✈\u{fe0f}", partition);
        assert_eq!(report.needs_placement, 1);
        assert_eq!(report.unsupported, 0);
        assert_eq!(host.vt.screen.grid.get(1, 1).character, 'Q');
        assert_eq!(host.history.len(), 1);
    }
}

#[test]
fn post_wrap_extension_idle_mutation_keeps_new_content_and_scroll() {
    for reset in [false, true] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            assert_eq!(
                feed_growth_partition(&mut host, &mut input, &mut scope, "ABCDWXYZ✈", partition),
                Default::default()
            );
            let archived = host.history[0].raw_row_id();
            let before = host.echo_columns.len();
            host.reset_during_idle = reset;
            host.change_current_row_during_idle = !reset;
            let report =
                feed_growth_partition(&mut host, &mut input, &mut scope, "\u{fe0f}", partition);
            assert_eq!(report.unsupported, 1);
            assert_eq!(report.needs_placement, 0);
            assert_eq!(host.echo_columns.len(), before);
            assert_eq!(host.history[0].raw_row_id(), archived);
            if reset {
                assert_eq!(host.vt.screen.last_printed_char, None);
                assert_eq!(host.vt.screen.grid.get(1, 0).character, ' ');
            } else {
                assert_eq!(host.vt.screen.grid.get(1, 3).character, 'Z');
                assert!(!host.vt.screen.grid.get(1, 0).flags.wide());
            }
        }
    }
}

#[test]
fn post_wrap_growth_without_idle_tracking_still_anchors_after_scroll() {
    use jterm_engine::native_graphemes::WriteOutcome;
    for partition in 0..3 {
        let mut host = Host::new(true);
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_growth_partition(&mut host, &mut input, &mut scope, "ABCDWXYZ", partition),
            Default::default()
        );
        let before = host.events.len();
        assert!(matches!(
            NativeTerminal::write_frost_grapheme_in_row_growth(
                &mut host, &mut input, scope, '✈', false
            )
            .unwrap(),
            WriteOutcome::Scalar
        ));
        assert!(matches!(
            NativeTerminal::write_frost_grapheme_in_row_growth(
                &mut host, &mut input, scope, '\u{fe0f}', false
            )
            .unwrap(),
            WriteOutcome::Extended
        ));
        assert_eq!(&host.events[before..], ["wrap", "write", "write"]);
        assert_eq!(host.history.len(), 1);
        assert_eq!(
            NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                .unwrap()
                .copy_columns(0..2, 64)
                .unwrap(),
            "✈\u{fe0f}"
        );
    }
}

fn feed_late_wrap(
    host: &mut Host,
    input: &mut NativeGraphemeInput,
    scope: &mut std::num::NonZeroU64,
    text: &str,
    partition: usize,
) -> jterm_engine::native_graphemes::FeedReport {
    feed_partitioned(
        host,
        input,
        scope,
        text,
        partition,
        NativeTerminal::feed_frost_graphemes_reversible_with_wrap,
    )
}

#[test]
fn late_wrap_restores_the_source_cell_before_one_native_wrap() {
    for partition in 0..3 {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        NativeTerminal::feed_frost(
            &mut host,
            b"\x1b[1;4H\x1b[31mQ\x1b[0m\x1b[2;3HZ\x1b[1;4H",
            None,
        );
        let original = *host.vt.screen.grid.get(0, 3);
        let row = host.vt.screen.grid.raw_row_id(0);
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "✈", partition),
            Default::default()
        );
        let before = host.events.len();
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "\u{fe0f}", partition),
            Default::default()
        );
        assert_eq!(&host.events[before..], ["wrap", "idle", "write", "compose"]);
        assert_eq!(host.vt.screen.grid.raw_row_id(0), row);
        assert_eq!(*host.vt.screen.grid.get(0, 3), original);
        assert_eq!(host.vt.screen.grid.get(1, 2).character, 'Z');
        assert!(host.vt.screen.grid.get(1, 0).flags.wide());
        assert!(host.vt.screen.grid.get(1, 1).flags.wide_continuation());
        assert_eq!(
            NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                .unwrap()
                .copy_columns(0..1, 64)
                .unwrap(),
            "✈\u{fe0f}"
        );
        assert!(host.history.is_empty());
        assert_eq!(host.vt.screen.last_printed_char, Some('✈'));
        NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
        assert_eq!(host.replies.as_slice(), &[b"\x1b[2;3R".to_vec()]);
    }
}

#[test]
fn late_wrap_preserves_prior_archive_and_appends_the_outgoing_row_once() {
    for partition in 0..3 {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "ABCDWXYZuvw✈", partition),
            Default::default()
        );
        assert_eq!(host.history.len(), 1);
        let first = host.history[0].raw_row_id();
        let outgoing = host.vt.screen.grid.raw_row_id(0).unwrap();
        let source = host.vt.screen.grid.raw_row_id(1).unwrap();
        let before = host.events.len();
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "\u{fe0f}X", partition),
            Default::default()
        );
        assert_eq!(
            &host.events[before..],
            ["wrap", "idle", "write", "compose", "idle", "write"]
        );
        assert_eq!(host.history.len(), 2);
        assert_eq!(host.history[0].raw_row_id(), first);
        assert_eq!(host.history[1].raw_row_id(), outgoing);
        for (index, expected) in ["ABCD", "WXYZ"].iter().enumerate() {
            assert_eq!(
                NativeRichRow::retained(&host.history[index], 4)
                    .unwrap()
                    .copy_columns(0..4, 64)
                    .unwrap(),
                *expected
            );
        }
        assert_eq!(host.vt.screen.grid.raw_row_id(0), Some(source));
        assert_eq!(host.vt.screen.grid.get(0, 3).character, ' ');
        assert_eq!(
            NativeRichRow::live(&host.vt.screen.grid, 1, 4)
                .unwrap()
                .copy_columns(0..3, 64)
                .unwrap(),
            "✈\u{fe0f}X"
        );
        NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
        assert_eq!(host.replies.as_slice(), &[b"\x1b[2;4R".to_vec()]);
    }
}

#[test]
fn late_wrap_keeps_growing_graphemes_and_continuations() {
    for (base, continuation, expected) in [
        ("🇨", "🇳", "🇨🇳"),
        ("#", "\u{fe0f}\u{20e3}", "#\u{fe0f}\u{20e3}"),
        ("☝", "🏻", "☝🏻"),
        ("🏳", "\u{200d}🌈", "🏳\u{200d}🌈"),
        ("क", "्\u{200d}ष", "क्\u{200d}ष"),
    ] {
        for partition in 0..3 {
            let mut host = Host::new(true);
            host.permit_edge = true;
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let text = format!("ABC{base}");
            assert_eq!(
                feed_late_wrap(&mut host, &mut input, &mut scope, &text, partition),
                Default::default()
            );
            let before = host.events.len();
            assert_eq!(
                feed_late_wrap(&mut host, &mut input, &mut scope, continuation, partition),
                Default::default()
            );
            assert_eq!(
                host.events[before..]
                    .iter()
                    .filter(|&&e| e == "wrap")
                    .count(),
                1
            );
            let live = NativeRichRow::live(&host.vt.screen.grid, 1, 4).unwrap();
            let span = live.graphemes().next().unwrap();
            assert_eq!(
                (span.column, span.cells.len(), span.text()),
                (0, 2, expected)
            );
            assert_eq!(live.copy_columns(0..2, 64).unwrap(), expected);
            assert_eq!(live.copy_columns(1..2, 64).unwrap(), "");
            assert_eq!(host.vt.screen.grid.get(0, 3).character, ' ');
            NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
            assert_eq!(host.replies.as_slice(), &[b"\x1b[2;3R".to_vec()]);
        }
    }
}

#[test]
fn late_wrap_on_one_row_archives_the_restored_source_without_a_rewind() {
    let mut host = Host::with_rows(true, 1);
    host.permit_edge = true;
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    let old = host.vt.screen.grid.raw_row_id(0).unwrap();
    assert_eq!(
        feed_late_wrap(&mut host, &mut input, &mut scope, "ABC✈\u{fe0f}", 2),
        Default::default()
    );
    assert_eq!(host.history.len(), 1);
    assert_eq!(host.history[0].raw_row_id(), old);
    assert!(host.history[0].is_wrapped);
    assert_ne!(host.vt.screen.grid.raw_row_id(0), Some(old));
    assert_eq!(host.history[0].decompress()[3].character, ' ');
    assert_eq!(
        NativeRichRow::retained(&host.history[0], 4)
            .unwrap()
            .copy_columns(0..3, 64)
            .unwrap(),
        "ABC"
    );
    let live = NativeRichRow::live(&host.vt.screen.grid, 0, 4).unwrap();
    assert_eq!(live.copy_columns(0..2, 64).unwrap(), "✈\u{fe0f}");
    assert_eq!(live.copy_columns(1..2, 64).unwrap(), "");
    NativeTerminal::feed_frost(&mut host, b"\x1b[6n", None);
    assert_eq!(host.replies.as_slice(), &[b"\x1b[1;3R".to_vec()]);
}

#[test]
fn late_wrap_requires_source_owner_admission_before_and_after_the_base() {
    for (before, after) in [(false, true), (true, false)] {
        let mut host = Host::new(true);
        host.permit_edge = before;
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "ABC✈", 1),
            Default::default()
        );
        host.permit_edge = after;
        let event_count = host.events.len();
        let report = feed_late_wrap(&mut host, &mut input, &mut scope, "\u{fe0f}", 2);
        assert_eq!((report.needs_placement, report.unsupported), (1, 0));
        assert_eq!(host.events.len(), event_count);
        assert_eq!(host.vt.screen.grid.get(0, 3).character, '✈');
        assert!(host.history.is_empty());
    }
}

#[test]
fn late_wrap_refuses_occupied_destination_and_independent_source_changes() {
    for change_source in [false, true] {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        if !change_source {
            NativeTerminal::feed_frost(&mut host, b"\x1b[2;2HQ\x1b[1;1H", None);
        }
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "ABC✈", 0),
            Default::default()
        );
        if change_source {
            host.vt.screen.grid.get_mut(0, 0).character = 'Z';
        }
        let event_count = host.events.len();
        let report = feed_late_wrap(&mut host, &mut input, &mut scope, "\u{fe0f}", 0);
        assert_eq!(report.unsupported, usize::from(change_source));
        assert_eq!(report.needs_placement, usize::from(!change_source));
        assert_eq!(host.events.len(), event_count);
        assert_eq!(host.vt.screen.grid.get(0, 3).character, '✈');
        let (row, col, expected) = if change_source {
            (0, 0, 'Z')
        } else {
            (1, 1, 'Q')
        };
        assert_eq!(host.vt.screen.grid.get(row, col).character, expected);
    }
}

#[test]
fn committed_frost_wrap_keeps_history_on_callback_contract_violation() {
    for during_idle in [false, true] {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed_late_wrap(&mut host, &mut input, &mut scope, "ABCDWXYZuvw✈", 0),
            Default::default()
        );
        let archived = host.history[0].raw_row_id();
        let outgoing = host.vt.screen.grid.raw_row_id(0).unwrap();
        host.write_neighbor_during_wrap = !during_idle;
        host.write_neighbor_during_idle = during_idle;
        let before = host.events.len();
        let report = feed_late_wrap(&mut host, &mut input, &mut scope, "\u{fe0f}", 2);
        assert_eq!((report.needs_placement, report.unsupported), (0, 1));
        let expected = if during_idle {
            &["wrap", "idle"][..]
        } else {
            &["wrap"][..]
        };
        assert_eq!(&host.events[before..], expected);
        assert_eq!(host.history.len(), 2);
        assert_eq!(host.history[0].raw_row_id(), archived);
        assert_eq!(host.history[1].raw_row_id(), outgoing);
        assert_eq!(host.vt.screen.grid.get(1, 1).character, 'Q');
        assert!(!host.vt.screen.grid.get(1, 0).flags.wide());
    }
}

#[test]
fn a_scroll_control_retires_the_last_column_source() {
    let mut host = Host::with_rows(true, 1);
    host.permit_edge = true;
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert_eq!(
        feed_late_wrap(&mut host, &mut input, &mut scope, "ABC✈\n", 2),
        Default::default()
    );
    assert_eq!(host.history.len(), 1);
    let committed = host.history[0].raw_row_id();
    let callbacks = host.events.len();
    let report = feed_late_wrap(&mut host, &mut input, &mut scope, "\u{fe0f}", 2);
    assert_eq!((report.needs_placement, report.unsupported), (0, 1));
    assert_eq!(host.events.len(), callbacks);
    assert_eq!(host.history.len(), 1);
    assert_eq!(host.history[0].raw_row_id(), committed);
    assert_eq!(
        NativeRichRow::retained(&host.history[0], 4)
            .unwrap()
            .copy_columns(0..4, 64)
            .unwrap(),
        "ABC✈"
    );
}

#[test]
fn passive_observers_match_checked_callbacks_through_width_changes_and_history() {
    fn assert_same(a: &Host, b: &Host) {
        assert_eq!(a.events, b.events);
        assert_eq!(a.idle_columns, b.idle_columns);
        assert_eq!(a.echo_columns, b.echo_columns);
        assert_eq!(a.changed_columns, b.changed_columns);
        assert_eq!(a.replies, b.replies);
        assert_eq!(a.history.len(), b.history.len());
        assert_eq!(a.history.retained_bytes(), b.history.retained_bytes());
        for i in 0..a.history.len() {
            let line = |host: &Host| {
                NativeRichRow::retained(&host.history[i], 4)
                    .unwrap()
                    .copy_columns(0..4, 128)
                    .unwrap()
            };
            assert_eq!(line(a), line(b));
            assert_eq!(a.history[i].decompress(), b.history[i].decompress());
        }
        let (a, b) = (&a.vt.screen, &b.vt.screen);
        assert_eq!(a.cursor_row, b.cursor_row);
        assert_eq!(a.cursor_col, b.cursor_col);
        assert_eq!(a.pending_wrap, b.pending_wrap);
        assert_eq!(a.last_printed_char, b.last_printed_char);
        for row in 0..a.grid.rows() {
            let line = |s: &ScreenState| {
                NativeRichRow::live(&s.grid, row, 4)
                    .unwrap()
                    .copy_columns(0..4, 128)
                    .unwrap()
            };
            assert_eq!(line(a), line(b));
            assert_eq!(a.grid[row], b.grid[row]);
            assert_eq!(a.grid.row_wrapped[row], b.grid.row_wrapped[row]);
        }
    }

    for fixture in [
        " #\u{fe0f}\u{20e3} \r\n\x1b[?7l\x1b[2;4H1\u{fe0f}\u{20e3}\x1b[?7h\x1b[6n",
        "ABC⌚\u{fe0e}X\r\n123\u{fe0f}\u{20e3}Z\r\n新e\u{301}\x1b[6n",
        "\x1b[31m❤\u{fe0f}⌚\u{fe0e}\x1b[0m\r\n123❤\u{fe0f}X\x1b[6n",
        "1234\r\nABC⌚\u{fe0e}Z\x1b[?7l\r123❤\u{fe0f}\x1b[?7h!",
        "👩🏽‍💻\x1b[4h⌚\u{fe0e}\x1b[4l\r\n👨‍👩‍👧‍👦!",
        "x\x1b[?1049h⌚\u{fe0e}x\x1b[?1049l\x1b[6n\r\nA❤\u{fe0f}",
    ] {
        let bytes = fixture.as_bytes();
        for permit in [false, true] {
            for cut in 0..=bytes.len() {
                let (mut a, mut b) = (Host::new(true), Host::new(true));
                a.permit_edge = permit;
                b.permit_edge = permit;
                let (mut ai, mut bi) = (
                    NativeGraphemeInput::default(),
                    NativeGraphemeInput::default(),
                );
                let mut sa = NativeGraphemeInput::fresh_scope().unwrap();
                let mut sb = NativeGraphemeInput::fresh_scope().unwrap();
                for chunk in [&bytes[..cut], &bytes[cut..], b"\r\nZ\r\nY\r\nX"] {
                    let expected = NativeTerminal::feed_frost_graphemes_reversible_with_wrap(
                        &mut a, chunk, None, &mut ai, &mut sa,
                    );
                    let actual = NativeTerminal::feed_frost_graphemes_with_passive_observers(
                        &mut b, chunk, None, &mut bi, &mut sb,
                    );
                    assert_eq!(actual, expected, "{fixture:?} at {cut}");
                    assert_same(&a, &b);
                }
            }
        }
    }
}

#[test]
fn passive_width_replay_still_checks_sources_across_feeds() {
    let feed = NativeTerminal::feed_frost_graphemes_with_passive_observers;
    // In-row growth owns the neighbor. Late wrap guards the entire source.
    for (head, changed) in [("#", 1), ("ABC#", 0)] {
        let mut host = Host::new(true);
        host.permit_edge = true;
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        assert_eq!(
            feed(&mut host, head.as_bytes(), None, &mut input, &mut scope),
            Default::default()
        );
        host.vt.screen.grid.get_mut(0, changed).character = 'Z';
        let before = host.events.len();
        let report = feed(
            &mut host,
            "\u{fe0f}".as_bytes(),
            None,
            &mut input,
            &mut scope,
        );
        assert_eq!((report.unsupported, report.needs_placement), (1, 0));
        assert_eq!(host.events.len(), before);
        assert_eq!(host.vt.screen.grid.get(0, changed).character, 'Z');
        assert!(!host.vt.screen.grid.get(0, head.len() - 1).flags.wide());
    }
}

fn mutate_during_width_replay(passive: bool) {
    let feed = if passive {
        NativeTerminal::feed_frost_graphemes_with_passive_observers::<Host>
    } else {
        NativeTerminal::feed_frost_graphemes_reversible_with_wrap::<Host>
    };
    let mut host = Host::new(true);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert_eq!(
        feed(&mut host, b"#", None, &mut input, &mut scope),
        Default::default()
    );
    // Arm the observer only for VS16. The last cell is outside the two
    // columns that the retained growth checkpoint independently protects.
    host.change_current_row_during_idle = true;
    let report = feed(
        &mut host,
        "\u{fe0f}".as_bytes(),
        None,
        &mut input,
        &mut scope,
    );
    assert_eq!((report.unsupported, report.needs_placement), (1, 0));
    assert_eq!(host.events, ["idle", "write", "idle"]);
    assert_eq!(host.vt.screen.grid.get(0, 3).character, 'Z');
    assert!(!host.vt.screen.grid.get(0, 0).flags.wide());
}

#[test]
fn checked_width_replay_rejects_unrelated_idle_edit() {
    mutate_during_width_replay(false);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "passive Frost observer modified the print row")]
fn passive_width_replay_audits_unrelated_idle_edit() {
    mutate_during_width_replay(true);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "passive Frost observer modified the print row")]
fn passive_observer_contract_detects_unrelated_row_edits() {
    let mut host = Host::new(true);
    host.change_current_row_during_idle = true;
    NativeTerminal::feed_frost_graphemes_with_passive_observers(
        &mut host,
        b"1",
        None,
        &mut NativeGraphemeInput::default(),
        &mut NativeGraphemeInput::fresh_scope().unwrap(),
    );
}
