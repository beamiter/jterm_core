//! Necessary four-byte substrings for previously visited search windows.
//! A missing bit rules out a match wholly inside the window. A hash
//! collision can only lead to an ordinary text scan.
use super::SEARCH_ROWS;
use std::sync::Mutex;

const SLOTS: usize = 512;
const PAGE: usize = 16;
type Page = Box<[Entry; PAGE]>;
const WORDS: usize = 16;
pub(super) const MIN_QUERY: usize = 4;
pub(super) const INDEXED_ROWS: usize = SEARCH_ROWS * SLOTS;

#[derive(Clone, Copy, Default)]
struct Entry {
    end: u64,
    bytes: u32,
    following: bool,
    hard_end: bool,
    bits: [u64; WORDS],
}
const _: () = assert!(SLOTS * size_of::<Entry>() <= 72 * 1024);

impl Entry {
    #[inline]
    fn position(bytes: &[u8]) -> (usize, u64) {
        let word = u32::from_le_bytes(bytes.try_into().unwrap());
        let index = (word.wrapping_mul(0x9e37_79b1) >> 22) as usize;
        (index / 64, 1u64 << (index % 64))
    }

    fn build(end: u64, following: bool, text: &str) -> Option<Self> {
        let mut entry = Self {
            end,
            bytes: text.len().try_into().ok()?,
            following,
            hard_end: text.ends_with('\n'),
            ..Self::default()
        };
        for bytes in text.as_bytes().windows(MIN_QUERY) {
            let (word, bit) = Self::position(bytes);
            entry.bits[word] |= bit;
        }
        Some(entry)
    }

    fn excludes(&self, query: &[u8], newer: &[u8]) -> bool {
        let missing = query.windows(MIN_QUERY).any(|bytes| {
            let (word, bit) = Self::position(bytes);
            self.bits[word] & bit == 0
        });
        if !missing {
            return false;
        }
        // Queries cannot contain a line break. At a soft boundary a match
        // can still use any nonempty prefix of the following window.
        self.hard_end
            || !(1..=newer.len().min(query.len() - 1)).any(|len| query.ends_with(&newer[..len]))
    }
}

/// Absolute coordinates survive appends and retire on eviction or backfill.
/// The row count is always SEARCH_ROWS. Appending a following hard break
/// changes the searchable length, so it is part of the key as well.
#[derive(Default)]
pub(crate) struct WindowHints(Mutex<Vec<Option<Page>>>);

impl WindowHints {
    #[inline]
    fn slot(end: u64) -> (usize, usize) {
        let index = (end / SEARCH_ROWS as u64) as usize % SLOTS;
        (index / PAGE, index % PAGE)
    }

    pub(super) fn excluded_bytes(
        &self,
        end: u64,
        following: bool,
        cap: usize,
        query: &str,
        newer: &str,
    ) -> Option<usize> {
        let (page, slot) = Self::slot(end);
        let entries = self.0.try_lock().ok()?;
        let entry = &entries.get(page)?.as_ref()?[slot];
        let bytes = entry.bytes as usize;
        if entry.end != end
            || entry.following != following
            || bytes > cap
            || bytes < query.len() - 1
        {
            return None;
        }
        entry
            .excludes(query.as_bytes(), newer.as_bytes())
            .then_some(bytes)
    }

