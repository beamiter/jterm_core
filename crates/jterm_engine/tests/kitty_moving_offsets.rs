use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(8, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn moving_offset_layouts_advance_by_native_cell_coverage_at_every_split() {
    for (layout, coverage, cursor) in [
        ("X=3,Y=4", (1, 1), "3;6"),
        ("X=4294967295,Y=4294967295", (2, 2), "4;7"),
        ("c=3,X=3,Y=4", (3, 2), "4;8"),
        ("r=2,w=1,h=2,X=3,Y=4", (3, 2), "4;8"),
        ("c=3,r=3,X=3,Y=4", (3, 3), "5;8"),
    ] {
        for mode in ["C=0,", ""] {
            for quiet in 0..=2 {
                let command=format!("\x1b_Ga=T,i=77,s=2,v=2,{mode}{layout},q={quiet};AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\");
                for cut in 0..=command.len() {
                    let mut t = terminal();
                    t.feed(b"\x1b[3;5H").unwrap();
                    let mut reply = t.feed(&command.as_bytes()[..cut]).unwrap();
                    reply.extend(t.feed(&command.as_bytes()[cut..]).unwrap());
                    assert_eq!(
                        reply,
                        if quiet == 0 {
                            b"\x1b_Gi=77;OK\x1b\\".as_slice()
                        } else {
                            b""
                        }
                    );
                    assert_eq!(
                        t.feed(b"\x1b[6n").unwrap(),
                        format!("\x1b[{cursor}R").as_bytes()
                    );
                    let frame = t.frame().unwrap();
                    let image = frame.inline_images(2).next().unwrap().1;
                    assert_eq!((image.columns(), image.rows()), coverage);
                    assert_eq!(image.raster().unwrap().rgba().len(), 16);
                }
            }
        }
    }
}
#[test]
fn moving_offsets_scroll_at_bottom_and_preserve_refused_spill() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=t,i=77,s=2,v=2;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\")
        .unwrap();
    t.feed(b"\x1b[8;5H").unwrap();
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=77,c=3,X=3,Y=4,C=0\x1b\\").unwrap(),
        b"\x1b_Gi=77;OK\x1b\\"
    );
    assert_eq!(t.feed(b"\x1b[6n").unwrap(), b"\x1b[8;8R");
    let frame = t.frame().unwrap();
    assert!(frame.inline_images(6).next().is_some());
    assert!(frame.inline_images(7).next().is_some());
    t.feed(b"\x1b[H").unwrap();
    let before = t.frame().unwrap();
    assert!(t
        .feed(b"\x1b_Ga=p,i=77,c=1,Y=15,C=0\x1b\\")
        .unwrap()
        .starts_with(b"\x1b_Gi=77;ENOTSUP:"));
    assert_eq!(t.frame().unwrap(), before);
}
