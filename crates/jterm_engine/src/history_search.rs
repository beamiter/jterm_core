//! Bounded literal search over the retained primary-screen archive.
use std::{
    num::NonZeroU64,
    ops::{Deref, Range},
    sync::Arc,
};

use crate::terminal::Terminal;
mod window_hints;
pub(crate) use window_hints::{RowWidths, WindowHints};

pub(crate) const SEARCH_ROWS: usize = 64;
const MAX_QUERY_BYTES: usize = 128;
const WINDOW_TOO_LARGE: &str = "history search snapshot exceeds its byte limit";

pub fn validate_query(query: &str) -> Result<(), String> {
    if query.is_empty() || query.len() > MAX_QUERY_BYTES || query.chars().any(char::is_control) {
        return Err(
            "Enter a literal history query of 1–128 UTF-8 bytes without control characters.".into(),
        );
    }
    Ok(())
}

#[derive(Debug)]
pub enum HistorySearchProgress {
    Match(HistoryMatch),
    More,
    End,
}

#[derive(Debug)]
pub struct HistoryMatch {
    pub revision: u64,
    pub offset: usize,
    pub total_rows: usize,
    /// Raw rows in this page. A cross-window match can also include a prefix
    /// of the following page without changing which rows this page owns.
    pub row_count: usize,
    pub text: Arc<str>,
    /// UTF-8 byte boundaries in `text`.
    pub range: Range<usize>,
}

/// Optional per-action work allowance. Legacy HistorySearch::step remains
/// unbounded in total and keeps its existing progress/API contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistorySearchLimits {
    pub rows: usize,
    pub scan_bytes: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistorySearchWork {
    /// Upper bound of rows requested for snapshot decode, including retries.
    pub rows: usize,
    /// Upper bound of UTF8 bytes presented to the literal reverse matcher.
    pub scan_bytes: usize,
}
#[derive(Debug)]
pub enum BudgetedHistorySearchProgress {
    Progress(HistorySearchProgress),
    Limited,
}
enum WorkStep {
    Progress(HistorySearchProgress, HistorySearchWork),
    Limited(HistorySearchWork),
}
/// A resumable adapter; opting in does not alter existing callers or sources.
pub struct BudgetedHistorySearch {
    search: HistorySearch,
    limits: HistorySearchLimits,
    remaining: HistorySearchLimits,
    work: HistorySearchWork,
    matched: bool,
}
impl BudgetedHistorySearch {
    pub fn new(
        query: String,
        max_window_bytes: usize,
        limits: HistorySearchLimits,
    ) -> Result<Self, String> {
        if limits.rows < SEARCH_ROWS * 2 || limits.scan_bytes < max_window_bytes {
            return Err(
                "history scan allowance must cover 128 row requests and one snapshot window".into(),
            );
        }
        Ok(Self {
            search: HistorySearch::new(query, max_window_bytes)?,
            limits,
            remaining: limits,
            work: HistorySearchWork::default(),
            matched: false,
        })
    }
    pub fn query(&self) -> &str {
        self.search.query()
    }
    pub fn work(&self) -> HistorySearchWork {
        self.work
    }
    pub fn has_match(&self) -> bool {
        self.matched
    }
    pub fn saved_extent(&self) -> Option<Range<u64>> {
        self.search.source.as_ref().map(|s| s.extent.clone())
    }
    /// Validate a previously returned match against the same terminal
    /// without advancing the cursor or renewing its work allowance. Appends
    /// preserve matches. Switching terminals or losing an original row
    /// revokes them, even if the new row coordinates happen to match.
    /// Before the first step there is no bound source to revoke.
    pub fn check_source(&self, terminal: &Terminal) -> Result<(), String> {
        self.search.source_position(terminal).map(|_| ())
    }
    /// Renew work only: the original query, source and older position stay bound.
    pub fn continue_older(&mut self) {
        self.remaining = self.limits;
    }
    pub fn step(&mut self, terminal: &Terminal) -> Result<BudgetedHistorySearchProgress, String> {
        let step =
            self.search
                .work_step(terminal, self.remaining.rows, self.remaining.scan_bytes)?;
        let work = match &step {
            WorkStep::Limited(work) | WorkStep::Progress(_, work) => *work,
        };
        self.remaining.rows = self.remaining.rows.saturating_sub(work.rows);
        self.remaining.scan_bytes = self.remaining.scan_bytes.saturating_sub(work.scan_bytes);
        self.work.rows = self.work.rows.saturating_add(work.rows);
        self.work.scan_bytes = self.work.scan_bytes.saturating_add(work.scan_bytes);
        match step {
            WorkStep::Limited(_) => Ok(BudgetedHistorySearchProgress::Limited),
            WorkStep::Progress(progress, _) => {
                if matches!(progress, HistorySearchProgress::Match(_)) {
                    self.matched = true;
                }
                if matches!(progress, HistorySearchProgress::More)
                    && (self.remaining.rows == 0 || self.remaining.scan_bytes == 0)
                {
                    Ok(BudgetedHistorySearchProgress::Limited)
                } else {
                    Ok(BudgetedHistorySearchProgress::Progress(progress))
                }
            }
        }
    }
}

