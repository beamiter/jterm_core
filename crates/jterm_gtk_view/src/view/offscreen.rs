//! Read back only the terminal's own GSK scene. A realized, unmapped window
//! gives GLX a native surface without presenting or focusing a desktop window.
use super::*;
use std::{fmt::Write, time::Instant};

const CASES: [&str; 6] = [
    "status",
    "bands",
    "stripes",
    "distinct",
    "highlight",
    "unicode",
];
const WARMUP: usize = 5;
const SAMPLES: usize = 20;
const WIDTH: i32 = 900;
const HEIGHT: i32 = 720;

fn contents(case: &str, phase: usize) -> String {
    let mut data = String::from("\x1b[?25l");
    for row in 0..40 {
        write!(data, "\x1b[{};1H", row + 1).unwrap();
        match case {
            "status" => write!(
                data,
                "job {row:02}  \x1b[{}mactive\x1b[m  任务  \x1b[{}m        \x1b[m",
                31 + (row + phase) % 6,
                41 + phase % 6
            )
            .unwrap(),
            "unicode" => write!(
                data,
                "\x1b[{}m终端 {row:02}  界𠀀  e\u{301}  \x1b[mprogress {phase:02}%",
                31 + (phase + row) % 6
            )
            .unwrap(),
            _ => {
                let group = match case {
                    "bands" => row / 4,
                    "stripes" => row % 4,
                    "distinct" | "highlight" => row,
                    _ => unreachable!(),
                };
                for column in 0..64 {
                    if case == "highlight" && matches!(column, 0 | 32 | 56) {
                        let paper = if column == 56 {
                            49
                        } else {
                            41 + (phase + column / 32) % 6
                        };
                        write!(data, "\x1b[{paper}m").unwrap();
                    }
                    let ink = 31 + ((phase + column) % 6);
                    let ch = b'!' + ((column + group) % 90) as u8;
                    write!(data, "\x1b[{ink}m{}", char::from(ch)).unwrap();
                }
                data.push_str("\x1b[m");
            }
        }
    }
    data
}

#[test]
#[ignore = "requires an offscreen GSK GL or Vulkan renderer on a working display"]
fn gpu_terminal_readback() {
    let (window, renderer, rebuild) = hidden_renderer();
    for case in CASES {
        let view = TerminalView::new(Theme {
            font: pango::FontDescription::from_string("Monospace 12px"),
            foreground: gdk::RGBA::WHITE,
            background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(),
            cursor: None,
        });
        if case == "highlight" {
            view.set_line_height_scale(1.2);
            assert!(view.widget.pixels_above_lines() + view.widget.pixels_below_lines() > 0);
        }
        window.set_child(Some(&view.widget));
        gtk4::prelude::WidgetExt::realize(&view.widget);
        let mut term = jterm_engine::terminal::Terminal::new(40, 120).unwrap();
        term.enable_grapheme_clusters();
        let mut previous = None;
        for phase in 0..WARMUP + SAMPLES {
            term.feed(contents(case, phase).as_bytes()).unwrap();
            let frame = term.frame().unwrap();
            let gaps = term.live_margin_gaps();
            if rebuild {
                view.appearance_changed.set(true);
            }
            let start = Instant::now();
            view.present(&frame, gaps, None, None);
            let prepared = Instant::now();
            let readback = render_readback(&window, &renderer, &view);
            let built = readback.built;
            let rendered = readback.rendered;
            let done = readback.done;
            assert_eq!(term.unsupported_count(), 0);
            if matches!(case, "bands" | "stripes" | "distinct" | "highlight") {
                assert!(view
                    .presentation
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .rows
                    .iter()
                    .all(|row| row.dense.is_some()));
            }
            let (hash, painted) = readback.fingerprint();
            assert!(painted > 1000, "empty {case} output");
            assert_ne!(previous.replace(hash), Some(hash), "stale {case} output");
            if phase >= WARMUP {
                println!(
                    "gpu-sample {case} {} {} {} {} {} {hash:016x}",
                    phase - WARMUP,
                    (prepared - start).as_nanos(),
                    (built - prepared).as_nanos(),
                    (rendered - built).as_nanos(),
                    (done - rendered).as_nanos()
                );
            }
        }
        window.set_child(gtk4::Widget::NONE);
    }
    drop(renderer);
    window.destroy();
}

