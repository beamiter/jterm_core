use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(5, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn positive_missing_put_matches_exact_native_error_and_quiet_at_every_split() {
    for id in [1, 77, u32::MAX] {
        for q in [0, 1, 2] {
            let data = format!("\x1b_Ga=p,i={id},q={q}\x1b\\");
            let expected=format!("\x1b_Gi={id};ENOENT:Put command refers to non-existent image with id: {id} and number: 0\x1b\\");
            for cut in 0..=data.len() {
                let mut t = terminal();
                let before = t.frame().unwrap();
                let mut reply = t.feed(&data.as_bytes()[..cut]).unwrap();
                reply.extend(t.feed(&data.as_bytes()[cut..]).unwrap());
                assert_eq!(
                    reply,
                    if q == 2 {
                        b"".as_slice()
                    } else {
                        expected.as_bytes()
                    }
                );
                assert_eq!(t.frame().unwrap(), before);
            }
        }
    }
}
#[test]
fn clear_lifecycle_missing_put_and_other_error_contexts_stay_separate() {
    let mut t = terminal();
    assert_eq!(
        t.feed(b"\x1b_Ga=T,i=8,s=1,v=1,C=1;AQID/w==\x1b\\").unwrap(),
        b"\x1b_Gi=8;OK\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=8,C=2\x1b\\").unwrap(),
        b"\x1b_Gi=8;EINVAL:invalid image transfer\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=8,t=f\x1b\\").unwrap(),
        b"\x1b_Gi=8;ENOTSUP:unsupported image operation\x1b\\"
    );
    t.feed(b"\x1b_Ga=d,d=A\x1b\\").unwrap();
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=8,q=1\x1b\\").unwrap(),
        b"\x1b_Gi=8;ENOENT:Put command refers to non-existent image with id: 8 and number: 0\x1b\\"
    );
    assert_eq!(
        t.feed(b"\x1b_Ga=d,d=I,i=8\x1b\\").unwrap(),
        b""
    );
}