    pub(super) fn remember(&self, end: u64, following: bool, text: &str) {
        let Ok(mut entries) = self.0.try_lock() else {
            return;
        };
        // Keep a short or cancelled search cheap even when a terminal
        // has a deep history. Only visited pages need any signatures.
        if entries.is_empty() {
            entries.resize_with(SLOTS / PAGE, || None);
        }
        let (page, index) = Self::slot(end);
        let slot =
            &mut entries[page].get_or_insert_with(|| Box::new([Entry::default(); PAGE]))[index];
        if slot.end != end || slot.following != following {
            if let Some(entry) = Entry::build(end, following, text) {
                *slot = entry;
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        *self.0.get_mut().unwrap_or_else(|error| error.into_inner()) = Vec::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history_search::{HistorySearch, HistorySearchProgress, WorkStep};
    use crate::terminal::Terminal;

    #[test]
    fn every_interior_and_straddling_utf8_match_remains_possible() {
        let mut text = String::from("abc! e\u{301} 京 👩\u{200d}🔬 an overlapping ababababababa ");
        text.push_str(&"AÉ界🚇z".repeat(9));
        for split in text.char_indices().map(|(n, _)| n).chain([text.len()]) {
            let (left, right) = text.split_at(split);
            let entry = Entry::build(99, true, left).unwrap();
            for (start, _) in left.char_indices() {
                for end in (start + MIN_QUERY)..=text.len().min(start + 128) {
                    if !text.is_char_boundary(end) {
                        continue;
                    }
                    let q = &text.as_bytes()[start..end];
                    assert!(
                        !entry.excludes(q, &right.as_bytes()[..right.len().min(q.len() - 1)]),
                        "split {split}, match {start}..{end}"
                    );
                }
            }
        }
    }

    fn seed(t: &Terminal) {
        let mut q =
            HistorySearch::new("unrelated probe for missing data".into(), 64 * 1024).unwrap();
        while !matches!(q.step(t).unwrap(), HistorySearchProgress::End) {}
    }

    fn boundary(soft: bool) -> Terminal {
        let mut t = Terminal::new(1, 16).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.set_history_row_limit(256);
        t.feed("x界e\u{301} \r\n".repeat(63).as_bytes()).unwrap();
        t.feed(b"abcdefghijklmXYZ").unwrap();
        if !soft {
            t.feed(b"\r\n").unwrap();
        }
        t.feed("中文🔵 here\r\n".as_bytes()).unwrap();
        t.feed(b"abcdefg       \r\n".repeat(63).as_slice()).unwrap();
        assert_eq!(t.history_rows(), 128);
        seed(&t);
        t
    }

    fn signature(step: Result<WorkStep, String>) -> String {
        match step {
            Ok(WorkStep::Progress(p, w)) => format!("{p:?} {w:?}"),
            Ok(WorkStep::Limited(w)) => format!("limited {w:?}"),
            Err(e) => e,
        }
    }

    fn compare(t: &Terminal, needle: &str, window: usize) -> usize {
        let search = || HistorySearch::new(needle.to_owned(), window).unwrap();
        let (mut fast, mut control) = (search(), search());
        let mut hits = 0;
        for i in 0..2048 {
            let (rows, bytes) = match i % 8 {
                2 => (0, window),
                3 => (64, needle.len()),
                6 => (32, window),
                _ => (128, window),
            };
            let step = fast.work_step(t, rows, bytes);
            let reference = {
                // Contention must always use the ordinary scan.
                let _busy = t.history_hints().0.lock().unwrap();
                control.work_step(t, rows, bytes)
            };
            let done = matches!(
                step,
                Ok(WorkStep::Progress(HistorySearchProgress::End, _)) | Err(_)
            );
            if matches!(
                step,
                Ok(WorkStep::Progress(HistorySearchProgress::Match(_), _))
            ) {
                hits += 1;
            }
            assert_eq!(signature(step), signature(reference), "{needle:?} step {i}");
            assert_eq!(fast.offset, control.offset);
            assert_eq!(fast.newer_prefix, control.newer_prefix);
            if done {
                return hits;
            }
        }
        panic!("search failed to advance");
    }

    #[test]
    fn indexed_history_preserves_cross_window_matches_and_work_charges() {
        for soft in [true, false] {
            let t = boundary(soft);
            assert_eq!(compare(&t, "XYZ中文🔵", 8192), usize::from(soft));
            for needle in [
                "absent-1",
                "abcdefg",
                "中文",
                "abcdefg    ",
                "x界e\u{301}",
                "unmatched 🌍",
                "e",
                "ab",
            ] {
                for limit in [64, 193, 4096] {
                    compare(&t, needle, limit);
                }
            }
        }
    }

    #[test]
    fn search_hints_bound_allocation_and_check_slot_aliases() {
        let mut hints = WindowHints::default();
        let end = SEARCH_ROWS as u64;
        let absent = "missing subject";
        hints.remember(end, false, "public information");
        assert_eq!(hints.0.lock().unwrap().iter().flatten().count(), 1);
        assert!(hints.excluded_bytes(end, false, 200, absent, "").is_some());
        for count in 2..=2 * SLOTS {
            hints.remember(end * count as u64, false, "new folder directory");
        }
        assert!(hints.excluded_bytes(end, false, 200, absent, "").is_none());
        assert_eq!(
            hints.0.lock().unwrap().iter().flatten().count(),
            SLOTS / PAGE
        );
        hints.clear();
        assert_eq!(hints.0.lock().unwrap().capacity(), 0);
    }

    #[test]
    fn search_hints_match_cold_windows_across_mixed_rows_and_partial_feeds() {
        let mut state = 580133u64;
        let mut next = |max: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % max as u64) as usize
        };
        for cols in [1, 7, 31, 120, 400] {
            let mut t = Terminal::new_host_viewport(5, cols).unwrap();
            t.enable_grapheme_clusters();
            t.enable_primary_reflow();
            t.enable_underline_colors();
            t.set_history_row_limit(269);
            let mut input = Vec::new();
            for i in 0..310 {
                let fragment = [
                    "普通文字",
                    "updated",
                    "e\u{301}",
                    "👩\u{200d}💻",
                    "   ",
                    "Élévation",
                    "a\u{308}Q",
                ];
                let text = fragment[next(fragment.len())];
                input.extend_from_slice(
                    format!(
                        "{i:04} \x1b[4;3{}m{text}\x1b[m{}\r\n",
                        next(8),
                        " ".repeat(next(24))
                    )
                    .as_bytes(),
                );
                if next(8) == 0 {
                    input.extend_from_slice(b"\r\n");
                }
            }
            let mut tail = &input[..];
            while !tail.is_empty() {
                let (part, rest) = tail.split_at((1 + next(600)).min(tail.len()));
                t.feed(part).unwrap();
                tail = rest;
            }
            seed(&t);
            let (_, text) = t
                .history_search_text(0..t.history_rows(), false, 256 * 1024)
                .unwrap();
            for _ in 0..16 {
                let start = super::super::char_boundary_before(&text, next(text.len()));
                let n = 8 + next(24);
                let query: String = text[start..]
                    .chars()
                    .take(n)
                    .take_while(|c| !c.is_control())
                    .collect();
                if query.len() >= MIN_QUERY && !query.trim().is_empty() {
                    assert!(compare(&t, &query, 256 * 1024) > 0);
                }
            }
            for query in [
                "0302 ",
                "missing English text",
                "中文未出现",
                "abcdefghij",
                "👩\u{200d}🔬",
                "unmatched123",
            ] {
                compare(&t, query, 256 * 1024);
                compare(&t, query, 180);
            }
        }
    }

    #[test]
    fn search_hints_survive_appends_and_follow_backfill_retirement() {
        let mut terminal = boundary(true);
        let mut a = HistorySearch::new("XYZ中文".into(), 8192).unwrap();
        let mut b = HistorySearch::new("XYZ中文".into(), 8192).unwrap();
        assert_eq!(signature(a.work_step(&terminal, 128, 8192)), {
            let _guard = terminal.history_hints().0.lock().unwrap();
            signature(b.work_step(&terminal, 128, 8192))
        });
        terminal.feed(b"after snapshot\r\n").unwrap();
        let result = a.work_step(&terminal, 128, 8192);
        assert!(matches!(
            result,
            Ok(WorkStep::Progress(HistorySearchProgress::Match(_), _))
        ));
        assert_eq!(signature(result), {
            let _guard = terminal.history_hints().0.lock().unwrap();
            signature(b.work_step(&terminal, 128, 8192))
        });
        terminal.enable_physical_resize_history_backfill();
        terminal.resize(4, 16).unwrap();
        assert!(a.step(&terminal).is_err());
        seed(&terminal);
        compare(&terminal, "XYZ中文", 8192);
    }

    #[test]
    fn search_hints_do_not_reuse_evicted_or_cleared_coordinates() {
        let mut terminal = boundary(true);
        let end = terminal.history_extent().end;
        let missing = "not-seen-at-this-coordinate";
        let bytes = terminal
            .history_hints()
            .excluded_bytes(end, false, 8192, missing, "")
            .unwrap();
        assert!(terminal
            .history_hints()
            .excluded_bytes(end, true, 8192, missing, "")
            .is_none());
        assert!(terminal
            .history_hints()
            .excluded_bytes(end, false, bytes - 1, missing, "")
            .is_none());
        let mut cursor = HistorySearch::new(missing.into(), 8192).unwrap();
        assert!(matches!(
            cursor.step(&terminal).unwrap(),
            HistorySearchProgress::More
        ));
        terminal.feed(b"XYZ\r\n").unwrap();
        assert!(matches!(
            cursor.step(&terminal).unwrap(),
            HistorySearchProgress::End
        ));
        terminal.set_history_row_limit(128);
        assert_eq!(terminal.history_hints().0.lock().unwrap().capacity(), 0);
        seed(&terminal);
        let mut active = HistorySearch::new(missing.into(), 8192).unwrap();
        assert!(matches!(
            active.step(&terminal).unwrap(),
            HistorySearchProgress::More
        ));
        terminal.feed(b"new tail\r\n").unwrap();
        assert!(active.step(&terminal).is_err());
        assert_eq!(compare(&terminal, "new tail", 8192), 1);
        terminal.feed(b"\x1b[3J").unwrap();
        assert_eq!(terminal.history_hints().0.lock().unwrap().capacity(), 0);
        terminal
            .feed(b"abcdefghijklmno\r\n".repeat(128).as_slice())
            .unwrap();
        assert_eq!(compare(&terminal, "abcdefghijklmno", 8192), 128);
    }
}
