//! A search keeps one forward scan into older history. Retracing matches
//! never rewinds the scan, changes its source or consumes a new work slice.
use std::{collections::VecDeque, ops::Range, sync::Arc};

use jterm_engine::{
    history_search::{
        BudgetedHistorySearch, BudgetedHistorySearchProgress, HistorySearchLimits,
        HistorySearchProgress,
    },
    terminal::Terminal,
};

use super::SEARCH_WINDOW_BYTES;

const MAX_MATCHES: usize = 256;
const MAX_TEXT_BYTES: usize = 512 * 1024;
const _: () = assert!(SEARCH_WINDOW_BYTES <= MAX_TEXT_BYTES);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Find,
    Older,
    Newer,
}

#[derive(Clone)]
pub(crate) struct Selection {
    pub(super) text: Arc<str>,
    pub(super) range: Range<usize>,
}

pub(crate) enum Progress {
    More,
    Match(Selection),
    Limited,
    End,
}

#[derive(PartialEq, Eq)]
enum Scan {
    Open,
    Paused,
    Complete,
}

pub(crate) struct SearchCursor {
    source: BudgetedHistorySearch,
    scan: Scan,
    // Newest first. All matches from the same immutable window are adjacent.
    matches: VecDeque<Selection>,
    text_bytes: usize,
    selected: usize,
    revisit: Option<usize>,
}

pub(crate) type StepResult = Result<(SearchCursor, Progress), String>;

impl SearchCursor {
    pub(super) fn new(query: String, limits: HistorySearchLimits) -> Result<Self, String> {
        Ok(Self {
            source: BudgetedHistorySearch::new(query, SEARCH_WINDOW_BYTES, limits)?,
            scan: Scan::Open,
            matches: VecDeque::new(),
            text_bytes: 0,
            selected: 0,
            revisit: None,
        })
    }

    pub(super) fn can_go_newer(&self) -> bool {
        self.selected > 0
    }

    fn older_visited(&self) -> bool {
        self.selected + 1 < self.matches.len()
    }

    pub(super) fn can_go_older(&self) -> bool {
        self.older_visited() || self.scan != Scan::Complete
    }

    pub(super) fn paused(&self) -> bool {
        !self.older_visited() && self.scan == Scan::Paused
    }

    pub(super) fn has_match(&self) -> bool {
        !self.matches.is_empty()
    }

    pub(super) fn resume(&mut self, action: Action) -> bool {
        match action {
            Action::Newer if self.can_go_newer() => self.revisit = Some(self.selected - 1),
            Action::Older if self.older_visited() => self.revisit = Some(self.selected + 1),
            Action::Older if self.scan != Scan::Complete => self.source.continue_older(),
            _ => return false,
        }
        true
    }

    fn remember(&mut self, hit: Selection) {
        if self
            .matches
            .back()
            .is_none_or(|last| !Arc::ptr_eq(&last.text, &hit.text))
        {
            self.text_bytes += hit.text.len();
        }
        self.matches.push_back(hit);
        while self.matches.len() > MAX_MATCHES || self.text_bytes > MAX_TEXT_BYTES {
            let removed = self.matches.pop_front().unwrap();
            if self
                .matches
                .front()
                .is_none_or(|first| !Arc::ptr_eq(&first.text, &removed.text))
            {
                self.text_bytes -= removed.text.len();
            }
        }
        self.selected = self.matches.len() - 1;
    }

    // Both the host-owned path and the runtime worker check the retained
    // extent under the terminal's ordinary read lock before returning text.
    pub(crate) fn step(mut self, terminal: &Terminal) -> StepResult {
        let progress = if let Some(index) = self.revisit.take() {
            self.source.check_source(terminal)?;
            self.selected = index;
            Progress::Match(self.matches[index].clone())
        } else {
            match self.source.step(terminal)? {
                BudgetedHistorySearchProgress::Limited => {
                    self.scan = Scan::Paused;
                    Progress::Limited
                }
                BudgetedHistorySearchProgress::Progress(HistorySearchProgress::End) => {
                    self.scan = Scan::Complete;
                    Progress::End
                }
                BudgetedHistorySearchProgress::Progress(HistorySearchProgress::More) => {
                    Progress::More
                }
                BudgetedHistorySearchProgress::Progress(HistorySearchProgress::Match(hit)) => {
                    self.scan = Scan::Open;
                    let hit = Selection {
                        text: hit.text,
                        range: hit.range,
                    };
                    self.remember(hit.clone());
                    Progress::Match(hit)
                }
            }
        };
        Ok((self, progress))
    }

    #[cfg(test)]
    pub(super) fn query(&self) -> &str {
        self.source.query()
    }

