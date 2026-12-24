use base64::{engine::general_purpose::STANDARD, Engine};
use image::{DynamicImage, ImageFormat};
use jterm_engine::terminal::Terminal;
use jterm_media::decode;
use std::{io::Cursor, sync::Arc, time::Duration};

const GIF: &[u8] = include_bytes!("data/colors.gif");
const APNG: &[u8] = include_bytes!("data/colors.png");
const WEBP: &[u8] = include_bytes!("data/colors.webp");
const WEBM: &[u8] = include_bytes!("data/colors.webm");
const IVF: &[u8] = include_bytes!("data/colors.ivf");

#[test]
fn animated_formats_keep_poster_and_repaint_at_frame_boundaries() {
    for (kind, bytes) in [
        ("gif", GIF),
        ("apng", APNG),
        ("webp", WEBP),
        ("vp8", IVF),
        ("webm", WEBM),
    ] {
        let image = decode(bytes, 2048).expect(kind);
        assert_eq!(image.frame_count(), 2, "{kind}");
        assert_eq!((image.width(), image.height()), (16, 16));
        let poster = image.sample(Duration::ZERO);
        assert_eq!(poster.rgba, image.rgba());
        assert!(poster.rgba[0] > 220 && poster.rgba[2] < 30, "{kind}");
        assert_eq!(poster.next_in, Some(Duration::from_millis(500)), "{kind}");
        let second = image.sample(Duration::from_millis(500));
        assert_eq!(second.index, 1);
        assert!(second.rgba[0] < 30 && second.rgba[2] > 220, "{kind}");
        let repeats = !matches!(kind, "vp8" | "webm");
        assert_eq!(second.next_in.is_some(), repeats, "{kind}");
        assert_eq!(
            image.sample(Duration::from_secs(1)).index,
            usize::from(!repeats),
            "{kind}"
        );
        assert!(decode(bytes, 2047).is_none(), "{kind}");
    }
}

#[test]
fn still_decoders_limit_both_axes_and_total_bytes() {
    for format in [ImageFormat::Png, ImageFormat::WebP, ImageFormat::Jpeg] {
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(4, 3)
            .write_to(&mut buf, format)
            .unwrap();
        let img = decode(buf.get_ref(), 48).unwrap();
        assert_eq!(img.rgba(), [0, 0, 0, 255].repeat(12));
        assert_eq!(img.sample(Duration::MAX).next_in, None);
        assert!(decode(buf.get_ref(), 47).is_none());
    }
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(4097, 1)
        .write_to(&mut buf, ImageFormat::Png)
        .unwrap();
    assert!(decode(buf.get_ref(), usize::MAX).is_none());
}

#[test]
fn osc_packet_to_history_keeps_one_shared_clip_and_no_raw_payload_in_text() {
    for bytes in [GIF, APNG, WEBP, IVF, WEBM] {
        let packet = format!(
            "\x1b]1337;File=name=YQ==;size={};width=4;inline=1:{}\x1b\\",
            bytes.len(),
            STANDARD.encode(bytes)
        );
        let mut t = Terminal::new(4, 10).unwrap();
        t.enable_inline_media((8, 16), decode);
        for part in packet.as_bytes().chunks(1) {
            assert!(t.feed(part).unwrap().is_empty());
        }
        let live = t.frame().unwrap();
        assert_eq!(live.cursor().paint_position(), (1, 4));
        let image = live.inline_images(0).next().unwrap().1;
        let raster = image.shared_raster().unwrap();
        assert_eq!(raster.frame_count(), 2);
        assert_eq!(image.id(), live.inline_images(1).next().unwrap().1.id());
        t.feed(b"\x1b[2S").unwrap();
        let page = t.history_page(0, 2).unwrap();
        assert!(page.text.trim().is_empty());
        let archived = page
            .inline_images(1)
            .next()
            .unwrap()
            .1
            .shared_raster()
            .unwrap();
        assert!(Arc::ptr_eq(&raster, &archived));
        assert_eq!(archived.sample(Duration::from_millis(600)).index, 1);
    }
}

#[test]
fn corrupt_or_unsupported_clips_return_no_partial_poster() {
    for end in 0..WEBM.len() {
        assert!(decode(&WEBM[..end], 2048).is_none());
    }
    let mut bad = WEBM.to_vec();
    let codec = bad.windows(5).position(|v| v == b"V_VP8").unwrap();
    bad[codec + 4] = b'9';
    assert!(decode(&bad, 2048).is_none());
    for end in 0..IVF.len() {
        assert!(decode(&IVF[..end], 2048).is_none());
    }
    for (at, value) in [(11, b'9'), (12, 17), (16, 0), (20, 0), (24, 3)] {
        let mut file = IVF.to_vec();
        file[at] = value;
        assert!(decode(&file, 4096).is_none());
    }
    let mut file = IVF.to_vec();
    let second = 44 + u32::from_le_bytes(file[32..36].try_into().unwrap()) as usize;
    file[second + 4..second + 12].fill(0);
    assert!(decode(&file, 2048).is_none());
    for bytes in [b"".as_slice(), b"GIF89a", b"\x89PNG\r\n\x1a\n", b"<svg/>"] {
        assert!(decode(bytes, usize::MAX).is_none());
    }
}

#[test]
fn gif_without_loop_extension_stops_and_finite_repeats_include_first_play() {
    let start = GIF.windows(11).position(|s| s == b"NETSCAPE2.0").unwrap() - 3;
    let mut once = GIF.to_vec();
    once.drain(start..start + 19);
    let image = decode(&once, 2048).unwrap();
    assert_eq!(image.sample(Duration::from_secs(1)).index, 1);
    assert!(image.sample(Duration::from_millis(500)).next_in.is_none());
    let mut twice = GIF.to_vec();
    twice[start + 16] = 1;
    let image = decode(&twice, 2048).unwrap();
    assert_eq!(image.sample(Duration::from_secs(1)).index, 0);
    assert_eq!(image.sample(Duration::from_secs(2)).index, 1);
}

#[test]
fn combined_profile_keeps_protocols_separate_in_one_feed() {
    let mut t = Terminal::new(3, 20).unwrap();
    t.enable_grapheme_clusters();
    jterm_media::enable_graphics(&mut t, (8, 16));
    let mut png = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(1, 1)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let packet = format!("\x1b[38;2;7;19;255m👩🏽‍💻\x1b_Ga=T,f=100,i=1;{}\x1b\\\x1bPq@\x1b\\\x1b]1337;File=inline=1:{}\x07!", STANDARD.encode(png.get_ref()), STANDARD.encode(WEBM));
    assert_eq!(t.feed(packet.as_bytes()).unwrap(), b"\x1b_Gi=1;OK\x1b\\");
    let f = t.frame().unwrap();
    assert_eq!(f.row_graphemes(0).next().unwrap().text(), "👩🏽‍💻");
    assert_eq!(f.resolved_colors(0, 0).unwrap().foreground, (7, 19, 255));
    let spans = f
        .inline_images(0)
        .map(|(x, i, _)| (x, i.raster().unwrap().frame_count()))
        .collect::<Vec<_>>();
    assert_eq!(spans, [(2, 1), (3, 1), (4, 2)]);
    assert_eq!(f.rows()[0].cells[6].character, '!');
}
