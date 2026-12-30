//! Shared fuzzy scoring for the project, command and workflow pickers.
use fuzzy_matcher::{
    skim::{SkimMatcherV2, SkimScoreConfig},
    FuzzyMatcher,
};

pub(crate) fn find_ascii_ignore_case(text: &[u8], byte: u8) -> Option<usize> {
    if byte.is_ascii_alphabetic() {
        memchr::memchr2(byte.to_ascii_lowercase(), byte.to_ascii_uppercase(), text)
    } else {
        memchr::memchr(byte, text)
    }
}

enum MatrixScoring {
    Single,
    Pair,
    Indexed(Box<IndexedPattern>),
    Isolated,
    Shared,
}

pub(crate) struct PickerQuery<'a> {
    pattern: &'a str,
    case_sensitive: bool,
    matrix: MatrixScoring,
    last: char,
    columns: usize,
    head_score: i32,
    matcher: SkimMatcherV2,
}

impl<'a> PickerQuery<'a> {
    /// Vim accepts either ASCII case even when the user types capitals.
    pub(crate) fn ignore_case(pattern: &'a str) -> Self {
        Self::new(pattern, false, 2048)
    }

    /// Workflow search bounds both matrix allocation and scoring work.
    pub(crate) fn smart_case(pattern: &'a str, cells: usize) -> Self {
        let case_sensitive = pattern.bytes().any(|b| b.is_ascii_uppercase());
        let columns = (cells / pattern.chars().count()).max(1);
        Self::new(pattern, case_sensitive, columns)
    }

    fn new(pattern: &'a str, case_sensitive: bool, columns: usize) -> Self {
        let mut chars = pattern.chars();
        let first = chars
            .next()
            .expect("pickers handle empty queries separately");
        let last = chars.next_back();
        let matrix = match last {
            None => MatrixScoring::Single,
            Some(_) if chars.as_str().is_empty() => MatrixScoring::Pair,
            Some(_) if pattern.chars().nth(MAX_INDEXED_CHARS).is_none() => {
                MatrixScoring::Indexed(Box::new(IndexedPattern::new(pattern, case_sensitive)))
            }
            // Skim 0.3.7 can retain a first-character bonus. It can affect
            // a consecutive match only if that character appears again
            // before the end of the pattern.
            Some(_) if chars.any(|ch| ch.eq_ignore_ascii_case(&first)) => MatrixScoring::Isolated,
            Some(_) => MatrixScoring::Shared,
        };
        Self {
            pattern,
            case_sensitive,
            head_score: word_score(pattern),
            matrix,
            last: last.unwrap_or(first),
            columns,
            matcher: matcher(case_sensitive).element_limit(2 * columns),
        }
    }

    fn find_ascii(&self, text: &[u8], byte: u8) -> Option<usize> {
        if self.case_sensitive {
            memchr::memchr(byte, text)
        } else {
            find_ascii_ignore_case(text, byte)
        }
    }

    fn find(&self, text: &str, ch: char) -> Option<usize> {
        if ch.is_ascii() {
            self.find_ascii(text.as_bytes(), ch as u8)
        } else {
            text.find(ch)
        }
    }

    pub(crate) fn score(&self, text: &str) -> Option<i64> {
        self.score_with_cutoff(text, i64::MIN)
    }

