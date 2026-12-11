use jterm_engine::terminal::Terminal;
use std::sync::Arc;
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 40).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t.enable_grapheme_clusters();
    t
}
fn send(t: &mut Terminal, s: &str) -> Vec<u8> {
    t.feed(s.as_bytes()).unwrap()
}
fn start(t: &mut Terminal) {
    send(
        t,
        "\x1b[1;31;44;4mABCD\x1b[0m\x1b[H\x1b_Ga=t,i=7,s=1,v=1;AQID/w==\x1b\\",
    );
    put(t, 17, 1, 1);
}
fn put(t: &mut Terminal, pid: u32, row: u32, col: u32) {
    assert_eq!(
        send(
            t,
            &format!("\x1b[{row};{col}H\x1b_Ga=p,i=7,p={pid},c=2,r=2,C=1\x1b\\")
        ),
        format!("\x1b_Gi=7,p={pid};OK\x1b\\").as_bytes()
    );
}
#[test]
fn moving_archived_name_removes_old_slices_and_releases_resource_after_visible_clear() {
    let mut t = terminal();
    start(&mut t);
    send(&mut t, "\x1b[2S");
    put(&mut t, 18, 2, 8);
    let old = t.history_page(0, 2).unwrap();
    let cells = old.row(0).unwrap().cells.clone();
    let cost = t.history_retained_bytes();
    let layout = t.history_layout_for_viewport().unwrap();
    put(&mut t, 17, 5, 1);
    let current = t.history_page(0, 2).unwrap();
    assert!(current.inline_images(0).next().is_none());
    assert!(current.inline_images(1).next().is_none());
    assert_eq!(current.row(0).unwrap().cells, cells);
    assert!(current.text.contains("ABCD"));
    assert!(old.inline_images(0).next().is_some());
    assert!(t.history_retained_bytes() <= cost);
    assert!(!Arc::ptr_eq(
        &layout,
        &t.history_layout_for_viewport().unwrap()
    ));
    assert!(t.frame().unwrap().inline_images(1).next().is_some());
    send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    assert!(send(&mut t, "\x1b_Ga=p,i=7,p=19,C=1\x1b\\").starts_with(b"\x1b_Gi=7,p=19;ENOENT:"));
}
#[test]
fn targeted_named_delete_purges_partial_or_full_history_without_other_view_loss() {
    for scroll in [1, 2] {
        let mut t = terminal();
        start(&mut t);
        send(&mut t, &format!("\x1b[{scroll}S"));
        put(&mut t, 18, 4, 8);
        let old = t.history_page(0, scroll).unwrap();
        let cells = old.row(0).unwrap().cells.clone();
        let before = t.history_retained_bytes();
        let layout = t.history_layout_for_viewport().unwrap();
        send(&mut t, "\x1b_Ga=d,d=I,i=7,p=17\x1b\\");
        let after = t.history_page(0, scroll).unwrap();
        assert!((0..scroll).all(|row| after.inline_images(row).next().is_none()));
        assert_eq!(after.row(0).unwrap().cells, cells);
        assert!(old.inline_images(0).next().is_some());
        assert!(t.history_retained_bytes() <= before);
        assert!(!Arc::ptr_eq(
            &layout,
            &t.history_layout_for_viewport().unwrap()
        ));
        assert!(t.frame().unwrap().inline_images(3).next().is_some());
        put(&mut t, 19, 7, 1);
        for pid in [18, 19] {
            send(&mut t, &format!("\x1b_Ga=d,d=I,i=7,p={pid}\x1b\\"));
        }
        assert!(send(&mut t, "\x1b_Ga=p,i=7,p=20,C=1\x1b\\").starts_with(b"\x1b_Gi=7,p=20;ENOENT:"));
    }
}
#[test]
fn named_resource_retransmission_retires_old_history_but_published_page_remains_immutable() {
    let mut t = terminal();
    start(&mut t);
    send(&mut t, "\x1b[2S");
    put(&mut t, 18, 2, 8);
    let old = t.history_page(0, 2).unwrap();
    let cells = old.row(0).unwrap().cells.clone();
    assert_eq!(
        send(
            &mut t,
            "\x1b[5;1H\x1b_Ga=T,i=7,p=19,s=1,v=1,C=1;BAUG/w==\x1b\\"
        ),
        b"\x1b_Gi=7,p=19;OK\x1b\\"
    );
    assert!(t
        .history_page(0, 2)
        .unwrap()
        .inline_images(0)
        .next()
        .is_none());
    assert_eq!(t.history_page(0, 2).unwrap().row(0).unwrap().cells, cells);
    assert_eq!(
        old.inline_images(0)
            .next()
            .unwrap()
            .1
            .raster()
            .unwrap()
            .rgba(),
        &[1, 2, 3, 255]
    );
    assert!(t.frame().unwrap().inline_images(1).next().is_none());
    assert_eq!(
        t.frame()
            .unwrap()
            .inline_images(4)
            .next()
            .unwrap()
            .1
            .raster()
            .unwrap()
            .rgba(),
        &[4, 5, 6, 255]
    );
    send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    assert!(send(&mut t, "\x1b_Ga=p,i=7,p=20,C=1\x1b\\").starts_with(b"\x1b_Gi=7,p=20;ENOENT:"));
}
#[test]
fn independent_archived_name_keeps_shared_resource_until_it_is_selected() {
    let mut t = terminal();
    start(&mut t);
    put(&mut t, 18, 3, 1);
    send(&mut t, "\x1b[4S");
    put(&mut t, 17, 5, 1);
    let history = t.history_page(0, 4).unwrap();
    assert!(history.inline_images(0).next().is_none());
    assert!(history.inline_images(2).next().is_some());
    send(&mut t, "\x1b_Ga=d,d=A\x1b\\");
    put(&mut t, 19, 7, 8);
    send(&mut t, "\x1b_Ga=d,d=I,i=7,p=18\x1b\\");
    assert!((0..4).all(|row| t
        .history_page(0, 4)
        .unwrap()
        .inline_images(row)
        .next()
        .is_none()));
    assert!(t.frame().unwrap().inline_images(6).next().is_some());
    send(&mut t, "\x1b_Ga=d,d=I,i=7,p=19\x1b\\");
    assert!(send(&mut t, "\x1b_Ga=p,i=7,p=20,C=1\x1b\\").starts_with(b"\x1b_Gi=7,p=20;ENOENT:"));
}
#[test]
fn historical_metadata_edit_advances_frame_layout_once_but_unknown_pid_does_not() {
    let mut t = terminal();
    start(&mut t);
    send(&mut t, "\x1b[2S");
    let old = t.history_page(0, 2).unwrap();
    let before = t.frame().unwrap();
    send(&mut t, "\x1b_Ga=d,d=i,i=7,p=99\x1b\\");
    assert_eq!(t.frame().unwrap().stamp().layout, before.stamp().layout);
    assert!(t
        .history_page(0, 2)
        .unwrap()
        .inline_images(0)
        .next()
        .is_some());
    send(&mut t, "\x1b_Ga=d,d=i,i=7,p=17\x1b\\");
    let after = t.frame().unwrap();
    assert_eq!(after.stamp().layout, before.stamp().layout + 1);
    assert!(t
        .history_page(0, 2)
        .unwrap()
        .inline_images(0)
        .next()
        .is_none());
    assert!(old.inline_images(0).next().is_some());
    assert_eq!(old.row(0).unwrap().cells[0].character, 'A');
    send(&mut t, "\x1b_Ga=d,d=i,i=7,p=17\x1b\\");
    assert_eq!(t.frame().unwrap().stamp().layout, after.stamp().layout);
}