pub(super) fn hidden_renderer() -> (gtk4::Window, gtk4::gsk::Renderer, bool) {
    gtk4::init().unwrap();
    let requested = std::env::var("GSK_RENDERER").expect("select gl, ngl or vulkan");
    let expected = match requested.as_str() {
        "gl" => "GskGLRenderer",
        "ngl" => "GskNglRenderer",
        "vulkan" => "GskVulkanRenderer",
        _ => panic!("select gl, ngl or vulkan"),
    };
    let window = gtk4::Window::builder()
        .decorated(false)
        .focusable(false)
        .build();
    gtk4::prelude::WidgetExt::realize(&window);
    let renderer = window.renderer().unwrap();
    println!("gpu-renderer {}", renderer.type_().name());
    assert_eq!(renderer.type_().name(), expected);
    let rebuild = std::env::var_os("JTERM_GPU_REBUILD").is_some();
    println!("gpu-rebuild {rebuild}");
    (window, renderer, rebuild)
}

pub(super) struct Readback {
    pub(super) built: Instant,
    pub(super) rendered: Instant,
    pub(super) done: Instant,
    pixels: glib::Bytes,
    stride: usize,
}

fn build_node(view: &TerminalView) -> gtk4::gsk::RenderNode {
    view.widget.measure(gtk4::Orientation::Horizontal, -1);
    view.widget.measure(gtk4::Orientation::Vertical, WIDTH);
    view.widget.allocate(WIDTH, HEIGHT, -1, None);
    let snapshot = gtk4::Snapshot::new();
    view.widget.imp().snapshot(&snapshot);
    snapshot.to_node().expect("terminal scene")
}

pub(super) fn render_readback(
    window: &gtk4::Window,
    renderer: &gtk4::gsk::Renderer,
    view: &TerminalView,
) -> Readback {
    let node = build_node(view);
    let clip = graphene::Rect::new(0., 0., WIDTH as f32, HEIGHT as f32);
    let built = Instant::now();
    let texture = renderer.render_texture(&node, Some(&clip));
    let rendered = Instant::now();
    let (pixels, stride) = gdk::TextureDownloader::new(&texture).download_bytes();
    let done = Instant::now();
    assert!(!window.is_mapped());
    assert_eq!((texture.width(), texture.height()), (WIDTH, HEIGHT));
    Readback {
        built,
        rendered,
        done,
        pixels,
        stride,
    }
}

impl Readback {
    pub(super) fn fingerprint(&self) -> (u64, usize) {
        // Exclude row padding and perform all pixel validation outside timing.
        assert_eq!(self.pixels.len(), self.stride * HEIGHT as usize);
        let mut hash = 0xcbf29ce484222325u64;
        let mut painted = 0;
        for row in self.pixels.chunks_exact(self.stride) {
            for pixel in row[..WIDTH as usize * 4].chunks_exact(4) {
                let value = u32::from_le_bytes(pixel.try_into().unwrap());
                hash = (hash ^ u64::from(value)).wrapping_mul(0x100000001b3);
                painted += usize::from(value & 0xffffff != 0);
            }
        }
        (hash, painted)
    }
}

