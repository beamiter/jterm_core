use jterm_engine::terminal::Terminal;
use std::sync::Arc;
fn term() -> Terminal {
    let mut t = Terminal::new(5, 12).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
fn send(t: &mut Terminal, s: &str) -> Vec<u8> {
    t.feed(s.as_bytes()).unwrap()
}
fn display(t: &mut Terminal, id: u32, rows: u32) {
    assert_eq!(
        send(
            t,
            &format!("\x1b_Ga=T,i={id},s=1,v=1,c=1,r={rows},C=1;ChQe/w==\x1b\\")
        ),
        format!("\x1b_Gi={id};OK\x1b\\").as_bytes()
    );
}
fn put(t: &mut Terminal, id: u32) -> Vec<u8> {
    send(t, &format!("\x1b_Ga=p,i={id},C=1\x1b\\"))
}
#[test]
fn actual_clear_selectors_keep_unplaced_data_and_default_soft_delete() {
    for selector in ["", "a", "A"] {
        let mut t = term();
        display(&mut t, 77, 1);
        assert_eq!(
            send(&mut t, "\x1b_Ga=t,i=78,s=1,v=1;ChQe/w==\x1b\\"),
            b"\x1b_Gi=78;OK\x1b\\"
        );
        let clear = format!(
            "\x1b_Ga=d{}\x1b\\",
            if selector.is_empty() {
                String::new()
            } else {
                format!(",d={selector}")
            }
        );
        for cut in 0..=clear.len() {
            let mut sample = term();
            display(&mut sample, 1, 1);
            let mut reply = sample.feed(&clear.as_bytes()[..cut]).unwrap();
            reply.extend(sample.feed(&clear.as_bytes()[cut..]).unwrap());
            assert!(reply.is_empty());
            assert!(sample.frame().unwrap().inline_images(0).next().is_none());
        }
        assert!(send(&mut t, &clear).is_empty());
        assert!(t.frame().unwrap().inline_images(0).next().is_none());
        let reply = put(&mut t, 77);
        if selector == "A" {
            assert!(reply.starts_with(b"\x1b_Gi=77;ENOENT"));
        } else {
            assert_eq!(reply, b"\x1b_Gi=77;OK\x1b\\");
        }
        assert_eq!(put(&mut t, 78), b"\x1b_Gi=78;OK\x1b\\");
    }
}
#[test]
fn partial_history_cleanup_preserves_cells_snapshot_and_accounting_invalidates_cache() {
    let mut t = term();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    send(&mut t, "\x1b[4;58;5;2mA\u{301}B\x1b[1;4H");
    display(&mut t, 9, 4);
    send(&mut t, "\x1b[5;1H\r\n\r\n");
    assert_eq!(t.history_rows(), 2);
    let page = t.history_page(0, 2).unwrap();
    assert!(page.inline_images(0).next().is_some());
    let cells = page.row(0).unwrap().cells.clone();
    let cost = t.history_retained_bytes();
    let layout = t.history_layout_for_viewport().unwrap();
    assert!(send(&mut t, "\x1b_Ga=d,d=A\x1b\\").is_empty());
    let next = t.history_page(0, 2).unwrap();
    assert_eq!(next.cluster_text(0, 0), page.cluster_text(0, 0));
    assert_eq!(next.underline_color(0, 0), page.underline_color(0, 0));
    assert!(next.inline_images(0).next().is_none());
    assert_eq!(next.row(0).unwrap().cells, cells);
    assert!(page.inline_images(0).next().is_some());
    assert!(t.history_retained_bytes() <= cost);
    assert!(!Arc::ptr_eq(
        &layout,
        &t.history_layout_for_viewport().unwrap()
    ));
    assert!(t.frame().unwrap().inline_images(0).next().is_none());
    assert!(put(&mut t, 9).starts_with(b"\x1b_Gi=9;ENOENT"));
}
#[test]
fn fully_historical_and_independent_historical_placements_remain_reusable() {
    for second in [false, true] {
        let mut t = term();
        display(&mut t, 10, 1);
        send(&mut t, "\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n");
        let layout = t.history_layout_for_viewport().unwrap();
        let cost = t.history_retained_bytes();
        if second {
            assert_eq!(put(&mut t, 10), b"\x1b_Gi=10;OK\x1b\\");
        }
        send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
        assert_eq!(t.history_retained_bytes(), cost);
        assert!(Arc::ptr_eq(
            &layout,
            &t.history_layout_for_viewport().unwrap()
        ));
        assert_eq!(put(&mut t, 10), b"\x1b_Gi=10;OK\x1b\\");
    }
}
#[test]
fn active_plane_and_pending_cancellation_are_scoped() {
    let mut t = term();
    display(&mut t, 11, 1);
    send(&mut t, "\x1b[?1049h");
    display(&mut t, 12, 1);
    send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    assert!(t.frame().unwrap().inline_images(0).next().is_none());
    assert!(put(&mut t, 12).starts_with(b"\x1b_Gi=12;ENOENT"));
    send(&mut t, "\x1b[?1049l");
    assert!(t.frame().unwrap().inline_images(0).next().is_some());
    assert_eq!(put(&mut t, 11), b"\x1b_Gi=11;OK\x1b\\");
    assert!(send(&mut t, "\x1b_Ga=T,i=13,s=1,v=1,m=1;AQID\x1b\\").is_empty());
    send(&mut t, "\x1b_Ga=d\x1b\\");
    assert!(send(&mut t, "\x1b_G;BA==\x1b\\").is_empty());
    assert!(put(&mut t, 13).starts_with(b"\x1b_Gi=13;ENOENT"));
}

#[test]
fn idless_kitty_images_clear_without_touching_host_owned_previews() {
    let mut t = term();
    let prepared = t.prepare_inline_image((0, 0), 1, 1, false).unwrap();
    let host = t.place_inline_image(prepared).unwrap();
    send(&mut t, "\x1b[2;2H");
    assert!(send(&mut t, "\x1b_Ga=T,s=1,v=1,C=1;ChQe/w==\x1b\\").is_empty());
    assert!(t.frame().unwrap().inline_images(1).next().is_some());
    send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    let frame = t.frame().unwrap();
    assert!(frame.inline_images(1).next().is_none());
    assert_eq!(frame.inline_images(0).next().unwrap().1.id(), host.id());
}

#[test]
fn invalid_delete_data_transport_and_selectors_preserve_visible_resource() {
    for packet in [
        b"\x1b_Ga=d,d=A,i=1,m=1\x1b\\".as_slice(),
        b"\x1b_Ga=d,d=A,i=1;AA==\x1b\\",
        b"\x1b_Ga=d,d=A,i=1,t=f\x1b\\",
        b"\x1b_Ga=d,d=R,i=1\x1b\\",
    ] {
        let mut t = term();
        display(&mut t, 1, 1);
        let before = t.frame().unwrap();
        let reply = t.feed(packet).unwrap();
        assert!(!reply.is_empty());
        assert_eq!(t.frame().unwrap(), before);
    }
    let mut t = term();
    assert_eq!(
        send(&mut t, "\x1b_Ga=q,i=1,e=d\x1b\\"),
        b"\x1b_Gi=1,e=d;OK\x1b\\"
    );
    assert_eq!(
        send(&mut t, "\x1b_Ga=q,i=2,e=d,d=a\x1b\\"),
        b"\x1b_Gi=2,e=d;OK\x1b\\"
    );
    display(&mut t, 9, 1);
    let before = t.frame().unwrap();
    assert_eq!(
        send(&mut t, "\x1b_Ga=q,i=3,e=d,d=A\x1b\\"),
        b"\x1b_Gi=3,e=d,d=A;OK\x1b\\"
    );
    assert_eq!(t.frame().unwrap(), before);
}
