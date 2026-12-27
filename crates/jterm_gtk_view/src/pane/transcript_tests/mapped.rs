//! A test-only feedback request on the actual GTK surface. The request
//! is associated with the first snapshot that contains the PTY response.
use super::*;
use gdk4_wayland::{
    prelude::WaylandSurfaceExtManual,
    wayland_client::{
        globals::{registry_queue_init, GlobalListContents},
        protocol::wl_registry::WlRegistry,
        Connection, Dispatch, Proxy, QueueHandle,
    },
    WaylandSurface,
};
use gtk4::subclass::prelude::ObjectSubclassIsExt;
use rustix::time::{clock_gettime, ClockId};
use std::time::{Duration, Instant};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};

#[derive(Default)]
struct Feedback {
    clock: Option<ClockId>,
    presented: Option<(usize, u64, u32, u32)>,
}

impl Dispatch<WlRegistry, GlobalListContents> for Feedback {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpPresentation, ()> for Feedback {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.clock = Some(match clk_id {
                1 => ClockId::Monotonic,
                4 => ClockId::MonotonicRaw,
                _ => panic!("unsupported Wayland presentation clock {clk_id}"),
            });
        }
    }
}

impl Dispatch<WpPresentationFeedback, usize> for Feedback {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wp_presentation_feedback::Event;
        match event {
            Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                flags,
                ..
            } => {
                assert!(tv_nsec < 1_000_000_000);
                let secs = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
                let time = secs * 1_000_000_000 + u64::from(tv_nsec);
                assert!(state
                    .presented
                    .replace((*id, time, refresh, flags.into()))
                    .is_none());
            }
            Event::Discarded => panic!("response {id} was discarded"),
            _ => {}
        }
    }
}

