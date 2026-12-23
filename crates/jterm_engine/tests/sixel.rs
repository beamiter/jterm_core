use jterm_engine::{
    colors::TerminalDefaultColors,
    sixel::{Sixel, MAX_PAYLOAD_BYTES},
    terminal::Terminal,
};

fn terminal() -> Terminal {
    let mut terminal = Terminal::new(6, 16).unwrap();
    terminal.enable_sixel((2, 4));
    terminal
}

#[test]
fn palette_planes_repeat_and_short_final_band_are_pixel_exact() {
    // RGB red in the first two columns. Blue and green use DEC's HLS wheel.
    let payload = b"0;1;0q\"1;1;3;7#2;2;100;0;0!2@$#9;1;0;50;100?A-$#255;1;240;50;100??@";
    let image = Sixel::parse(payload).unwrap();
    assert_eq!(image.dimensions(), (3, 7));
    let mut expected = [0u8; 3 * 7 * 4];
    expected[..8].copy_from_slice(&[255, 0, 0, 255].repeat(2));
    expected[16..20].copy_from_slice(&[0, 0, 255, 255]);
    expected[80..].copy_from_slice(&[0, 255, 0, 255]);
    assert_eq!(image.into_rgba8((1, 2, 3)).unwrap(), expected);

    let image = Sixel::parse(b"q#3;1;120;50;100@#3;2;0;50;100@-#3@").unwrap();
    assert_eq!(image.dimensions(), (2, 7));
    let pixels = image.into_rgba8((10, 20, 30)).unwrap();
    assert_eq!(&pixels[..8], &[255, 0, 0, 255, 0, 128, 255, 255]);
    assert_eq!(&pixels[48..], &[0, 128, 255, 255, 10, 20, 30, 255]);
}

#[test]
fn rejects_bad_syntax_overflow_excessive_overdraw_and_large_rasters() {
    for input in [
        "q",
        "$q@",
        "+q@",
        "0;3q@",
        "0;1;2;3q@",
        "q!",
        "q!1",
        "q!2#",
        "q!4294967296~",
        "q!4097?",
        "q!4096??",
        "q#256@",
        "q#1;2;101;0;0~",
        "q#1;1;361;50;50~",
        "q#1;9;0;0;0~",
        "q#2;2;0;0~",
        "q\"1;1;4096;257@",
        "q\"1;1;1;4097@",
        "q~\"1;1;1;1",
        "q@\x1b",
    ] {
        assert!(Sixel::parse(input.as_bytes()).is_none(), "{input:?}");
    }
    let overdraw = format!("q{}", "!4096~$".repeat(171));
    assert!(Sixel::parse(overdraw.as_bytes()).is_none());
    let tall = format!("q{}~", "-".repeat(682));
    assert!(Sixel::parse(tall.as_bytes()).is_none());
    let large = b"q\"1;1;4096;256@";
    assert_eq!(Sixel::parse(large).unwrap().dimensions(), (4096, 256));
}

