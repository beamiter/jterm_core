//! Mapped terminal pixels from the embedded output and the real PTY paths.
use super::*;
use std::time::{Duration, Instant};

fn theme() -> Theme {
    Theme {
        font: pango::FontDescription::from_string("Monospace 14"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: crate::default_ansi_palette(),
        cursor: None,
    }
}

fn links() -> LinkActions {
    LinkActions {
        admit: |_, _| false,
        find_plain: None,
        attach_opener: |_| Box::new(|_| {}),
    }
}

fn packet() -> String {
    let mut wire = String::from(
        "\x1b[?25l\x1b[2J\x1b[H\x1b[38;2;94;211;242mTerminal media\x1b[m  👩🏽‍💻  😀  🌍  🏳️‍🌈\
         \x1b[3;1HSIXEL\x1b[3;13HGIF\x1b[3;25HH.264\x1b[3;37HAV1\
         \x1b[4;1H\x1bP0;1q#1;2;0;100;0",
    );
    wire.push_str(&"!84~-".repeat(10));
    wire.push_str("\x1b\\");
    for (col, file) in [
        (
            13,
            include_bytes!("../../../../jterm_media/tests/data/colors.gif").as_slice(),
        ),
        (
            25,
            include_bytes!("../../../../jterm_media/tests/data/colors.mp4").as_slice(),
        ),
        (
            37,
            include_bytes!("../../../../jterm_media/tests/data/colors-av1.webm").as_slice(),
        ),
    ] {
        let data = glib::base64_encode(file);
        wire.push_str(&format!(
            "\x1b[4;{col}H\x1b]1337;File=inline=1;width=8:{data}\x07"
        ));
    }
    wire
}

fn pump() {
    let context = glib::MainContext::default();
    context.iteration(false);
    std::thread::sleep(Duration::from_millis(3));
}

fn wait_for(message: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(Instant::now() < deadline, "{message}");
        pump();
    }
}

fn verify(page: &gtk4::Widget, pane: &TerminalPane<TestPty>, send: impl FnOnce(), name: &str) {
    let window = gtk4::Window::builder()
        .default_width(680)
        .default_height(300)
        .child(page)
        .build();
    window.present();
    wait_for("map", || page.is_mapped() && page.width() > 0);
    let view = gtk4::WidgetPaintable::new(Some(page));
    send();
    let height = page.height();
    let width = page.width();
    let mut stages = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut counts = [0usize; 6];
    while stages < 2 {
        assert!(
            Instant::now() < deadline,
            "stage {stages} counts {counts:?}"
        );
        pump();
        if pane.inline_images.borrow().painted_slices() < 4 {
            continue;
        }
        let snapshot = gtk4::Snapshot::new();
        view.snapshot(&snapshot, f64::from(width), f64::from(height));
        let Some(node) = snapshot.to_node() else {
            continue;
        };
        let texture = window.renderer().unwrap().render_texture(&node, None);
        let mut reader = gdk::TextureDownloader::new(&texture);
        reader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (pixels, stride) = reader.download_bytes();
        counts.fill(0);
        let (_, _, cw, _) = pane.view.cell_metrics();
        for line in pixels.chunks_exact(stride) {
            for (x, rgba) in line.chunks_exact(4).enumerate() {
                let [r, g, b, _] = rgba else { unreachable!() };
                let (r, g, b) = (*r, *g, *b);
                if g > 230 && r < 30 && b < 30 {
                    counts[0] += 1;
                }
                // Yellow emoji and truecolor text, absent from the image fixtures.
                if r > 220 && g > 130 && b < 80 {
                    counts[1] += 1;
                }
                if g > 160 && b > 200 && r < 120 {
                    counts[2] += 1;
                }
                let primary = if stages == 0 {
                    r > 210 && b < 50
                } else {
                    b > 210 && r < 50
                };
                if primary && g < 50 {
                    let group = x / (12 * cw as usize);
                    if (1..=3).contains(&group) {
                        counts[group + 2] += 1;
                    }
                }
            }
        }
        if counts[0] > 2000
            && counts[1] > 20
            && counts[2] > 20
            && counts[3..].iter().all(|n| *n > 800)
        {
            println!("{name} stage {stages} colors {counts:?}");
            if let Some(dir) = std::env::var_os("JTERM_TEST_ARTIFACT_DIR") {
                std::fs::create_dir_all(&dir).unwrap();
                texture
                    .save_to_png(std::path::PathBuf::from(dir).join(format!("{name}-{stages}.png")))
                    .unwrap();
            }
            stages += 1;
        }
    }
    assert!(pane.inline_images.borrow().animation_scheduled());
    let audio = std::env::var_os("JTERM_MEDIA_AUDIO").as_deref() == Some(std::ffi::OsStr::new("1"));
    assert_eq!(
        pane.inline_images.borrow().audio_handles(),
        if audio { 2 } else { 0 }
    );
    // Let a slow audio sink drain both tracks before testing unmap. Disk
    // capture through SDL then includes the tone after the startup silence.
    wait_for("audio output", || {
        pane.inline_images.borrow().audio_finished()
    });
    window.set_visible(false);
    assert!(!pane.inline_images.borrow().animation_scheduled());
    assert_eq!(pane.inline_images.borrow().audio_handles(), 0);
    // Returning to a tab resumes animation without replaying the soundtrack.
    window.present();
    wait_for("resume", || {
        pane.inline_images.borrow().animation_scheduled()
    });
    assert_eq!(pane.inline_images.borrow().audio_handles(), 0);
    window.close();
    pane.stop();
}

#[test]
#[ignore = "requires GTK display, color emoji font and FFmpeg"]
fn embedded_media_renders_without_new_terminal_output() {
    gtk4::init().unwrap();
    let (page, terminal, output) = attach_test(60, 12, theme(), links());
    verify(
        &page,
        &terminal.pane,
        || {
            for chunk in packet().as_bytes().chunks(237) {
                output.apply(chunk).unwrap();
            }
        },
        "embedded",
    );
}

#[test]
#[ignore = "requires GTK display, PTY, color emoji font and FFmpeg"]
fn runtime_media_renders_without_new_terminal_output() {
    gtk4::init().unwrap();
    let owner = RuntimeShell::spawn_pane_command(
        &[
            "/bin/sh".into(),
            "-c".into(),
            format!("read go; printf '%s' '{}'; read done", packet()),
        ],
        None,
        None,
        Vec::new(),
    )
    .unwrap();
    let (page, pane) = TerminalPane::<TestPty>::with_runtime_embedded(
        owner,
        theme(),
        |s, _| s.to_owned(),
        links(),
    )
    .unwrap();
    verify(
        &page,
        &pane,
        || pane.write_input(b"go\n".to_vec()).unwrap(),
        "pty",
    );
}
