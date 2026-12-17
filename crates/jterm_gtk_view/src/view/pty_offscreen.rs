//! Real runtime worker and PTY response followed by an unmapped GPU readback.
use super::offscreen::{hidden_renderer, render_readback};
use super::*;
use crate::runtime_shell::{RuntimeShell, ViewportPoll};
use crate::viewport::ViewportRequest;
use futures_channel::mpsc::Receiver;
use futures_util::StreamExt;
use std::{
    path::Path,
    time::{Duration, Instant},
};

const WITNESS: &str = r#"
import os, sys, tty

tty.setraw(0)
case = sys.argv[1]
unicode = case in ('han_append', 'han_erase', 'combining_append', 'color_input')
prompt = case.startswith('color_') or case == 'wide_append'
action = case.removeprefix('color_') if case != 'wide_append' else 'append'
prefix = ('\x1b[32muser\x1b[34m@host\x1b[33m:repo\x1b[m $ ' if case != 'wide_append'
          else '\x1b[32m终端\x1b[34m e\u0301\x1b[33m:repo\x1b[m $ ')
prefix_columns = 17 if case != 'wide_append' else 14

def emit(text):
    data = text.encode()
    while data:
        data = data[os.write(1, data):]

def letter(row, col):
    return chr(65 + (row + col) % 26)

emit('\x1b[?25l\x1b[1;1HREADY')
for phase in range(29):
    if os.read(0, 1) != b'x':
        break
    if unicode:
        packet = ('\x1b[1;1H\x1b[2K' + prefix if phase == 0 else '')
        packet += '\x1b[?25h\x1b[2 q'
        if case == 'han_erase':
            packet += ('界' * 34 if phase == 0 else '') + '\x1b[2D\x1b[K'
        elif case == 'han_append':
            packet += '界'
        elif case == 'combining_append':
            packet += 'e\u0301'
        else:
            packet += '\x1b[36m' + chr(65 + phase % 26)
    elif prompt:
        packet = ('\x1b[1;1H\x1b[2K' + prefix if phase == 0 else '')
        if action == 'append':
            packet += '\x1b[?25h\x1b[2 q' + chr(65 + phase % 26)
        elif action == 'erase':
            packet += ('A' * 60 if phase == 0 else '') + '\x1b[?25h\x1b[2 q\x08\x1b[K'
        else:
            packet += ('A' * 40 if phase == 0 else '')
            packet += '\x1b[?25h\x1b[6 q\x1b[1;%dH%s' % (prefix_columns + phase + 1, chr(66 + phase % 25))
    elif case == 'echo':
        packet = f'\x1b[1;1H\x1b[2Kresponse {phase:02}  task active'
    elif case == 'append':
        packet = ('\x1b[1;1H\x1b[2Kprompt ' if phase == 0 else '')
        packet += '\x1b[?25h\x1b[2 q' + chr(65 + phase % 26)
    elif case == 'erase':
        packet = ('\x1b[1;1H\x1b[2K' + 'A' * 60 if phase == 0 else '')
        packet += '\x1b[?25h\x1b[2 q\x08\x1b[K'
    elif case == 'overwrite':
        packet = ('\x1b[1;1H\x1b[2K' + 'A' * 40 if phase == 0 else '')
        packet += '\x1b[?25h\x1b[6 q\x1b[1;%dH%s' % (phase + 1, chr(66 + phase % 25))
    elif case == 'column' and phase:
        # Keep the neighboring run boundaries and change one cell per row.
        ink = 33 if phase % 2 else 35
        packet = ''.join(f'\x1b[{row};7H\x1b[{ink}m{letter(row, 6)}'
                         for row in range(1, 17))
    else:
        packet = ''
        for row in range(1, 17):
            packet += f'\x1b[{row};1H'
            for col in range(36):
                ink = 31 + (phase + col) % 6
                packet += f'\x1b[{ink}m{letter(row, col)}'
    if unicode or prompt or case in ('append', 'erase', 'overwrite'):
        emit(packet)
    else:
        emit(packet + f'\x1b[m\x1b[40;1HDONE{phase:02}')
