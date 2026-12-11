use jterm_engine::{
    kitty_graphics::{parse_command, Caps, Error},
    terminal::Terminal,
};
fn terminal() -> Terminal {
    let mut t = Terminal::new(5, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn hosted_raw_zlib_queries_accept_real_client_metadata_and_preserve_legacy_refusal() {
    let packets = [
        b"\x1b_Ga=q,i=2,f=24,s=2,v=2,o=z;eJzjEpHjgiEABdQA8Q==\x1b\x5c".as_slice(),
        b"\x1b_Ga=q,i=4,f=32,s=2,v=2,o=z;eJzjEpH7z4WEASQUBO0=\x1b\x5c".as_slice(),
        b"\x1b_Ga=q,i=45,s=32,v=32,S=33,o=z;eJztw7ENAAAIA6C9s7P/f1n/MJCQ2UZVVVV9/QACkew9\x1b\\"
            .as_slice(),
    ];
    for (packet, reply) in packets.into_iter().zip([
        b"\x1b_Gi=2;OK\x1b\\".as_slice(),
        b"\x1b_Gi=4;OK\x1b\\",
        b"\x1b_Gi=45;OK\x1b\\",
    ]) {
        for split in 0..=packet.len() {
            let mut t = terminal();
            let mut actual = t.feed(&packet[..split]).unwrap();
            actual.extend(t.feed(&packet[split..]).unwrap());
            assert_eq!(actual, reply, "split={split}");
        }
    }
    assert_eq!(
        parse_command(b"Gf=32,s=1,v=1,o=z;AA==", &Caps::SCREEN).unwrap_err(),
        Error::NotSupported("compression")
    );
}

#[test]
fn chunked_compression_inherits_metadata_and_matches_uncompressed_pixels() {
    let encoded = "eJzjEpH7z4WEASQUBO0=";
    for split in 1..encoded.len() {
        for final_control in ["m=0", ""] {
            let last = format!("\x1b_G{final_control};{}\x1b\\", &encoded[split..]);
            for cut in 0..=last.len() {
                let mut t = terminal();
                let first = format!(
                    "\x1b_Ga=T,i=7,f=32,s=2,v=2,C=1,o=z,m=1;{}\x1b\\",
                    &encoded[..split]
                );
                assert!(t.feed(first.as_bytes()).unwrap().is_empty());
                assert!(t.frame().unwrap().inline_images(0).next().is_none());
                let mut reply = t.feed(&last.as_bytes()[..cut]).unwrap();
                reply.extend(t.feed(&last.as_bytes()[cut..]).unwrap());
                assert_eq!(reply, b"\x1b_Gi=7;OK\x1b\\");
                let frame = t.frame().unwrap();
                let (_, image, _) = frame.inline_images(0).next().unwrap();
                assert_eq!(image.raster().unwrap().rgba(), [10, 20, 30, 255].repeat(4));
                assert_eq!(
                    (
                        image.raster().unwrap().width(),
                        image.raster().unwrap().height()
                    ),
                    (2, 2)
                );
            }
        }
    }
}

#[test]
fn data_controls_do_not_authorize_placements_deletions_or_other_transports() {
    for action in ["p", "d", "f"] {
        for controls in ["o=z", "S=16"] {
            let mut t = terminal();
            let packet = format!("\x1b_Ga={action},i=2,{controls};\x1b\\");
            assert_eq!(
                t.feed(packet.as_bytes()).unwrap(),
                b"\x1b_Gi=2;ENOTSUP:unsupported image operation\x1b\\"
            );
        }
    }
    for controls in ["t=f,o=z", "t=s,S=16", "f=100,o=z,S=16", "O=0,o=z"] {
        let mut t = terminal();
        let packet = format!("\x1b_Ga=q,i=2,s=1,v=1,{controls};AA==\x1b\\");
        assert_eq!(
            t.feed(packet.as_bytes()).unwrap(),
            b"\x1b_Gi=2;ENOTSUP:unsupported image operation\x1b\\"
        );
    }
}

#[test]
fn invalid_compression_preserves_last_good_image_and_obeys_quiet_errors() {
    for data in [
        "eJxjZGJmAQAAGAA=",
        "eJxjZGJmAQAAGAAK",
        "eJxjZGJmAQAAGAALZXh0cmE=",
        "eJxjZGIGAAANAAc=",
        "eJxjZGJmYQUAACgAEA==",
    ] {
        let mut t = terminal();
        assert_eq!(
            t.feed(b"\x1b_Ga=T,i=9,s=1,v=1,C=1;AQIDBA==\x1b\\").unwrap(),
            b"\x1b_Gi=9;OK\x1b\\"
        );
        let before = t.frame().unwrap();
        let (_, original, _) = before.inline_images(0).next().unwrap();
        let raster = original.shared_raster().unwrap();
        let packet = format!("\x1b_Ga=T,i=9,s=1,v=1,C=1,o=z;{data}\x1b\\");
        assert_eq!(
            t.feed(packet.as_bytes()).unwrap(),
            b"\x1b_Gi=9;EINVAL:invalid image transfer\x1b\\"
        );
        let after = t.frame().unwrap();
        let (_, image, _) = after.inline_images(0).next().unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &raster,
            &image.shared_raster().unwrap()
        ));
        let quiet = format!("\x1b_Ga=q,i=10,s=1,v=1,o=z,q=2;{data}\x1b\\");
        assert!(t.feed(quiet.as_bytes()).unwrap().is_empty());
    }
}

#[test]
fn implicit_final_is_pending_only_and_retains_quiet_policy() {
    let mut t = terminal();
    assert!(t.feed(b"\x1b_G;eJxjZGJmAQAAGAAL\x1b\\").unwrap().is_empty());
    assert!(t.frame().unwrap().inline_images(0).next().is_none());
    assert!(!parse_command(b"G;AAAA", &Caps::SCREEN)
        .unwrap()
        .is_continuation());
    assert!(t
        .feed(b"\x1b_Ga=T,i=3,s=2,v=2,C=1,o=z,m=1;eJzj\x1b\\")
        .unwrap()
        .is_empty());
    assert!(t
        .feed(b"\x1b_Gq=1;EpH7z4WEASQUBO0=\x1b\\")
        .unwrap()
        .is_empty());
    let frame = t.frame().unwrap();
    assert_eq!(
        frame
            .inline_images(0)
            .next()
            .unwrap()
            .1
            .raster()
            .unwrap()
            .rgba(),
        [10, 20, 30, 255].repeat(4)
    );
    assert!(t
        .feed(b"\x1b_Ga=T,i=3,s=2,v=2,C=1,o=z,m=1;eJzj\x1b\\")
        .unwrap()
        .is_empty());
    assert!(t.feed(b"\x1b_Gq=2;invalid\x1b\\").unwrap().is_empty());
    assert_eq!(
        t.frame()
            .unwrap()
            .inline_images(0)
            .next()
            .unwrap()
            .1
            .raster()
            .unwrap()
            .rgba(),
        [10, 20, 30, 255].repeat(4)
    );
}
