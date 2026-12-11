use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn raster_axis_metadata_survives_feed_splits_while_cursor_uses_rounded_cells() {
    for (dims, axes, coverage, cursor) in [
        ("", (false, false), (1, 1), "3;6"),
        ("c=3,", (true, false), (3, 2), "4;8"),
        ("r=3,", (false, true), (6, 3), "5;11"),
        ("c=3,r=3,", (true, true), (3, 3), "5;8"),
    ] {
        let command = format!("\x1b_Ga=T,i=77,s=2,v=2,{dims}C=0;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\");
        for cut in 0..=command.len() {
            let mut t = terminal();
            t.feed(b"\x1b[3;5H").unwrap();
            let mut reply = t.feed(&command.as_bytes()[..cut]).unwrap();
            reply.extend(t.feed(&command.as_bytes()[cut..]).unwrap());
            assert_eq!(reply, b"\x1b_Gi=77;OK\x1b\\");
            assert_eq!(
                t.feed(b"\x1b[6n").unwrap(),
                format!("\x1b[{cursor}R").as_bytes()
            );
            let frame = t.frame().unwrap();
            let image = frame.inline_images(2).next().unwrap().1;
            assert_eq!(image.explicit_dimensions(), axes);
            assert_eq!((image.columns(), image.rows()), coverage);
            assert_eq!(image.raster().unwrap().rgba().len(), 16);
        }
    }
}
#[test]
fn placement_axis_modes_are_independent_of_original_upload_and_zero_means_automatic() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=t,i=77,s=2,v=2;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\")
        .unwrap();
    for (dims, axes) in [
        ("c=0,r=0", (false, false)),
        ("c=3,r=0", (true, false)),
        ("c=0,r=2", (false, true)),
        ("c=2,r=2", (true, true)),
    ] {
        assert_eq!(
            t.feed(format!("\x1b_Ga=p,i=77,{dims},C=1\x1b\\").as_bytes())
                .unwrap(),
            b"\x1b_Gi=77;OK\x1b\\"
        );
        assert_eq!(
            t.frame()
                .unwrap()
                .inline_images(0)
                .next()
                .unwrap()
                .1
                .explicit_dimensions(),
            axes
        );
    }
}