    /// Bound path scores for one project scan. Keep one borrowed prefix
    /// here so a cached bound can never cross queries or snapshots.
    /// The linear fallback and longer patterns have no bound here.
    pub(crate) fn project_ceilings<'t>(&'t self) -> impl FnMut(&'t str, i64) -> Option<i64> + 't {
        let mut last = None;
        move |text, cutoff| {
            if cutoff < i64::from(self.head_score) || !self.bounded_matrix(text) {
                return None;
            }
            // Comparing the leading byte can overestimate a Unicode match,
            // which is safe. Only the first column gets the doubled head bonus.
            let initial = text
                .as_bytes()
                .first()
                .is_some_and(|b| b.eq_ignore_ascii_case(&self.pattern.as_bytes()[0]));
            if !initial || cutoff >= i64::from(self.cap(true)) {
                return Some(i64::from(self.cap(initial)));
            }
            Some(self.initial_ceiling(text, &mut last))
        }
    }

    fn initial_ceiling<'t>(&self, text: &'t str, last: &mut Option<(&'t str, i64)>) -> i64 {
        let cap = self.cap(true);
        let MatrixScoring::Indexed(index) = &self.matrix else {
            return cap.into();
        };
        // With Skim's defaults the first column is worth 8 extra points.
        // Across a gap of d >= 1 scalars the largest bonus is 8 - 3 - d,
        // losing at least d - 1 against the 4-point consecutive bonus.
        // With at most n - 1 gaps, a match skipping n + 7 scalars cannot
        // beat a literal word head. Only inspect the first 2n + 6 scalars.
        let limit = 2 * index.len + 6;
        if text.len() <= limit {
            return cap.into();
        }
        if let Some((key, score)) = *last {
            if text.starts_with(key) {
                return score;
            }
        }
        // Cache only a complete window. A shorter path can be extended
        // by the next file in the scan and still earn the extra bonus.
        let end = if text.as_bytes()[..limit].is_ascii() {
            limit
        } else if let Some((i, _)) = text.char_indices().nth(limit) {
            i
        } else {
            return cap.into();
        };
        let prefix = &text[..end];
        let head = i64::from(self.head_score);
        // Reject impossible prefixes cheaply even on unrelated paths.
        // A subsequence alone can overestimate the bonus (e.g. "worke"
        // in "workspace"). Score the window to include the gap costs.
        // Later matches can still reach the full word-head score.
        let mut chars = prefix.chars();
        let score = if index.letters[..index.len]
            .iter()
            .all(|needle| chars.any(|ch| ch.eq_ignore_ascii_case(needle)))
        {
            index.score(prefix, cap).unwrap_or(head).max(head)
        } else {
            head
        };
        *last = Some((prefix, score));
        score
    }

    fn bounded_matrix(&self, text: &str) -> bool {
        text.len() < self.columns
            && matches!(
                self.matrix,
                MatrixScoring::Single | MatrixScoring::Pair | MatrixScoring::Indexed(_)
            )
    }

    fn cap(&self, initial: bool) -> i32 {
        let config = SkimScoreConfig::default();
        self.head_score
            + if initial {
                config.bonus_head * (config.bonus_first_char_multiplier - 1)
            } else {
                0
            }
    }

    /// Preserve every hit and miss, but only scores strictly above the
    /// cutoff need to be exact. Use this when a tie cannot displace a row.
    pub(crate) fn score_with_cutoff(&self, text: &str, cutoff: i64) -> Option<i64> {
        if self.pattern.len() > text.len() {
            return None;
        }
        let start = self.find(text, self.pattern.chars().next()?)?;
        self.score_from(text, start, cutoff, false)
    }

    /// Cache exact scores and misses for repeated UTF-8 path suffixes
    /// within one scan. The filename bonus and both tie breakers still
    /// depend on the original file.
    pub(crate) fn project_scores<'t>(&'t self) -> impl FnMut(&'t str, bool) -> Option<i64> + 't {
        const SLOTS: usize = 16;
        let mut recent: [Option<(&str, Option<i64>)>; SLOTS] = [None; SLOTS];
        let mut misses = 0;
        // The pair and indexed scorers both trim to the same boundary.
        // Keep ASCII-only queries on their existing byte scan.
        let cache_utf8 = matches!(
            &self.matrix,
            MatrixScoring::Pair | MatrixScoring::Indexed(_)
        ) && !self.pattern.is_ascii();
        let first = self.pattern.chars().next().unwrap();
        let first_utf8 = &self.pattern.as_bytes()[..first.len_utf8()];
        let last = first_utf8.len() - 1;
        move |text, full| {
            if self.pattern.len() > text.len() {
                return None;
            }
            let start = if first.is_ascii() {
                self.find_ascii(text.as_bytes(), first as u8)?
            } else {
                // Nearby code points often share a leading byte. Probe the
                // last byte, then verify the entire scalar before slicing.
                // A collision may precede the real first match.
                let bytes = text.as_bytes();
                let at = memchr::memchr(first_utf8[last], bytes.get(last..)?)?;
                if bytes[at..].starts_with(first_utf8) {
                    at
                } else {
                    text.find(first)?
                }
            };
            // Reuse the verified position even after we stop caching.
            // Always select the scorer by original width.
            let score = || self.score_from(text, start, i64::MIN, full);
            if !cache_utf8 || misses >= 2 * SLOTS || text.len() >= self.columns {
                return score();
            }
            if start == 0 || text.len() - start > 128 {
                misses += 1;
                return score();
            }
            // Only the boundary bonus depends on the preceding scalar.
            // All non-ASCII predecessors give the same bonus. Keep ASCII
            // predecessors verbatim for separators and case transitions.
            // A retained byte cannot match the first query character, so
            // these keys never alias a key starting at the first match.
            let before = text.as_bytes()[start - 1];
            let begin = start - usize::from(before.is_ascii());
            let key = &text[begin..];
            // Equal-length suffixes such as 表.rs, 表.md and 表.RS
            // share a middle byte. Let up to four such keys coexist.
            // Replace the home slot if the whole probe range is full.
            let slot = (key.len() ^ usize::from(key.as_bytes()[key.len() / 2])) % SLOTS;
            let mut insert = slot;
            for offset in 0..4 {
                let index = (slot + offset) % SLOTS;
                let Some((previous, value)) = recent[index] else {
                    insert = index;
                    break;
                };
                if previous == key {
                    misses = 0;
                    return value;
                }
            }
            misses += 1;
            let value = score();
            recent[insert] = Some((key, value));
            value
        }
    }

    fn score_from(
        &self,
        text: &str,
        start: usize,
        cutoff: i64,
        shortlist_full: bool,
    ) -> Option<i64> {
        let mut chars = self.pattern.chars();
        let first = chars.next()?;
        let candidate = &text[start..];
        if candidate.len() < self.pattern.len() {
            return None;
        }
        // Only a match at column one can receive the doubled head bonus.
        // A literal word at the first possible position already reaches
        // the ceiling. Never apply this shortcut to the linear scorer.
        let config = SkimScoreConfig::default();
        let cap = self.cap(start == 0);
        let bounded = self.bounded_matrix(text);
        if bounded && candidate.starts_with(self.pattern) {
            if start == 0 {
                return Some(i64::from(cap));
            }
            let bonus = boundary_bonus(&config, text[..start].chars().next_back(), first);
            if bonus == config.bonus_head || candidate.len() == self.pattern.len() {
                return Some(i64::from(cap - config.bonus_head + bonus));
            }
        } else if bounded && candidate.len() == self.pattern.len() {
            // ASCII folding preserves byte length, so there is no room for
            // gaps. Score the actual spelling to keep camel-case bonuses.
            if self.case_sensitive || !candidate.eq_ignore_ascii_case(self.pattern) {
                return None;
            }
            let bonus = boundary_bonus(
                &config,
                text[..start].chars().next_back(),
                candidate.chars().next()?,
            );
            let changes = candidate
                .bytes()
                .zip(self.pattern.bytes())
                .filter(|(a, b)| a != b)
                .count() as i32;
            return Some(i64::from(
                word_score(candidate) - config.bonus_head
                    + bonus
                    + changes * config.penalty_case_mismatch,
            ));
        }
        // The workflow picker still needs hidden hits for later keystrokes.
        // If even the best word-head score cannot enter its shortlist,
        // test the entire subsequence. The linear scorer has a different
        // ceiling, so only skip scoring when the original width fits.
        if cutoff >= i64::from(cap) && bounded {
            let mut rest = &candidate[first.len_utf8()..];
            for ch in chars {
                rest = &rest[self.find(rest, ch)? + ch.len_utf8()..];
            }
            return Some(i64::from(cap));
        }
        match &self.matrix {
            MatrixScoring::Single => {}
            // A reverse search locates the second character. Only the
            // linear fallback benefits from a separate forward probe.
            MatrixScoring::Pair if text.len() < self.columns => {}
            // Once enough paths match, a second forward scan of a short
            // UTF-8 suffix is often wasted. The indexed scorer checks the
            // entire subsequence, including misses and mask collisions.
            MatrixScoring::Indexed(positions)
                if shortlist_full
                    && positions.len != self.pattern.len()
                    && text.len() < self.columns
                    && candidate.len() <= 128 => {}
            // Only an ASCII pattern has one byte per indexed scalar.
            MatrixScoring::Indexed(positions) if positions.len == self.pattern.len() => {
                // An indexed ASCII pattern has at most 16 bytes. Check all
                // of them before scoring so common prefixes with a missing
                // suffix (e.g. worker_19999) never enter the matrix.
                let mut tail = &candidate.as_bytes()[1..];
                for &byte in &self.pattern.as_bytes()[1..] {
                    let (&next, rest) = tail.split_first()?;
                    tail = if next == byte {
                        rest
                    } else {
                        &tail[self.find_ascii(tail, byte)? + 1..]
                    };
                }
            }
            _ => {
                let mut rest = &candidate[first.len_utf8()..];
                for ch in chars.take(7) {
                    rest = &rest[self.find(rest, ch)? + ch.len_utf8()..];
                }
            }
        }

        // The original width, including the initial empty column, selects
        // Skim's linear fallback. Never switch scorers by trimming first.
        if text.len() >= self.columns && text.chars().count() >= self.columns {
            return self.matcher.fuzzy_match(text, self.pattern);
        }

        let last = self.last;
        let end = if last.is_ascii() && text.as_bytes().last() == Some(&(last as u8)) {
            text.len()
        } else {
            // With more than one letter the last match must be strictly
            // after the first, even if both letters are identical.
            let from = if matches!(self.matrix, MatrixScoring::Single) {
                start
            } else {
                start + first.len_utf8()
            };
            let tail = &text[from..];
            let offset = if !self.case_sensitive && last.is_ascii_alphabetic() {
                memchr::memrchr2(
                    last.to_ascii_lowercase() as u8,
                    last.to_ascii_uppercase() as u8,
                    tail.as_bytes(),
                )
            } else {
                tail.rfind(last)
            }?;
            from + offset + last.len_utf8()
        };
        // Retain the first possible match's predecessor for the boundary
        // bonus and to preserve the special treatment of column one.
        let start = text[..start]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let window = &text[start..end];
        match self.matrix {
            MatrixScoring::Single => short_score(window, first, None, self.case_sensitive, cap),
            MatrixScoring::Pair => short_score(window, first, Some(last), self.case_sensitive, cap),
            MatrixScoring::Indexed(ref positions) => positions.score(window, cap),
            MatrixScoring::Isolated => {
                matcher(self.case_sensitive).fuzzy_match(window, self.pattern)
            }
            MatrixScoring::Shared => self.matcher.fuzzy_match(window, self.pattern),
        }
    }
}

