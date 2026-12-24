use jterm_engine::terminal::{InlineRaster, Terminal, MAX_MEDIA_BYTES, MAX_MEDIA_FRAMES};
use std::{num::NonZeroU32, time::Duration};

fn terminal() -> Terminal {
    let mut t = Terminal::new(6, 20).unwrap();
    t.enable_inline_media((8, 16), |bytes, _| InlineRaster::new(1, 1, bytes.to_vec()));
    t
}

const ONE: &[u8] = b"\x1b]1337;File=inline=1:AQIDBA==\x07";

#[test]
fn both_terminators_all_feed_splits_and_display_geometry() {
    for (attrs, size, axes) in [
        ("", (1, 1), (false, false)),
        (";width=auto;height=auto", (1, 1), (false, false)),
        (";width=20%", (4, 2), (true, false)),
        (";height=17px", (4, 2), (false, true)),
        (";width=5;height=1", (2, 1), (false, true)),
        (
            ";width=5;height=1;preserveAspectRatio=0",
            (5, 1),
            (true, true),
        ),
    ] {
        for end in ["\x07", "\x1b\\"] {
            let packet =
                format!("\x1b]1337;File=name=YS5naWY=;size=4;inline=1{attrs}:AQIDBA=={end}!");
            for cut in 0..=packet.len() {
                let mut t = terminal();
                assert!(t.feed(&packet.as_bytes()[..cut]).unwrap().is_empty());
                assert!(t.feed(&packet.as_bytes()[cut..]).unwrap().is_empty());
                let f = t.frame().unwrap();
                let image = f.inline_images(0).next().unwrap().1;
                assert_eq!((image.columns(), image.rows()), size);
                assert_eq!(image.explicit_dimensions(), axes);
                assert_eq!(image.raster().unwrap().rgba(), [1, 2, 3, 4]);
                assert_eq!(
                    f.rows()[size.1 as usize - 1].cells[size.0 as usize].character,
                    '!'
                );
            }
        }
    }
}

#[test]
fn files_are_opt_in_and_never_admit_downloads_or_incomplete_placements() {
    let mut off = Terminal::new(2, 4).unwrap();
    off.feed(ONE).unwrap();
    assert!(off.frame().unwrap().inline_images(0).next().is_none());
    for field in [
        "name=YQ==",
        "inline=0",
        "inline=1;inline=1",
        "inline=1;width=0",
        "inline=1;size=3",
        "inline=1;width=101%",
        "inline=1;width=-2",
        "inline=1;height=1px;height=auto",
        "inline=1;unknown=1",
    ] {
        let mut t = terminal();
        t.feed(format!("\x1b]1337;File={field}:AQIDBA==\x07Z").as_bytes())
            .unwrap();
        let f = t.frame().unwrap();
        assert!(f.inline_images(0).next().is_none());
        assert_eq!(f.rows()[0].cells[0].character, 'Z');
    }
    for packet in [
        b"\x1b]1337;File=inline=1:AQIDBA==\x18".as_slice(),
        b"\x1b]1337;File=inline=1:AQIDBA==\x1a",
        b"\x1b]1337;File=inline=1:AQIDBA!*\x07",
    ] {
        let mut t = terminal();
        t.feed(packet).unwrap();
        assert!(t.frame().unwrap().inline_images(0).next().is_none());
    }
}

#[test]
fn file_cap_is_local_to_the_exact_prefix_and_overflow_recovers_after_st() {
    let mut t = terminal();
    t.enable_inline_media((8, 16), |bytes, _| {
        InlineRaster::new(1, 1, bytes[..4].to_vec())
    });
    for prefix in [
        b"\x1b]1337;File=inline=1:".as_slice(),
        b"\x1b]1337;Other=inline=1:",
        b"\x1b]2;",
    ] {
        t.feed(prefix).unwrap();
        t.feed(&[b'A'; 8192]).unwrap();
        t.feed(b"\x07").unwrap();
    }
    assert_eq!(t.frame().unwrap().inline_images(0).count(), 1);
    t.feed(b"\x1b]1337;File=inline=1:").unwrap();
    for _ in 0..(MAX_MEDIA_BYTES.div_ceil(3) * 4 + 2048).div_ceil(65536) {
        t.feed(&[b'A'; 65536]).unwrap();
    }
    t.feed(b"\x1b[H\x1b[2J\x1b").unwrap();
    t.feed(b"\\X").unwrap();
    let frame = t.frame().unwrap();
    assert_eq!(frame.inline_images(0).count(), 1);
    assert_eq!(frame.rows()[0].cells[1].character, 'X');
}

