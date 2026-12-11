use jterm_engine::terminal::Terminal;
use std::sync::Arc;
fn terminal() -> Terminal {
    let mut t = Terminal::new(10, 20).unwrap();
    t.enable_inline_graphics((8, 16), |_, _, _| None);
    t
}
#[test]
fn crops_share_stored_raster_clip_extents_and_infer_grid_from_source_at_every_split() {
    for (control, rect, size) in [
        ("x=1", (1, 0, 1, 2), (2, 2)),
        ("y=1", (0, 1, 2, 1), (2, 1)),
        ("x=1,y=1,w=99,h=99", (1, 1, 1, 1), (2, 1)),
        ("w=1,h=0", (0, 0, 1, 2), (2, 2)),
    ] {
        let command = format!("\x1b_Ga=p,i=77,C=1,c=2,{control}\x1b\\");
        for cut in 0..=command.len() {
            let mut t = terminal();
            t.feed(b"\x1b_Ga=T,i=77,s=2,v=2,C=1;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\")
                .unwrap();
            let before = t.frame().unwrap();
            let original = before
                .inline_images(0)
                .next()
                .unwrap()
                .1
                .shared_raster()
                .unwrap();
            let mut reply = t.feed(&command.as_bytes()[..cut]).unwrap();
            reply.extend(t.feed(&command.as_bytes()[cut..]).unwrap());
            assert_eq!(reply, b"\x1b_Gi=77;OK\x1b\\");
            let frame = t.frame().unwrap();
            let image = frame.inline_images(0).next().unwrap().1;
            assert_eq!(image.source_rect(), Some(rect));
            assert_eq!((image.columns(), image.rows()), size);
            assert!(Arc::ptr_eq(&original, &image.shared_raster().unwrap()));
            assert_eq!(original.rgba(), image.raster().unwrap().rgba());
            assert_eq!(before.inline_images(0).next().unwrap().1.columns(), 1);
        }
    }
}
#[test]
fn empty_crop_and_unsupported_offsets_do_not_replace_or_destroy_stored_data() {
    let mut t = terminal();
    t.feed(b"\x1b_Ga=T,i=77,s=1,v=1,C=1;AQIDBA==\x1b\\")
        .unwrap();
    let before = t.frame().unwrap();
    for controls in ["x=1", "y=4294967295", "p=1,C=0", "z=1"] {
        let reply = t
            .feed(format!("\x1b_Ga=p,i=77,C=1,{controls}\x1b\\").as_bytes())
            .unwrap();
        let prefix = if controls.starts_with("p=") {
            b"\x1b_Gi=77,p=1;ENOTSUP:".as_slice()
        } else {
            b"\x1b_Gi=77;ENOTSUP:".as_slice()
        };
        assert!(reply.starts_with(prefix));
        assert_eq!(t.frame().unwrap(), before);
    }
    assert_eq!(
        t.feed(b"\x1b_Ga=p,i=77,C=1,w=0,h=0\x1b\\").unwrap(),
        b"\x1b_Gi=77;OK\x1b\\"
    );
}
#[test]
fn cropped_display_metadata_survives_chunking_without_mutating_uploaded_pixels() {
    let command =
        b"\x1b_Ga=T,i=77,s=2,v=2,x=1,y=1,w=1,h=1,c=2,r=2,C=1;AQIDBAUGBwgJCgsMDQ4PEA==\x1b\\";
    for cut in 0..=command.len() {
        let mut t = terminal();
        let mut reply = t.feed(&command[..cut]).unwrap();
        reply.extend(t.feed(&command[cut..]).unwrap());
        assert_eq!(reply, b"\x1b_Gi=77;OK\x1b\\");
        let frame = t.frame().unwrap();
        let image = frame.inline_images(0).next().unwrap().1;
        assert_eq!(image.source_rect(), Some((1, 1, 1, 1)));
        let original = image.shared_raster().unwrap();
        assert_eq!((original.width(), original.height()), (2, 2));
        assert_eq!(original.rgba().len(), 16);
        assert_eq!(
            t.feed(b"\x1b_Ga=p,i=77,C=1\x1b\\").unwrap(),
            b"\x1b_Gi=77;OK\x1b\\"
        );
        let frame = t.frame().unwrap();
        let image = frame.inline_images(0).next().unwrap().1;
        assert_eq!(image.source_rect(), Some((0, 0, 2, 2)));
        assert!(Arc::ptr_eq(&original, &image.shared_raster().unwrap()));
    }
    let mut t = terminal();
    assert!(t
        .feed(b"\x1b_Ga=T,i=77,s=2,v=2,x=1,y=1,w=1,h=1,C=1,m=1;AQIDBAUG\x1b\\")
        .unwrap()
        .is_empty());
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
