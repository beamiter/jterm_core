use jterm_engine::terminal::Terminal;

#[test]
fn dec_status_reports_are_read_only_and_survive_every_partition() {
    for (query, response) in [
        (b"\x1b[?55n".as_slice(), b"\x1b[?53n".as_slice()),
        (b"\x1b[?56n".as_slice(), b"\x1b[?57;0n".as_slice()),
        (b"\x1b[?0055n".as_slice(), b"\x1b[?53n".as_slice()),
        (b"\x1b[?62n".as_slice(), b"\x1b[0*{".as_slice()),
        (b"\x1b[?0062n".as_slice(), b"\x1b[0*{".as_slice()),
        (b"\x1b[?75n".as_slice(), b"\x1b[?70n".as_slice()),
        (b"\x1b[?0075n".as_slice(), b"\x1b[?70n".as_slice()),
        (b"\x1b[?85n".as_slice(), b"\x1b[?83n".as_slice()),
        (b"\x1b[?0085n".as_slice(), b"\x1b[?83n".as_slice()),
    ] {
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(4, 16).unwrap();
            terminal
                .feed(b"\x1b[31;44mTEXT\x1b[2;3H\x1b[?1000;1006h")
                .unwrap();
            let before = terminal.frame().unwrap();
            let mut reply = terminal.feed(&query[..split]).unwrap();
            reply.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(reply, response);
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn locator_queries_keep_their_private_single_parameter_namespace() {
    for query in [
        b"\x1b[55n".as_slice(),
        b"\x1b[56n",
        b"\x1b[>55n",
        b"\x1b[?55$n",
        b"\x1b[?55;0n",
        b"\x1b[?55:0n",
        b"\x1b[?54n",
    ] {
        let mut terminal = Terminal::new(4, 16).unwrap();
        let before = terminal.frame().unwrap();
        assert!(terminal.feed(query).unwrap().is_empty(), "{query:?}");
        assert_eq!(terminal.frame().unwrap(), before);
    }
}

#[test]
fn absent_printer_status_is_read_only_and_partition_independent() {
    for packet in [b"\x1b[?15n".as_slice(), b"\x1b[?0015n"] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 16).unwrap();
            terminal.feed(b"\x1b[31;44mTEXT\x1b[2;3H").unwrap();
            let before = terminal.frame().unwrap();
            let mut reply = terminal.feed(&packet[..split]).unwrap();
            reply.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(reply, b"\x1b[?13n");
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn printer_status_rejects_other_namespaces_and_parameter_lists() {
    for packet in [
        b"\x1b[15n".as_slice(),
        b"\x1b[>15n",
        b"\x1b[?15$n",
        b"\x1b[?15;0n",
        b"\x1b[?15:0n",
    ] {
        let mut terminal = Terminal::new(4, 16).unwrap();
        let before = terminal.frame().unwrap();
        assert!(terminal.feed(packet).unwrap().is_empty(), "{packet:?}");
        assert_eq!(terminal.frame().unwrap(), before);
    }
}

#[test]
fn macro_integrity_and_session_status_reject_malformed_queries_at_every_split() {
    for query in [62, 75, 85] {
        for packet in [
            format!("\x1b[{query}n"),
            format!("\x1b[>{query}n"),
            format!("\x1b[={query}n"),
            format!("\x1b[?{query}$n"),
            format!("\x1b[?{query};0n"),
            format!("\x1b[?{query}:0n"),
        ] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 16).unwrap();
                terminal.feed(b"\x1b[31;44mTEXT\x1b[2;3H").unwrap();
                let before = terminal.frame().unwrap();
                let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert!(reply.is_empty(), "split {split}, packet {packet:?}");
                assert_eq!(terminal.frame().unwrap(), before);
            }
        }
    }
}

#[test]
fn hosted_no_macro_checksum_replies_echo_the_bounded_decimal_id() {
    // XTerm(398) and VTE 0.80.1 both report these explicit request IDs.
    // The unlabeled request uses the XTerm spelling of the default ID.
    let packet = concat!(
        "\x1b[?62n\x1b[?63n\x1b[?63;0n",
        "\x1b[?0063;002718n\x1b[?63;65535n\x1b[?63;65536n\x1b[6n",
    )
    .as_bytes();
    let expected = concat!(
        "\x1b[0*{\x1bP0!~0000\x1b\\\x1bP0!~0000\x1b\\",
        "\x1bP2718!~0000\x1b\\\x1bP65535!~0000\x1b\\\x1bP65535!~0000\x1b\\\x1b[2;3R",
    )
    .as_bytes();
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 16).unwrap();
        terminal.feed(b"\x1b[31;44mTEXT\x1b[2;3H").unwrap();
        let before = terminal.frame().unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, expected, "split {split}");
        assert_eq!(terminal.frame().unwrap(), before);
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn hosted_macro_checksum_rejects_malformed_ids_and_wrong_namespaces() {
    for packet in [
        b"\x1b[63;7n".as_slice(),
        b"\x1b[>63;7n",
        b"\x1b[?63;7$n",
        b"\x1b[?63:7n",
        b"\x1b[?63;7:8n",
        b"\x1b[?63;n",
        b"\x1b[?63;;7n",
        b"\x1b[?63;7;8n",
    ] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 16).unwrap();
            let before = terminal.frame().unwrap();
            let mut reply = terminal.feed(&packet[..split]).unwrap();
            reply.extend(terminal.feed(&packet[split..]).unwrap());
            assert!(reply.is_empty(), "split {split}, packet {packet:?}");
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(terminal.feed(b"\x1b[5n").unwrap(), b"\x1b[0n");
        }
    }
}

#[test]
fn macro_checksum_keeps_native_profile_query_admission() {
    use jterm_engine::{
        parser::Event,
        protocol_state::ProtocolState,
        screen::ScreenState,
        semantics::{dispatch_frost_legacy_csi, dispatch_local, Dispatch},
    };

    let mut protocol = ProtocolState::default();
    let mut ember = ScreenState::new(4, 16);
    let mut frost = ScreenState::new_frost_legacy(4, 16);
    let query = Event::Csi {
        raw_params: b"63;2718".to_vec(),
        params: vec![63, 2718],
        colon_flags: vec![false, false],
        private_prefix: Some(b'?'),
        intermediates: Vec::new(),
        final_byte: b'n',
    };
    assert_eq!(
        dispatch_local(&mut ember, &mut protocol, &query),
        Dispatch::Unhandled
    );
    assert_eq!(
        dispatch_frost_legacy_csi(
            &mut frost,
            &mut protocol,
            b"63;2718",
            &[63, 2718],
            b'n',
            Some(b'?'),
            b""
        ),
        Dispatch::Unhandled,
    );
}
