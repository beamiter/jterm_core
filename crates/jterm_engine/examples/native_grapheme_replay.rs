//! Replay native grapheme feeds with and without the host's text batching
//! capability. Linux, no GUI or retained scrollback. Verify after each pair.
#[path = "support/operation_clock.rs"]
mod operation_clock;

use jterm_engine::{
    ascii_write::NativeAsciiStep,
    ember_csi::{EmberCsiEffect, EmberCsiHost},
    frost_controls::FrostStateEffect,
    frost_csi::{FrostCsiEffect, FrostCsiHost},
    graphic_write::GraphicStep,
    native_graphemes::{AdmissionError, FeedReport, NativeGraphemeInput},
    parser::{Parser, ParserLimits, ParserProfile},
    protocol_state::ProtocolState,
    screen::{ScreenState, VerticalMotion},
    vt_state::{FrostEdgeGrowth, NativeEffect, NativeProfile, NativeTerminalHost, VtState},
    RawRowId,
};
use operation_clock::OperationClock;
use std::hint::black_box;
use unicode_width::UnicodeWidthChar;

const ROWS: usize = 48;
const COLS: usize = 160;

struct Host {
    vt: VtState,
    profile: NativeProfile,
    next_id: u64,
    batch: bool,
    rows_moved: usize,
}

impl Host {
    fn new(profile: NativeProfile, batch: bool) -> Self {
        let (mut screen, parser) = match profile {
            NativeProfile::Ember => (ScreenState::new(ROWS, COLS), ParserProfile::EmberV1),
            NativeProfile::FrostLegacy => (
                ScreenState::new_frost_legacy(ROWS, COLS),
                ParserProfile::FrostLegacyV1,
            ),
        };
        for id in screen.grid.row_ids_mut() {
            *id = RawRowId::allocate_process_unique();
        }
        let parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 4096,
                kitty_recovery_bytes: 1024,
            },
            parser,
        )
        .unwrap();
        let mut vt = VtState::adopt(profile, screen, ProtocolState::default(), parser);
        vt.protocol.modes_mut().insert(7);
        Self {
            vt,
            profile,
            next_id: 1,
            batch,
            rows_moved: 0,
        }
    }

    fn advance(&mut self, motion: VerticalMotion) {
        self.rows_moved += 1;
        let s = &mut self.vt.screen;
        if self.profile == NativeProfile::Ember {
            s.vertical_motion(motion, false, RawRowId::allocate_process_unique);
        } else if let Some(direction) = s.frost_legacy_vertical_cursor_motion(motion) {
            s.scroll_region_one(
                direction,
                s.scroll_region_top,
                s.scroll_region_bottom,
                false,
                RawRowId::allocate_process_unique,
            );
        }
    }
}

impl NativeTerminalHost for Host {
    fn native_terminal(&mut self) -> &mut VtState {
        &mut self.vt
    }
    fn permits_grapheme_ascii_batch(&self) -> bool {
        self.batch
    }
    fn permits_grapheme_han_prefix(&self) -> bool {
        self.batch
    }
    fn permits_frost_edge_growth(&self, _: RawRowId) -> bool {
        true
    }
    fn commit_frost_edge_growth(
        &mut self,
        growth: FrostEdgeGrowth<'_>,
    ) -> Result<bool, AdmissionError> {
        growth.commit(self)
    }
    fn native_effect(&mut self, effect: NativeEffect<'_>) {
        match black_box(effect) {
            NativeEffect::Graphic(GraphicStep::Wrap)
            | NativeEffect::Ascii(NativeAsciiStep::Wrap) => self.advance(VerticalMotion::Wrap),
            NativeEffect::Vertical(motion)
            | NativeEffect::FrostState(FrostStateEffect::Vertical(motion)) => self.advance(motion),
            _ => {}
        }
    }
}