#[test]
fn retained_rasters_stay_charged_across_clear_and_reconfiguration() {
    let mut t = terminal();
    let mut retained = Vec::new();
    for _ in 0..32 {
        t.feed(ONE).unwrap();
        retained.push(
            t.frame()
                .unwrap()
                .inline_images(0)
                .next()
                .unwrap()
                .1
                .shared_raster()
                .unwrap(),
        );
        t.feed(b"\x1b[H\x1b[2J").unwrap();
    }
    t.enable_inline_media((1, 1), |bytes, _| InlineRaster::new(1, 1, bytes.to_vec()));
    t.feed(ONE).unwrap();
    assert!(t.frame().unwrap().inline_images(0).next().is_none());
    retained.clear();
    t.feed(ONE).unwrap();
    assert_eq!(t.frame().unwrap().inline_images(0).count(), 1);
}

#[test]
fn timeline_samples_absolute_time_and_stops_after_last_pass() {
    let ms = Duration::from_millis;
    let frames = vec![
        (vec![0; 4], ms(30)),
        (vec![1; 4], ms(70)),
        (vec![2; 4], ms(100)),
    ];
    let r = InlineRaster::from_frames(1, 1, frames, NonZeroU32::new(2)).unwrap();
    for (at, index, next) in [
        (0, 0, Some(30)),
        (30, 1, Some(70)),
        (199, 2, Some(1)),
        (200, 0, Some(30)),
        (299, 1, Some(1)),
        (300, 2, None),
        (800, 2, None),
    ] {
        let sample = r.sample(ms(at));
        assert_eq!(sample.index, index);
        assert_eq!(sample.rgba, [index as u8; 4]);
        assert_eq!(sample.next_in, next.map(ms));
    }
    assert_eq!(r.sample(Duration::MAX).index, 2);
    for bad in [
        vec![],
        vec![(vec![0; 4], ms(0))],
        vec![(vec![0; 4], ms(1)), (vec![1; 3], ms(2))],
        vec![(vec![0; 4], ms(1)); MAX_MEDIA_FRAMES + 1],
        vec![(vec![0; 4], Duration::MAX)],
    ] {
        assert!(InlineRaster::from_frames(1, 1, bad, None).is_none());
    }
}

#[test]
fn measured_cell_size_overrides_fallback_and_large_stills_fit_remaining_columns() {
    use jterm_engine::native_window_ops::NativeWindowPixels;
    let mut t = terminal();
    t.set_window_pixels(
        6,
        20,
        NativeWindowPixels::Cell {
            width: 10,
            height: 10,
        },
    )
    .unwrap();
    t.feed(b"\x1b]1337;File=inline=1;width=19px:AQIDBA==\x07")
        .unwrap();
    assert_eq!(t.frame().unwrap().cursor().paint_position(), (1, 2));
    t.enable_inline_media((8, 16), |_, _| InlineRaster::new(300, 30, vec![17; 36000]));
    t.feed(ONE).unwrap();
    let f = t.frame().unwrap();
    let image = f.inline_images(1).find(|(col, _, _)| *col == 2).unwrap().1;
    assert_eq!(image.source_rect(), Some((0, 0, 300, 30)));
    assert_eq!((image.columns(), image.rows()), (18, 2));
    assert_eq!(image.explicit_dimensions(), (true, false));
}

#[test]
fn osc_cannot_displace_named_kitty_images() {
    let mut t = terminal();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    let reply = t
        .feed(b"\x1b_Ga=T,i=1,p=2,C=1,s=1,v=1;AQIDBA==\x1b\\")
        .unwrap();
    assert!(reply.ends_with(b";OK\x1b\\"));
    let before = t.frame().unwrap();
    t.feed(ONE).unwrap();
    let after = t.frame().unwrap();
    assert_eq!(
        before.inline_image_rows(0).next(),
        after.inline_image_rows(0).next()
    );
    assert_eq!(after.cursor().paint_position(), (0, 0));
}
