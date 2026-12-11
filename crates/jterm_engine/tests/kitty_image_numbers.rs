use jterm_engine::{
    kitty_graphics::{parse_command, Caps},
    terminal::Terminal,
};
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 40).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn native_number_lifecycle_and_birth_order_match_at_every_split() {
    let cases:&[(&[u8],&[u8])]=&[
 (b"\x1b_Ga=p,I=17,C=1\x1b\\",b"\x1b_G,I=17;ENOENT:Put command refers to non-existent image with id: 0 and number: 17\x1b\\"),
 (b"\x1b_Ga=t,I=17,s=1,v=1;AQID/w==\x1b\\",b"\x1b_Gi=1,I=17;OK\x1b\\"),
 (b"\x1b_Ga=p,I=17,C=1\x1b\\",b"\x1b_Gi=1,I=17;OK\x1b\\"),
 (b"\x1b_Ga=t,I=17,s=1,v=1;BAUG/w==\x1b\\",b"\x1b_Gi=2,I=17;OK\x1b\\"),
 (b"\x1b_Ga=t,i=1,s=1,v=1;BwgJ/w==\x1b\\",b"\x1b_Gi=1;OK\x1b\\"),
 (b"\x1b_Ga=p,I=17,C=1\x1b\\",b"\x1b_Gi=2,I=17;OK\x1b\\"),
 (b"\x1b_Ga=d,d=N,I=17\x1b\\",b""),
 (b"\x1b_Ga=p,I=17,C=1\x1b\\",b"\x1b_Gi=1,I=17;OK\x1b\\"),
 (b"\x1b_Ga=p,i=1,I=17,C=1\x1b\\",b"\x1b_Gi=1,I=17;EINVAL:Must not specify both image id and image number\x1b\\"),
 (b"\x1b_Ga=q,I=17,s=1,v=1;AQID/w==\x1b\\",b""),
 (b"\x1b_Ga=q,i=71,e=d,d=N\x1b\\",b"\x1b_Gi=71,e=d,d=N;OK\x1b\\"),
 (b"\x1b_Ga=T,i=17,I=0,s=1,v=1,C=1;AQID/w==\x1b\\",b"\x1b_Gi=17;OK\x1b\\"),
 (b"\x1b_Ga=t,i=0,I=18,s=1,v=1;AQID/w==\x1b\\",b"\x1b_Gi=2,I=18;OK\x1b\\"),
 ];
    for (index, (command, expected)) in cases.iter().enumerate() {
        for cut in 0..=command.len() {
            let mut t = terminal();
            for (data, reply) in &cases[..index] {
                assert_eq!(t.feed(data).unwrap(), *reply);
            }
            let mut reply = t.feed(&command[..cut]).unwrap();
            reply.extend(t.feed(&command[cut..]).unwrap());
            assert_eq!(reply, *expected, "case{index} split{cut}");
        }
    }
    assert!(parse_command(b"Ga=t,i=0,I=18,s=1,v=1;AQID/w==", &Caps::SCREEN).is_err());
    let mut t = terminal();
    for (data, _) in &cases[..8] {
        t.feed(data).unwrap();
    }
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
        &[7, 8, 9, 255]
    );
}
#[test]
fn numbered_quiet_missing_and_conflicting_identity_policy() {
    for quiet in 0..=2 {
        let mut t = terminal();
        let reply = t
            .feed(format!("\x1b_Ga=T,I=17,s=1,v=1,C=1,q={quiet};AQID/w==\x1b\\").as_bytes())
            .unwrap();
        assert_eq!(
            reply,
            if quiet == 0 {
                b"\x1b_Gi=1,I=17;OK\x1b\\".as_slice()
            } else {
                b""
            }
        );
        let reply = t
            .feed(format!("\x1b_Ga=p,I=17,C=1,q={quiet}\x1b\\").as_bytes())
            .unwrap();
        assert_eq!(
            reply,
            if quiet == 0 {
                b"\x1b_Gi=1,I=17;OK\x1b\\".as_slice()
            } else {
                b""
            }
        );
        let reply = t
            .feed(format!("\x1b_Ga=p,I=18,q={quiet}\x1b\\").as_bytes())
            .unwrap();
        assert_eq!(
            reply,
            if quiet == 2 {
                b"".as_slice()
            } else {
                b"\x1b_G,I=18;ENOENT:Put command refers to non-existent image with id: 0 and number: 18\x1b\\"
            }
        );
        let before = t.frame().unwrap();
        let reply = t
            .feed(format!("\x1b_Ga=p,i=1,I=17,q={quiet}\x1b\\").as_bytes())
            .unwrap();
        assert_eq!(
            reply,
            if quiet == 2 {
                b"".as_slice()
            } else {
                b"\x1b_Gi=1,I=17;EINVAL:Must not specify both image id and image number\x1b\\"
            }
        );
        assert_eq!(t.frame().unwrap(), before);
    }
}
#[test]
fn numbered_chunk_survives_metadata_queries_and_conflict_then_inherits_reply() {
    let mut t = terminal();
    assert!(t
        .feed(b"\x1b_Ga=T,I=17,s=2,v=2,C=1,m=1;AQIDBAUG\x1b\\")
        .unwrap()
        .is_empty());
    assert!(t
        .feed(b"\x1b_Ga=q,I=99,s=1,v=1;AQID/w==\x1b\\")
        .unwrap()
        .is_empty());
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=5,I=99\x1b\\").unwrap(),
        b"\x1b_Gi=5,I=99;EINVAL:Must not specify both image id and image number\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=q,i=71,e=d,d=n\x1b\\").unwrap(),
        b"\x1b_Gi=71,e=d,d=n;OK\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_G;BwgJCgsMDQ4PEA==\x1b\\").unwrap(),
        b"\x1b_Gi=1,I=17;OK\x1b\\"
    );
    assert_eq!(
        t.frame()
            .unwrap()
            .inline_images(0)
            .next()
            .unwrap()
            .1
            .raster()
            .unwrap()
            .rgba()
            .len(),
        16
    );
}
#[test]
fn numbered_resources_keep_bounded_eviction_and_plane_namespaces() {
    let mut t = terminal();
    for id in 1..=32 {
        assert_eq!(
            t.feed(b"\x1b_Ga=t,I=17,s=1,v=1;AQID/w==\x1b\\").unwrap(),
            format!("\x1b_Gi={id},I=17;OK\x1b\\").as_bytes()
        );
    }
    assert_eq!(
        t.feed(b"\x1b_Ga=t,I=18,s=1,v=1;AQID/w==\x1b\\").unwrap(),
        b"\x1b_Gi=33,I=18;OK\x1b\\"
    );
    assert!(t
        .feed(b"\x1b_Ga=p,i=1,C=1\x1b\\")
        .unwrap()
        .starts_with(b"\x1b_Gi=1;ENOENT:"));
    assert_eq!(
        t.feed(b"\x1b_Ga=t,I=19,s=1,v=1;AQID/w==\x1b\\").unwrap(),
        b"\x1b_Gi=1,I=19;OK\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=t,I=17,s=1,v=1;AQID/w==\x1b\\").unwrap(),
        b"\x1b_Gi=2,I=17;OK\x1b\\"
    );
    t.feed(b"\x1b[?1049h").unwrap();
    assert_eq!(
        t.feed(b"\x1b_Ga=t,I=17,s=1,v=1;AQID/w==\x1b\\").unwrap(),
        b"\x1b_Gi=1,I=17;OK\x1b\\"
    );
    t.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(
        t.feed(b"\x1b_Ga=p,I=17,C=1\x1b\\").unwrap(),
        b"\x1b_Gi=2,I=17;OK\x1b\\"
    );
    let retained = t.frame().unwrap();
    t.feed(b"\x1bc").unwrap();
    assert!(t
        .feed(b"\x1b_Ga=p,I=17,C=1\x1b\\")
        .unwrap()
        .starts_with(b"\x1b_G,I=17;ENOENT:"));
    assert!(retained.inline_images(0).next().is_some());
}
#[test]
fn refused_numbered_transfer_preserves_lookup_and_reuses_uncommitted_id() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=T,I=17,s=1,v=1,C=1;AQID/w==\x1b\\")
        .unwrap();
    let before = t.frame().unwrap();
    assert!(t
        .feed(b"\x1b_Ga=t,I=17,s=1,v=1;AQI=\x1b\\")
        .unwrap()
        .starts_with(b"\x1b_Gi=2,I=17;EINVAL:"));
    assert_eq!(t.frame().unwrap(), before);
    assert_eq!(
        t.feed(b"\x1b_Ga=p,I=17,C=1\x1b\\").unwrap(),
        b"\x1b_Gi=1,I=17;OK\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=t,I=17,s=1,v=1;BAUG/w==\x1b\\").unwrap(),
        b"\x1b_Gi=2,I=17;OK\x1b\\"
    );
}
