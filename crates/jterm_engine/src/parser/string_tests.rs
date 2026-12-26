use super::*;

fn extended_parser(profile: ParserProfile, pending_bytes: usize) -> Parser {
    let mut parser = Parser::with_bounded_profile(
        ParserLimits {
            pending_bytes,
            kitty_recovery_bytes: 0,
        },
        profile,
    )
    .unwrap();
    parser.enable_inline_media_packets();
    parser.enable_clipboard_packets();
    parser.enable_sixel_packets();
    parser
}

#[test]
fn extended_string_headers_must_fit_the_ordinary_limit_at_every_split() {
    for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
        for (intro, header, kind) in [
            (b']', b"1337;File=".as_slice(), StringKind::Osc),
            (b']', b"52;", StringKind::Osc),
            (b'P', b"1;2;3q", StringKind::Dcs),
        ] {
            let payload = [header, &[b'x'; 64]].concat();
            let wire = [&[0x1b, intro], payload.as_slice(), b"\x1b\\Z"].concat();
            for pending_bytes in [header.len() - 1, header.len()] {
                for cut in 0..=wire.len() {
                    let mut parser = extended_parser(profile, pending_bytes);
                    let mut strings = 0;
                    let mut prints = 0;
                    for mut chunk in [&wire[..cut], b"", &wire[cut..]] {
                        parser.begin_feed();
                        loop {
                            let step = parser.next(chunk);
                            chunk = &chunk[step.consumed..];
                            match step.event {
                                Some(Event::String {
                                    kind: actual,
                                    payload: data,
                                    ..
                                }) => {
                                    assert_eq!(actual, kind);
                                    assert_eq!(data.as_ref(), payload);
                                    strings += 1;
                                }
                                Some(Event::Ascii(b"Z")) => prints += 1,
                                Some(Event::Boundary) => assert_ne!(step.consumed, 0),
                                None => {
                                    assert!(chunk.is_empty());
                                    break;
                                }
                                other => panic!("unexpected event {other:?}"),
                            }
                        }
                    }
                    let accepted = pending_bytes == header.len();
                    assert_eq!(
                        strings,
                        usize::from(accepted),
                        "header={header:?} cap={pending_bytes} cut={cut}"
                    );
                    assert_eq!(parser.rejected_count(), u64::from(!accepted));
                    assert_eq!(prints, 1);
                    assert_eq!(parser.retained_bytes(), 0);
                }
            }
        }
    }
}

#[test]
fn split_headers_apply_the_protocol_cap_even_when_the_ordinary_limit_is_larger() {
    for (intro, header, cap) in [
        (
            b']',
            b"52;".as_slice(),
            crate::clipboard::MAX_CLIPBOARD_BYTES * 4 / 3 + 32,
        ),
        (
            b']',
            b"1337;File=",
            crate::terminal::inline_media::PACKET_LIMIT,
        ),
        (b'P', b"1;2;3q", crate::sixel::MAX_PAYLOAD_BYTES),
    ] {
        let mut wire = vec![0x1b, intro];
        wire.extend_from_slice(header);
        wire.resize(2 + cap + 1, b'x');
        wire.extend_from_slice(b"\x1b\\Z");
        for cut in [0, 3, 2 + header.len() - 1, 2 + header.len()] {
            let mut parser = extended_parser(ParserProfile::EmberV1, cap + 1024);
            parser.begin_feed();
            assert!(parser.next(&wire[..cut]).event.is_none());
            parser.begin_feed();
            let rejected = parser.next(&wire[cut..]);
            assert_eq!(
                rejected.consumed + cut,
                2 + cap + 1,
                "header={header:?} cut={cut}"
            );
            assert!(matches!(rejected.event, Some(Event::Boundary)));
            assert_eq!(parser.rejected_count(), 1);
            assert_eq!(parser.retained_bytes(), 0);
            assert!(matches!(
                parser.next(b"\x1b\\Z").event,
                Some(Event::Boundary)
            ));
            assert_eq!(parser.next(b"Z").event, Some(Event::Ascii(b"Z")));
        }
    }
}

#[test]
fn clipboard_retirement_remembers_a_split_st() {
    let mut parser = extended_parser(ParserProfile::EmberV1, 128);
    parser.begin_feed();
    assert!(parser.next(b"\x1b]52;c;eA==\x1b").event.is_none());
    parser.retire_pending_clipboard_osc();
    parser.begin_feed();
    let end = parser.next(b"\\Z");
    assert_eq!(end.consumed, 1);
    assert_eq!(end.event, Some(Event::Boundary));
    assert_eq!(parser.next(b"Z").event, Some(Event::Ascii(b"Z")));
}

#[test]
fn bounded_st_never_grows_a_full_payload_buffer() {
    let limits = ParserLimits {
        pending_bytes: 4096,
        kitty_recovery_bytes: 0,
    };
    let data = [b'x'; 4096];
    for split in [false, true] {
        let mut parser = Parser::with_bounded_profile(limits, ParserProfile::EmberV1).unwrap();
        parser.begin_feed();
        assert!(parser
            .next(&[b"\x1bP".as_slice(), &data].concat())
            .event
            .is_none());
        let State::String { data: buffer, .. } = &parser.state else {
            panic!()
        };
        let capacity = buffer.capacity();
        let end = if split {
            parser.begin_feed();
            assert!(parser.next(b"\x1b").event.is_none());
            assert_eq!(parser.retained_bytes(), 4099);
            assert_eq!(parser.snapshot().pending_string.last(), Some(&0x1b));
            b"\\".as_slice()
        } else {
            b"\x1b\\"
        };
        parser.begin_feed();
        let Some(Event::String {
            payload: Cow::Owned(payload),
            ..
        }) = parser.next(end).event
        else {
            panic!("carried string did not complete");
        };
        assert_eq!(payload, data);
        assert_eq!(payload.capacity(), capacity);
    }
}
