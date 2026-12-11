use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn stationary_natural_and_one_axis_offsets_keep_complete_row_coverage_at_every_split() {
    for (layout, offset, coverage, axes) in [
        ("X=3,Y=4", (3, 4), (1, 1), (false, false)),
        (
            "X=4294967295,Y=4294967295",
            (u32::MAX, u32::MAX),
            (2, 2),
            (false, false),
        ),
        ("c=3,X=3,Y=4", (3, 4), (3, 2), (true, false)),
        ("r=2,w=1,h=2,X=3,Y=4", (3, 4), (3, 2), (false, true)),
    ] {
        for quiet in 0..=2 {
            let command = format!(
                "\x1b_Ga=T,i=77,s=2,v=2,C=1,{layout},q={quiet};AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\"
            );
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
                assert_eq!(t.feed(b"\x1b[6n").unwrap(), b"\x1b[3;5R");
                let frame = t.frame().unwrap();
                let image = frame.inline_images(2).next().unwrap().1;
                assert_eq!(image.cell_offset(), offset);
                assert_eq!((image.columns(), image.rows()), coverage);
                assert_eq!(image.explicit_dimensions(), axes);
                assert_eq!(image.raster().unwrap().rgba().len(), 16);
                t.feed(b"\x1b[S").unwrap();
                assert_eq!(
                    t.frame()
                        .unwrap()
                        .inline_images(1)
                        .next()
                        .unwrap()
                        .1
                        .cell_offset(),
                    offset
                );
            }
        }
    }
}
#[test]
fn unsupported_perpendicular_spill_does_not_replace_or_drop_existing_image() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=T,i=77,s=2,v=2,C=1;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\")
        .unwrap();
    let before = t.frame().unwrap();
    for controls in ["c=1,Y=15,C=1", "r=1,X=7,C=1"] {
        assert!(t
            .feed(format!("\x1b_Ga=p,i=77,{controls}\x1b\\").as_bytes())
            .unwrap()
            .starts_with(b"\x1b_Gi=77;ENOTSUP:"));
        assert_eq!(t.frame().unwrap(), before);
    }
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=77,X=3,Y=4,C=1\x1b\\").unwrap(),
        b"\x1b_Gi=77;OK\x1b\\"
    );
}