impl EmberCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState, &mut u64) {
        (
            &mut self.vt.screen,
            &mut self.vt.protocol,
            &mut self.next_id,
        )
    }
    fn csi_effect(&mut self, effect: EmberCsiEffect<'_>) {
        black_box(effect);
    }
    fn focused(&self) -> bool {
        false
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

impl FrostCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState) {
        (&mut self.vt.screen, &mut self.vt.protocol)
    }
    fn csi_effect(&mut self, effect: FrostCsiEffect<'_>) {
        black_box(effect);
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

fn replay(profile: NativeProfile, batch: bool, input: &[u8], chunk: usize) -> (Host, u128, u64) {
    let feed = match profile {
        NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
        NativeProfile::FrostLegacy => VtState::feed_frost_graphemes_reversible_with_wrap::<Host>,
    };
    let mut host = Host::new(profile, batch);
    let mut rich = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    let clock = OperationClock::start();
    for bytes in input.chunks(chunk) {
        assert_eq!(
            feed(&mut host, black_box(bytes), None, &mut rich, &mut scope),
            FeedReport::default()
        );
    }
    let (wall, cpu) = clock.finish();
    (host, wall, cpu)
}

fn main() {
    let smoke = std::env::args().any(|arg| arg == "--smoke");
    let (lines, samples) = if smoke { (128, 2) } else { (4096, 12) };
    // Same ten SGR bars and searchable suffix as native-pty-burst-smoke.py.
    let mut color = String::new();
    for i in 0..128 {
        color.push_str("\x1b[38;2;241;88;200m>>");
        for bit in 0..10 {
            let rgb = if i & (1 << bit) != 0 {
                "50;200;230"
            } else {
                "240;190;40"
            };
            color.push_str(&format!("\x1b[38;2;{rgb}m|"));
        }
        color.push_str("\x1b[0m output load sample 0123456789 /tmp/probe.rs:42:11\r\n");
    }
    let color = color.repeat(lines / 128);
    // Keep this equal to the raw PTY driver's wide workload, including its
    // path suffix, keycap, ZWJ cluster and decomposed final accent.
    let mut wide_log = String::new();
    let mut varied_han = String::new();
    for i in 0..128 {
        wide_log.push_str(&format!("{i:04} 编译项目 ./src/路径/测试-{i:03}.rs:42:11 "));
        wide_log.push_str(
            "检查本地缓存与单元测试 已完成任务 1\u{fe0f}\u{20e3} 👩🏽\u{200d}💻 e\u{301}\r\n",
        );
        for col in 0..24 {
            varied_han.push(char::from_u32(0x4e00 + i * 24 + col).unwrap());
        }
        varied_han.push_str("\r\n");
    }
    println!("profile,fixture,sample,batch,chunk,input_bytes,rows_moved,nanoseconds,thread_cpu_ns");
    for (name, data, chunk) in [
        (
            "plain",
            "2026-12-27 21:00:00 INFO progress complete healthy operation\r\n".repeat(lines),
            65536,
        ),
        ("color", color.clone(), 65536),
        ("split", color, 7),
        (
            "wrapped",
            format!("{}\r\n", "0123456789".repeat(34)).repeat(lines),
            65536,
        ),
        ("wide", "宽字符和长句子𠀀这是日志\r\n".repeat(lines), 65536),
        ("han", varied_han.repeat(lines / 128), 65536),
        ("wide-log", wide_log.repeat(lines / 128), 65536),
        (
            "path",
            "编译项目 ./src/modules/tests/tool-007.rs:42:11 finished 234 tests in 0.241 seconds [OK]\r\n".repeat(lines),
            65536,
        ),
        (
            "mixed",
            "e\u{301} and plain text 5\u{fe0f}\u{20e3} plus 👋🏾 tail\r\n".repeat(lines),
            65536,
        ),
        (
            "edge",
            format!("{}1\u{fe0f}\u{20e3}\r\n", "a".repeat(COLS - 1)).repeat(lines),
            65536,
        ),
    ] {
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            for sample in 0..samples {
                let run = |batch| {
                    let (host, wall, cpu) = replay(profile, batch, data.as_bytes(), chunk);
                    println!(
                        "{profile:?},{name},{sample},{batch},{chunk},{},{},{wall},{cpu}",
                        data.len(),
                        host.rows_moved
                    );
                    host
                };
                let (a, b) = (run(sample % 2 == 0), run(sample % 2 != 0));
                assert!(a.rows_moved >= lines);
                assert_eq!(a.rows_moved, b.rows_moved);
                let (a, b) = (&a.vt.screen, &b.vt.screen);
                assert_eq!(a.grid.to_vec(), b.grid.to_vec());
                assert_eq!(a.grid.row_wrapped, b.grid.row_wrapped);
                assert_eq!(
                    (
                        a.cursor_row,
                        a.cursor_col,
                        a.pending_wrap,
                        a.last_printed_char
                    ),
                    (
                        b.cursor_row,
                        b.cursor_col,
                        b.pending_wrap,
                        b.last_printed_char
                    )
                );
            }
        }
    }
}