struct Window {
    text: WindowText,
    owned_bytes: usize,
    before: usize,
    offset: usize,
    total_rows: usize,
    row_count: usize,
}

enum WindowText {
    Owned(String),
    Shared(Arc<str>),
}

impl Deref for WindowText {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Owned(text) => text,
            Self::Shared(text) => text,
        }
    }
}

impl WindowText {
    fn share(&mut self) -> Arc<str> {
        match self {
            Self::Shared(text) => Arc::clone(text),
            Self::Owned(text) => {
                let shared: Arc<str> = std::mem::take(text).into();
                *self = Self::Shared(Arc::clone(&shared));
                shared
            }
        }
    }
}

struct SearchSource {
    lineage: Option<NonZeroU64>,
    extent: Range<u64>,
    revision: u64,
}

fn char_boundary_before(text: &str, mut limit: usize) -> usize {
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    limit
}

fn find_literal_back(text: &str, query: &str) -> Option<usize> {
    if let [byte] = query.as_bytes() {
        // A one-byte UTF-8 query is ASCII. It cannot start inside a scalar.
        return text.rfind(char::from(*byte));
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    if query.len() > 1 && text.len() >= query.len() + 31 {
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the host supports all instructions used by the matcher.
            return unsafe { find_literal_back_avx2(text, query) };
        }
        return find_literal_back_sse2(text, query);
    }
    text.rfind(query)
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
fn find_literal_back_sse2(text: &str, query: &str) -> Option<usize> {
    use std::arch::x86_64::{
        _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi8,
    };

    let needle = query.as_bytes();
    let tail = needle.len() - 1;
    // This function is compiled only for targets that enable SSE2.
    let (first, last) = unsafe {
        (
            _mm_set1_epi8(needle[0] as i8),
            _mm_set1_epi8(needle[tail] as i8),
        )
    };
    find_literal_blocks::<16>(text, query, |starts, _, ends| {
        // SAFETY: both slices contain a full unaligned vector.
        unsafe {
            let heads = _mm_loadu_si128(starts.as_ptr().cast());
            let tails = _mm_loadu_si128(ends.as_ptr().cast());
            _mm_movemask_epi8(_mm_and_si128(
                _mm_cmpeq_epi8(heads, first),
                _mm_cmpeq_epi8(tails, last),
            )) as u32
        }
    })
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[target_feature(enable = "avx2")]
unsafe fn find_literal_back_avx2(text: &str, query: &str) -> Option<usize> {
    use std::arch::x86_64::*;
    let needle = query.as_bytes();
    let first = _mm256_set1_epi8(needle[0] as i8);
    let last = _mm256_set1_epi8(needle[needle.len() - 1] as i8);
    // A log full of similar identifiers can have many matching
    // endpoints. Reject those with a different middle byte before
    // verifying a candidate or counting it toward the fallback.
    let middle = _mm256_set1_epi8(needle[needle.len() / 2] as i8);
    find_literal_blocks::<32>(text, query, |starts, centers, ends| {
        // SAFETY: each slice holds 32 bytes, CPU support was checked by the caller.
        unsafe {
            let heads = _mm256_loadu_si256(starts.as_ptr().cast());
            let tails = _mm256_loadu_si256(ends.as_ptr().cast());
            let centers = _mm256_loadu_si256(centers.as_ptr().cast());
            _mm256_movemask_epi8(_mm256_and_si256(
                _mm256_cmpeq_epi8(heads, first),
                _mm256_and_si256(
                    _mm256_cmpeq_epi8(tails, last),
                    _mm256_cmpeq_epi8(centers, middle),
                ),
            )) as u32
        }
    })
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[inline(always)]
fn find_literal_blocks<const N: usize>(
    text: &str,
    query: &str,
    mut mask: impl FnMut(&[u8; N], &[u8; N], &[u8; N]) -> u32,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let needle = query.as_bytes();
    let tail = needle.len() - 1;
    let mut remaining = bytes.len() - tail;
    // Compare the middle byte too on AVX2. For two-byte needles it
    // coincides with the last byte. Each slice covers the same number
    // of possible starts and is within bounds because mid <= tail.
    let mid = needle.len() / 2;
    let mut misses = 0;
    'blocks: for ((starts, centers), ends) in bytes[..remaining]
        .rchunks_exact(N)
        .zip(bytes[mid..mid + remaining].rchunks_exact(N))
        .zip(bytes[tail..].rchunks_exact(N))
    {
        remaining -= N;
        let mut candidates = mask(
            starts.try_into().unwrap(),
            centers.try_into().unwrap(),
            ends.try_into().unwrap(),
        );
        while candidates != 0 {
            let bit = candidates.ilog2();
            let start = remaining + bit as usize;
            if &bytes[start..start + needle.len()] == needle {
                return Some(start);
            }
            misses += 1;
            if misses == 8 {
                // Repeated anchor hits can make the byte filter unselective.
                // Resume before this candidate with a linear-time matcher.
                remaining = start;
                break 'blocks;
            }
            candidates ^= 1 << bit;
        }
    }
    if remaining == 0 {
        return None;
    }
    text[..char_boundary_before(text, remaining + tail)].rfind(query)
}

/// A newest-to-oldest cursor belonging to one terminal session. Output may
/// append and the grid may resize between steps. Losing a source row invalidates
/// the search; matches always refer to the archive that the first step saw.
pub struct HistorySearch {
    query: String,
    query_bytes: window_hints::QueryBytes,
    max_window_bytes: usize,
    source: Option<SearchSource>,
    offset: usize,
    // A match crossing a window boundary must start in the current window.
    newer_prefix: String,
    window: Option<Window>,
    // Reused across archive windows and retries at a smaller byte limit.
    spare_text: String,
    row_text: String,
    widths: RowWidths,
}

impl HistorySearch {
    /// The byte limit includes the searched rows and any cross-window prefix.
    /// Search can shrink a window to one complete row to fit the limit.
    pub fn new(query: String, max_window_bytes: usize) -> Result<Self, String> {
        validate_query(&query)?;
        if max_window_bytes < query.len() {
            return Err("history search window is smaller than the query".into());
        }
        Ok(Self {
            query_bytes: window_hints::QueryBytes::new(query.as_bytes()),
            query,
            max_window_bytes,
            source: None,
            offset: 0,
            newer_prefix: String::new(),
            window: None,
            spare_text: String::new(),
            row_text: String::new(),
            widths: RowWidths::default(),
        })
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn step(&mut self, terminal: &Terminal) -> Result<HistorySearchProgress, String> {
        match self.work_step(terminal, usize::MAX, usize::MAX)? {
            WorkStep::Progress(progress, _) => Ok(progress),
            WorkStep::Limited(_) => unreachable!("legacy unlimited work step"),
        }
    }

    // At the minimum window size, a complete row can fit even when all
    // query.len() - 1 bytes of lookahead would not. Only discard context
    // after proving that no crossing match needs it. The retained prefix
    // still covers the first query.len() - 1 bytes for the next older row
    // because max_window_bytes is at least the query length.
    fn fit_single_row_context(&mut self) -> Result<(), String> {
        let room = self.max_window_bytes - self.spare_text.len();
        let keep = char_boundary_before(&self.newer_prefix, room);
        if !self.spare_text.ends_with('\n')
            && self
                .query
                .char_indices()
                .skip(1)
                .take_while(|(at, _)| self.query.len() - at > keep)
                .any(|(at, _)| {
                    let (left, right) = self.query.split_at(at);
                    self.spare_text.ends_with(left) && self.newer_prefix.starts_with(right)
                })
        {
            return Err(WINDOW_TOO_LARGE.into());
        }
        self.newer_prefix.truncate(keep);
        Ok(())
    }

    // Only an entire 64-row window with the same boundary and byte
    // budget can use the index. Preserve the newer prefix and charge
    // exactly the same work as a full scan, including on a soft wrap.
    fn skip_absent(
        &mut self,
        terminal: &Terminal,
        absolute_start: u64,
        end: usize,
        max_bytes: usize,
    ) -> Option<(u64, HistorySearchWork)> {
        if self.offset >= window_hints::INDEXED_ROWS {
            return None;
        }
        let following = self.offset > 0;
        let bytes = terminal.history_hints().excluded_window_bytes(
            absolute_start + end as u64,
            following,
            max_bytes,
            (&self.query, &self.query_bytes),
            &self.newer_prefix,
            || terminal.history_row_wraps(end - 1),
        )?;
        let take = self.query.len() - 1;
        let revision = terminal.format_search_window::<true>(
            end - SEARCH_ROWS..end,
            following,
            take,
            &mut self.spare_text,
            &mut self.row_text,
            &mut self.widths,
        )?;
        let prefix = char_boundary_before(&self.spare_text, take);
        let work = HistorySearchWork {
            rows: SEARCH_ROWS,
            scan_bytes: bytes + self.newer_prefix.len(),
        };
        self.newer_prefix.clear();
        self.newer_prefix.push_str(&self.spare_text[..prefix]);
        self.offset += SEARCH_ROWS;
        Some((revision, work))
    }

    fn source_position(&self, terminal: &Terminal) -> Result<(Range<u64>, usize), String> {
        let extent = terminal.history_extent();
        let Some(source) = &self.source else {
            return Ok((extent, 0));
        };
        if source.lineage.is_none()
            || source.lineage != terminal.lineage()
            || extent.start != source.extent.start
            || extent.end < source.extent.end
        {
            return Err("History changed. Start a new search.".into());
        }
        let appended = (extent.end - source.extent.end) as usize;
        Ok((extent, appended))
    }

    fn work_step(
        &mut self,
        terminal: &Terminal,
        row_limit: usize,
        byte_limit: usize,
    ) -> Result<WorkStep, String> {
        let mut work = HistorySearchWork::default();
        let (extent, newer_rows) = self.source_position(terminal)?;
        if self.window.is_none() {
            let bind = |revision| SearchSource {
                lineage: terminal.lineage(),
                extent: extent.clone(),
                revision,
            };
            let total_rows = (extent.end - extent.start) as usize - newer_rows;
            let end = total_rows.saturating_sub(self.offset);
            if end == 0 {
                let revision = terminal
                    .history_search_text_into(
                        0..0,
                        self.offset > 0,
                        self.max_window_bytes
                            .saturating_sub(self.newer_prefix.len()),
                        &mut self.spare_text,
                        &mut self.row_text,
                    )
                    .expect("empty history range is bounded");
                self.source.get_or_insert_with(|| bind(revision));
                return Ok(WorkStep::Progress(HistorySearchProgress::End, work));
            }
            if row_limit == 0 {
                return Ok(WorkStep::Limited(work));
            }
            let cap = self.max_window_bytes.min(byte_limit);
            if cap <= self.newer_prefix.len() {
                return Ok(WorkStep::Limited(work));
            }
            let max_bytes = cap - self.newer_prefix.len();
            let mut limit = end
                .clamp(1, SEARCH_ROWS)
                .next_power_of_two()
                .min(SEARCH_ROWS)
                .min(row_limit);
            if limit == SEARCH_ROWS && end >= SEARCH_ROWS {
                if let Some((revision, work)) =
                    self.skip_absent(terminal, extent.start, end, max_bytes)
                {
                    self.source.get_or_insert_with(|| bind(revision));
                    let progress = if self.offset < total_rows {
                        HistorySearchProgress::More
                    } else {
                        self.spare_text = String::new();
                        self.row_text = String::new();
                        HistorySearchProgress::End
                    };
                    return Ok(WorkStep::Progress(progress, work));
                }
            }
            let (revision, row_count) = loop {
                let remaining_rows = row_limit.saturating_sub(work.rows);
                if remaining_rows == 0 {
                    return Ok(WorkStep::Limited(work));
                }
                limit = limit.min(remaining_rows);
                let start = end.saturating_sub(limit);
                work.rows = work.rows.saturating_add(end - start);
                // A short remaining action allowance must pause, not change
                // the context that a fresh action would have produced.
                let row_cap = if limit == 1 && cap == self.max_window_bytes {
                    cap
                } else {
                    max_bytes
                };
                if let Some(revision) = terminal.format_search_window::<false>(
                    start..end,
                    self.offset > 0,
                    row_cap,
                    &mut self.spare_text,
                    &mut self.row_text,
                    &mut self.widths,
                ) {
                    if self.spare_text.len() > max_bytes {
                        self.fit_single_row_context()?;
                    }
                    break (revision, end - start);
                }
                if limit == 1 {
                    if cap < self.max_window_bytes {
                        return Ok(WorkStep::Limited(work));
                    }
                    return Err(WINDOW_TOO_LARGE.into());
                }
                limit /= 2;
            };
            self.source.get_or_insert_with(|| bind(revision));
            if row_count == 0 {
                return Ok(WorkStep::Progress(HistorySearchProgress::End, work));
            }
            let mut text = std::mem::take(&mut self.spare_text);
            let owned_bytes = text.len();
            text.push_str(&self.newer_prefix);
            let prefix = char_boundary_before(&text, text.len().min(self.query.len() - 1));
            self.newer_prefix.clear();
            self.newer_prefix.push_str(&text[..prefix]);
            self.window = Some(Window {
                before: text.len(),
                text: WindowText::Owned(text),
                owned_bytes,
                offset: self.offset,
                total_rows,
                row_count,
            });
            self.offset += row_count;
        }

        let window = self.window.as_mut().expect("loaded history window");
        // Limit eligible starts to owned bytes before the previous match.
        // A match may still use newer bytes or overlap the previous match.
        let limit = char_boundary_before(
            &window.text,
            (window.before.min(window.owned_bytes) + self.query.len() - 1).min(window.text.len()),
        );
        if limit > byte_limit {
            return Ok(WorkStep::Limited(work));
        }
        work.scan_bytes = limit;
        let found = find_literal_back(&window.text[..limit], &self.query);
        if let Some(start) = found {
            window.before = start;
            return Ok(WorkStep::Progress(
                HistorySearchProgress::Match(HistoryMatch {
                    revision: self
                        .source
                        .as_ref()
                        .expect("loaded history source")
                        .revision,
                    offset: window.offset + newer_rows,
                    total_rows: window.total_rows + newer_rows,
                    row_count: window.row_count,
                    text: window.text.share(),
                    range: start..start + self.query.len(),
                }),
                work,
            ));
        }
        if window.offset < window_hints::INDEXED_ROWS
            && window.row_count == SEARCH_ROWS
            && matches!(&window.text, WindowText::Owned(_))
        {
            let end = self.source.as_ref().unwrap().extent.end - window.offset as u64;
            terminal.history_hints().remember(
                end,
                window.offset != 0,
                &window.text[..window.owned_bytes],
                self.widths,
                self.query.len(),
            );
        }
        let remaining = self.offset < window.total_rows;
        let finished = self.window.take();
        if remaining {
            if let Some(Window {
                text: WindowText::Owned(text),
                ..
            }) = finished
            {
                self.spare_text = text;
            }
        } else {
            self.row_text = String::new();
        }
        Ok(WorkStep::Progress(
            if remaining {
                HistorySearchProgress::More
            } else {
                HistorySearchProgress::End
            },
            work,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_literal_prefilter_matches_utf8_and_dense_anchor_fallback() {
        let text = format!("aZa 👩\u{200d}💻 e\u{301} {}", "界éX💻 aXa ".repeat(20));
        for end in text
            .char_indices()
            .map(|(index, _)| index)
            .chain([text.len()])
        {
            let prefix = &text[..end];
            for query in [
                "aZa",
                "aXa",
                "界éX",
                "X💻",
                "é",
                "👩\u{200d}💻",
                "e\u{301}",
                "a",
                "界X",
                "XYZ",
            ] {
                assert_eq!(find_literal_back(prefix, query), prefix.rfind(query));
            }
        }
    }

    #[test]
    fn reverse_literal_checks_every_lane_and_dense_middle_matches() {
        let longest = format!("界{}é", "x".repeat(MAX_QUERY_BYTES - 5));
        for query in ["ab", "aXa", "0bcd0", "a界b", "🙂界", &longest] {
            // Move both the match and its distance from the right edge
            // through every alignment, including the initial scalar tail.
            for pad in 0..64 {
                let text = format!("{}{}{}", "-".repeat(pad), query, "-".repeat(63 - pad));
                for prefix in ["", "一二三", query] {
                    let text = format!("{prefix}{text}");
                    let expected = text.rfind(query);
                    assert_eq!(find_literal_back(&text, query), expected);
                    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
                    assert_eq!(find_literal_back_sse2(&text, query), expected);
                }
            }
        }

        // All three anchor bytes match. After eight rejected candidates,
        // the fallback must still find a real match at an earlier offset.
        for count in [7, 8, 9, 64] {
            let text = format!("界0bcd0{}", "0xcd0".repeat(count));
            for query in ["0bcd0", "0ycd0", "0xcd0"] {
                assert_eq!(find_literal_back(&text, query), text.rfind(query));
            }
        }
    }

    #[test]
    fn overlapping_matches_share_immutable_text_after_the_first_match() {
        let mut terminal = Terminal::new(2, 12).unwrap();
        terminal.feed(b"aaaa\r\nBBBB\x1b[2S").unwrap();
        let mut search = HistorySearch::new("aa".into(), 1024).unwrap();
        let HistorySearchProgress::Match(first) = search.step(&terminal).unwrap() else {
            panic!("first match");
        };
        assert_eq!(first.range, 2..4);
        let retained = first.text.to_string();
        terminal.feed(b"new\r\n\x1b[S").unwrap();
        for range in [1..3, 0..2] {
            let HistorySearchProgress::Match(next) = search.step(&terminal).unwrap() else {
                panic!("overlapping match");
            };
            assert_eq!(next.range, range);
            assert!(Arc::ptr_eq(&first.text, &next.text));
            assert_eq!(&*next.text, retained);
            assert_eq!(&next.text[next.range], "aa");
        }
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::End
        ));
        assert_eq!(&*first.text, retained);
    }

    #[test]
    fn small_windows_find_a_soft_wrap_match_after_new_output() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.feed(b"ABCDXY12\x1b[2S").unwrap();
        let mut search = HistorySearch::new("CDXY".into(), 7).unwrap();
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::More
        ));
        terminal.feed(b"\rnew\x1b[S").unwrap();
        let HistorySearchProgress::Match(found) = search.step(&terminal).unwrap() else {
            panic!("a match crossing the one-row window was lost");
        };
        assert_eq!(found.offset, 2);
        assert_eq!(found.total_rows, 3);
        assert_eq!(found.row_count, 1);
        assert_eq!(&*found.text, "ABCDXY1");
        assert_eq!(&found.text[found.range], "CDXY");
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::End
        ));
    }

    #[test]
    fn a_tight_single_row_can_drop_only_unneeded_following_context() {
        for (input, needle, cap, expected, range) in [
            ("ABCD\r\nXY12", "ABC", 5, "ABCD\n", 0..3),
            ("ABCDXY12", "CDXY", 6, "ABCDXY", 2..6),
            ("ABCD界字", "D界", 7, "ABCD界", 3..7),
            ("ABCD界字", "ABCD", 6, "ABCD", 0..4),
        ] {
            let mut terminal = Terminal::new(2, 4).unwrap();
            terminal.feed(input.as_bytes()).unwrap();
            terminal.feed(b"\x1b[2S").unwrap();
            let mut search = HistorySearch::new(needle.into(), cap).unwrap();
            assert!(matches!(
                search.step(&terminal).unwrap(),
                HistorySearchProgress::More
            ));
            let HistorySearchProgress::Match(hit) = search.step(&terminal).unwrap() else {
                panic!("missing {needle:?} in {input:?}");
            };
            assert_eq!(hit.row_count, 1);
            assert_eq!(&*hit.text, expected);
            assert_eq!(hit.range, range);
            assert_eq!(&hit.text[hit.range], needle);
            assert!(matches!(
                search.step(&terminal).unwrap(),
                HistorySearchProgress::End
            ));
        }
    }

    #[test]
    fn tight_windows_match_a_flat_utf8_reference_across_multiple_wraps() {
        let rows = ["ab", "cd", "ef", "ab", "cd", "ef", "éa", "βe", "aa", "aa"];
        let mut t = Terminal::new(1, 2).unwrap();
        let text = rows.concat();
        t.feed(text.as_bytes()).unwrap();
        t.feed(b"\r\n").unwrap();
        assert_eq!(t.history_extent().count(), rows.len());
        let mut starts = Vec::new();
        let mut pos = 0;
        for row in rows {
            starts.push(pos);
            pos += row.len();
        }
        for needle in [
            "a", "aa", "aaa", "bcde", "abcdef", "bcdefabc", "féaβ", "éaβeaa", "aβ", "aβX",
        ] {
            let expected: Vec<_> = text
                .char_indices()
                .rev()
                .map(|(i, _)| i)
                .filter(|&i| text[i..].starts_with(needle))
                .collect();
            for cap in needle.len().max(3)..=needle.len() + 8 {
                let too_long = expected.iter().any(|&i| {
                    let row = starts.partition_point(|&at| at <= i) - 1;
                    i + needle.len() - starts[row] > cap
                });
                let mut cursor = HistorySearch::new(needle.into(), cap).unwrap();
                let mut found = Vec::new();
                let result = loop {
                    match cursor.step(&t) {
                        Ok(HistorySearchProgress::More) => {}
                        Ok(HistorySearchProgress::Match(hit)) => {
                            assert!(hit.text.len() <= cap);
                            assert_eq!(&hit.text[hit.range.clone()], needle);
                            let row = rows.len() - hit.offset - hit.row_count;
                            found.push(starts[row] + hit.range.start);
                            assert!(found.len() <= expected.len());
                        }
                        Ok(HistorySearchProgress::End) => break Ok(()),
                        Err(error) => break Err(error),
                    }
                };
                if too_long {
                    assert_eq!(
                        result.unwrap_err(),
                        WINDOW_TOO_LARGE,
                        "{needle:?} cap {cap}"
                    );
                } else {
                    result.unwrap();
                    assert_eq!(found, expected, "{needle:?} cap {cap}");
                }
            }
        }
    }

    #[test]
    fn a_partial_allowance_keeps_context_until_renewal() {
        let mut t = Terminal::new(2, 4).unwrap();
        t.feed(b"ABCDXY12\x1b[2S").unwrap();
        let mut s = BudgetedHistorySearch::new(
            "CDXY".into(),
            7,
            HistorySearchLimits {
                rows: 128,
                scan_bytes: 10,
            },
        )
        .unwrap();
        assert!(matches!(
            s.step(&t).unwrap(),
            BudgetedHistorySearchProgress::Progress(HistorySearchProgress::More)
        ));
        assert!(matches!(
            s.step(&t).unwrap(),
            BudgetedHistorySearchProgress::Limited
        ));
        let work = s.work();
        s.check_source(&t).unwrap();
        assert_eq!(s.work(), work);
        assert_eq!(work.scan_bytes, 4);
        s.continue_older();
        let BudgetedHistorySearchProgress::Progress(HistorySearchProgress::Match(hit)) =
            s.step(&t).unwrap()
        else {
            panic!("missing match after renewal");
        };
        assert_eq!(&*hit.text, "ABCDXY1");
    }

    #[test]
    fn a_crossing_match_outside_the_snapshot_is_never_reported_as_absent() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.feed(b"ABCDXY12\x1b[2S").unwrap();
        let mut search = HistorySearch::new("CDXY".into(), 5).unwrap();
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::More
        ));
        assert_eq!(
            search.step(&terminal).unwrap_err(),
            "history search snapshot exceeds its byte limit"
        );
    }

    #[test]
    fn small_windows_never_drop_a_hard_break_or_truncate_a_row() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.feed(b"ABCD\r\nXY12\x1b[2S").unwrap();
        let mut search = HistorySearch::new("CDXY".into(), 8).unwrap();
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::More
        ));
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::End
        ));
        let mut search = HistorySearch::new("XY1".into(), 3).unwrap();
        assert_eq!(
            search.step(&terminal).unwrap_err(),
            "history search snapshot exceeds its byte limit"
        );
    }

    #[test]
    fn empty_search_stays_at_its_original_archive_boundary() {
        let mut terminal = Terminal::new(2, 6).unwrap();
        let mut search = HistorySearch::new("needle".into(), 32).unwrap();
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::End
        ));
        terminal.feed(b"needle\x1b[S").unwrap();
        assert_eq!(terminal.history_rows(), 1);
        assert!(matches!(
            search.step(&terminal).unwrap(),
            HistorySearchProgress::End
        ));
    }

    #[test]
    fn clearing_or_evicting_history_invalidates_loaded_matches() {
        for clear in [false, true] {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.set_history_row_limit(3);
            terminal.feed(b"needle\r\nneedle\r\nneedle\r\n").unwrap();
            let mut search = HistorySearch::new("needle".into(), 1024).unwrap();
            let HistorySearchProgress::Match(first) = search.step(&terminal).unwrap() else {
                panic!("retained match");
            };
            let original = first.text.to_string();
            if clear {
                terminal.feed(b"\x1b[3J").unwrap();
            } else {
                terminal.feed(b"new\r\nnew\r\nnew\r\n").unwrap();
            }
            assert_eq!(
                search.step(&terminal).unwrap_err(),
                "History changed. Start a new search."
            );
            assert_eq!(&*first.text, original, "borrowed result stays immutable");
        }
    }
}