#[test]
fn every_feed_boundary_projects_shared_rows_and_resolves_the_background() {
    let wire = b"A\x1bP;2q\"1;1;3;6#0;2;20;40;60!2~\x1b\\Z";
    for cut in 0..=wire.len() {
        let mut terminal = terminal();
        terminal.set_color_defaults(TerminalDefaultColors {
            background: (11, 22, 33),
            ..Default::default()
        });
        assert!(terminal.feed(&wire[..cut]).unwrap().is_empty());
        assert!(terminal.feed(&wire[cut..]).unwrap().is_empty());
        let frame = terminal.frame().unwrap();
        let (column, image, slice) = frame.inline_images(0).next().unwrap();
        assert_eq!((column, image.columns(), image.rows(), slice), (1, 2, 2, 0));
        let (_, next, slice) = frame.inline_images(1).next().unwrap();
        assert_eq!((next.id(), slice), (image.id(), 1));
        let pixels = image.raster().unwrap().rgba();
        assert_eq!(
            pixels,
            [51, 102, 153, 255, 51, 102, 153, 255, 11, 22, 33, 255].repeat(6)
        );
        assert_eq!((frame.cursor().row, frame.cursor().col), (1, 4));
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn sixel_discovery_and_kitty_admission_are_independent() {
    let kitty = b"\x1b_Ga=T,i=1,s=1,v=1,f=24;AAAA\x1b\\";
    let sixel = b"\x1bPq@\x1b\\";
    let mut term = Terminal::new(5, 8).unwrap();
    assert_eq!(term.feed(b"\x1b[c").unwrap(), b"\x1b[?62;22c");
    term.enable_inline_graphics((2, 4), |_, _, _| None);
    term.feed(sixel).unwrap();
    assert!(term.frame().unwrap().inline_images(0).next().is_none());
    term.enable_sixel((2, 4));
    assert_eq!(
        term.feed(b"\x1b[c\x1bZ").unwrap(),
        b"\x1b[?62;4;22c\x1b[?62;4;22c"
    );
    term.feed(sixel).unwrap();
    assert_eq!(term.feed(kitty).unwrap(), b"\x1b_Gi=1;OK\x1b\\");
    assert_eq!(term.frame().unwrap().inline_images(0).count(), 2);
    term.feed(b"\x1b_Ga=d,d=A\x1b\\").unwrap();
    let frame = term.frame().unwrap();
    let mut images = frame.inline_images(0);
    assert_eq!(images.next().unwrap().0, 0);
    assert!(images.next().is_none());

    let mut term = terminal();
    assert!(term.feed(kitty).unwrap().is_empty());
    assert!(term.frame().unwrap().inline_images(0).next().is_none());
    term.enable_inline_graphics((2, 4), |_, _, _| None);
    assert_eq!(term.feed(kitty).unwrap(), b"\x1b_Gi=1;OK\x1b\\");
    term.feed(b"\x1bc").unwrap();
    term.feed(sixel).unwrap();
    assert_eq!(term.frame().unwrap().inline_images(0).count(), 1);
    term.enable_device_answers();
    assert_eq!(term.feed(b"\x1b[c\x1bZ").unwrap(), b"\x1b[?1;2c\x1b[?1;2c");
}

#[test]
fn only_sixel_can_cross_the_ordinary_dcs_limit_and_overflow_recovers() {
    let mut term = terminal();
    let packet = format!("\x1bP1;1q{}@\x1b\\", "#1".repeat(3000));
    for chunk in packet.as_bytes().chunks(3) {
        assert!(term.feed(chunk).unwrap().is_empty());
    }
    assert_eq!(term.frame().unwrap().inline_images(0).count(), 1);
    let oversized_query = format!("\x1bP$q{}\x1b\\", "m".repeat(5000));
    assert!(term.feed(oversized_query.as_bytes()).unwrap().is_empty());
    for chunk in oversized_query.as_bytes().chunks(111) {
        assert!(term.feed(chunk).unwrap().is_empty());
    }
    assert!(!term.feed(b"\x1bP$qm\x1b\\").unwrap().is_empty());

    term.feed(b"\x1bPq@").unwrap();
    for _ in 0..MAX_PAYLOAD_BYTES / 8192 {
        term.feed(&[b' '; 8192]).unwrap();
    }
    term.feed(b"tail\x1b\\OK").unwrap();
    assert_eq!(term.frame().unwrap().inline_images(0).count(), 1);
    assert!(term.visible_text().contains("OK"));
    assert!(!term.visible_text().contains("tail"));
}

#[test]
fn cancellation_invalid_images_and_unplaceable_rows_leave_no_partial_pixels() {
    let mut term = terminal();
    term.feed(b"\x1bPq#1~\x18\x1bPq@!100000~\x1b\\\x1bPq!33@\x1b\\")
        .unwrap();
    let frame = term.frame().unwrap();
    assert!(frame.inline_images(0).next().is_none());
    assert_eq!((frame.cursor().row, frame.cursor().col), (0, 0));
    term.feed(b"\x1bPq~\x1b\\").unwrap();
    assert_eq!(term.frame().unwrap().inline_images(0).count(), 1);
}

#[test]
fn a_published_sixel_frame_counts_against_the_kitty_byte_budget() {
    let mut term = Terminal::new(5, 8).unwrap();
    term.enable_sixel((256, 256));
    term.enable_inline_graphics((256, 256), |_, _, _| None);
    term.feed(b"\x1bPq\"1;1;1024;1024@\x1b\\").unwrap();
    let held = term.frame().unwrap();
    term.feed(b"\x1b[2J\x1b[H").unwrap();
    assert!(term.frame().unwrap().inline_images(0).next().is_none());
    let kitty = b"\x1b_Ga=T,i=9,s=1,v=1,f=24;AAAA\x1b\\";
    assert!(term.feed(kitty).unwrap().starts_with(b"\x1b_Gi=9;ENOSPC:"));
    drop(held);
    assert_eq!(term.feed(kitty).unwrap(), b"\x1b_Gi=9;OK\x1b\\");
}

#[test]
fn imagemagick_sixel_output_round_trips_all_planes() {
    // `convert ppm:- sixel:-` for a 3x2 primary-color test pattern.
    let image =
        Sixel::parse(b"0;0;0q\"1;1;3;2#0;2;100;0;0#1;2;0;100;0#2;2;0;0;100#0@?A$#1A?@$#2?B-")
            .unwrap();
    assert_eq!(image.dimensions(), (3, 2));
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    assert_eq!(
        image.into_rgba8((0, 0, 0)).unwrap(),
        [red, blue, green, green, blue, red].concat()
    );
}

#[test]
fn background_tracks_reverse_video_with_and_without_host_palette() {
    for theme in [false, true] {
        let mut term = terminal();
        if theme {
            term.set_color_defaults(TerminalDefaultColors {
                foreground: (3, 5, 7),
                background: (2, 4, 6),
                ..Default::default()
            });
        }
        term.feed(b"\x1b[?5h\x1bPq?\x1b\\").unwrap();
        let frame = term.frame().unwrap();
        let (r, g, b) = frame.resolved_colors(0, 1).unwrap().background;
        assert_eq!((r, g, b), if theme { (3, 5, 7) } else { (255, 255, 255) });
        assert_eq!(
            frame
                .inline_images(0)
                .next()
                .unwrap()
                .1
                .raster()
                .unwrap()
                .rgba(),
            [r, g, b, 255]
        );
    }
}

#[test]
fn graphics_reads_are_opt_in_and_follow_live_geometry_and_rgba_limit() {
    use jterm_engine::native_window_ops::NativeWindowPixels;
    let mut term = Terminal::new(6, 16).unwrap();
    let queries = b"\x1b[?1;1S\x1b[?2;4;0S";
    assert!(term.feed(queries).unwrap().is_empty());
    term.enable_sixel((2, 4));
    assert_eq!(
        term.feed(queries).unwrap(),
        b"\x1b[?1;0;256S\x1b[?2;0;32;24S"
    );
    term.set_window_pixels(
        6,
        16,
        NativeWindowPixels::Viewport {
            width: 47,
            height: 36,
        },
    )
    .unwrap();
    assert_eq!(term.feed(b"\x1b[?2;1S").unwrap(), b"\x1b[?2;0;47;36S");
    term.set_window_pixels(
        6,
        16,
        NativeWindowPixels::Cell {
            width: 128,
            height: 128,
        },
    )
    .unwrap();
    assert_eq!(term.feed(b"\x1b[?2;4S").unwrap(), b"\x1b[?2;0;2048;512S");
    assert!(term
        .feed(b"\x1b[?1:1S\x1b[?1;0;256S\x1b[?2;3;6;9S")
        .unwrap()
        .is_empty());
}
