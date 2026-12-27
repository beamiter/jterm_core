use super::*;

fn values(source: &str) -> Vec<String> {
    let mut values = Vec::new();
    Scanner::default().scan(source, std::iter::empty(), |item| {
        values.push(item.value.to_string());
    });
    values
}

#[test]
fn traceback_frames_keep_the_path_and_positive_location_together() {
    for (line, expected) in [
        (
            r#"  File "/work/项目 甲/code.py", line 14, in run"#,
            "/work/项目 甲/code.py:14",
        ),
        (r#"  File "build.py", line 007"#, "build.py:007"),
        (
            r#"File "C:\Program Files\app\main.py", line 34, in main"#,
            r"C:\Program Files\app\main.py:34",
        ),
        (
            "    at read (/work/src/a b.ts:14:2)",
            "/work/src/a b.ts:14:2",
        ),
        (
            "    at async run (C:\\src\\test (1)\\ui.js:008:03)",
            r"C:\src\test (1)\ui.js:008:03",
        ),
        ("\tat com.example.Main.run(Main.java:25)", "Main.java:25"),
        (
            "  at Company.Main() in C:\\My Project\\App.cs:line 27",
            r"C:\My Project\App.cs:27",
        ),
        (
            "  at lib::parse() in /work/库/parse.fs:line 13",
            "/work/库/parse.fs:13",
        ),
        ("  --> src/子 文件.rs:18:6", "src/子 文件.rs:18:6"),
        (
            "   ::: src/子 文件.rs:4294967295:1",
            "src/子 文件.rs:4294967295:1",
        ),
        (
            "\t/work/go src/main.go:117 +0x2a",
            "/work/go src/main.go:117",
        ),
        (
            r#""./src/my test.cc":23:2: error: expected an identifier"#,
            "./src/my test.cc:23:2",
        ),
    ] {
        assert_eq!(values(line), [expected], "{line}");
    }
}

#[test]
fn separate_the_frame_from_its_message_without_consuming_neighbors() {
    assert_eq!(
        values(r#""/src/a b.c":9:4: error: see ./header.h:3"#),
        ["/src/a b.c:9:4", "./header.h:3"]
    );
    let text = concat!(
        r#"File "pkg/mod.py", line 17, in read"#,
        "\n",
        "pkg/mod.py:17\n",
        r#"File "pkg/mod.py", line 19, in main"#,
        "\r\n",
    );
    assert_eq!(values(text), ["pkg/mod.py:19", "pkg/mod.py:17"]);
}

#[test]
fn frames_never_invent_coordinates_for_pseudo_files_or_broken_locations() {
    for line in [
        r#"File "<stdin>", line 17"#,
        r#"File "<frozen importlib._bootstrap>", line 17, in load"#,
        r#"File "https://example.test/a.py", line 17"#,
        r#"File "sandbox:/mnt/data/a.py", line 17"#,
        r#"File "src/a.py:8", line 17"#,
        r#"File "src/a.py", line +17"#,
        r#"File "src/a.py", line 17.5"#,
        r#"File "src/a.py", line 17x"#,
        r#"File "src/a.py", line 17:2"#,
        r#"File "src/a.py", line 17, probably"#,
        r#"not a frame File "src/a.py", line 17"#,
        "   at main() in http://example.test/x.cs:line 17",
        "   at main() in /src/\u{202e}x.cs:line 17",
        r#""./src/a.py":17:0: error"#,
        r#""./src/a.py":17:3:9: error"#,
        r#""./src/a.py":17:4294967296"#,
    ] {
        assert!(
            !values(line).iter().any(|value| value.ends_with(":17")),
            "{line}"
        );
    }
    for line in ["0", "000", "-1", "+1", "4294967296", "٣", ""] {
        let input = format!("  File \"src/a.py\", line {line}, in run");
        assert!(
            !values(&input).iter().any(|v| v.starts_with("src/a.py:")),
            "{input}"
        );
    }
}

#[test]
fn stack_frames_obey_the_same_byte_grid_and_concealment_boundaries() {
    let text = "  File \"src/项目 甲.py\", line 9, in main\n./ok";
    for at in [0, text.find("项目").unwrap(), text.find('9').unwrap()] {
        let mut got = Vec::new();
        let mut scanner = Scanner::default();
        scanner.scan(text, std::iter::once(at..at + 1), |v| {
            got.push(v.value.to_string())
        });
        assert!(scanner.limited());
        assert_eq!(got, ["./ok"]);
    }
    let mut scanner = Scanner::with_budget(text.len() - 1);
    let mut got = Vec::new();
    scanner.scan(text, std::iter::empty(), |v| got.push(v.value.to_string()));
    assert_eq!(got, ["./ok"]);
    assert!(scanner.exhausted() && scanner.limited());
    let mut scanner = Scanner::default();
    let rows = [" File \"src/项目", " 甲.py\", line 9", "./ok"];
    scanner.scan_grid(
        rows.len(),
        |i| i == 0,
        |i, line| line.push(rows[i]),
        |v| got.push(v.value.to_string()),
    );
    assert_eq!(got, ["./ok", "./ok", "src/项目 甲.py:9"]);
}

#[test]
fn formatted_location_length_includes_the_inserted_colon() {
    for size in [MAX_VALUE - 1, MAX_VALUE, MAX_VALUE + 1, 4 * MAX_VALUE] {
        let path = format!("src/{}.py", "a".repeat(size - 9));
        let input = format!("File \"{path}\", line 7, in main\n./other");
        let mut scanned = Vec::new();
        let mut scanner = Scanner::default();
        scanner.scan(&input, std::iter::empty(), |item| {
            scanned.push(item.value.to_string())
        });
        assert_eq!(scanned[0], "./other");
        if size > MAX_VALUE {
            assert_eq!(scanned.len(), 1);
            assert!(scanner.limited());
        } else {
            assert_eq!(scanned[1], format!("{path}:7"));
            assert!(!scanner.limited());
        }
    }
}

#[test]
fn the_first_spelling_owns_the_item_across_sources_and_budgets() {
    let mut scanner = Scanner::default();
    let mut grid = Vec::new();
    let mut history = Vec::new();
    let rows = [
        "./old.rs",
        "./mod",
        "ule.rs:5",
        "./hidden",
        "/piece.rs",
        "./cut",
    ];
    scanner.scan_grid(
        rows.len(),
        |i| matches!(i, 1 | 3 | 5),
        |i, line| {
            if i == 4 {
                return None;
            }
            line.push(rows[i])
        },
        |it| grid.push(it.value.to_string()),
    );
    scanner.scan(
        "./earlier.rs\n./module.rs:5\n./old.rs ./Old.rs",
        std::iter::empty(),
        |it| history.push(it.value.to_string()),
    );
    assert_eq!(grid, ["./module.rs:5", "./old.rs"]);
    assert_eq!(history, ["./Old.rs", "./earlier.rs"]);
    assert!(scanner.limited());
    assert_eq!(
        Scanner::with_budget(usize::MAX).remaining_bytes(),
        MAX_BYTES
    );
}

#[test]
fn every_utf8_tail_cut_retains_only_whole_unconcealed_lines() {
    let rows = [
        "./src/项目.rs:7:1",
        "File \"pkg/测 试.py\", line 18",
        "./before/秘密/after",
        "./end",
    ];
    let text = rows.join("\r\n") + "\r\n";
    let at = text.find("秘密").unwrap();
    let end = at + "秘密".len();
    for cut in 0..=text.len() {
        let mut scanner = Scanner::with_budget(text.len() - cut);
        let mut got = Vec::new();
        scanner.scan(&text, std::iter::once(at..end), |it| {
            got.push(it.value.to_string())
        });
        let mut expected = Vec::new();
        for (row, value) in [
            (rows[3], rows[3]),
            (rows[1], "pkg/测 试.py:18"),
            (rows[0], rows[0]),
        ] {
            if cut <= text.find(row).unwrap() {
                expected.push(value);
            }
        }
        assert_eq!(got, expected, "cut {cut}");
        assert!(scanner.limited() && scanner.exhausted());
    }
}

#[test]
fn scan_stops_after_distinct_values_not_duplicates() {
    let entries = (0..MAX_ITEMS)
        .map(|i| format!("./file{i}"))
        .collect::<Vec<_>>();
    let mut scanner = Scanner::default();
    let mut got = Vec::new();
    let input = format!("{} {}", "./file0 ".repeat(1000), entries.join(" "));
    scanner.scan(&input, std::iter::empty(), |it| {
        got.push(it.value.to_string())
    });
    assert_eq!(got, entries);
    assert!(scanner.exhausted());
    assert!(!scanner.limited());
    scanner.scan("./later", std::iter::empty(), |_| {
        panic!("accepted a 129th distinct item")
    });
    assert!(scanner.limited());
}

#[test]
fn interrupted_authorities_and_broken_wrappers_are_atomic() {
    for line in [
        "https://name:'./not a file'@host.org/a ./yes",
        "https://name，127.0.0.1@host.org/a ./yes",
        "//example:“./notfile”@host.org/a ./yes",
        "https://name:「./not a file」@host.org/a ./yes",
        "URL=git+ssh://name:『a/b』@host.org/a ./yes",
        "[doc](sandbox:/mnt/data/bad%zz ./bad) ./yes",
        "【sandbox:/mnt/data/%2E%2e/bad】 ./yes",
    ] {
        assert_eq!(values(line), ["./yes"], "{line}");
    }
    assert_eq!(
        values("[::1] localhost:443 LOCALHOST:8080 localhost:+80 127.0.0.1:90:80"),
        ["[::1]", "localhost:443", "LOCALHOST:8080"]
    );
}

#[test]
fn literal_keycaps_and_valid_emoji_selectors_are_part_of_path_spelling() {
    let paths = ["./✈️/test.rs", "./#️⃣.rs:4:2", "./*️⃣.rs#L8C7", "./1️⃣.md"];
    assert_eq!(values(&paths.join(" ")), paths);
    assert_eq!(
        values("./a\u{fe0f}.rs ./\u{fe0f}x ./a\u{202e}.rs ./✈️️ ./ok"),
        ["./ok"]
    );
    let mut keys = Vec::new();
    Scanner::default().scan("./İtem.RS:8", std::iter::empty(), |it| {
        keys.push(it.search_key())
    });
    assert_eq!(keys, ["path ./i\u{307}tem.rs:8"]);
}

#[test]
fn project_only_explicit_file_positions_and_keep_byte_ranges_in_the_input() {
    for (kind, path, leaf, first, last, columns) in [
        ("Path", "src/主.rs:9-12", "主.rs", 9, 12, None),
        ("Path", r"src\Win.cs(17,9)", "Win.cs", 17, 17, Some((9, 9))),
        (
            "URL",
            "https://host:42/src/lib.rs?q=99#L4-12",
            "lib.rs",
            4,
            12,
            None,
        ),
        (
            "URL",
            "file:///C:/Work/源.ts#L3C09-L5C2",
            "源.ts",
            3,
            5,
            Some((9, 2)),
        ),
        (
            "Path",
            "sandbox:/mnt/data/my doc.pdf#L18-L29",
            "my doc.pdf",
            18,
            29,
            None,
        ),
        ("URL", r"file:///C:\源.ts#L3", r"C:\源.ts", 3, 3, None),
        ("URL", r"file:///C:/源.ts#L3", "源.ts", 3, 3, None),
        ("Path", "./#️⃣.rs#L7C4", "#️⃣.rs", 7, 7, Some((4, 4))),
        ("Path", "./127.0.0.1:9:3", "127.0.0.1", 9, 9, Some((3, 3))),
    ] {
        let parsed = FileReference::parse(kind, path);
        assert!(parsed.dir_start <= parsed.name.start);
        assert_eq!(&path[parsed.name], leaf);
        assert_eq!(
            parsed.span,
            Some(SourceSpan {
                lines: PositionRange { first, last },
                columns
            })
        );
    }
    for (kind, path) in [
        ("Address", "127.0.0.1:7"),
        ("Path", "127.0.0.1:7:4"),
        ("URL", "https://example.test:7/?line=7#L7"),
        ("URL", "https://example.test:42/src/lib.rs:7:4?column=7"),
        ("Path", "a.test:80-90"),
        ("Path", "./x.rs:2:0"),
        ("Path", "./x.rs:2:1:4"),
        ("Path", "./x.rs:2-7#L8"),
        ("Path", "./x.rs#L1#L8"),
        ("Path", "./mod.rs#L8C7-L8C2"),
        ("Path", "./mod.rs#L8-L9C2"),
        ("Path", "./mod.rs#L9C2-L8C7"),
    ] {
        assert_eq!(FileReference::parse(kind, path).span, None, "{path}");
    }
}

#[test]
fn coordinate_queries_merge_unions_and_do_not_expand_large_spans() {
    let group = |text: &str| PositionGroup::parse(text, false).unwrap();
    let span = SourceSpan::anchor("L7C8-L4294967295C3");
    assert!(matches_location(span, &[group("8")], &[group("1-5")]));
    assert!(!matches_location(span, &[group("7")], &[group("1-5")]));
    assert!(matches_endpoints(span, &[group("7")], &[group("8")]));
    assert!(!matches_endpoints(span, &[group("7")], &[group("3")]));
    assert!(!matches_endpoints(span, &[group("8")], &[group("8")]));
    let exclude = PositionGroup::parse("9-11,6-8,5，1-4、4294967295", true).unwrap();
    for (value, wanted) in [(1, false), (11, false), (12, true), (u32::MAX, false)] {
        assert_eq!(exclude.matches(Some(PositionRange::single(value))), wanted);
    }
    assert!(exclude.matches(None));
    for malformed in ["", "4,", "4-3", "7,+8", "8-9-10", "0", "4294967296"] {
        assert!(PositionGroup::parse(malformed, true).is_none());
    }
}

#[test]
fn patterns_anchor_both_ends_and_preserve_keycaps() {
    for (pattern, value, expected) in [
        ("*", "", false),
        ("***", "字.rs", true),
        ("ab*ba", "aba", false),
        ("ab*ba", "abba", true),
        ("*abc*bc*", "abc", false),
        ("*abc**bc*", "abcbc", true),
        ("*️⃣.rs", "字.rs", false),
        ("*️⃣.rs", "*️⃣.rs", true),
        ("*⃣.rs", "x.rs", false),
        ("***️⃣*.rs", "字*️⃣123.rs", true),
        ("*️⃣*.rs", "a*️⃣.rs", false),
    ] {
        assert_eq!(
            WildcardPattern::new(pattern, false).matches(value),
            expected,
            "{pattern} against {value}"
        );
    }
    let filters = [
        WildcardPattern::new("*.rs", false),
        WildcardPattern::new("*test*", true),
    ];
    assert!(WildcardPattern::accepts(&filters, "main.rs"));
    assert!(!WildcardPattern::accepts(&filters, "test.rs"));
    assert!(!WildcardPattern::accepts(&filters, "lib.c"));
}

#[test]
fn an_ignored_grid_overflow_cannot_turn_a_prefix_into_a_candidate() {
    let mut scanner = Scanner::with_budget(9);
    scanner.scan_grid(
        1,
        |_| false,
        |_, line| {
            line.push("./main.rs")?;
            let _ = line.push(".bak");
            Some(())
        },
        |candidate| panic!("Unexpected partial candidate {candidate:?}"),
    );
    assert!(scanner.exhausted() && scanner.limited());
}

#[test]
fn copy_path_requires_a_path_and_a_complete_source_position_to_shorten_it() {
    for (input, expected) in [
        ("src/İtem.RS:9:4", "src/İtem.RS"),
        (r"C:\My Files\主程序.cs(10,12)", r"C:\My Files\主程序.cs"),
        ("src/one.rs#L2C3-L8C1", "src/one.rs"),
        ("README.md#L7", "README.md"),
        (
            "sandbox:/mnt/data/图%20表.txt#L1",
            "sandbox:/mnt/data/图%20表.txt",
        ),
        ("./lib.rs:0", "./lib.rs:0"),
        ("./lib.rs:2:0", "./lib.rs:2:0"),
        ("./lib.rs:7:1:2", "./lib.rs:7:1:2"),
        ("./lib.rs#L7-L2", "./lib.rs#L7-L2"),
        ("./lib.rs:4#L5", "./lib.rs:4#L5"),
        ("./dir/", "./dir/"),
    ] {
        assert_eq!(copy_path("Path", input), Some(expected), "{input}");
    }
    assert_eq!(copy_path("Path", ""), None);
    assert_eq!(copy_path("URL", "file:///src/main.rs#L2"), None);
    assert_eq!(copy_path("Address", "127.0.0.1:42"), None);
}

#[test]
fn copied_components_preserve_spelling_without_exporting_roots_or_fragment_paths() {
    for (path, parent, name) in [
        ("README.md", None, "README.md"),
        ("/.env", Some("/"), ".env"),
        ("C:/x.txt", Some("C:/"), "x.txt"),
        (r"C:\目录/mixed.txt", Some(r"C:\目录"), "mixed.txt"),
        (
            r"\\server\share\src\one.cs",
            Some(r"\\server\share\src"),
            "one.cs",
        ),
        (
            r"src/release\ notes\ v1.md",
            Some("src"),
            r"release\ notes\ v1.md",
        ),
        (r"C:\ hello.txt", Some("C:\\"), " hello.txt"),
        (
            "sandbox:/mnt/data/One%20Two.md#chapter/other.rs",
            Some("sandbox:/mnt/data"),
            "One%20Two.md",
        ),
    ] {
        assert_eq!(
            path_components(path),
            Some(PathComponents { parent, name }),
            "{path}"
        );
    }
    for path in [
        "",
        "/",
        "./",
        "./.",
        "../..",
        "C:\\",
        r"\\host\share",
        "//host/share",
        "//host//file",
        "//host/../file",
    ] {
        assert_eq!(path_components(path), None, "{path}");
    }
    assert_eq!(
        unique_lines(["İ.rs", "b.c", "İ.rs", "B.c", ""]),
        Some("İ.rs\nb.c\nB.c".into())
    );
    assert_eq!(unique_lines(["", ""]), None);
}

#[test]
fn one_unfinished_keycap_can_be_edited_but_never_copied() {
    for input in ["*\u{fe0f}", "-name:1\u{fe0f}.rs", "✈️/#\u{fe0f}/ok"] {
        assert_eq!(path_text(input), PathText::IncompleteKeycap, "{input:?}");
        assert!(unsafe_path_text(input));
    }
    for input in [
        "#\u{fe0f}*\u{fe0f}",
        "*\u{fe0f}\u{fe0f}",
        "-file:1\u{fe0f}\u{202e}.rs",
        "a\u{fe0f}",
        "☀\u{fe0f}\u{20e3}",
    ] {
        assert_eq!(path_text(input), PathText::Unsafe, "{input:?}");
        assert!(unsafe_path_text(input));
    }
    for input in ["#️⃣*️⃣1️⃣", "src/✈️.rs", "src/readme.md"] {
        assert_eq!(path_text(input), PathText::Valid, "{input:?}");
        assert!(!unsafe_path_text(input));
    }
}