// With Skim 0.3.7 defaults, matching the literal at a word head is
// optimal unless column one is available. A gap can earn at most
// 8 - 3 - 1 = 4, the minimum consecutive bonus. Folding an ASCII
// letter can add 2 for a camel boundary on one side only, cancelled
// by the case penalty of 2. Separators are unaffected by folding.
fn word_score(pattern: &str) -> i32 {
    let config = SkimScoreConfig::default();
    let mut chars = pattern.chars();
    let mut previous = chars.next().expect("nonempty picker pattern");
    let mut score = config.score_match + config.gap_extension + config.bonus_head;
    for ch in chars {
        let bonus = boundary_bonus(&config, Some(previous), ch);
        score += config.score_match + config.bonus_consecutive.max(bonus);
        previous = ch;
    }
    score
}

fn matcher(case_sensitive: bool) -> SkimMatcherV2 {
    if case_sensitive {
        SkimMatcherV2::default().respect_case()
    } else {
        SkimMatcherV2::default().ignore_case()
    }
}

fn boundary_bonus(config: &SkimScoreConfig, previous: Option<char>, ch: char) -> i32 {
    // Skim 0.3.7 distinguishes word heads, punctuation and transitions
    // into ASCII capitals. Only the preceding ASCII character determines
    // the class. Non-ASCII predecessors behave like lowercase letters.
    #[derive(Clone, Copy)]
    enum Boundary {
        Head,
        Break,
        Upper,
        Other,
    }
    const ASCII: [Boundary; 128] = {
        let mut table = [Boundary::Other; 128];
        let mut i = 0;
        while i < table.len() {
            table[i] = match i as u8 {
                0 | b' ' | b'/' | b'\\' | b'|' | b'(' | b')' | b'[' | b']' | b'{' | b'}' => {
                    Boundary::Head
                }
                c if c.is_ascii_punctuation() => Boundary::Break,
                c if c.is_ascii_uppercase() => Boundary::Upper,
                _ => Boundary::Other,
            };
            i += 1;
        }
        table
    };
    let Some(previous) = previous else {
        return config.bonus_head * config.bonus_first_char_multiplier;
    };
    match ASCII
        .get(previous as usize)
        .copied()
        .unwrap_or(Boundary::Other)
    {
        Boundary::Head => config.bonus_head,
        Boundary::Break => config.bonus_break,
        Boundary::Other if ch.is_ascii_uppercase() => config.bonus_camel,
        _ => 0,
    }
}

const MAX_INDEXED_CHARS: usize = u16::BITS as usize;

// Each bit selects a possible pattern position. ASCII matches are exact
// after case folding. For other scalars a small table groups positions by
// their low bits and the scorer verifies each candidate against letters.
struct IndexedPattern {
    ascii: [u16; 128],
    non_ascii: [u16; MAX_INDEXED_CHARS],
    letters: [char; MAX_INDEXED_CHARS],
    len: usize,
}

impl IndexedPattern {
    fn new(pattern: &str, case_sensitive: bool) -> Self {
        let mut out = Self {
            ascii: [0; 128],
            non_ascii: [0; MAX_INDEXED_CHARS],
            letters: ['\0'; MAX_INDEXED_CHARS],
            len: 0,
        };
        for (i, ch) in pattern.chars().enumerate() {
            let bit = 1 << i;
            out.letters[i] = ch;
            out.len += 1;
            if ch.is_ascii() {
                out.ascii[ch as usize] |= bit;
                if !case_sensitive {
                    out.ascii[ch.to_ascii_lowercase() as usize] |= bit;
                    out.ascii[ch.to_ascii_uppercase() as usize] |= bit;
                }
            } else {
                out.non_ascii[ch as usize % MAX_INDEXED_CHARS] |= bit;
            }
        }
        out
    }

    fn mask(&self, ch: char) -> u16 {
        if ch.is_ascii() {
            self.ascii[ch as usize]
        } else {
            self.non_ascii[ch as usize % MAX_INDEXED_CHARS]
        }
    }

    // Keep just the last hit and the best gap cost for each prefix.
    // Outside the linear fallback, the length cap bounds even a gap
    // spanning the entire candidate well within i32.
    fn score(&self, text: &str, cap: i32) -> Option<i64> {
        let config = SkimScoreConfig::default();
        let mut rows = [PrefixScore::EMPTY; MAX_INDEXED_CHARS];
        let mut reached = 0;
        // Only the next prefix and those already reached are eligible.
        let mut available = 1u16;
        let mut best = PrefixScore::EMPTY.matched;
        let mut previous = None;
        for (index, ch) in text.chars().enumerate() {
            let mut hits = self.mask(ch) & available;
            if hits != 0 {
                let here = index as i32;
                let bonus = boundary_bonus(&config, previous, ch);
                // Visit later rows first so one character cannot match twice.
                while hits != 0 {
                    let i = hits.ilog2() as usize;
                    hits ^= 1 << i;
                    // Non-ASCII characters can share a slot. Always compare
                    // complete scalars before advancing a prefix.
                    if !ch.is_ascii() && self.letters[i] != ch {
                        continue;
                    }
                    if i == reached {
                        // Skim 0.3.7 reuses two score rows. At the first
                        // feasible column of each new row, the left edge
                        // still belongs to the row two steps earlier.
                        // The second row starts from the empty prefix.
                        // The final maximum includes this left edge too.
                        if i == 1 {
                            rows[i].gap_bias = (1 - here) * config.gap_extension;
                        } else if i >= 2 {
                            rows[i].gap_bias = rows[i - 2].gap_bias;
                            if i + 1 == self.len && rows[i - 2].end == here {
                                best = rows[i - 2].matched;
                            }
                        }
                        reached += 1;
                        available |= available << 1;
                    }
                    let base = if i == 0 {
                        config.gap_extension + bonus
                    } else {
                        rows[i - 1].extend(here, bonus, &config)
                    };
                    let score = base
                        + config.score_match
                        + if self.letters[i] == ch {
                            0
                        } else {
                            config.penalty_case_mismatch
                        };
                    if i + 1 == self.len {
                        if score == cap {
                            return Some(i64::from(score));
                        }
                        best = best.max(score);
                    }
                    rows[i].record(here, score, &config);
                }
            }
            previous = Some(ch);
        }
        (reached == self.len).then_some(i64::from(best))
    }
}

