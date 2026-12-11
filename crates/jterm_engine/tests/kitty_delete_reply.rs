use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(5, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn successful_deletes_are_silent_at_every_split_and_preserve_resource_policy() {
    for selector in ["i", "I", "a", "A", ""] {
        for quiet in 0..=2 {
            for known in [false, true] {
                let delete = format!(
                    "\x1b_Ga=d,i=77,q={quiet}{}\x1b\\",
                    if selector.is_empty() {
                        String::new()
                    } else {
                        format!(",d={selector}")
                    }
                );
                for cut in 0..=delete.len() {
                    let mut t = terminal();
                    if known {
                        t.feed(b"\x1b_Ga=T,i=77,s=1,v=1,C=1;AQID/w==\x1b\\")
                            .unwrap();
                    }
                    let mut reply = t.feed(&delete.as_bytes()[..cut]).unwrap();
                    reply.extend(t.feed(&delete.as_bytes()[cut..]).unwrap());
                    assert!(reply.is_empty(), "{selector} {quiet} {known} {cut}");
                    assert!(t.frame().unwrap().inline_images(0).next().is_none());
                    let reply = t.feed(b"\x1b_Ga=p,i=77,C=1\x1b\\").unwrap();
                    if known && !matches!(selector, "I" | "A") {
                        assert_eq!(reply, b"\x1b_Gi=77;OK\x1b\\");
                    } else {
                        assert!(reply.starts_with(b"\x1b_Gi=77;ENOENT:"));
                    }
                }
            }
        }
    }
}
#[test]
fn delete_cancels_pending_but_validation_errors_and_feature_queries_still_reply() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=T,i=77,s=1,v=1,C=1,m=1;AQID\x1b\\")
        .unwrap();
    assert!(t.feed(b"\x1b_Ga=d,d=A,i=78\x1b\\").unwrap().is_empty());
    assert!(t.feed(b"\x1b_G;BA==\x1b\\").unwrap().is_empty());
    assert!(t
        .feed(b"\x1b_Ga=p,i=77\x1b\\")
        .unwrap()
        .starts_with(b"\x1b_Gi=77;ENOENT:"));
    for (control, status) in [
        ("a=d,d=i,i=77,m=1", "EINVAL"),
        ("a=d,d=i,i=77,t=f", "ENOTSUP"),
        ("a=d,d=Z,i=77", "ENOTSUP"),
    ] {
        assert!(
            String::from_utf8(t.feed(format!("\x1b_G{control}\x1b\\").as_bytes()).unwrap())
                .unwrap()
                .contains(status)
        );
        assert!(t
            .feed(format!("\x1b_G{control},q=2\x1b\\").as_bytes())
            .unwrap()
            .is_empty());
    }
    assert!(!t.feed(b"\x1b_Ga=q,d=A,i=77,e=d\x1b\\").unwrap().is_empty());
}
