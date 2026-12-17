//! Compare changing status lines addressed with either ESC 7 / ESC 8
//! or two cursor positions. Measures dispatch and mutation without a PTY.
#[allow(dead_code)]
#[path = "native-redraw.rs"]
mod native_redraw;

use jterm_engine::{
    grid::TerminalGrid,
    native_terminal::{NativeProfile, NativeTerminal},
    parser::{Parser, ParserLimits, ParserProfile, PendingKind},
};
use native_redraw::{COLS, ROWS};
use std::{hint::black_box, time::Instant};

const REPEATS: usize = 4000;

fn data(saved: bool) -> Vec<u8> {
    let mut data = String::new();
    for i in 0..128 {
        if saved {
            data.push_str("\x1b7");
        }
        data.push_str(&format!("\x1b[2;1Hstatus {i:03} ready"));
        data.push_str(if saved { "\x1b8" } else { "\x1b[1;1H" });
    }
    data.into_bytes()
}

fn check(grid: &TerminalGrid) {
    let row: String = grid[1].iter().map(|c| c.character).collect();
    assert_eq!(row.trim_end(), "status 127 ready");
    assert!(grid[0].iter().all(|c| c.character == ' '));
}

fn native(profile: NativeProfile, data: &[u8], repeats: usize) -> u128 {
    let mut host = native_redraw::host(profile);
    let start = Instant::now();
    for _ in 0..repeats {
        for chunk in data.chunks(4096) {
            match profile {
                NativeProfile::Ember => {
                    NativeTerminal::feed_ember(&mut host, black_box(chunk), None)
                }
                NativeProfile::FrostLegacy => {
                    NativeTerminal::feed_frost(&mut host, black_box(chunk), None)
                }
            }
        }
    }
    let elapsed = start.elapsed().as_nanos();
    check(&host.vt.screen.grid);
    assert_eq!(
        (
            host.vt.screen.cursor_row,
            host.vt.screen.cursor_col,
            host.vt.screen.pending_wrap
        ),
        (0, 0, false)
    );
    assert_eq!(host.vt.parser.pending_kind(), PendingKind::None);
    assert_eq!(host.vt.parser.rejected_count(), 0);
    elapsed
}

fn hosted(data: &[u8], repeats: usize) -> u128 {
    let mut terminal = jterm_engine::terminal::Terminal::new(ROWS, COLS).unwrap();
    let start = Instant::now();
    for _ in 0..repeats {
        for chunk in data.chunks(4096) {
            terminal.feed(black_box(chunk)).unwrap();
        }
    }
    let elapsed = start.elapsed().as_nanos();
    let frame = terminal.frame().unwrap();
    let row: String = frame.rows()[1].cells.iter().map(|c| c.character).collect();
    assert_eq!(row.trim_end(), "status 127 ready");
    assert_eq!(frame.cursor().paint_position(), (0, 0));
    assert!(!frame.cursor().pending_wrap);
    elapsed
}

fn scanner(profile: ParserProfile, data: &[u8], repeats: usize) -> u128 {
    let mut parser = Parser::with_bounded_profile(
        ParserLimits {
            pending_bytes: 4096,
            kitty_recovery_bytes: 1024,
        },
        profile,
    )
    .unwrap();
    parser.set_ascii_batching(true);
    let start = Instant::now();
    let mut events = 0;
    for _ in 0..repeats {
        for chunk in data.chunks(4096) {
            parser.begin_feed();
            let mut offset = 0;
            while offset < chunk.len() {
                let step = parser.next(black_box(&chunk[offset..]));
                assert!(step.consumed != 0 || step.event.is_some());
                offset += step.consumed;
                if let Some(event) = step.event {
                    black_box(event);
                    events += 1;
                }
            }
        }
    }
    let elapsed = start.elapsed().as_nanos();
    let commands = if data.starts_with(b"\x1b7") { 4 } else { 3 };
    assert_eq!(events, repeats * 128 * commands);
    assert_eq!(parser.pending_kind(), PendingKind::None);
    assert_eq!(parser.rejected_count(), 0);
    elapsed
}

fn main() {
    let sample = std::env::args().nth(1).unwrap_or_else(|| "0".into());
    for saved in [true, false] {
        let data = data(saved);
        let mode = if saved {
            "save_restore"
        } else {
            "position_control"
        };
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            native(profile, &data, 1);
            let ns = native(profile, &data, REPEATS);
            println!(
                "{sample},native,{profile:?},{mode},{},{ns}",
                data.len() * REPEATS
            );
        }
        hosted(&data, 1);
        let ns = hosted(&data, REPEATS);
        println!(
            "{sample},hosted,Hosted,{mode},{},{ns}",
            data.len() * REPEATS
        );
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            scanner(profile, &data, 1);
            let ns = scanner(profile, &data, REPEATS);
            println!(
                "{sample},scanner,{profile:?},{mode},{},{ns}",
                data.len() * REPEATS
            );
        }
    }
}