#[cfg(test)]
mod allowance_tests {
    use super::*;
    #[test]
    fn replacing_a_terminal_with_identical_coordinates_revokes_cached_matches() {
        let terminal = |data: &[u8]| {
            let mut t = Terminal::new(1, 16).unwrap();
            t.feed(data).unwrap();
            t
        };
        let source = terminal(b"a hit\r\nb hit\r\n");
        let other = terminal(b"empty\r\nempty\r\n");
        assert_eq!(source.history_extent(), other.history_extent());
        assert_eq!(
            source.history_page(0, 2).unwrap().revision,
            other.history_page(0, 2).unwrap().revision
        );
        let limits = HistorySearchLimits {
            rows: 128,
            scan_bytes: 512,
        };
        let mut cursor = BudgetedHistorySearch::new("hit".into(), 128, limits).unwrap();
        cursor.check_source(&other).unwrap();
        let next = |cursor: &mut BudgetedHistorySearch, t: &Terminal| {
            let BudgetedHistorySearchProgress::Progress(HistorySearchProgress::Match(hit)) =
                cursor.step(t).unwrap()
            else {
                panic!("expected retained hit")
            };
            hit.range
        };
        assert_eq!(next(&mut cursor, &source), 8..11);
        let before = cursor.work();
        assert!(cursor.check_source(&other).is_err());
        assert!(cursor.step(&other).is_err());
        assert_eq!(cursor.work(), before);
        // Moving the original terminal does not replace it.
        let mut original = Box::new(source);
        original.feed(b"newer hit\r\n").unwrap();
        cursor.check_source(&original).unwrap();
        assert_eq!(next(&mut cursor, &original), 2..5);
    }

