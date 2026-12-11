use jterm_engine::terminal::Terminal;
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn stationary_explicit_rectangle_offsets_survive_every_split_quiet_and_crop() {
    for (x, y) in [(3, 4), (u32::MAX, u32::MAX)] {
        for quiet in 0..=2 {
            let command=format!("\x1b_Ga=T,i=77,s=2,v=2,c=4,r=4,C=1,X={x},Y={y},x=1,y=1,w=1,h=1,q={quiet};AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\");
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
                assert_eq!(image.cell_offset(), (x, y));
                assert_eq!(image.source_rect(), Some((1, 1, 1, 1)));
                assert_eq!(image.raster().unwrap().rgba().len(), 16);
                t.feed(b"\x1b[2S").unwrap();
                assert_eq!(
                    t.frame()
                        .unwrap()
                        .inline_images(0)
                        .next()
                        .unwrap()
                        .1
                        .cell_offset(),
                    (x, y)
                );
            }
        }
    }
}
#[test]
fn unsupported_offset_modes_and_coverage_preserve_existing_data() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=T,i=77,s=1,v=1,C=1;AQIDBA==\x1b\\")
        .unwrap();
    let before = t.frame().unwrap();
    assert!(t
        .feed(b"\x1b_Ga=p,i=77,Y=1,C=1,c=2\x1b\\")
        .unwrap()
        .starts_with(b"\x1b_Gi=77;ENOTSUP:"));
    assert_eq!(t.frame().unwrap(), before);
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=77,X=1,Y=2,c=2,r=2,C=1\x1b\\").unwrap(),
        b"\x1b_Gi=77;OK\x1b\\"
    );
    assert_eq!(
        t.frame()
            .unwrap()
            .inline_images(0)
            .next()
            .unwrap()
            .1
            .cell_offset(),
        (1, 2)
    );
}
