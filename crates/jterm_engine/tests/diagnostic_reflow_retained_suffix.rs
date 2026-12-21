// Stock-engine diagnostic only. Never merge this fixture as expected future behavior.
use jterm_engine::{history_reflow::HistoryAnchor, terminal::Terminal};

fn archive(t: &Terminal) -> String {
    t.history_page(0, t.history_rows().max(1)).unwrap().text
}

#[test]
fn distinguish_an_untouched_displaced_suffix_from_an_evicted_prefix() {
    for trim in [false, true] {
        let mut t = Terminal::new(4, 40).unwrap();
        t.enable_primary_reflow();
        t.track_transcript_rows();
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
        let span = t.history_extent();
        let archived_ids: Vec<_> = (span.start..span.end)
            .map(|row| {
                let point = HistoryAnchor { row, column: 0 };
                (point, t.transcript_source_at(point).unwrap())
            })
            .collect();
        assert_eq!(archived_ids.len(), 5);
        if trim {
            t.set_history_row_limit(3);
            assert_eq!(t.history_rows(), 3);
            t.set_history_row_limit(16);
        }
        let before = archive(&t);
        assert_eq!(before.contains("OLDER-HISTORY"), !trim);
        assert_eq!(before.contains("AWAY-01"), !trim);
        assert!(before.contains("AWAY-02"));

        let verify = |t: &Terminal| {
            for (i, &(point, id)) in archived_ids.iter().enumerate() {
                if trim && i < 2 {
                    assert_eq!(t.locate_transcript_source(id), None, "evicted index={i}");
                } else {
                    assert_eq!(t.locate_transcript_source(id), Some(point), "kept index={i}");
                    assert_eq!(t.transcript_source_at(point), Some(id));
                }
            }
        };
        verify(&t);
        t.resize(4, 40).unwrap();
        verify(&t);
        println!("ARCHIVE_SOURCE_IDS trim={trim} retained={} evicted={}",
            t.history_rows(), if trim { 2 } else { 0 });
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