# Wait for the parent to finish reading back the last response.
os.read(0, 1)
"#;

// Use the same output notification and live viewport prefetch as the
// mapped pane. Only the frame clock and compositor are bypassed here.
fn await_frame(
    owner: &RuntimeShell,
    notices: &mut Receiver<()>,
    marker: &str,
    expected: Option<(&str, usize)>,
) -> (crate::viewport::ViewportFrame, usize, u128) {
    let request = ViewportRequest {
        top: None,
        painted_history: None,
    };
    let mut busy_count = 0;
    let mut busy_wait = 0;
    let wait = async {
        // Resize can invalidate the initial capture. Explicitly request
        // one at startup even when the child has already printed READY.
        let mut request_now = marker == "READY";
        loop {
            if !request_now {
                notices.next().await.expect("PTY worker stopped");
            }
            let update = owner.take_update().unwrap();
            assert!(
                update.failure.is_none(),
                "runtime failure {:?}",
                update.failure
            );
            assert!(!update.stopped, "PTY exited before {marker}");
            request_now = false;
            match owner.poll_viewport(request).unwrap() {
                ViewportPoll::Busy => {
                    // Wait for a busy owner without losing this notification.
                    busy_count += 1;
                    let started = Instant::now();
                    glib::timeout_future(Duration::from_millis(1)).await;
                    busy_wait += started.elapsed().as_nanos();
                    request_now = true;
                }
                ViewportPoll::Pending => {}
                ViewportPoll::Ready((frame, _, _delivery)) => {
                    let index = if marker == "READY" { 0 } else { 39 };
                    let matched = if let Some((text, column)) = expected {
                        frame.frame.rows().first().is_some_and(|row| {
                            if text.is_ascii() {
                                return row
                                    .cells
                                    .iter()
                                    .map(|cell| cell.character)
                                    .eq(text.chars().chain(std::iter::repeat(' ')).take(120));
                            }
                            let mut actual = String::new();
                            for (column, cell) in row.cells.iter().enumerate() {
                                if !cell.flags.wide_continuation() {
                                    if let Some(cluster) = frame.frame.cluster_text(0, column) {
                                        actual.push_str(cluster);
                                    } else {
                                        actual.push(cell.character);
                                    }
                                }
                            }
                            actual.trim_end() == text
                        }) && frame.frame.cursor().visible
                            && frame.frame.cursor().paint_position() == (0, column)
                            && !frame.frame.cursor_blink()
                    } else {
                        frame.frame.rows().get(index).is_some_and(|row| {
                            row.cells
                                .iter()
                                .take(marker.len())
                                .map(|cell| cell.character)
                                .eq(marker.chars())
                        })
                    };
                    if matched {
                        return frame;
                    }
                }
            }
        }
    };
    let frame = glib::MainContext::default()
        .block_on(glib::future_with_timeout(Duration::from_secs(10), wait))
        .unwrap_or_else(|_| {
            panic!("PTY response timeout for {marker}, expected text/cursor {expected:?}")
        });
    (frame, busy_count, busy_wait)
}