    fn archive(count: usize) -> Terminal {
        let mut t = Terminal::new(2, 40).unwrap();
        t.feed(b"OLD_TARGET original\r\n").unwrap();
        for _ in 0..count {
            t.feed(b"filler abcdefghijklmnop\r\n").unwrap();
        }
        t
    }
    #[test]
    fn finite_slices_continue_older_without_rescanning_new_append() {
        let mut t = archive(400);
        let mut s = BudgetedHistorySearch::new(
            "OLD_TARGET".into(),
            256,
            HistorySearchLimits {
                rows: 128,
                scan_bytes: 512,
            },
        )
        .unwrap();
        while matches!(
            s.step(&t).unwrap(),
            BudgetedHistorySearchProgress::Progress(HistorySearchProgress::More)
        ) {}
        while !matches!(s.step(&t).unwrap(), BudgetedHistorySearchProgress::Limited) {}
        assert_eq!(s.work().rows, 128);
        let scope = s.saved_extent().unwrap();
        t.feed(b"OLD_TARGET appended\r\nmore\r\n").unwrap();
        let mut pauses = 1;
        loop {
            s.continue_older();
            assert_eq!(s.saved_extent(), Some(scope.clone()));
            let before = s.work();
            let mut found = None;
            loop {
                match s.step(&t).unwrap() {
                    BudgetedHistorySearchProgress::Limited => {
                        pauses += 1;
                        assert!(pauses < 30);
                        break;
                    }
                    BudgetedHistorySearchProgress::Progress(HistorySearchProgress::More) => {}
                    BudgetedHistorySearchProgress::Progress(HistorySearchProgress::Match(
                        value,
                    )) => {
                        found = Some(value);
                        break;
                    }
                    other => panic!("{other:?}"),
                }
            }
            if let Some(found) = found {
                assert!(found.text.contains("OLD_TARGET original"));
                assert!(!found.text.contains("appended"));
                break;
            }
            assert!(s.work().rows - before.rows <= 128);
            assert!(s.work().scan_bytes - before.scan_bytes <= 512);
        }
    }
    #[test]
    fn clear_and_eviction_revoke_paused_tokens() {
        for clear in [false, true] {
            let mut t = archive(400);
            let mut s = BudgetedHistorySearch::new(
                "absent".into(),
                256,
                HistorySearchLimits {
                    rows: 128,
                    scan_bytes: 512,
                },
            )
            .unwrap();
            loop {
                match s.step(&t).unwrap() {
                    BudgetedHistorySearchProgress::Limited => break,
                    BudgetedHistorySearchProgress::Progress(HistorySearchProgress::More) => {}
                    other => panic!("{other:?}"),
                }
            }
            if clear {
                t.feed(b"\x1b[3J").unwrap();
            } else {
                t.set_history_row_limit(2);
            }
            s.continue_older();
            assert_eq!(
                s.step(&t).unwrap_err(),
                "History changed. Start a new search."
            );
        }
    }
    #[test]
    fn bytes_are_bounded_and_complete_end_is_not_partial() {
        let t = archive(12);
        let mut s = BudgetedHistorySearch::new(
            "absent".into(),
            64,
            HistorySearchLimits {
                rows: 256,
                scan_bytes: 128,
            },
        )
        .unwrap();
        let mut pauses = 0;
        loop {
            let before = s.work();
            loop {
                let progress = s.step(&t).unwrap();
                assert!(s.work().scan_bytes - before.scan_bytes <= 128);
                match progress {
                    BudgetedHistorySearchProgress::Progress(HistorySearchProgress::More) => {}
                    BudgetedHistorySearchProgress::Progress(HistorySearchProgress::End) => {
                        assert!(pauses > 0);
                        return;
                    }
                    BudgetedHistorySearchProgress::Limited => break,
                    other => panic!("{other:?}"),
                }
            }
            pauses += 1;
            assert!(pauses < 20);
            s.continue_older();
        }
    }
    #[test]
    fn legacy_empty_source_and_legacy_progress_remain_unchanged() {
        let mut t = Terminal::new(2, 10).unwrap();
        let mut old = HistorySearch::new("x".into(), 256).unwrap();
        assert!(matches!(old.step(&t).unwrap(), HistorySearchProgress::End));
        t.feed(b"x\r\ny\r\nz\r\n").unwrap();
        assert!(matches!(old.step(&t).unwrap(), HistorySearchProgress::End));
        let t = archive(200);
        let mut old = HistorySearch::new("absent".into(), 256).unwrap();
        let mut more = 0;
        while matches!(old.step(&t).unwrap(), HistorySearchProgress::More) {
            more += 1;
        }
        assert!(more > 1);
    }
}