fn now(clock: ClockId) -> u64 {
    let ts = clock_gettime(clock);
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

const WITNESS: &str = r#"
import os, sys, time, tty
mode = sys.argv[1]
split = mode == "split"
tty.setraw(0)
os.write(1, b'\x1b[?25lREADY')
for i in range(60):
    if os.read(0, 1) != b'x':
        break
    if mode == 'burst':
        for part in range(2):
            os.write(1, f'\x1b7\x1b[2;1Hbatch {i:02} part {part}\x1b8'.encode())
            if os.read(0, 1) != b'x':
                sys.exit(2)
    if mode == 'stream':
        for part in range(32):
            os.write(1, f'\x1b7\x1b[2;1Hstream {i:02} part {part:02}\x1b8'.encode())
            time.sleep(0.0005)
    if split:
        # A status line arrives before the command's visible response.
        os.write(1, f'\x1b7\x1b[2;1Hprogress {i:02}\x1b8'.encode())
        time.sleep(0.0005)
    if i < 30:
        packet = f'\r\x1b[2Kresponse {i:02}  task active'
    elif i == 30:
        packet = '\r\x1b[2K\x1b[?25h\x1b[2 q\x1b[32muser\x1b[34m@host\x1b[m $ 界'
    else:
        packet = '界'
    os.write(1, packet.encode())
os.read(0, 1)
"#;

#[test]
#[ignore = "maps a window on a private Wayland compositor with presentation-time support"]
fn pty_to_presentation() {
    let private = std::env::var("JTERM_TEST_WAYLAND_SOCKET").expect("use the isolated launcher");
    assert_eq!(private, "jterm-private");
    assert_eq!(std::env::var("WAYLAND_DISPLAY").unwrap(), private);
    assert!(std::env::var_os("WAYLAND_SOCKET").is_none());
    assert!(std::env::var_os("DISPLAY").is_none());
    gtk4::init().unwrap();
    let split = std::env::var("JTERM_TEST_SPLIT").as_deref() == Ok("1");
    let burst = std::env::var("JTERM_TEST_BURST").as_deref() == Ok("1");
    let stream = std::env::var("JTERM_TEST_STREAM").as_deref() == Ok("1");
    assert!(usize::from(split) + usize::from(burst) + usize::from(stream) <= 1);
    let mode = if burst {
        "burst"
    } else if stream {
        "stream"
    } else if split {
        "split"
    } else {
        "normal"
    };
    let owner = RuntimeShell::spawn_program(
        &["/usr/bin/python3", "-I", "-u", "-c", WITNESS, mode].map(str::to_owned),
        std::path::Path::new("/"),
        vec![],
    )
    .unwrap();
    let (page, pane) = TerminalPane::<TestPty>::with_runtime(
        owner.clone(),
        Theme {
            font: pango::FontDescription::from_string("Monospace 12px"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: crate::default_ansi_palette(),
            cursor: None,
        },
        |text, _| text.to_owned(),
        LinkActions {
            admit: |_, _| false,
            find_plain: None,
            attach_opener: |_| Box::new(|_| {}),
        },
        |_| {},
    )
    .unwrap();
    let window = gtk4::Window::builder()
        .default_width(900)
        .default_height(720)
        .decorated(false)
        .child(&page)
        .build();
    let settings = gtk4::prelude::WidgetExt::settings(&window);
    settings.set_gtk_enable_animations(false);
    settings.set_gtk_cursor_blink(false);
    window.present();
    let context = glib::MainContext::default();
    let pump = || {
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_micros(250));
        }
    };
    let settle = |duration| {
        let start = Instant::now();
        while start.elapsed() < duration {
            pump();
        }
    };
    let buffer = pane.screen().buffer();
    let text = Rc::new(move || {
        let mut end = buffer.start_iter();
        end.forward_to_line_end();
        buffer.text(&buffer.start_iter(), &end, true)
    });
    let start = Instant::now();
    while !text().starts_with("READY") || pane.dirty.get() || !pane.grid_matches_allocation() {
        assert!(start.elapsed() < Duration::from_secs(5), "initial viewport");
        pump();
    }
    pane.set_input_focus(true);
    settle(Duration::from_millis(200));
    let surface = window
        .surface()
        .unwrap()
        .downcast::<WaylandSurface>()
        .unwrap()
        .wl_surface()
        .unwrap();
    let conn = Connection::from_backend(surface.backend().upgrade().unwrap());
    let (globals, mut queue) = registry_queue_init::<Feedback>(&conn).unwrap();
    let handle = queue.handle();
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).unwrap();
    let mut feedback = Feedback::default();
    queue.roundtrip(&mut feedback).unwrap();
    let clock = feedback.clock.expect("no presentation clock");
    let renderer = window.renderer().unwrap();
    assert_eq!(
        renderer.type_().name(),
        match std::env::var("GSK_RENDERER").as_deref() {
            Ok("gl") => "GskGLRenderer",
            Ok("vulkan") => "GskVulkanRenderer",
            Ok("cairo") => "GskCairoRenderer",
            _ => panic!("select a renderer"),
        }
    );
    let grid = pane.dimensions.get();
    println!(
        "mapped-renderer {} {:?} {} {}",
        renderer.type_().name(),
        clock,
        grid.0,
        grid.1
    );
    println!("mapped-mode {mode}");
    let expected = Rc::new(RefCell::new(None::<(usize, String)>));
    let prepared = Rc::new(Cell::new(None::<(usize, u64)>));
    let sampled = Rc::new(Cell::new(None::<(u64, u64)>));
    let intermediate = Rc::new(Cell::new(0usize));
    let pending = intermediate.clone();
    let target = expected.clone();
    let prepared_text = text.clone();
    let ready = prepared.clone();
    assert!(pane
        .transcript_painted
        .set(Box::new(move || {
            if let Some((index, wanted)) = target.borrow().as_ref() {
                if prepared_text().trim_end() == wanted {
                    ready.set(Some((*index, now(clock))));
                } else {
                    ready.set(None);
                    pending.set(pending.get() + 1);
                }
            }
        }))
        .is_ok());
    let ready = prepared.clone();
    let observed = sampled.clone();
    let snapshot_target = expected.clone();
    let snapshot_text = text.clone();
    let snapshot_buffer = pane.screen().buffer();
    assert!(pane
        .view
        .widget
        .imp()
        .on_snapshot
        .set(Box::new(move || {
            if let Some((index, at)) = ready.take() {
                let matched = snapshot_target
                    .borrow()
                    .as_ref()
                    .is_some_and(|(id, wanted)| {
                        *id == index
                            && snapshot_text().trim_end() == wanted
                            && snapshot_buffer.cursor_position() == wanted.chars().count() as i32
                    });
                if matched && observed.get().is_none() {
                    observed.set(Some((at, now(clock))));
                    snapshot_target.take();
                    presentation.feedback(&surface, &handle, index);
                }
            }
        }))
        .is_ok());
    // GDK's after-paint signal marks the end of client-side frame work.
    // It is not a GPU fence. A compositor timestamp can precede this hook.
    let after = Rc::new(Cell::new(None));
    let painted = after.clone();
    let started = sampled.clone();
    let frame_clock = pane.screen().frame_clock().unwrap();
    let handler = frame_clock.connect_after_paint(move |_| {
        if started.get().is_some() && painted.get().is_none() {
            painted.set(Some(now(clock)));
        }
    });
    for index in 0..60 {
        settle(Duration::from_millis((index * 7 % 17) as u64));
        let wanted = if index < 30 {
            format!("response {index:02}  task active")
        } else {
            format!("user@host $ {}", "界".repeat(index - 29))
        };
        expected.replace(Some((index, wanted)));
        assert_eq!(pane.dimensions.get(), grid);
        assert!(pane.input_focused.get());
        let stale_before = owner.pending_stale_count();
        let before_counts = owner.viewport_counts();
        let sent = now(clock);
        pane.write_input(vec![b'x']).unwrap();
        let mut last_sent = sent;
        if burst {
            for _ in 0..2 {
                std::thread::sleep(Duration::from_micros(600));
                last_sent = now(clock);
                pane.write_input(vec![b'x']).unwrap();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if split {
            // Model a busy main context. Keep both worker turns independent
            // of GTK's dispatch loop and include the pause in total latency.
            std::thread::sleep(Duration::from_millis(2));
        }
        let limit = Instant::now();
        while feedback.presented.is_none() {
            assert!(
                limit.elapsed() < Duration::from_secs(3),
                "missing feedback for response {index}"
            );
            pump();
            queue.dispatch_pending(&mut feedback).unwrap();
        }
        assert!(expected.borrow().is_none());
        let (id, presented, refresh, flags) = feedback.presented.take().unwrap();
        let (at, snapshot) = sampled.take().unwrap();
        assert_eq!(id, index);
        assert!(sent <= at && at <= snapshot && snapshot <= presented);
        let after_paint = after.take().expect("no after-paint for snapshot");
        assert!(snapshot <= after_paint);
        let extra = intermediate.take();
        let queued = owner.pending_stale_count() - stale_before;
        println!("mapped-sample {index} {sent} {at} {snapshot} {presented} {refresh} {flags}");
        println!("mapped-stage {index} {after_paint} {extra} {queued}");
        if burst || stream {
            let (captures, replacements, consumed) = owner.viewport_counts();
            let keys = if burst { 3 } else { 1 };
            println!(
                "mapped-batch {index} {last_sent} {keys} {} {} {}",
                captures - before_counts.0,
                replacements - before_counts.1,
                consumed - before_counts.2
            );
            assert!(last_sent <= at);
            assert_eq!(
                text().trim_end(),
                if index < 30 {
                    format!("response {index:02}  task active")
                } else {
                    format!("user@host $ {}", "界".repeat(index - 29))
                }
            );
            owner
                .inspect(|terminal| {
                    let cursor = terminal.frame().unwrap().cursor();
                    assert_eq!(cursor.paint_position().0, 0);
                    if index >= 30 {
                        assert!(cursor.visible);
                        assert_eq!(cursor.paint_position().1, 12 + 2 * (index - 29));
                    } else {
                        assert!(!cursor.visible);
                    }
                })
                .unwrap();
        }
    }
    frame_clock.disconnect(handler);
    // Release the presentation queue, surface and renderer on the same
    // thread that created them, before libtest tears down the process.
    let display = gtk4::prelude::WidgetExt::display(&window);
    let vulkan = renderer.type_().name() == "GskVulkanRenderer";
    owner.close();
    window.destroy();
    drop((pane, page, window, renderer, owner));
    settle(Duration::from_millis(50));
    drop((globals, queue, conn));
    // GTK 4.20 Vulkan needs an explicit drain before the test thread exits.
    // On GTK 4.14 closing the Vulkan display here crashes during thread
    // teardown. Let GTK own its lifetime there, as it does for EGL.
    if vulkan && !(gtk4::major_version() == 4 && gtk4::minor_version() == 14) {
        display.close();
    }
}
