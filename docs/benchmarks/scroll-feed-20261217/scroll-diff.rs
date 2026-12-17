use jterm_engine::{
    frame::Limits,
    grid::{Color, ScrollbackLine, TerminalCell},
    terminal::Terminal,
    HyperlinkId,
};
fn hash(h: &mut u64, value: impl std::fmt::Debug) {
    for b in format!("{value:?}").bytes() {
        *h = (*h ^ u64::from(b)).wrapping_mul(1099511628211);
    }
}
fn main() {
    let mut h = 14695981039346656037u64;
    let mut count = 0;
    for len in [
        1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, 33, 55, 120, 155, 256, 400,
    ] {
        for edge in 0..len {
            for kind in 0..10 {
                let mut cells = vec![TerminalCell::default(); len];
                let c = &mut cells[edge];
                match kind {
                    0 => c.character = 'x',
                    1 => c.character = '界',
                    2 => c.flags.set_bold(true),
                    3 => c.flags.set_blink(true),
                    4 => c.foreground = Color::Rgb(1, 2, 3),
                    5 => c.background = Color::Indexed(42),
                    6 => c.hyperlink_id = HyperlinkId::from_raw(19),
                    7 => c.character = '\t',
                    8 => c.character = '\0',
                    _ => c.character = ' ',
                }
                for wrapped in [false, true] {
                    for blink in [false, true] {
                        let line = if blink {
                            ScrollbackLine::compress_preserving_blink(&cells, wrapped)
                        } else {
                            ScrollbackLine::compress(&cells, wrapped)
                        };
                        assert_eq!(line.columns(), len);
                        hash(&mut h, line.decompress());
                        count += 1;
                    }
                }
            }
        }
    }
    println!("codec cases={count} digest={h:016x}");
    let mut captures = 0;
    for stride in [1, 3, 7, 31] {
        let mut t = Terminal::new(12, 40).unwrap();
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        t.set_history_row_limit(37);
        let mut old = t.frame().unwrap();
        let held = old.clone();
        let held_rows = held.rows().to_vec();
        for i in 0..700 {
            let input = match i % 11 {
                0 => format!("\x1b[12;1H\r\nline {i:08}"),
                1 => format!("\x1b[2;4r\x1b[4;1H\r\npart {i}\x1b[r"),
                2 => "\x1b[2S".into(),
                3 => "\x1b[3T".into(),
                4 => format!("\x1b[2;1H\x1b[31m界e\u{301}{i}\x1b[m"),
                5 => "\x1b[3;5H\x1b[3@\x1b[2P".into(),
                6 => "\x1b[1;1H\x1b[L\x1b[4;1H\x1b[M".into(),
                7 => "\x1b[12;1H\n\n".into(),
                8 => "\x1b[2;1H\x1b[4;58;5;22mstyled\x1b[m".into(),
                9 => "\x1b[3;1H\x1b[K".into(),
                _ => "\x1b[12;1H\r\nend".into(),
            };
            t.feed(input.as_bytes()).unwrap();
            if i % stride == 0 || i == 699 {
                let next = t.frame().unwrap();
                if next.stamp() != old.stamp() {
                    let delta = old.delta_to(&next).unwrap();
                    assert_eq!(
                        old.apply(
                            &delta,
                            Limits {
                                max_rows: 12,
                                max_cols: 40,
                                max_cells: 480
                            }
                        )
                        .unwrap(),
                        next
                    );
                    hash(
                        &mut h,
                        delta
                            .rows
                            .iter()
                            .map(|(r, row)| (*r, row))
                            .collect::<Vec<_>>(),
                    );
                }
                assert_eq!(held.rows(), held_rows);
                hash(&mut h, next.rows());
                hash(&mut h, next.cursor());
                hash(&mut h, t.visible_text());
                hash(&mut h, t.history_extent());
                let page = t.history_page(0, t.history_rows()).unwrap();
                hash(&mut h, &page.text);
                for row in 0..t.history_rows() {
                    hash(&mut h, page.row(row));
                }
                old = next;
                captures += 1;
            }
        }
    }
    println!("hosted captures={captures} digest={h:016x}");
}