// Keep the last match for the consecutive bonus, and the best
// gap-adjusted score over *all* matches for the next nonadjacent hit.
#[derive(Clone, Copy)]
struct PrefixScore {
    end: i32,
    matched: i32,
    gap_bias: i32,
}

impl PrefixScore {
    const EMPTY: Self = Self {
        end: -1,
        matched: i32::MIN / 2,
        gap_bias: i32::MIN / 2,
    };

    fn record(&mut self, here: i32, score: i32, config: &SkimScoreConfig) {
        self.end = here + 1;
        self.matched = score;
        // A gap from end to x adds (x - end) * extension.
        // Fold the -end term into the best score here so misses
        // need no per-character updates.
        self.gap_bias = self
            .gap_bias
            .max(score + config.gap_start - self.end * config.gap_extension);
    }

    fn extend(self, here: i32, bonus: i32, config: &SkimScoreConfig) -> i32 {
        let across = self.gap_bias + here * config.gap_extension + bonus;
        if self.end == here {
            across.max(self.matched + bonus.max(config.bonus_consecutive))
        } else {
            across
        }
    }
}

// One- and two-character patterns need at most one prefix score,
// including when a character occupies multiple UTF-8 bytes.
fn short_score(
    text: &str,
    first: char,
    second: Option<char>,
    case_sensitive: bool,
    cap: i32,
) -> Option<i64> {
    // Byte positions count as scalar positions only on an ASCII window.
    if !case_sensitive
        && first.is_ascii_alphabetic()
        && second.is_none_or(|ch| ch.is_ascii_alphabetic())
        && text.is_ascii()
    {
        if second.is_some_and(|ch| ch != first) {
            // Bit 5 folds ASCII letters, but also aliases punctuation
            // such as @ and `. Use it only for a pair of letters.
            return short_score_iter(
                with_predecessors(text.bytes().map(char::from)),
                first,
                second,
                cap,
                |ch| char::from(ch as u8 | 0x20),
            );
        }
        // For a single or repeated letter, both cases fit one search.
        // Keep each hit's original column and immediate predecessor.
        let needle = first as u8;
        let bytes = text.as_bytes();
        let positions = memchr::memchr2_iter(
            needle.to_ascii_lowercase(),
            needle.to_ascii_uppercase(),
            bytes,
        );
        let hits = positions.map(|i| {
            let previous = i.checked_sub(1).map(|p| char::from(bytes[p]));
            (i, previous, char::from(bytes[i]))
        });
        // Every yielded byte already matches the needle, including
        // uppercase spellings which retain their own case penalty.
        return short_score_iter(hits, first, second, cap, |_| first);
    }
    short_score_iter(with_predecessors(text.chars()), first, second, cap, |ch| {
        if case_sensitive {
            ch
        } else {
            ch.to_ascii_lowercase()
        }
    })
}

// A skipped character can still define the next match's word boundary.
fn with_predecessors(
    chars: impl Iterator<Item = char>,
) -> impl Iterator<Item = (usize, Option<char>, char)> {
    let mut previous = None;
    chars
        .enumerate()
        .map(move |(i, ch)| (i, previous.replace(ch), ch))
}