    #[cfg(test)]
    pub(super) fn saved_extent(&self) -> Option<Range<u64>> {
        self.source.saved_extent()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(query: &str) -> SearchCursor {
        SearchCursor::new(
            query.into(),
            HistorySearchLimits {
                rows: 128,
                scan_bytes: SEARCH_WINDOW_BYTES,
            },
        )
        .unwrap()
    }

    fn advance(mut cursor: SearchCursor, t: &Terminal, action: Action) -> (SearchCursor, Progress) {
        if action != Action::Find {
            assert!(cursor.resume(action));
        }
        loop {
            let (next, step) = cursor.step(t).unwrap();
            if !matches!(step, Progress::More) {
                return (next, step);
            }
            cursor = next;
        }
    }

    fn selected(cursor: SearchCursor, t: &Terminal, action: Action, start: usize) -> SearchCursor {
        let (next, step) = advance(cursor, t, action);
        let Progress::Match(hit) = step else {
            panic!("expected a match")
        };
        assert_eq!(hit.range.start, start);
        assert_eq!(&hit.text[hit.range], next.query());
        next
    }

    #[test]
    fn retracing_overlaps_never_rescans_or_includes_new_output() {
        let mut t = Terminal::new(1, 16).unwrap();
        t.feed("中aaaa\r\n".as_bytes()).unwrap();
        let mut first = selected(cursor("aa"), &t, Action::Find, 5);
        assert!(!first.resume(Action::Newer));
        let second = selected(first, &t, Action::Older, 4);
        let work = second.source.work();
        t.feed(b"aaaa appended\r\n").unwrap();
        let first = selected(second, &t, Action::Newer, 5);
        let second = selected(first, &t, Action::Older, 4);
        assert_eq!(second.source.work(), work);
        let third = selected(second, &t, Action::Older, 3);
        let (mut complete, step) = advance(third, &t, Action::Older);
        assert!(matches!(step, Progress::End));
        assert!(!complete.resume(Action::Older));
        let second = selected(complete, &t, Action::Newer, 4);
        let third = selected(second, &t, Action::Older, 3);
        assert!(!third.can_go_older());
        assert_eq!(third.text_bytes, "中aaaa".len());
    }

    #[test]
    fn revisiting_a_paused_frontier_preserves_the_original_resume_point() {
        let mut t = Terminal::new(1, 24).unwrap();
        t.feed(b"old hit\r\n").unwrap();
        t.feed(&b"row\r\n".repeat(300)).unwrap();
        t.feed(b"hit\r\nhit\r\n").unwrap();
        let one = advance(cursor("hit"), &t, Action::Find).0;
        let two = advance(one, &t, Action::Older).0;
        let (paused, step) = advance(two, &t, Action::Older);
        assert!(matches!(step, Progress::Limited));
        assert!(paused.paused());
        let work = paused.source.work();
        let newer = advance(paused, &t, Action::Newer).0;
        assert!(!newer.paused());
        let mut back = advance(newer, &t, Action::Older).0;
        assert!(back.paused());
        assert_eq!(back.source.work(), work);
        for _ in 0..3 {
            if !back.paused() {
                break;
            }
            back = advance(back, &t, Action::Older).0;
        }
        assert!(!back.paused());
        assert_eq!(back.matches.len(), 3);
        assert!(back.matches.back().unwrap().text.starts_with("old hit"));
    }

    #[test]
    fn replay_checks_the_bound_source_after_clear_eviction_backfill_or_replacement() {
        for operation in ["clear", "evict", "backfill", "replace"] {
            let mut t = Terminal::new(1, 12).unwrap();
            t.feed(b"hit\r\nhit\r\nhit\r\n").unwrap();
            let first = advance(cursor("hit"), &t, Action::Find).0;
            let mut older = advance(first, &t, Action::Older).0;
            assert!(older.resume(Action::Newer));
            match operation {
                "clear" => {
                    t.feed(b"\x1b[3J").unwrap();
                }
                "evict" => t.set_history_row_limit(1),
                "replace" => {
                    t = Terminal::new(1, 12).unwrap();
                    t.feed(b"new\r\nnew\r\nnew\r\n").unwrap();
                }
                _ => {
                    t.enable_physical_resize_history_backfill();
                    t.resize(2, 12).unwrap();
                }
            }
            assert_eq!(
                older.step(&t).err().unwrap(),
                "History changed. Start a new search."
            );
        }
    }

    #[test]
    fn limits_charge_each_window_once_and_release_evicted_text() {
        let mut c = cursor("a");
        let window: Arc<str> = "a".repeat(SEARCH_WINDOW_BYTES).into();
        let original = Arc::downgrade(&window);
        for start in (0..MAX_MATCHES * 2).rev() {
            c.remember(Selection {
                text: Arc::clone(&window),
                range: start..start + 1,
            });
        }
        drop(window);
        assert_eq!(c.matches.len(), MAX_MATCHES);
        assert_eq!(c.text_bytes, SEARCH_WINDOW_BYTES);
        assert_eq!(c.selected, MAX_MATCHES - 1);
        for _ in 0..MAX_TEXT_BYTES / SEARCH_WINDOW_BYTES {
            c.remember(Selection {
                text: "a".repeat(SEARCH_WINDOW_BYTES).into(),
                range: 0..1,
            });
            assert!(c.text_bytes <= MAX_TEXT_BYTES);
        }
        assert!(original.upgrade().is_none());
        assert_eq!(c.matches.len(), MAX_TEXT_BYTES / SEARCH_WINDOW_BYTES);
        assert_eq!(c.selected, c.matches.len() - 1);
    }
}
