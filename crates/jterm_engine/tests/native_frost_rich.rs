use jterm_engine::{
    frost_controls::FrostStateEffect,
    frost_csi::{FrostCsiEffect, FrostCsiHost},
    graphic_write::GraphicStep,
    native_graphemes::NativeGraphemeInput,
    native_rich_text::NativeRichRow,
    native_terminal::{NativeEffect, NativeProfile, NativeTerminal, NativeTerminalHost},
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
}
impl Host {
    fn new(rich: bool) -> Self {
        let mut protocol = ProtocolState::default();
        protocol.modes_mut().insert(7);
        Self {
            vt: NativeTerminal::adopt(
                NativeProfile::FrostLegacy,
                ScreenState::with_grids(
                    TerminalGrid::with_row_ids(2, 4, RawRowId::allocate_process_unique),
                    TerminalGrid::with_row_ids(2, 4, RawRowId::allocate_process_unique),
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
    fn native_effect(&mut self, e: NativeEffect<'_>) {
        match e {
            NativeEffect::Graphic(GraphicStep::Wrap) => {
                self.events.push("wrap");
                self.vertical(VerticalMotion::Wrap)
            }
            NativeEffect::Graphic(GraphicStep::ObserveIdle { .. }) => self.events.push("idle"),
            NativeEffect::Graphic(GraphicStep::Written { .. }) => self.events.push("write"),
            NativeEffect::Graphic(GraphicStep::Composed(_)) => self.events.push("compose"),
            NativeEffect::FrostState(FrostStateEffect::Vertical(m)) => self.vertical(m),
            _ => {}
        }
    }
}
impl FrostCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState) {
        (&mut self.vt.screen, &mut self.vt.protocol)
    }
    fn csi_effect(&mut self, _: FrostCsiEffect<'_>) {}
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
