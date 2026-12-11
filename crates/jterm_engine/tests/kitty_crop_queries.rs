use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 40).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn crop_queries_advertise_only_proven_nonempty_raw_display_at_every_split() {
    for (control, expected) in [
        (
            "e=T,s=2,v=2,x=1,y=1,w=99,h=99",
            "e=T,s=2,v=2,x=1,y=1,w=99,h=99",
        ),
        (
            "e=T,f=24,s=2,v=2,w=4294967295",
            "e=T,f=24,s=2,v=2,w=4294967295",
        ),
        ("e=T,s=2,v=2,x=0,y=0,w=0,h=0", "e=T,s=2,v=2"),
        ("e=T,s=2,v=2,x=2,w=1", "e=T,s=2,v=2"),
        ("e=T,s=2,v=2,y=4294967295,h=1", "e=T,s=2,v=2"),
        ("e=T,s=2,x=1,w=1", "e=T,s=2"),
        ("e=T,f=100,s=2,v=2,w=1", "e=T,f=100"),
        ("e=p,s=2,v=2,x=1,w=1", "e=p"),
        ("e=T,s=4096,v=4096,w=1", "e=T"),
        ("e=T,s=2,v=2,x=bad,w=1", "e=T,s=2,v=2"),
    ] {
        let data = format!("\x1b_Ga=q,i=71,{control};not-base64\x1b\\");
        for cut in 0..=data.len() {
            let mut t = terminal();
            let before = t.frame().unwrap();
            let mut reply = t.feed(&data.as_bytes()[..cut]).unwrap();
            reply.extend(t.feed(&data.as_bytes()[cut..]).unwrap());
            assert_eq!(reply, format!("\x1b_Gi=71,{expected};OK\x1b\\").as_bytes());
            assert_eq!(t.frame().unwrap(), before);
        }
    }
}
#[test]
fn negotiated_crop_queries_preserve_pending_transfer_and_quiet_policy() {
    for quiet in 0..=2 {
        let mut t = terminal();
        assert!(t
            .feed(b"\x1b_Ga=T,i=77,s=2,v=2,x=1,y=1,w=1,h=1,C=1,m=1;AQIDBAUG\x1b\\")
            .unwrap()
            .is_empty());
        let reply = t
            .feed(format!("\x1b_Ga=q,i=71,e=T,s=2,v=2,x=1,y=1,w=1,h=1,q={quiet}\x1b\\").as_bytes())
            .unwrap();
        assert_eq!(
            reply,
            if quiet == 0 {
                b"\x1b_Gi=71,e=T,s=2,v=2,x=1,y=1,w=1,h=1;OK\x1b\\".as_slice()
            } else {
                b""
            }
        );
        assert_eq!(
            t.feed(b"\x1b_G;BwgJCgsMDQ4PEA==\x1b\\").unwrap(),
            b"\x1b_Gi=77;OK\x1b\\"
        );
        assert_eq!(
            t.frame()
                .unwrap()
                .inline_images(0)
                .next()
                .unwrap()
                .1
                .source_rect(),
            Some((1, 1, 1, 1))
        );
    }
}
