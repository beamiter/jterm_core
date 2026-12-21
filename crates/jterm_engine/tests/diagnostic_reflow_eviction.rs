use jterm_engine::terminal::Terminal;

#[test]
fn a_resize_displaced_primary_row_cannot_reappear_after_history_eviction() {
    const EVICTED: &str = "EVICT-row";
    const RAW_EVICTED: &str = "EVICT-row 界e\u{301}";
    const TAIL: &str = "TAIL-live";
    const ALTERNATE: &str = "ALT-only";
    for hidden in [false, true] {
        let mut t = Terminal::new(4, 40).unwrap();
        t.enable_primary_reflow();
        t.enable_grapheme_clusters();
        t.set_history_row_limit(16);
        t.feed(format!(
            "\x1b[1;1H\x1b[1\"q{RAW_EVICTED}\x1b[0\"q{}\x1b[2;1H{}\x1b[3;1H{}\x1b[4;1H{TAIL}{}\x1b[4;5H",
            "a".repeat(20),
            "b".repeat(34),
            "c".repeat(34),
            "d".repeat(24)
        ).as_bytes()).unwrap();
        assert!(t.visible_text().contains(EVICTED));
        assert_eq!(t.history_rows(), 0);
        if hidden {
            t.feed(b"\x1b[?1049h\x1b[HALT-only").unwrap();
        }
        t.resize(4, 20).unwrap();
        if hidden {
            assert!(t.visible_text().contains(ALTERNATE));
            t.feed(b"\x1b[?1049l").unwrap();
        }
        let archived = t.history_rows();
        assert!(archived > 0, "hidden={hidden}");
        let history = t.history_page(0, archived).unwrap();
        assert!(history.text.contains(RAW_EVICTED), "hidden={hidden}: {:?}", history.text);
        t.set_history_row_limit(0);
        assert_eq!(t.history_rows(), 0);
        t.set_history_row_limit(16);
        if hidden {
            t.feed(b"\x1b[?1049h\x1b[HALT-only").unwrap();
        }
        t.resize(4, 40).unwrap();
        if hidden {
            assert!(t.visible_text().contains(ALTERNATE));
            t.feed(b"\x1b[?1049l").unwrap();
        }
        let live = t.visible_text();
        assert!(!live.contains(EVICTED), "hidden={hidden}");
        assert!(live.contains(TAIL), "hidden={hidden}: {live:?}");
        let history = t.history_page(0, t.history_rows().max(1)).unwrap();
        assert!(!history.text.contains(EVICTED), "hidden={hidden}");
        println!("reflow_eviction hidden={hidden} displaced_rows={archived} archived_then_evicted=true tail_retained=true");
    }
}
