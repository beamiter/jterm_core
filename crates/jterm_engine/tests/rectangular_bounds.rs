use jterm_engine::terminal::Terminal;

type NativeCase = (
    &'static str,
    &'static [u8],
    &'static [u8],
    [&'static str; 5],
    &'static [u8],
);

// XTerm 372 per-cell DECRQCRA/CPR goldens, including valid trailing clipping.
// docs/benchmarks/rectangular-bounds-20261211/xterm-372.json
#[test]
fn rectangular_edits_reject_off_page_leading_coordinates_and_clip_trailing_edges() {
    let cases: &[NativeCase] = &[
("page-fill-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[88;6;1;99;99$x",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-fill-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[88;1;9;99;99$x",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-erase-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[6;1;99;99$z",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-erase-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[1;9;99;99$z",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-selective-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[6;1;99;99${",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-selective-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[1;9;99;99${",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-copy-source-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[6;1;99;99;1;1;1;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-copy-source-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[1;9;99;99;1;1;1;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-copy-target-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[1;1;1;2;1;6;1;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-copy-target-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[1;1;1;2;1;1;9;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("page-fill-clip",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[88;2;2;99;99$x",["ABCDEFGH", "IXXXXXXX", "QXXXXXXX", "YXXXXXXX", "aXXXXXXX"],b"\x1b[1;1R"),
("page-copy-clip",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[1;1H",b"\x1b[1;1;2;2;1;5;8;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgA"],b"\x1b[1;1R"),
("origin-fill-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[88;4;1;99;99$x",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-fill-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[88;1;5;99;99$x",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-erase-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[4;1;99;99$z",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-erase-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[1;5;99;99$z",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-selective-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[4;1;99;99${",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-selective-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[1;5;99;99${",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-copy-source-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[4;1;99;99;1;1;1;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-copy-source-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[1;5;99;99;1;1;1;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-copy-target-top",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[1;1;1;2;1;4;1;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-copy-target-left",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[1;1;1;2;1;1;5;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]^_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-fill-clip",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[88;2;2;99;99$x",["ABCDEFGH", "IJKLMNOP", "QRSXXXWX", "YZ[XXX_`", "abcdefgh"],b"\x1b[1;1R"),
("origin-copy-clip",b"\x1bc\x1b[1;1HABCDEFGH\x1b[2;1HIJKLMNOP\x1b[3;1HQRSTUVWX\x1b[4;1HYZ[\x5c]^_`\x1b[5;1Habcdefgh\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",b"\x1b[1;1;2;2;1;3;4;1$v",["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ[\\]K_`", "abcdefgh"],b"\x1b[1;1R"),
    ];
    for &(name, setup, operation, rows, cursor) in cases {
        for split in 0..=operation.len() {
            let mut terminal = Terminal::new(5, 8).unwrap();
            terminal.feed(setup).unwrap();
            terminal.feed(&operation[..split]).unwrap();
            terminal.feed(&operation[split..]).unwrap();
            let actual = terminal
                .frame()
                .unwrap()
                .rows()
                .iter()
                .map(|r| r.cells.iter().map(|c| c.character).collect::<String>())
                .collect::<Vec<_>>();
            assert_eq!(actual, rows, "{name} split={split}");
            assert_eq!(
                terminal.feed(b"\x1b[6n").unwrap(),
                cursor,
                "{name} split={split}"
            );
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn off_page_attribute_edits_keep_cell_rendition_and_cursor() {
    for origin in [false, true] {
        for command in *b"rt" {
            for leading in ["99;1;99;99", "1;99;99;99"] {
                let mut terminal = Terminal::new(5, 8).unwrap();
                terminal.feed(b"\x1b[1;4;31mABCDEFGH").unwrap();
                if origin {
                    terminal
                        .feed(b"\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[?6h")
                        .unwrap();
                }
                let before = terminal.frame().unwrap();
                terminal
                    .feed(format!("\x1b[{leading};1${}", char::from(command)).as_bytes())
                    .unwrap();
                assert_eq!(terminal.frame().unwrap(), before);
            }
        }
    }
}
