// Stock-engine diagnostic only. Never merge this fixture as expected future behavior.
use jterm_engine::terminal::Terminal;

fn archive(t: &Terminal) -> String {
    t.history_page(0, t.history_rows().max(1)).unwrap().text
}

#[test]
fn distinguish_an_untouched_displaced_suffix_from_an_evicted_prefix() {
    for trim in [false, true] {
        let mut t = Terminal::new(4, 40).unwrap();
        t.enable_primary_reflow();
        t.enable_grapheme_clusters();
        t.set_history_row_limit(16);
        t.feed(b"\x1b[1;1HOLDER-HISTORY\x1b[4;1H\r\n").unwrap();
        assert_eq!(t.history_rows(), 1);
        assert!(archive(&t).contains("OLDER-HISTORY"));
        for n in 1..=4 {
            t.feed(format!("\x1b[{n};1HAWAY-{n:02} 界e\u{301}{}\x1b[4;1H", "x".repeat(20)).as_bytes())
                .unwrap();
        }
        assert!(t.visible_text().contains("AWAY-01"));
        t.resize(4, 20).unwrap();
        assert_eq!(t.history_rows(), 5);
        let initial = archive(&t);
        for label in ["OLDER-HISTORY", "AWAY-01", "AWAY-02"] {
            assert!(initial.contains(label), "{trim}: {initial:?}");
        }
        if trim {
            t.set_history_row_limit(3);
            assert_eq!(t.history_rows(), 3);
            t.set_history_row_limit(16);
        }
        let before = archive(&t);
        assert_eq!(before.contains("OLDER-HISTORY"), !trim);
        assert_eq!(before.contains("AWAY-01"), !trim);
        assert!(before.contains("AWAY-02"));

        t.resize(4, 40).unwrap();
        let after = archive(&t);
        let visible = t.visible_text();
        assert_eq!(after.contains("OLDER-HISTORY"), !trim);
        assert_eq!(after.contains("AWAY-01"), !trim);
        assert!(after.contains("AWAY-02"), "{after:?}");
        assert!(!visible.contains("OLDER-HISTORY"));
        assert!(!visible.contains("AWAY-01"));
        assert!(!visible.contains("AWAY-02"));
        assert!(visible.contains("AWAY-03") && visible.contains("AWAY-04"), "{visible:?}");
        println!("RETAINED_WIDTH_SUFFIX trim={trim} history_rows={} stock_widen_keeps_away02_in_archive=true", t.history_rows());
    }
}