// Keep the scene constant across all arms. The first download may wait
// for work submitted by render_texture. A second download of the same
// texture may instead be served by GTK's host-side storage.
#[test]
#[ignore = "requires a working GSK GL or Vulkan renderer"]
fn gpu_fixed_scene_readback() {
    const STRIP: i32 = 64;
    const WARM: usize = 12;
    const RUNS: usize = 48;
    let (window, renderer, _) = hidden_renderer();
    let view = TerminalView::new(Theme {
        font: pango::FontDescription::from_string("Monospace 12px"),
        foreground: gdk::RGBA::WHITE,
        background: gdk::RGBA::BLACK,
        palette: default_ansi_palette(),
        cursor: None,
    });
    window.set_child(Some(&view.widget));
    gtk4::prelude::WidgetExt::realize(&view.widget);
    let mut term = jterm_engine::terminal::Terminal::new(40, 120).unwrap();
    term.enable_grapheme_clusters();
    term.feed(b"\x1b[?25l\x1b[1;1H\x1b[2Kresponse 12  task active\x1b[m\x1b[40;1HDONE12")
        .unwrap();
    view.present(&term.frame().unwrap(), term.live_margin_gaps(), None, None);
    let node = build_node(&view);
    let area = |height| graphene::Rect::new(0., 0., WIDTH as f32, height as f32);
    let stride = WIDTH as usize * 4;
    let mut buffer = vec![0u8; stride * HEIGHT as usize];
    let reference = renderer.render_texture(&node, Some(&area(HEIGHT)));
    let (pixels, pitch) = gdk::TextureDownloader::new(&reference).download_bytes();
    let oracle: Vec<_> = pixels
        .chunks_exact(pitch)
        .flat_map(|row| &row[..stride])
        .copied()
        .collect();
    let strip = stride * STRIP as usize;
    for section in [&oracle[..strip], &oracle[strip..]] {
        assert!(
            section
                .chunks_exact(4)
                .filter(|p| p[..3] != [0, 0, 0])
                .count()
                > 100
        );
    }
    println!("gpu-texture {}", reference.type_().name());
    // Balance the order of full download, caller-owned storage and a
    // shallow viewport. All three operations start with a fresh texture.
    let arms = ["full", "buffer", "strip"];
    for cycle in 0..WARM + RUNS {
        for position in 0..3 {
            let arm = arms[(cycle / 2
                + if cycle % 2 == 0 {
                    position
                } else {
                    2 - position
                })
                % 3];
            let height = if arm == "strip" { STRIP } else { HEIGHT };
            let clip = area(height);
            let expected = &oracle[..stride * height as usize];
            // Poison caller-owned storage outside the interval. A failed
            // transfer must not pass by leaving the previous frame intact.
            if arm != "full" {
                buffer[..expected.len()].fill(0xa5);
            }
            let start = Instant::now();
            let texture = renderer.render_texture(&node, Some(&clip));
            let rendered = Instant::now();
            let download = |storage: &mut [u8]| {
                if arm == "full" {
                    Some(gdk::TextureDownloader::new(&texture).download_bytes())
                } else {
                    texture.download(storage, stride);
                    None
                }
            };
            let check = |result: Option<(glib::Bytes, usize)>, storage: &[u8]| {
                if let Some((bytes, pitch)) = result {
                    assert_eq!(bytes.len(), pitch * height as usize);
                    assert!(bytes
                        .chunks_exact(pitch)
                        .zip(expected.chunks_exact(stride))
                        .all(|(row, compare)| &row[..stride] == compare));
                } else {
                    assert!(&storage[..expected.len()] == expected);
                }
            };
            let first = download(&mut buffer);
            let read = Instant::now();
            check(first, &buffer);
            if arm != "full" {
                buffer[..expected.len()].fill(0x5a);
            }
            let again = Instant::now();
            let second = download(&mut buffer);
            let done = Instant::now();
            check(second, &buffer);
            assert!(!window.is_mapped());
            if cycle >= WARM {
                println!(
                    "gpu-fixed {arm} {} {} {} {}",
                    cycle - WARM,
                    (rendered - start).as_nanos(),
                    (read - rendered).as_nanos(),
                    (done - again).as_nanos()
                );
            }
        }
    }
    drop(renderer);
    window.destroy();
}