fn short_score_iter(
    chars: impl Iterator<Item = (usize, Option<char>, char)>,
    first: char,
    second: Option<char>,
    cap: i32,
    key: impl Fn(char) -> char,
) -> Option<i64> {
    let config = SkimScoreConfig::default();
    let first_key = key(first);
    let reward = |ch: char, pattern: char| {
        config.score_match
            + if ch == pattern {
                0
            } else {
                config.penalty_case_mismatch
            }
    };
    let mut best = None;
    if second == Some(first) {
        // Identical pattern characters share both the comparison and the
        // reward at each position. A folded pair like "aA" can have two
        // different case penalties. Extend before recording the new start.
        let mut prefix = PrefixScore::EMPTY;
        for (pos, previous, ch) in chars {
            if key(ch) == first_key {
                let here = pos as i32;
                let bonus = boundary_bonus(&config, previous, ch);
                let points = reward(ch, first);
                if prefix.end >= 0 {
                    let score = prefix.extend(here, bonus, &config) + points;
                    if score == cap {
                        return Some(i64::from(score));
                    }
                    best = best.max(Some(score));
                }
                prefix.record(here, points + config.gap_extension + bonus, &config);
            }
        }
    } else if let Some(second) = second {
        let second_key = key(second);
        let mut prefix = PrefixScore::EMPTY;
        for (pos, previous, ch) in chars {
            let folded = key(ch);
            if folded != first_key && folded != second_key {
                continue;
            }
            let here = pos as i32;
            let bonus = || boundary_bonus(&config, previous, ch);
            // Read before updating so a repeated letter cannot match itself.
            if folded == second_key && prefix.end >= 0 {
                let score = prefix.extend(here, bonus(), &config) + reward(ch, second);
                if score == cap {
                    return Some(i64::from(score));
                }
                best = best.max(Some(score));
            }
            if folded == first_key {
                prefix.record(
                    here,
                    reward(ch, first) + config.gap_extension + bonus(),
                    &config,
                );
            }
        }
    } else {
        for (_, previous, ch) in chars {
            if key(ch) == first_key {
                best = best.max(Some(
                    reward(ch, first)
                        + config.gap_extension
                        + boundary_bonus(&config, previous, ch),
                ));
                // No later column can beat a case-exact word head.
                if best >= Some(config.score_match + config.gap_extension + config.bonus_head) {
                    break;
                }
            }
        }
    }
    best.map(i64::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_masks_verify_collisions_and_keep_ascii_case_rules() {
        // 一, 丐 and 丠 share the same low four bits. The ninth character
        // falls outside the initial eight-character probe.
        for (pattern, text) in [
            ("abcdefgh一z", "abcdefgh丐z"),
            ("abcdefgh一z", "abcdefgh丐z...一z"),
            // 乀 and 一 share their final UTF-8 byte.
            ("一a表", "/乀一a表"),
            ("一a表", "/乀a表"),
            ("丐一丠", "一丐丐丠 .. 丐一.一丠"),
            ("一丐一", "一丠丠丠丐/一丐一"),
            ("a数据A", "A-数据a/a.数/据A"),
            ("数据表.RS", "工作区/导出数据表.rs"),
            ("数据表.rs", "目录/数据导出/表.RS"),
            ("🧰a🧰", "x/🧰A🧰"),
            ("👩\u{200d}💻", "x👩/文档/\u{200d}💻"),
            ("éÉ界", "éé界"),
            ("e\u{301}界", "é界"),
            ("a界\0界", "a界/\0界"),
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            let prefixed = format!("{pattern}/{text}");
            let mut cached = vim.project_scores();
            for input in [text, &prefixed, text] {
                let expected = SkimMatcherV2::default()
                    .ignore_case()
                    .fuzzy_match(input, pattern);
                assert_eq!(vim.score(input), expected, "{pattern} {input}");
                assert_eq!(cached(input, true), expected, "{pattern} {input}");
                assert_eq!(
                    workflow.score(input),
                    SkimMatcherV2::default().fuzzy_match(input, pattern),
                    "{pattern} {input}"
                );
            }
        }
    }

    #[test]
    fn mixed_patterns_use_scalar_counts_at_both_cutoffs() {
        for len in [3, 16, 17] {
            let pattern = format!("{}🧰a", "表".repeat(len - 2));
            let vim = PickerQuery::ignore_case(&pattern);
            let workflow = PickerQuery::smart_case(&pattern, 65536);
            assert_eq!(matches!(vim.matrix, MatrixScoring::Indexed(_)), len <= 16);
            for (scorer, columns) in [(&vim, 2048), (&workflow, 65536 / len)] {
                for width in [columns - 1, columns, columns + 1] {
                    let padding = "文".repeat(width - len);
                    for input in [
                        format!("{pattern}{padding}"),
                        format!("{padding}{pattern}"),
                        format!("表{padding}{}", &pattern['表'.len_utf8()..]),
                    ] {
                        let full = SkimMatcherV2::default()
                            .ignore_case()
                            .element_limit(2 * columns);
                        assert_eq!(scorer.score(&input), full.fuzzy_match(&input, &pattern));
                    }
                }
            }
        }
    }

    #[test]
    fn quick_open_ceiling_bounds_short_matrix_scores_only() {
        for pattern in [
            "a",
            "aB",
            "aa",
            "aAa",
            "界",
            "数据",
            "x/y",
            "a-b",
            "abcdefghijklmnop",
        ] {
            let scorer = PickerQuery::ignore_case(pattern);
            for prefix in ["", "src/", "📁", "数", "_", "a-"] {
                for text in [
                    format!("{prefix}{pattern}"),
                    format!("{prefix}{}", pattern.to_ascii_uppercase()),
                ] {
                    let ceiling = scorer.project_ceilings()(&text, i64::MAX).unwrap();
                    let actual = SkimMatcherV2::default()
                        .ignore_case()
                        .fuzzy_match(&text, pattern)
                        .unwrap();
                    assert!(actual <= ceiling, "{pattern:?} {text:?}");
                }
            }
        }
        let short = PickerQuery::ignore_case("aa");
        let path = "a".repeat(2048);
        let mut ceiling = short.project_ceilings();
        assert!(ceiling("aa", i64::MIN).is_none());
        assert!(ceiling(&path[..2047], i64::MAX).is_some());
        assert!(ceiling(&path, i64::MAX).is_none());
        for long in ["abcdefghijklmnopq", "aaaaaaaaaaaaaaaaa"] {
            assert!(PickerQuery::ignore_case(long).project_ceilings()(long, i64::MAX).is_none());
        }
    }

    #[test]
    fn project_ceilings_follow_complete_prefixes_and_keep_later_word_heads() {
        let scorer = PickerQuery::ignore_case("worke");
        let head = scorer.score("/worke").unwrap();
        let mut ceiling = scorer.project_ceilings();
        // The gap in "workspace" spends the starting bonus. Suffixes
        // can still change the final score or supply a better word.
        assert_eq!(ceiling("workspace/module_1/src/lib", head), Some(head));
        assert_eq!(ceiling("workspace/module_2/src/worker", head), Some(head));
        assert_eq!(ceiling("work", head), Some(head + 8));
        assert_eq!(ceiling("worker/module_3/src/lib", head), Some(head + 8));
        assert_eq!(ceiling("workspace/module_4/src/lib", head), Some(head));

        // The last scalar of the window changes after several multibyte
        // characters. Only the second prefix earns the extra point.
        let scorer = PickerQuery::ignore_case("数b表");
        let head = scorer.score("/数b表").unwrap();
        let mut ceiling = scorer.project_ceilings();
        assert_eq!(ceiling("数.../b界界界界/一/数b表", head), Some(head));
        assert_eq!(ceiling("数.../b界界界界/表/数b表", head), Some(head + 1));
        assert_eq!(ceiling("数.../b界界界界/表/z", head), Some(head + 1));
    }

    #[test]
    fn first_column_bonus_expires_only_after_enough_gap_characters() {
        // At word heads each of these two gaps costs one less point than
        // its length. Nine skipped scalars leave one point of the initial
        // eight. Ten skipped scalars let the later literal tie.
        for (pattern, base, tail) in [("abc", 'a', 'c'), ("数b表", '数', '表')] {
            let scorer = PickerQuery::ignore_case(pattern);
            let head = scorer.score(&format!("dir/{pattern}")).unwrap();
            for (length, bonus) in [(3, 2), (4, 1), (5, 0), (6, 0)] {
                let gap = "界".repeat(length);
                let text = format!("{base}.../b{gap}/{tail} /{pattern}");
                let actual = SkimMatcherV2::default()
                    .ignore_case()
                    .fuzzy_match(&text, pattern)
                    .unwrap();
                assert_eq!(actual, head + bonus);
                let cap = scorer.project_ceilings()(&text, head).unwrap();
                assert_eq!(cap, actual);
            }
        }
    }

    #[test]
    fn project_first_match_verifies_utf8_collisions_even_without_suffix_caching() {
        // Each pair ends in the same byte. The tentative offset can even
        // lie inside a different scalar. Force misses through the cache
        // limit before revisiting the same paths in reverse.
        for (first, other) in [('é', '天'), ('天', 'Ω'), ('🙂', 'あ')] {
            assert_eq!(
                first.to_string().as_bytes().last(),
                other.to_string().as_bytes().last()
            );
            for tail in ["", "a", "A表", "abcdefghijklmnop"] {
                let pattern = format!("{first}{tail}");
                let query = PickerQuery::ignore_case(&pattern);
                let mut paths: Vec<_> = (0..40)
                    .map(|n| format!("x{other}/{first}{n}{tail}"))
                    .collect();
                paths.extend([
                    format!("xx{other}/{tail}"),
                    format!("{pattern}/{other}"),
                    format!("x{other}x{first}x{pattern}"),
                    format!("{}{other}/{pattern}", "x".repeat(2048)),
                ]);
                let mut score = query.project_scores();
                for (i, path) in paths.iter().chain(paths.iter().rev()).enumerate() {
                    let expected = SkimMatcherV2::default()
                        .ignore_case()
                        .element_limit(4096)
                        .fuzzy_match(path, &pattern);
                    assert_eq!(score(path, i % 2 == 0), expected, "{pattern} {path}");
                }
            }
        }
    }

    #[test]
    fn project_suffixes_preserve_boundaries_misses_and_original_width() {
        for query in ["数表", "数一", "b表", "数b表", "数B表", "数丐表", "数b一"] {
            let scorer = PickerQuery::ignore_case(query);
            let mut paths = vec![
                "src/数b表",
                "dir/数b表",
                "dir.数b表",
                "dirx数b表",
                "数b表",
                "甲数b表",
                "乙数b表",
                "src/数b一",
                "lib/数b一",
                "src/数b丐",
                "src/数b丠",
                "lib/数b丐",
                "dir/数b表",
                "数a/数b表",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
            for len in [127, 128, 129, 2047, 2048, 2049] {
                let tail = "/数b表";
                paths.push(format!("{}{tail}", "x".repeat(len - tail.len())));
            }
            paths.extend((0..40).map(|n| format!("dir/数{n:02}b表")));
            let mut score = scorer.project_scores();
            for (i, text) in paths.iter().chain(paths.iter().rev()).enumerate() {
                let expected = SkimMatcherV2::default()
                    .ignore_case()
                    .element_limit(4096)
                    .fuzzy_match(text, query);
                assert_eq!(score(text, i % 2 == 1), expected, "{query} {text}");
            }
        }
    }

    #[test]
    fn project_suffixes_share_unicode_predecessors_without_losing_ascii_bonuses() {
        for (pattern, suffix) in [
            ("数表", "数-x-表"),
            ("数户", "数-x-表"),
            ("éA", "éa"),
            ("a数", "A数"),
            ("🙂🙂", "🙂.🙂"),
            ("表.rs", "表.Rs"),
            ("A数b", "A数b"),
            ("a数B", "A数B"),
            ("🙂Ab", "🙂ab"),
        ] {
            let paths: Vec<_> = ["中", "é", "🙂", "/", ".", "x", "Q", "0", " ", "\0"]
                .into_iter()
                .flat_map(|before| {
                    [
                        format!("dir/{before}{suffix}"),
                        format!("{before}{suffix}x"),
                    ]
                })
                .collect();
            for query in [
                PickerQuery::ignore_case(pattern),
                PickerQuery::smart_case(pattern, 4096),
            ] {
                let mut cached = query.project_scores();
                for (i, path) in paths.iter().chain(paths.iter().rev()).enumerate() {
                    let expected = matcher(query.case_sensitive).fuzzy_match(path, pattern);
                    assert_eq!(cached(path, i % 2 == 0), expected, "{pattern} {path}");
                }
            }
        }
    }

    #[test]
    fn project_suffix_collisions_keep_distinct_scores_and_misses() {
        // The middle byte ')' hashes these six-byte keys to slot 15,
        // exercising wraparound, replacement and hits after a miss.
        for pattern in ["表)RS", "文)RS"] {
            let head = pattern.chars().next().unwrap();
            let paths: Vec<_> = [
                ("据", "rs"),
                ("报", "md"),
                ("据", "RS"),
                ("报", "rS"),
                ("甲", "Rs"),
                ("乙", "md"),
            ]
            .into_iter()
            .map(|(before, ext)| format!("dir/{before}{head}){ext}"))
            .collect();
            let query = PickerQuery::ignore_case(pattern);
            let mut score = query.project_scores();
            for i in [0, 1, 2, 3, 1, 0, 3, 2, 4, 5, 0, 3, 2, 1] {
                let path = &paths[i];
                let expected = SkimMatcherV2::default()
                    .ignore_case()
                    .fuzzy_match(path, pattern);
                assert_eq!(score(path, i % 2 == 0), expected, "{pattern} {path}");
            }
        }
    }

    #[test]
    fn project_scoring_keeps_misses_and_utf8_suffixes_at_probe_limits() {
        for pattern in ["数丐表", "数t表", "数T表", "数a丐b表", "数据数据"] {
            let scorer = PickerQuery::ignore_case(pattern);
            for len in [127, 128, 129, 2047, 2048] {
                for suffix in ["一表", "丐表", "t表", "Ta丐b表", "据数据", "a丠b表"] {
                    let text = format!(
                        "数{}{suffix}",
                        "x".repeat(len - '数'.len_utf8() - suffix.len())
                    );
                    let expected = SkimMatcherV2::default()
                        .ignore_case()
                        .element_limit(4096)
                        .fuzzy_match(&text, pattern);
                    for full in [false, true] {
                        assert_eq!(
                            scorer.project_scores()(&text, full),
                            expected,
                            "{pattern}, {len}, {suffix}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn literal_tails_use_their_actual_boundary_and_original_width() {
        for pattern in [".rs", "md", "S", "aAa", "表.rs", "🙂", "abcdefghijklmnop"] {
            let scorer = PickerQuery::ignore_case(pattern);
            for prefix in ["", "x", "-", "A", "/", "界", "🧰"] {
                let cases = [
                    format!("{prefix}{pattern}"),
                    format!("{prefix}{}", pattern.to_ascii_uppercase()),
                    // A later word head can beat the literal inside a word.
                    format!("{prefix}{pattern}/{pattern}"),
                    format!("{}{prefix}{pattern}", "x".repeat(2048)),
                ];
                let mut project_score = scorer.project_scores();
                for text in &cases {
                    let expected = SkimMatcherV2::default()
                        .ignore_case()
                        .element_limit(4096)
                        .fuzzy_match(text, pattern);
                    assert_eq!(scorer.score(text), expected, "{pattern} {text}");
                    assert_eq!(project_score(text, true), expected, "{pattern} {text}");
                }
            }
        }
    }

    #[test]
    fn folded_tails_preserve_case_penalties_boundaries_and_misses() {
        for (pattern, tail) in [
            (".RS", ".rS"),
            ("rs", "RS"),
            ("aA", "aa"),
            ("abc", "aBc"),
            ("a界b", "A界B"),
            ("a_", "A-"),
            ("aé", "AÉ"),
            ("abcdefghijklmnop", "AbcdefgHijkLMnOp"),
            ("abcdefghijklmnopq", "AbcdefgHijkLMnOpQ"),
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            let cases =
                ["", "x", "A", ".", "/", "界", "🧰"].map(|prefix| format!("{prefix}{tail}"));
            let mut project_score = vim.project_scores();
            for text in &cases {
                let expected = SkimMatcherV2::default()
                    .ignore_case()
                    .element_limit(4096)
                    .fuzzy_match(text, pattern);
                assert_eq!(vim.score(text), expected, "{pattern} {text}");
                assert_eq!(project_score(text, true), expected, "{pattern} {text}");
                let expected = SkimMatcherV2::default()
                    .smart_case()
                    .element_limit(2 * (65536 / pattern.chars().count()))
                    .fuzzy_match(text, pattern);
                let cutoff = expected.unwrap_or(0) - 1;
                assert_eq!(
                    workflow.score_with_cutoff(text, cutoff),
                    expected,
                    "{pattern} {text}"
                );
            }
            for width in [2047, 2048, 2049] {
                let text = format!("{}{tail}", "x".repeat(width - tail.len()));
                let expected = SkimMatcherV2::default()
                    .ignore_case()
                    .element_limit(4096)
                    .fuzzy_match(&text, pattern);
                assert_eq!(vim.score(&text), expected, "{pattern} width {width}");
            }
        }
    }

    #[test]
    fn word_ceiling_preserves_first_column_case_transitions_and_later_hits() {
        for pattern in [
            "aa",
            "aA",
            "AaA",
            "AAA",
            "aBCd",
            "data",
            "x/y",
            "x.y",
            "ABC_DEF",
            "🌿a",
            "界界",
            "abcdefghijklmnop",
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            let first = pattern.chars().next().unwrap();
            let tail = pattern.repeat(32);
            let separated = pattern
                .chars()
                .map(|ch| format!("/{ch}"))
                .collect::<String>();
            for text in [
                format!("{pattern} {separated}"),
                format!("编译/{tail}"),
                format!("x{first}___ {tail}"),
                format!("{first}x{pattern} {tail}"),
                format!("{} {tail}", pattern.to_ascii_uppercase()),
                format!(".{pattern} {tail}"),
                format!("{separated} {tail}"),
            ] {
                assert_eq!(
                    vim.score(&text),
                    SkimMatcherV2::default()
                        .ignore_case()
                        .fuzzy_match(&text, pattern),
                    "{pattern} {text}"
                );
                assert_eq!(
                    workflow.score(&text),
                    SkimMatcherV2::default().fuzzy_match(&text, pattern),
                    "{pattern} {text}"
                );
            }
        }
    }

    #[test]
    fn ascii_prefix_scores_match_skim_across_gaps_and_competing_paths() {
        let long = "界".repeat(96);
        for (pattern, text) in [
            ("abc", format!("ab{long}ac")),
            ("abcd", format!("a{long}bcd")),
            ("abcde", format!("ab{long}c{long}de")),
            ("aaa", "aa/a a_AAaaa".into()),
            ("aaAa", "编A-🟩a\u{301}AAaA".into()),
            ("rRs", "src/Reports月报.rs".into()),
            ("rs/", "R_s/rs/X".into()),
            ("a_a-b", "7A_A/B_a_a_b_a-b".into()),
            ("a\0a", "📁a/\0a\0a".into()),
            ("abcdefghij", "abcdefgh-j".into()),
            ("abcdefghijklmnop", "abcdefghijklmnopp".into()),
            ("abcdefghijklmnopq", "ABCDEFGHIJKLMNOPQ".into()),
            ("aaaaaaaaaaaaaaaa", "aAaAaAaA-aAaAaAaA".into()),
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            for input in [&text, &format!("{pattern} / {text}"), &text] {
                let full = SkimMatcherV2::default().ignore_case();
                assert_eq!(
                    vim.score(input),
                    full.fuzzy_match(input, pattern),
                    "{pattern} {input}"
                );
                let full = SkimMatcherV2::default();
                assert_eq!(
                    workflow.score(input),
                    full.fuzzy_match(input, pattern),
                    "{pattern} {input}"
                );
            }
        }
    }

    #[test]
    fn indexed_ascii_suffixes_agree_with_skim_after_shared_prefixes() {
        for len in 8..=MAX_INDEXED_CHARS + 1 {
            let pattern = &"worker_19A9999.rs"[..len];
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            let suffix = &pattern[8..];
            for path in [
                format!("worker_1界{suffix}"),
                format!("WORKER_1/{}", suffix.to_ascii_lowercase()),
                format!("worker_1/{}", suffix.replace('9', "x")),
                format!("worker_1/worker_1-{suffix}"),
            ] {
                let expected = SkimMatcherV2::default()
                    .ignore_case()
                    .fuzzy_match(&path, pattern);
                assert_eq!(vim.score(&path), expected, "{pattern} {path}");
                assert_eq!(
                    vim.project_scores()(&path, true),
                    expected,
                    "{pattern} {path}"
                );
                assert_eq!(
                    workflow.score(&path),
                    SkimMatcherV2::default().fuzzy_match(&path, pattern),
                    "{pattern} {path}"
                );
            }
        }
    }

    #[test]
    fn ascii_pattern_uses_full_candidate_length_at_both_linear_cutoffs() {
        for pattern in ["aBc", "aaa", "aBcaBc", "abcdabcdabcdabcd"] {
            for columns in [2048, 65536 / pattern.len()] {
                let query = PickerQuery::smart_case(pattern, columns * pattern.len());
                for width in [columns - 1, columns, columns + 1] {
                    let gap = "🌿".repeat(width - pattern.len());
                    for text in [
                        format!("{gap}{pattern}"),
                        format!("{}{gap}{}", &pattern[..1], &pattern[1..]),
                        format!("{pattern}{gap}"),
                    ] {
                        let full = SkimMatcherV2::default().element_limit(2 * columns);
                        assert_eq!(
                            query.score(&text),
                            full.fuzzy_match(&text, pattern),
                            "{pattern} {width}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cutoff_preserves_hits_and_every_score_that_can_enter_the_list() {
        for (pattern, text) in [
            ("a", "menu Alpha"),
            ("aA", "menu aA"),
            ("ab", "A/B"),
            ("ab", "a中b"),
            ("ab", "ab"),
            ("a-a", "x/a-_/aa"),
            ("abca", "x aB/c/a"),
            ("🎯界", "x 🎯e界"),
            ("éé", "é"),
            ("abc界🧰🎯xyz", "x abc界🧰🎯xy"),
            ("abcdefghijklmnop", "x abcdefghijklmnop"),
            ("abcdefghijklmnopq", "x abcdefghijklmnopq"),
        ] {
            for columns in [text.chars().count(), text.len() + 1, 32768] {
                let query = PickerQuery::smart_case(pattern, columns * pattern.chars().count());
                let exact = SkimMatcherV2::default()
                    .smart_case()
                    .element_limit(2 * columns)
                    .fuzzy_match(text, pattern);
                let score = exact.unwrap_or_default();
                for cutoff in [i64::MIN, score - 1, score, score + 1, i64::MAX] {
                    let clamped = |s: i64| s.max(cutoff);
                    assert_eq!(
                        query.score_with_cutoff(text, cutoff).map(clamped),
                        exact.map(clamped),
                        "{pattern:?} {text:?} {columns} {cutoff}"
                    );
                }
            }
        }
    }

    #[test]
    fn boundary_classes_preserve_breaks_case_and_non_ascii_predecessors() {
        // Some predecessors also match the pattern. Compare the full
        // score so the highest-scoring occurrence still wins.
        for prior in (0..=127)
            .map(char::from)
            .chain(['é', '界', '🙂', '\u{100}', '\u{17c}'])
        {
            for tail in ["r", "S", "rS", "rs", "frame.rs", "aBc", "界a"] {
                let text = format!("x{prior}{tail}");
                for pattern in [tail.to_owned(), tail.to_ascii_uppercase()] {
                    let ignore = SkimMatcherV2::default()
                        .ignore_case()
                        .fuzzy_match(&text, &pattern);
                    let smart = SkimMatcherV2::default()
                        .smart_case()
                        .fuzzy_match(&text, &pattern);
                    assert_eq!(
                        PickerQuery::ignore_case(&pattern).score(&text),
                        ignore,
                        "{pattern} {text:?}"
                    );
                    assert_eq!(
                        PickerQuery::smart_case(&pattern, 65536).score(&text),
                        smart,
                        "{pattern} {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn sparse_letter_hits_keep_original_gap_and_boundary_scores() {
        for pattern in ["w", "W", "ww", "WW", "wW", "rs", "界界"] {
            let vim = PickerQuery::ignore_case(pattern);
            let smart = PickerQuery::smart_case(pattern, 65536);
            let mut paths = Vec::new();
            for n in [0, 1, 7, 15, 16, 31, 32, 63, 127, 255, 2040, 2048] {
                let gap = "x".repeat(n);
                for text in [
                    format!("aW{gap}w/W"),
                    format!("w{gap}_W-W"),
                    format!("{gap}W"),
                    format!("{gap}/ww"),
                    format!("w{gap}界ww"),
                    format!("w{gap}/Rs.rs"),
                    format!("界{gap}界"),
                ] {
                    let expected = SkimMatcherV2::default()
                        .ignore_case()
                        .element_limit(4096)
                        .fuzzy_match(&text, pattern);
                    assert_eq!(vim.score(&text), expected, "{pattern} {n}");
                    assert_eq!(
                        smart.score(&text),
                        SkimMatcherV2::default()
                            .element_limit(2 * (65536 / pattern.chars().count()))
                            .fuzzy_match(&text, pattern),
                        "{pattern} {n}"
                    );
                    paths.push((text, expected));
                }
            }
            let mut project = vim.project_scores();
            for (text, expected) in &paths {
                assert_eq!(project(text, true), *expected, "{pattern} {text}");
            }
        }
    }

    #[test]
    fn repeated_pair_scores_keep_case_boundaries_and_unicode_gaps() {
        let data = "data".repeat(256);
        let gap = "x".repeat(1024);
        let texts = [
            format!("📁/{data}🧰"),
            format!("é{data}"),
            format!("A{gap}a"),
            format!("a{gap}🧰a"),
            format!("a{gap}"),
            "x-Aa/aA/aa".to_owned(),
            "rr--A-at".to_owned(),
            format!("é{gap}é"),
            "🧰é/🧰🧰".to_owned(),
            "A".to_owned(),
        ];
        for pattern in ["aa", "AA", "Aa", "aA", "tt", "dd", "rr", "--", "éé", "🧰🧰"] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            for text in &texts {
                let full = SkimMatcherV2::default().ignore_case().element_limit(4096);
                assert_eq!(
                    vim.score(text),
                    full.fuzzy_match(text, pattern),
                    "{pattern} {text}"
                );
                let full = SkimMatcherV2::default().smart_case().element_limit(65536);
                assert_eq!(
                    workflow.score(text),
                    full.fuzzy_match(text, pattern),
                    "{pattern} {text}"
                );
            }
        }
    }

    #[test]
    fn short_pairs_preserve_punctuation_and_original_case_at_word_boundaries() {
        for pattern in [
            "wk", "wK", "WK", "ww", "wW", "w@", "`k", "w[", "{k", "a1", "A!",
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            for text in [
                "workspace_123/WORKER.rs",
                "w-WoRK/worker",
                "w/界-k",
                "W1w/K",
                "w`k-w/@k",
                "w{k/[k",
                "a-Ww/W",
                "x/a!/a1",
                "aA-a!/A1",
                "w@{k[W",
            ] {
                let skim = SkimMatcherV2::default();
                assert_eq!(
                    workflow.score(text),
                    skim.fuzzy_match(text, pattern),
                    "{pattern} {text}"
                );
                assert_eq!(
                    vim.score(text),
                    skim.ignore_case().fuzzy_match(text, pattern),
                    "{pattern} {text}"
                );
            }
        }
    }

    #[test]
    fn short_patterns_match_skim_across_separators_case_and_competing_gaps() {
        for pattern in ["a", "A", "aa", "aA", "ab", "AB", "界B", "a🎯"] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            for separator in (0..=127)
                .map(char::from)
                .chain(['é', '界', '🎯', '\u{301}'])
            {
                for text in [
                    format!("x{separator}Ab"),
                    format!("a{separator}B/ab"),
                    format!("a{separator}aAb"),
                    format!("A{separator}a🎯"),
                    format!("界{separator}B"),
                    format!("x{separator}A/a"),
                ] {
                    let full = SkimMatcherV2::default().ignore_case();
                    assert_eq!(
                        vim.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {text:?}"
                    );
                    let full = SkimMatcherV2::default();
                    assert_eq!(
                        workflow.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_score_keeps_earlier_heads_and_counts_skipped_unicode_scalars() {
        for (pattern, prefix, middle, suffix) in [
            ("md", "M", "m", "d"),
            ("da", "org/d", "D", "a"),
            ("aA", "x/A", "a", "A"),
            ("界界", "x/界", "界", "界"),
            ("🎯A", "🎯", "x🎯", "A"),
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            for length in [0, 1, 2, 3, 7, 8, 12, 40, 300] {
                let gap = "编\u{301}📁".repeat(length);
                for text in [
                    format!("{prefix}{gap}{middle}{suffix}"),
                    format!("{prefix}{middle}{gap}{suffix}"),
                    format!("{prefix}{gap}{suffix}{middle}{suffix}"),
                ] {
                    let full = SkimMatcherV2::default().ignore_case();
                    assert_eq!(vim.score(&text), full.fuzzy_match(&text, pattern));
                    let full = SkimMatcherV2::default();
                    assert_eq!(workflow.score(&text), full.fuzzy_match(&text, pattern));
                }
            }
        }
    }

    #[test]
    fn two_character_scores_keep_long_negative_matches_and_the_original_cutoff() {
        for columns in [2048, 32768] {
            let scorer = PickerQuery::smart_case("ab", 2 * columns);
            let full = SkimMatcherV2::default().element_limit(2 * columns);
            for length in [columns - 1, columns, columns + 1] {
                let text = format!("xA{}B", "界".repeat(length - 3));
                let expected = full.fuzzy_match(&text, "ab").unwrap();
                if length < columns {
                    assert!(expected < 0);
                }
                assert_eq!(scorer.score(&text), Some(expected), "{columns} {length}");
            }
        }
    }

    #[test]
    fn trimmed_scores_preserve_start_boundary_case_and_linear_fallback() {
        for pattern in [
            "A",
            "a",
            "aa",
            "aaa",
            "aBa",
            "aAa",
            "srs",
            "界A",
            "🎯a",
            "abcdefghz",
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 64 * 1024);
            for suffix in [
                "a-a-a",
                "caaa",
                "aAbA",
                "/aBa",
                "文aBa",
                "9ABa",
                "aAa",
                "🎯A",
                "界a",
                "src/rs",
                "SRC/Rs",
                "z.zz.abcdefgh",
                "abCdefghZ",
            ] {
                for padding in [0usize, 1, 13, 2047, 2048, 2049] {
                    let text = format!(
                        "{}{suffix}",
                        "前".repeat(padding.saturating_sub(suffix.chars().count()))
                    );
                    let full = SkimMatcherV2::default().ignore_case().element_limit(4096);
                    assert_eq!(
                        vim.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {suffix} {padding}"
                    );
                    let full = SkimMatcherV2::default()
                        .element_limit(2 * (65536 / pattern.chars().count()));
                    assert_eq!(
                        workflow.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {suffix} {padding}"
                    );
                }
            }
        }
    }
}
