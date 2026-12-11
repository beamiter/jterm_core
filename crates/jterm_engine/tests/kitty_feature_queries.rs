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
fn feature_queries_report_only_the_hosted_supported_subset_at_every_split() {
    for (control, expected) in [
        (
            "i=71,e=T,U=1,C=1",
            b"\x1b_Gi=71,e=T,C=1;OK\x1b\\".as_slice(),
        ),
        ("i=72,e=f,r=1,X=1", b"\x1b_Gi=72;OK\x1b\\"),
        ("i=73,e=t,o=z,f=24", b"\x1b_Gi=73,e=t,o=z,f=24;OK\x1b\\"),
        ("i=74,e=t,t=f", b"\x1b_Gi=74,e=t;OK\x1b\\"),
        (
            "i=75,e=T,w=10,h=10,z=2,p=2,c=3,r=4,C=1",
            b"\x1b_Gi=75,e=T,c=3,r=4,C=1;OK\x1b\\",
        ),
        ("i=76,e=q,f=100,o=z", b"\x1b_Gi=76,e=q,f=100;OK\x1b\\"),
        ("i=77,e=d,d=I", b"\x1b_Gi=77,e=d,d=I;OK\x1b\\"),
        ("i=78,e=d", b"\x1b_Gi=78,e=d;OK\x1b\\"),
    ] {
        let data = format!("\x1b_Ga=q,{control};not-base64\x1b\\");
        for cut in 0..=data.len() {
            let mut t = terminal();
            let before = t.frame().unwrap();
            let mut reply = t.feed(&data.as_bytes()[..cut]).unwrap();
            reply.extend(t.feed(&data.as_bytes()[cut..]).unwrap());
            assert_eq!(reply, expected, "{control} cut={cut}");
            assert_eq!(t.frame().unwrap(), before);
        }
    }
}
#[test]
fn feature_identifier_and_quiet_semantics_match_native() {
    let mut t = terminal();
    for control in [
        "e=T,C=1",
        "i=0,e=T",
        "I=2,e=T",
        "i=1,e=T,q=1",
        "i=1,e=T,q=2",
    ] {
        assert!(t
            .feed(format!("\x1b_Ga=q,{control}\x1b\\").as_bytes())
            .unwrap()
            .is_empty());
    }
    assert_eq!(
        t.feed(b"\x1b_Ga=q,i=1,i=4294967295,e=T,C=1\x1b\\").unwrap(),
        b"\x1b_Gi=4294967295,e=T,C=1;OK\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=q,i=85,I=86,e=T\x1b\\").unwrap(),
        b"\x1b_Gi=85,I=86;EINVAL:Must not specify both image id and image number\x1b\\"
    );
    assert!(parse_command(b"Ga=q,i=71,e=T,U=1,C=1", &Caps::SCREEN).is_err());
}
#[test]
fn interleaved_feature_queries_do_not_cancel_uploads_or_change_pixels() {
    for q in [0, 1, 2] {
        let feature = format!("\x1b_Ga=q,i=95,e=T,U=1,C=1,q={q};not-base64\x1b\\");
        for cut in 0..=feature.len() {
            let mut t = terminal();
            assert!(t
                .feed(b"\x1b_Ga=T,i=94,s=1,v=1,C=1,m=1;AQID\x1b\\")
                .unwrap()
                .is_empty());
            let before = t.frame().unwrap();
            let mut reply = t.feed(&feature.as_bytes()[..cut]).unwrap();
            reply.extend(t.feed(&feature.as_bytes()[cut..]).unwrap());
            assert_eq!(
                reply,
                if q == 0 {
                    b"\x1b_Gi=95,e=T,C=1;OK\x1b\\".as_slice()
                } else {
                    b""
                }
            );
            assert_eq!(t.frame().unwrap(), before);
            assert_eq!(
                t.feed(b"\x1b_G;BA==\x1b\\").unwrap(),
                b"\x1b_Gi=94;OK\x1b\\"
            );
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
                [1, 2, 3, 4]
            );
        }
    }
}
