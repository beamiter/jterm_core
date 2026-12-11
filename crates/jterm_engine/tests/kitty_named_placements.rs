use jterm_engine::terminal::Terminal;
use std::sync::Arc;
fn terminal() -> Terminal {
    let mut t = Terminal::new(12, 50).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t.enable_grapheme_clusters();
    t
}
fn send(t: &mut Terminal, s: &str) -> Vec<u8> {
    t.feed(s.as_bytes()).unwrap()
}
fn upload(t: &mut Terminal) {
    assert_eq!(
        t.feed(b"\x1b_Ga=t,i=7,s=1,v=1;AQID/w==\x1b\\").unwrap(),
        b"\x1b_Gi=7;OK\x1b\\"
    );
}
#[test]
fn named_placements_share_raster_move_independently_and_release_only_last_ref() {
    let mut t = terminal();
    upload(&mut t);
    for (pid, col) in [(17, 1), (18, 5)] {
        assert_eq!(
            send(
                &mut t,
                &format!("\x1b[1;{col}H\x1b_Ga=p,i=7,p={pid},c=2,r=2,C=1\x1b\\")
            ),
            format!("\x1b_Gi=7,p={pid};OK\x1b\\").as_bytes()
        );
    }
    let before = t.frame().unwrap();
    let images: Vec<_> = before.inline_images(0).collect();
    assert_eq!(images.len(), 2);
    assert!(Arc::ptr_eq(
        &images[0].1.shared_raster().unwrap(),
        &images[1].1.shared_raster().unwrap()
    ));
    assert_eq!(
        send(&mut t, "\x1b[5;1H\x1b_Ga=p,i=7,p=17,c=2,r=2,C=1\x1b\\"),
        b"\x1b_Gi=7,p=17;OK\x1b\\"
    );
    let now = t.frame().unwrap();
    assert_eq!(now.inline_images(0).count(), 1);
    assert_eq!(now.inline_images(4).count(), 1);
    assert_eq!(before.inline_images(0).count(), 2);
    assert!(send(&mut t, "\x1b_Ga=d,d=I,i=7,p=17\x1b\\").is_empty());
    assert_eq!(
        send(&mut t, "\x1b[7;1H\x1b_Ga=p,i=7,p=19,c=2,r=2,C=1\x1b\\"),
        b"\x1b_Gi=7,p=19;OK\x1b\\"
    );
    for pid in [18, 19] {
        assert!(send(&mut t, &format!("\x1b_Ga=d,d=I,i=7,p={pid}\x1b\\")).is_empty());
    }
    assert!(send(&mut t, "\x1b_Ga=p,i=7,p=20,C=1\x1b\\").starts_with(b"\x1b_Gi=7,p=20;ENOENT:"));
}
#[test]
fn named_put_delete_preserve_scalar_style_and_reject_clusters_and_overlap() {
    let mut t = terminal();
    send(&mut t, "\x1b[1;31;44mABCD\x1b[0m\x1b[H");
    upload(&mut t);
    let before = t.frame().unwrap();
    let cells = before.rows()[0].cells.clone();
    assert_eq!(
        send(&mut t, "\x1b_Ga=p,i=7,p=17,c=2,r=2,C=1\x1b\\"),
        b"\x1b_Gi=7,p=17;OK\x1b\\"
    );
    assert_eq!(t.frame().unwrap().rows()[0].cells, cells);
    let placed = t.frame().unwrap();
    assert!(send(&mut t, "\x1b_Ga=p,i=7,p=18,c=2,r=2,C=1\x1b\\")
        .starts_with(b"\x1b_Gi=7,p=18;ENOTSUP:"));
    assert_eq!(t.frame().unwrap(), placed);
    send(&mut t, "\x1b_Ga=d,d=i,i=7,p=17\x1b\\");
    assert_eq!(t.frame().unwrap().rows()[0].cells, cells);
    send(&mut t, "\x1b[5;1HA\u{301}\x1b[5;1H");
    let clustered = t.frame().unwrap();
    assert!(send(&mut t, "\x1b_Ga=p,i=7,p=18,c=2,r=2,C=1\x1b\\")
        .starts_with(b"\x1b_Gi=7,p=18;ENOTSUP:"));
    assert_eq!(t.frame().unwrap(), clustered);
}
#[test]
fn chunked_named_display_echoes_first_pid_at_every_feed_split() {
    let data = b"\x1b_Ga=T,i=7,p=4294967295,s=1,v=1,C=1,m=1;AQID\x1b\\\x1b_G;/w==\x1b\\";
    for cut in 0..=data.len() {
        let mut t = terminal();
        let mut reply = t.feed(&data[..cut]).unwrap();
        reply.extend(t.feed(&data[cut..]).unwrap());
        assert_eq!(reply, b"\x1b_Gi=7,p=4294967295;OK\x1b\\");
        assert_eq!(t.frame().unwrap().inline_images(0).count(), 1);
    }
    for quiet in [1, 2] {
        let mut t = terminal();
        assert!(send(
            &mut t,
            &format!("\x1b_Ga=T,i=7,p=17,s=1,v=1,C=1,q={quiet};AQID/w==\x1b\\")
        )
        .is_empty());
        assert_eq!(t.frame().unwrap().inline_images(0).count(), 1);
    }
}
#[test]
fn named_count_bound_and_failed_move_preserve_all_views_and_storage() {
    let mut t = terminal();
    upload(&mut t);
    for pid in 1..=32 {
        let row = (pid - 1) / 16 + 1;
        let col = ((pid - 1) % 16) * 3 + 1;
        assert_eq!(
            send(
                &mut t,
                &format!("\x1b[{row};{col}H\x1b_Ga=p,i=7,p={pid},c=1,r=1,C=1\x1b\\")
            ),
            format!("\x1b_Gi=7,p={pid};OK\x1b\\").as_bytes()
        );
    }
    send(&mut t, "\x1b[4;1H");
    let before = t.frame().unwrap();
    assert!(
        send(&mut t, "\x1b_Ga=p,i=7,p=33,c=1,r=1,C=1\x1b\\").starts_with(b"\x1b_Gi=7,p=33;ENOSPC:")
    );
    assert_eq!(t.frame().unwrap(), before);
    assert_eq!(
        send(&mut t, "\x1b_Ga=p,i=7,p=1,c=1,r=1,C=1\x1b\\"),
        b"\x1b_Gi=7,p=1;OK\x1b\\"
    );
    send(&mut t, "\x1b_Ga=d,d=i,i=7,p=1\x1b\\");
    assert_eq!(
        send(&mut t, "\x1b_Ga=p,i=7,p=33,c=1,r=1,C=1\x1b\\"),
        b"\x1b_Gi=7,p=33;OK\x1b\\"
    );
}
#[test]
fn named_number_delete_keeps_other_p_and_alias_until_last_reference() {
    let mut t = terminal();
    assert_eq!(
        send(&mut t, "\x1b_Ga=t,I=17,s=1,v=1;AQID/w==\x1b\\"),
        b"\x1b_Gi=1,I=17;OK\x1b\\"
    );
    for (pid, col) in [(17, 1), (18, 5)] {
        assert_eq!(
            send(
                &mut t,
                &format!("\x1b[1;{col}H\x1b_Ga=p,I=17,p={pid},c=1,r=1,C=1\x1b\\")
            ),
            format!("\x1b_Gi=1,I=17,p={pid};OK\x1b\\").as_bytes()
        );
    }
    send(&mut t, "\x1b_Ga=d,d=N,I=17,p=17\x1b\\");
    assert_eq!(
        send(&mut t, "\x1b[3;1H\x1b_Ga=p,I=17,p=19,c=1,r=1,C=1\x1b\\"),
        b"\x1b_Gi=1,I=17,p=19;OK\x1b\\"
    );
    for pid in [18, 19] {
        send(&mut t, &format!("\x1b_Ga=d,d=N,I=17,p={pid}\x1b\\"));
    }
    assert!(send(&mut t, "\x1b_Ga=p,I=17,p=20,C=1\x1b\\").starts_with(b"\x1b_G,I=17,p=20;ENOENT:"));
}
#[test]
fn named_scalar_overlay_survives_archive_projection_and_other_visible_clear() {
    let mut t = terminal();
    send(&mut t, "\x1b[1;31;44mABCD\x1b[0m\x1b[H");
    upload(&mut t);
    send(&mut t, "\x1b_Ga=p,i=7,p=17,c=2,r=2,C=1\x1b\\");
    let cells = t.frame().unwrap().rows()[0].cells.clone();
    send(&mut t, "\x1b[12;1H\r\n\r\n");
    let history = t.history_page(0, 2).unwrap();
    assert_eq!(history.row(0).unwrap().cells, cells);
    assert_eq!(history.row(0).unwrap().cells[0].character, 'A');
    assert!(history.inline_images(0).next().is_some());
    let layout = t.history_layout_for_viewport().unwrap();
    let projected = t.projected_history_page(&layout, 0, 2).unwrap();
    assert_eq!(projected.row(0).unwrap().cells[0].character, 'A');
    assert!(projected.inline_images(0).next().is_some());
    assert!(projected.text.contains("ABCD"));
    send(&mut t, "\x1b[5;5H\x1b_Ga=p,i=7,p=18,c=2,r=2,C=1\x1b\\");
    send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    assert!(t.frame().unwrap().inline_images(4).next().is_none());
    assert!(t
        .history_page(0, 2)
        .unwrap()
        .inline_images(0)
        .next()
        .is_some());
    assert_eq!(
        send(&mut t, "\x1b[7;5H\x1b_Ga=p,i=7,p=19,c=2,r=2,C=1\x1b\\"),
        b"\x1b_Gi=7,p=19;OK\x1b\\"
    );
}
#[test]
fn global_view_bound_and_missing_named_delete_are_state_preserving() {
    let mut t = terminal();
    upload(&mut t);
    send(&mut t, "\x1b_Ga=d,d=I,i=7,p=99\x1b\\");
    assert_eq!(
        send(&mut t, "\x1b_Ga=p,i=7,p=1,c=1,r=1,C=1\x1b\\"),
        b"\x1b_Gi=7,p=1;OK\x1b\\"
    );
    let before = t.frame().unwrap();
    assert!(send(&mut t, "\x1b_Ga=p,i=7,c=1,r=1,C=1\x1b\\").starts_with(b"\x1b_Gi=7;ENOTSUP:"));
    assert_eq!(t.frame().unwrap(), before);
    let mut t = terminal();
    for resource in 1..=4 {
        assert_eq!(
            send(
                &mut t,
                &format!("\x1b_Ga=t,i={resource},s=1,v=1;AQID/w==\x1b\\")
            ),
            format!("\x1b_Gi={resource};OK\x1b\\").as_bytes()
        );
        for pid in 1..=32 {
            let index = (resource - 1) * 32 + pid - 1;
            let row = index / 25 + 1;
            let col = index % 25 * 2 + 1;
            assert_eq!(
                send(
                    &mut t,
                    &format!("\x1b[{row};{col}H\x1b_Ga=p,i={resource},p={pid},c=1,r=1,C=1\x1b\\")
                ),
                format!("\x1b_Gi={resource},p={pid};OK\x1b\\").as_bytes()
            );
        }
    }
    send(&mut t, "\x1b_Ga=t,i=5,s=1,v=1;AQID/w==\x1b\\\x1b[8;1H");
    let before = t.frame().unwrap();
    assert!(
        send(&mut t, "\x1b_Ga=p,i=5,p=1,c=1,r=1,C=1\x1b\\").starts_with(b"\x1b_Gi=5,p=1;ENOSPC:")
    );
    assert_eq!(t.frame().unwrap(), before);
    send(&mut t, "\x1b_Ga=d,d=i,i=1,p=1\x1b\\");
    assert_eq!(
        send(&mut t, "\x1b_Ga=p,i=5,p=1,c=1,r=1,C=1\x1b\\"),
        b"\x1b_Gi=5,p=1;OK\x1b\\"
    );
}
