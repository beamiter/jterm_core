#![cfg(feature = "ffmpeg")]

use base64::{engine::general_purpose::STANDARD, Engine};
use jterm_engine::terminal::{InlineMediaStore, STREAM_MAGIC};
use jterm_media::{
    decode_extended, enable_graphics, stream_info, take_stream_input, Terminal,
    MAX_MEDIA_PIXELS_BYTES,
};
use std::{io::Read, sync::Arc};

fn message(id: u64, seq: u32, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::from(*STREAM_MAGIC);
    body.extend(id.to_be_bytes());
    body.extend(seq.to_be_bytes());
    body.extend(data);
    body
}

fn open(id: u64) -> Vec<u8> {
    message(id, 0, &[1, 64, 0, 180, 24, 1])
}

fn packet(body: &[u8]) -> String {
    format!(
        "\x1b]1337;File=inline=1;size={}:{}\x07",
        body.len(),
        STANDARD.encode(body)
    )
}

#[test]
fn interleaved_streams_keep_one_placement_and_only_their_own_packets() {
    let mut terminal = Terminal::new(24, 100).unwrap();
    enable_graphics(&mut terminal, (8, 16));
    let feed = |terminal: &mut Terminal, data: &[u8]| {
        for b in packet(data).as_bytes() {
            terminal.feed(&[*b]).unwrap();
        }
    };
    feed(&mut terminal, &open(1));
    let raster = |t: &mut Terminal, row| {
        t.frame()
            .unwrap()
            .inline_images(row)
            .next()
            .unwrap()
            .1
            .shared_raster()
            .unwrap()
    };
    let a = raster(&mut terminal, 0);
    assert!(a.is_stream());
    assert_eq!((a.width(), a.height()), (320, 180));
    assert_eq!(a.frame_count(), 1);
    assert!(a.rgba().iter().all(|&c| c == 0));
    let info = stream_info(&a).unwrap();
    assert_eq!(info.fps, 24);
    assert!(info.has_audio && !info.av1);
    let mut first = take_stream_input(&a).unwrap();
    assert!(take_stream_input(&a).is_none());
    terminal.feed(b"\x1b[13;1H").unwrap();
    feed(&mut terminal, &open(2));
    let b = raster(&mut terminal, 12);
    let mut second = take_stream_input(&b).unwrap();
    terminal.feed(b"\x1b[24;100HX").unwrap(); // pending wrap is not a new placement
    for (id, n, data) in [
        (2, 1, "b"),
        (1, 1, "x"),
        (2, 2, "y"),
        (2, 3, ""),
        (1, 2, "z"),
        (1, 3, ""),
    ] {
        feed(&mut terminal, &message(id, n, data.as_bytes()));
    }
    let mut bytes = vec![];
    first.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"xz");
    bytes.clear();
    second.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"by");
    assert!(Arc::ptr_eq(&a, &raster(&mut terminal, 0)));
    assert!(Arc::ptr_eq(&b, &raster(&mut terminal, 12)));
}

#[test]
fn reservations_and_dropped_or_replayed_envelopes_are_bounded() {
    for header in [
        [0, 0, 0, 2, 1, 0],
        [5, 1, 2, 208, 24, 0],
        [1, 2, 3, 4, 0, 0],
        [1, 2, 3, 4, 61, 0],
        [1, 2, 3, 4, 24, 4],
    ] {
        assert!(decode_extended(&message(4, 0, &header), usize::MAX).is_none());
    }
    assert!(decode_extended(&open(0), usize::MAX).is_none());
    assert!(decode_extended(&open(1), 1_000_000).is_none());
    let mut store = InlineMediaStore::default();
    let add = |s: &mut InlineMediaStore| {
        let file = format!("inline=1:{}", STANDARD.encode(open(8)));
        s.decode_file(file.as_bytes(), (8, 16), (80, 24), 0, decode_extended)
    };
    let placement = add(&mut store).unwrap();
    let charge = placement.raster.retained_bytes();
    assert_eq!(store.retained_bytes(), charge);
    assert!(charge > 4 * 320 * 180 && charge <= MAX_MEDIA_PIXELS_BYTES);
    assert!(add(&mut store).is_none());
    let sink = placement.raster.stream().unwrap();
    for seq in 1..=64 {
        assert!(sink.push(seq, &[1; 32768]));
    }
    assert!(!sink.push(65, b"a"));
    let mut received = vec![];
    take_stream_input(&placement.raster)
        .unwrap()
        .read_to_end(&mut received)
        .unwrap();
    assert_eq!(received.len(), 64 * 32768);
    drop(placement);
    assert_eq!(store.retained_bytes(), 0);
    let replacement = add(&mut store).unwrap();
    let sink = replacement.raster.stream().unwrap();
    assert!(!sink.push(2, b"out of order"));
    assert!(!sink.push(1, b"late"));
}

#[test]
fn input_timeout_is_retryable_but_eof_is_final() {
    let raster = decode_extended(&open(4), usize::MAX).unwrap();
    let mut input = take_stream_input(&raster).unwrap();
    assert_eq!(
        input.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::TimedOut
    );
    let sink = raster.stream().unwrap();
    assert!(sink.push(1, b"abc"));
    assert!(sink.push(2, &[]));
    assert!(!sink.push(3, b"x"));
    let mut bytes = vec![];
    input.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"abc");
}

#[test]
fn observer_before_owner_leaves_the_single_decoder_input_intact() {
    let raster = decode_extended(&open(5), usize::MAX).unwrap();
    let sink = raster.stream().unwrap();
    assert!(sink.push(1, b"prefix"));
    for _ in 0..2 {
        let sample = jterm_media::sample_stream(&raster, std::time::Instant::now(), false).unwrap();
        assert_eq!(sample.index, 0);
        assert!(sample.next_in.is_some());
    }
    let mut input =
        take_stream_input(&raster).expect("the owner can still choose a native decoder");
    assert!(take_stream_input(&raster).is_none());
    assert!(sink.push(2, b"suffix"));
    assert!(sink.push(3, &[]));
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"prefixsuffix");
}

#[test]
fn tiny_packets_can_accumulate_during_cold_window_startup() {
    let raster = decode_extended(&open(4), usize::MAX).unwrap();
    let sink = raster.stream().unwrap();
    for seq in 1..=4096 {
        assert!(sink.push(seq, &[seq as u8]));
    }
    assert!(sink.push(4097, &[]));
    let mut received = vec![];
    take_stream_input(&raster)
        .unwrap()
        .read_to_end(&mut received)
        .unwrap();
    assert_eq!(received, (1..=4096).map(|i| i as u8).collect::<Vec<_>>());
}
