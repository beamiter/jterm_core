//! Exercise both native VT feed profiles with fixed-width text and CUP.
//! This headless host observes callbacks but has no GUI, PTY or history.
use jterm_engine::{
    ember_csi::{EmberCsiEffect, EmberCsiHost},
    frost_csi::{FrostCsiEffect, FrostCsiHost},
    grid::TerminalGrid,
    native_graphemes::{FeedReport, NativeGraphemeInput},
    native_terminal::{NativeEffect, NativeProfile, NativeTerminal, NativeTerminalHost},
    parser::{Parser, ParserLimits, ParserProfile, PendingKind},
    protocol_state::ProtocolState,
    screen::ScreenState,
    RawRowId,
};
use std::{hint::black_box, time::Instant};

pub(crate) struct Host {
    pub(crate) vt: NativeTerminal,
    next: u64,
}

impl NativeTerminalHost for Host {
    fn native_terminal(&mut self) -> &mut NativeTerminal {
        &mut self.vt
    }
    fn native_effect(&mut self, event: NativeEffect<'_>) {
        black_box(event);
    }
}

// The only non-ASCII characters in the generated input are wide Han.
fn width(ch: char) -> usize {
    if ch.is_ascii() {
        1
    } else {
        2
    }
}

impl EmberCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState, &mut u64) {
        (&mut self.vt.screen, &mut self.vt.protocol, &mut self.next)
    }
    fn csi_effect(&mut self, event: EmberCsiEffect<'_>) {
        black_box(event);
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
        width(ch)
    }
    fn allocate_row_id(_: &mut u64) -> RawRowId {
        panic!("unexpected scroll")
    }
}

impl FrostCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState) {
        (&mut self.vt.screen, &mut self.vt.protocol)
    }
    fn csi_effect(&mut self, event: FrostCsiEffect<'_>) {
        black_box(event);
    }
    fn allow_alt_archive(&self) -> bool {
        false
    }
    fn background_is_dark(&self) -> bool {
        true
    }
    fn graphic_width(ch: char) -> usize {
        width(ch)
    }
}

pub(crate) const ROWS: usize = 40;
pub(crate) const COLS: usize = 120;

pub(crate) fn host(profile: NativeProfile) -> Host {
    let grid = || TerminalGrid::with_row_ids(ROWS, COLS, RawRowId::allocate_process_unique);
    let screen = ScreenState::with_grids(grid(), grid());
    let parser = Parser::with_bounded_profile(
        ParserLimits {
            pending_bytes: 4096,
            kitty_recovery_bytes: 1024,
        },
        match profile {
            NativeProfile::Ember => ParserProfile::EmberV1,
            NativeProfile::FrostLegacy => ParserProfile::FrostLegacyV1,
        },
    )
    .unwrap();
    Host {
        vt: NativeTerminal::adopt(profile, screen, ProtocolState::default(), parser),
        next: 1,
    }
}

fn replay(
    profile: NativeProfile,
    rich: bool,
    data: &[u8],
    repeats: usize,
    expected: &[String],
) -> u128 {
    let mut host = host(profile);
    let mut input = NativeGraphemeInput::default();
    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
    let start = Instant::now();
    for _ in 0..repeats {
        for chunk in data.chunks(4096) {
            if rich {
                let report = match profile {
                    NativeProfile::Ember => NativeTerminal::feed_ember_graphemes(
                        &mut host, chunk, None, &mut input, &mut scope,
                    ),
                    NativeProfile::FrostLegacy => NativeTerminal::feed_frost_graphemes(
                        &mut host, chunk, None, &mut input, &mut scope,
                    ),
                };
                assert_eq!(report, FeedReport::default());
            } else {
                match profile {
                    NativeProfile::Ember => NativeTerminal::feed_ember(&mut host, chunk, None),
                    NativeProfile::FrostLegacy => {
                        NativeTerminal::feed_frost(&mut host, chunk, None)
                    }
                }
            }
        }
    }
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(host.vt.parser.pending_kind(), PendingKind::None);
    assert_eq!(host.vt.parser.rejected_count(), 0);
    let screen = &host.vt.screen;
    for (row, line) in expected.iter().enumerate() {
        let mut column = 0;
        for ch in line.chars() {
            let cell = screen.grid.get(row, column);
            assert_eq!(cell.character, ch);
            assert_eq!(cell.flags.wide(), width(ch) == 2);
            assert!(!cell.flags.wide_continuation());
            if width(ch) == 2 {
                assert!(screen.grid.get(row, column + 1).flags.wide_continuation());
            }
            column += width(ch);
        }
        assert!(screen.grid[row][column..]
            .iter()
            .all(|c| c.character == ' '));
        if row + 1 == ROWS {
            assert_eq!(
                (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
                (row, column, false)
            );
        }
    }
    elapsed
}

fn main() {
    let mut args = std::env::args().skip(1);
    let trial = args.next().expect("trial number");
    // A separate default-only run can use larger inputs without mixing
    // long per-scalar grapheme trials into the short bulk ASCII timings.
    let ordinary_only = match args.next().as_deref() {
        None => false,
        Some("--ordinary-only") => true,
        _ => panic!("expected --ordinary-only"),
    };
    let mib = if ordinary_only { 8 } else { 1 };
    for (name, field) in [
        ("ascii", "stage ready "),
        ("mixed", "进度 done "),
        ("han", "终端屏幕刷新"),
    ] {
        let mut data = String::new();
        let mut expected = vec![String::new(); ROWS];
        for frame in 0..8 {
            for (i, line) in expected.iter_mut().enumerate() {
                *line = format!("job {i:02}/{frame} {}", field.repeat(7));
                data.push_str(&format!("\x1b[{};1H{line}", i + 1));
            }
        }
        let repeats = (mib * 1024usize * 1024).div_ceil(data.len());
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            for rich in [false, true] {
                if rich && ordinary_only {
                    continue;
                }
                replay(profile, rich, data.as_bytes(), 1, &expected);
                let ns = replay(profile, rich, data.as_bytes(), repeats, &expected);
                println!(
                    "{trial},{profile:?},{rich},{name},{},{ns}",
                    data.len() * repeats
                );
            }
        }
    }
}