#[test]
#[ignore = "requires Linux PTY, Python and a hardware GSK GL or Vulkan display"]
fn gpu_pty_readback() {
    let (window, renderer, rebuild) = hidden_renderer();
    let unicode = std::env::var_os("JTERM_GPU_UNICODE").is_some();
    let prompt = std::env::var_os("JTERM_GPU_PROMPT").is_some();
    let interactive = std::env::var_os("JTERM_GPU_INTERACTIVE").is_some();
    let cases: &[&str] = if unicode {
        &["han_append", "han_erase", "combining_append", "color_input"]
    } else if prompt {
        &[
            "color_append",
            "color_erase",
            "color_overwrite",
            "wide_append",
        ]
    } else if interactive {
        &["echo", "append", "erase", "overwrite"]
    } else {
        &["echo", "recolor", "column"]
    };
    let mut cases = cases.to_vec();
    let rotate = std::env::var("JTERM_GPU_ROTATE")
        .map_or(0, |value| value.parse::<usize>().expect("rotation index"));
    let count = cases.len();
    cases.rotate_left(rotate % count);
    for case in cases {
        let args = ["/usr/bin/python3", "-I", "-u", "-c", WITNESS, case].map(str::to_owned);
        let owner = RuntimeShell::spawn_program(&args, Path::new("/"), vec![]).unwrap();
        let mut notices = owner
            .configure_view(
                |_, _| false,
                jterm_engine::colors::TerminalDefaultColors::default(),
                false,
            )
            .unwrap();
        owner.resize(40, 120, None).unwrap();
        owner.set_live_viewport(true);
        await_frame(&owner, &mut notices, "READY", None);
        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string("Monospace 12px"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        window.set_child(Some(&view.widget));
        gtk4::prelude::WidgetExt::realize(&view.widget);
        let mut previous = None;
        for phase in 0..29 {
            let prefix = if case == "wide_append" {
                "终端 e\u{301}:repo $ "
            } else {
                "user@host:repo $ "
            };
            let prefix_columns = if case == "wide_append" { 14 } else { 17 };
            let action = case
                .strip_prefix("color_")
                .unwrap_or(if case == "wide_append" {
                    "append"
                } else {
                    case
                });
            let mut expected = match action {
                "append" => Some((
                    format!(
                        "prompt {}",
                        (0..=phase)
                            .map(|n| char::from(b'A' + (n % 26) as u8))
                            .collect::<String>()
                    ),
                    8 + phase,
                )),
                "erase" => Some(("A".repeat(59 - phase), 59 - phase)),
                "overwrite" => Some((
                    (0..40)
                        .map(|n| {
                            if n <= phase {
                                char::from(b'B' + (n % 25) as u8)
                            } else {
                                'A'
                            }
                        })
                        .collect(),
                    phase + 1,
                )),
                _ => None,
            };
            if prompt {
                let (body, column) = expected.as_mut().expect("prompt body");
                if action == "append" {
                    *body = body.strip_prefix("prompt ").unwrap().to_owned();
                    *column -= 7;
                }
                *body = format!("{prefix}{body}");
                *column += prefix_columns;
            }
            if unicode {
                let (body, columns) = match case {
                    "han_append" => ("界".repeat(phase + 1), 2 * (phase + 1)),
                    "han_erase" => ("界".repeat(33 - phase), 2 * (33 - phase)),
                    "combining_append" => ("e\u{301}".repeat(phase + 1), phase + 1),
                    "color_input" => (
                        (0..=phase)
                            .map(|n| char::from(b'A' + (n % 26) as u8))
                            .collect(),
                        phase + 1,
                    ),
                    _ => unreachable!(),
                };
                expected = Some((format!("user@host:repo $ {body}"), 17 + columns));
            }
            let start = Instant::now();
            assert!(owner.input(|_| Ok(vec![b'x'])).unwrap());
            let (frame, busy_count, busy_wait) = await_frame(
                &owner,
                &mut notices,
                &format!("DONE{phase:02}"),
                expected
                    .as_ref()
                    .map(|(text, column)| (text.as_str(), *column)),
            );
            let ready = Instant::now();
            if rebuild {
                view.appearance_changed.set(true);
            }
            view.present(
                &frame.frame,
                frame.live_margin_gaps,
                None,
                frame.colors.as_ref(),
            );
            let prepared = Instant::now();
            let readback = render_readback(&window, &renderer, &view);
            let built = readback.built;
            let rendered = readback.rendered;
            let done = readback.done;
            assert_eq!(frame.frame.rows().len(), 40);
            assert_eq!(frame.frame.cols(), 120);
            assert_eq!(
                owner
                    .inspect(|terminal| terminal.unsupported_count())
                    .unwrap(),
                0
            );
            let first: String = frame.frame.rows()[0]
                .cells
                .iter()
                .map(|cell| cell.character)
                .collect();
            if case == "echo" {
                assert!(first.starts_with(&format!("response {phase:02}  task active")));
            } else if !interactive && !prompt && !unicode {
                let expected: String = (0..36)
                    .map(|column| char::from(b'A' + (1 + column) % 26))
                    .collect();
                assert!(first.starts_with(&expected));
                assert!(view.presentation.borrow().as_ref().unwrap().rows[..16]
                    .iter()
                    .all(|row| row.dense.is_some()));
            }
            let (hash, painted) = readback.fingerprint();
            assert!(painted > 100, "blank response");
            assert_ne!(previous.replace(hash), Some(hash), "stale response");
            if case == "wide_append" {
                let cells = &frame.frame.rows()[0].cells;
                assert!(
                    cells[0].flags.wide() && cells[1].flags.wide_continuation(),
                    "first Han cell geometry"
                );
                assert!(
                    cells[2].flags.wide() && cells[3].flags.wide_continuation(),
                    "second Han cell geometry"
                );
                assert_eq!(
                    frame.frame.cluster_text(0, 5),
                    Some("e\u{301}"),
                    "combining cluster"
                );
            }
            if unicode {
                let cells = &frame.frame.rows()[0].cells;
                let count = if case == "han_erase" {
                    33 - phase
                } else {
                    phase + 1
                };
                if matches!(case, "han_append" | "han_erase") {
                    for i in 0..count {
                        let at = 17 + 2 * i;
                        assert_eq!(cells[at].character, '界');
                        assert!(cells[at].flags.wide());
                        assert!(cells[at + 1].flags.wide_continuation());
                    }
                } else if case == "combining_append" {
                    for i in 0..count {
                        assert_eq!(frame.frame.cluster_text(0, 17 + i), Some("e\u{301}"));
                        assert!(!cells[17 + i].flags.wide());
                    }
                } else {
                    assert!(cells[17..17 + count]
                        .iter()
                        .all(|cell| cell.foreground == Color::Cyan));
                }
            }
            if unicode
                || prompt
                || (interactive && matches!(case, "append" | "erase" | "overwrite"))
            {
                assert_eq!(
                    frame.frame.cursor().shape,
                    if action == "overwrite" {
                        CursorShape::Beam
                    } else {
                        CursorShape::Block
                    }
                );
                assert!(frame.frame.rows()[1..]
                    .iter()
                    .all(|row| row.cells.iter().all(|cell| cell.character == ' ')));
            }
            if phase >= 5 && (interactive || prompt || unicode) {
                let label = if unicode {
                    "gpu-unicode"
                } else if prompt {
                    "gpu-prompt"
                } else {
                    "gpu-interactive"
                };
                println!(
                    "{label} {case} {} {} {} {} {} {} {busy_count} {busy_wait} {hash:016x}",
                    phase - 5,
                    (ready - start).as_nanos(),
                    (prepared - ready).as_nanos(),
                    (built - prepared).as_nanos(),
                    (rendered - built).as_nanos(),
                    (done - rendered).as_nanos()
                );
            } else if phase >= 5 {
                println!(
                    "gpu-pty {case} {} {} {} {} {} {} {hash:016x}",
                    phase - 5,
                    (ready - start).as_nanos(),
                    (prepared - ready).as_nanos(),
                    (built - prepared).as_nanos(),
                    (rendered - built).as_nanos(),
                    (done - rendered).as_nanos()
                );
            }
        }
        assert!(owner.input(|_| Ok(vec![b'q'])).unwrap());
        owner.close();
        window.set_child(gtk4::Widget::NONE);
    }
    drop(renderer);
    window.destroy();
}
