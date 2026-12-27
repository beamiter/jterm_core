//! Bounded typo ranking shared by executable and package lookups.
use super::{command_words, MAX_NAME_BYTES, MAX_RANKED_INPUTS, MAX_RANKED_NAMES};
use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};
use std::collections::HashSet;

/// Optimal string alignment with adjacent transpositions. Keep three rows
/// for the whole probe, indexed by the fixed, ASCII-folded suggestion.
struct NameDistance {
    needle: Vec<char>,
    rows: [Vec<usize>; 3],
}

impl NameDistance {
    fn new(needle: &str) -> Self {
        let needle: Vec<_> = needle.chars().map(|c| c.to_ascii_lowercase()).collect();
        let rows = std::array::from_fn(|_| vec![0; needle.len() + 1]);
        Self { needle, rows }
    }

    /// A path of cost at most k can never leave the k-wide band on
    /// either side of the diagonal. Reset its edges on each row so that
    /// old cells from wider bands and earlier candidates stay unreachable.
    fn within(&mut self, word: &str, mut word_len: usize, k: usize) -> Option<usize> {
        debug_assert_eq!(word_len, word.chars().count());
        let mut needle = self.needle.as_slice();
        if needle.len().abs_diff(word_len) > k {
            return None;
        }
        // Equal ends can always be aligned for free. A swap across
        // either boundary would have to exchange two equal characters.
        let mut chars = word.chars();
        while let Some((&head, rest)) = needle.split_first() {
            let mut next = chars.clone();
            if next.next().map(|c| c.to_ascii_lowercase()) != Some(head) {
                break;
            }
            chars = next;
            needle = rest;
            word_len -= 1;
        }
        while let Some((&tail, rest)) = needle.split_last() {
            let mut next = chars.clone();
            if next.next_back().map(|c| c.to_ascii_lowercase()) != Some(tail) {
                break;
            }
            chars = next;
            needle = rest;
            word_len -= 1;
        }
        let n = needle.len();
        if n == 0 || word_len == 0 {
            return Some(n.max(word_len));
        }
        // One insertion or deletion would have left an empty side. Only
        // a single substitution or an adjacent swap can still fit.
        if k <= 1 {
            if k == 0 || n != word_len {
                return None;
            }
            let swap = n == 2
                && chars
                    .rev()
                    .map(|c| c.to_ascii_lowercase())
                    .eq(needle.iter().copied());
            return (n == 1 || swap).then_some(1);
        }
        let outside = k + 1;
        for (j, cell) in self.rows[1][..=outside.min(n)].iter_mut().enumerate() {
            *cell = j;
        }
        let mut last = None;
        for (index, ch) in chars.enumerate() {
            let ch = ch.to_ascii_lowercase();
            let i = index + 1;
            let lo = i.saturating_sub(k).max(1);
            let hi = (i + k).min(n);
            let [older, previous, current] = &mut self.rows;
            current[lo - 1] = if lo == 1 { i } else { outside };
            if hi < n {
                current[hi + 1] = outside;
            }
            let mut best = current[lo - 1];
            for j in lo..=hi {
                let target = needle[j - 1];
                let mut cost = (previous[j] + 1)
                    .min(current[j - 1] + 1)
                    .min(previous[j - 1] + usize::from(ch != target));
                if j > 1 && last == Some(target) && ch == needle[j - 2] {
                    cost = cost.min(older[j - 2] + 1);
                }
                current[j] = cost;
                best = best.min(cost);
            }
            if best > k {
                return None;
            }
            last = Some(ch);
            self.rows.rotate_left(1);
        }
        let distance = self.rows[1][n];
        (distance <= k).then_some(distance)
    }
}

pub(super) fn closest_command_word(command: &str, suggested: &str) -> Option<String> {
    let mut metric = NameDistance::new(suggested);
    let mut closest = None;
    let mut limit = command.len().max(suggested.len());
    for word in command_words(command)
        .filter(|word| !word.is_empty() && !word.starts_with('-'))
        .filter(|word| !matches!(*word, "sudo" | "doas" | "env" | "command"))
    {
        if let Some(distance) = metric.within(word, word.chars().count(), limit) {
            closest = Some(word);
            // Keep the first word on ties.
            if distance == 0 {
                break;
            }
            limit = distance - 1;
        }
    }
    // Never promote an unrelated argument when the nearest token is too long.
    closest
        .filter(|word| word.len() <= MAX_NAME_BYTES)
        .map(str::to_owned)
}

struct RankedName {
    name: String,
    distance: usize,
    fuzzy_score: i64,
    length_delta: usize,
}

/// Rank names directly from borrowed probe output or a PATH directory walk.
/// Only plausible spellings need folding for deduplication and fuzzy scoring.
pub(super) fn rank_names<S: AsRef<str>>(
    needle: &str,
    names: impl IntoIterator<Item = S>,
    mut should_stop: impl FnMut() -> bool,
) -> Vec<String> {
    let needle = needle.trim();
    if needle.is_empty() || needle.len() > MAX_NAME_BYTES {
        return Vec::new();
    }
    let normalized = needle.to_ascii_lowercase();
    let mut metric = NameDistance::new(&normalized);
    let n = metric.needle.len();
    let max_distance = if n <= 7 { 2 } else { 3 };
    let matcher = SkimMatcherV2::default();
    let mut seen = HashSet::new();
    let mut ranked: Vec<RankedName> = Vec::with_capacity(MAX_RANKED_NAMES);
    for (index, name) in names.into_iter().take(MAX_RANKED_INPUTS).enumerate() {
        // A partial ranking can have a different winner. Check between
        // small batches and discard the whole result on cancellation.
        if index.is_multiple_of(64) && should_stop() {
            return Vec::new();
        }
        let name = name.as_ref().trim();
        if name.is_empty() || name.len() > MAX_NAME_BYTES || name.eq_ignore_ascii_case(needle) {
            continue;
        }
        let first = name.chars().next().unwrap().to_ascii_lowercase();
        let mut limit = if first == metric.needle[0] {
            max_distance
        } else {
            1
        };
        // Only longer names can contain the non-exact query as a subsequence.
        // Preserve their scoring order: Skim 0.3.7 reuses matrix cells and
        // skipping an earlier match can change a later candidate's score.
        let length = name.chars().count();
        if length <= n && ranked.len() == MAX_RANKED_NAMES {
            limit = limit.min(ranked[MAX_RANKED_NAMES - 1].distance);
        }
        let Some(distance) = metric.within(name, length, limit) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if seen.contains(&lower) {
            continue;
        }
        let fuzzy_score = if length > n {
            matcher.fuzzy_match(&lower, &normalized)
        } else {
            None
        }
        .unwrap_or(i64::MIN / 4);
        let length_delta = length.abs_diff(n);
        seen.insert(lower);
        let at = ranked.partition_point(|left| {
            left.distance
                .cmp(&distance)
                .then_with(|| fuzzy_score.cmp(&left.fuzzy_score))
                .then_with(|| left.length_delta.cmp(&length_delta))
                .then_with(|| left.name.as_str().cmp(name))
                .is_lt()
        });
        if at < MAX_RANKED_NAMES {
            if ranked.len() == MAX_RANKED_NAMES {
                ranked.pop();
            }
            ranked.insert(
                at,
                RankedName {
                    name: name.to_owned(),
                    distance,
                    fuzzy_score,
                    length_delta,
                },
            );
        }
    }
    if should_stop() {
        return Vec::new();
    }
    ranked.into_iter().map(|candidate| candidate.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent full matrix oracle, deliberately without a band, early
    // return or reused storage. A swap consumes both characters exactly once.
    fn reference(a: &str, b: &str) -> usize {
        let a = a.to_ascii_lowercase().chars().collect::<Vec<_>>();
        let b = b.to_ascii_lowercase().chars().collect::<Vec<_>>();
        let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
        for (j, cell) in table[0].iter_mut().enumerate() {
            *cell = j;
        }
        for i in 1..=a.len() {
            table[i][0] = i;
            for j in 1..=b.len() {
                let substitution = table[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
                let mut d = substitution.min(1 + table[i - 1][j].min(table[i][j - 1]));
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    d = d.min(1 + table[i - 2][j - 2]);
                }
                table[i][j] = d;
            }
        }
        table[a.len()][b.len()]
    }

    #[test]
    fn reused_bands_match_full_distance_at_every_cutoff() {
        let mut words = vec![String::new()];
        for _ in 0..4 {
            let mut next = vec![String::new()];
            for word in &words {
                for ch in ['a', 'B', '界'] {
                    next.push(format!("{word}{ch}"));
                }
            }
            words = next;
        }
        for needle in &words {
            let mut metric = NameDistance::new(needle);
            for word in &words {
                let expected = reference(needle, word);
                for k in [4, 0, 3, 1, 2] {
                    assert_eq!(
                        metric.within(word, word.chars().count(), k),
                        (expected <= k).then_some(expected),
                        "{needle:?} {word:?} {k}"
                    );
                }
            }
        }
    }

    #[test]
    fn ranking_keeps_first_spelling_and_late_winners_within_the_probe_cap() {
        let names = ('a'..='z').rev().map(|ch| format!("gi{ch}"));
        let ranked = rank_names("gi0", names, || false);
        assert_eq!(
            ranked,
            ('a'..='l').map(|c| format!("gi{c}")).collect::<Vec<_>>()
        );
        assert_eq!(
            rank_names(" gti ", [" Git ", "git", "GTI", "Git"], || false),
            ["Git"]
        );
        let mut names = std::iter::repeat_n("noop", MAX_RANKED_INPUTS - 1).chain(["gio", "git"]);
        assert_eq!(rank_names("gti", &mut names, || false), ["gio"]);
        assert_eq!(names.next(), Some("git"));
    }

    #[test]
    fn a_full_list_keeps_the_same_fuzzy_scoring_order() {
        // The first twelve names are one edit away. "a-a-a" cannot place,
        // but scoring it affects the tie between "baaa" and "caaa" in
        // fuzzy-matcher 0.3.7. Keep the order of the unpruned ranking.
        let names = [
            "aab", "aac", "aad", "aae", "aaf", "aag", "aah", "aai", "aaj", "aak", "aal", "baaa",
            "a-a-a", "caaa",
        ];
        let ranked = rank_names("aaa", names, || false);
        assert_eq!(&ranked[..2], ["caaa", "baaa"]);
    }

    #[test]
    fn shrinking_cutoff_matches_full_sort_with_unicode_and_late_ties() {
        use std::cmp::Reverse;

        let needle = "tool-界ab";
        let mut names = Vec::new();
        for ch in ('a'..='z').rev().chain(['界', 'À', 'à', '🛠']) {
            names.extend([
                format!("tool-{ch}xy"),
                format!("Tool-界{ch}b"),
                format!("tool-界{ch}b"),
                format!("tool-界a{ch}b"),
                format!("{ch}ool-界ab"),
            ]);
        }
        names.extend(["tool-界ba".into(), "tool-界a".into(), "tool-界abx".into()]);

        let mut seen = HashSet::new();
        let matcher = SkimMatcherV2::default();
        let mut expected = Vec::new();
        for name in &names {
            let lower = name.to_ascii_lowercase();
            let distance = reference(needle, name);
            let limit = if lower.starts_with('t') { 3 } else { 1 };
            if distance > 0 && distance <= limit && seen.insert(lower.clone()) {
                let score = matcher.fuzzy_match(&lower, needle).unwrap_or(i64::MIN / 4);
                let delta = lower.chars().count().abs_diff(needle.chars().count());
                expected.push((distance, Reverse(score), delta, name.clone()));
            }
        }
        expected.sort_unstable();
        let expected: Vec<_> = expected
            .into_iter()
            .take(MAX_RANKED_NAMES)
            .map(|(_, _, _, name)| name)
            .collect();
        assert_eq!(rank_names(needle, names, || false), expected);
    }

    #[test]
    fn cancellation_discards_partial_rankings_even_in_the_last_batch() {
        use std::cell::Cell;
        for count in [10, MAX_RANKED_INPUTS] {
            let visited = Cell::new(0);
            let names =
                std::iter::repeat_n("git", count).inspect(|_| visited.set(visited.get() + 1));
            assert!(rank_names("gti", names, || visited.get() >= 10).is_empty());
            assert!(visited.get() <= 65);
        }
    }

    #[test]
    fn first_letter_limits_and_closest_word_ties_use_unicode_scalars() {
        assert_eq!(
            rank_names("界ab", ["界cd", "Ωac", "Ωab"], || false),
            ["Ωab", "界cd"]
        );
        assert_eq!(
            closest_command_word("sudo git GIt2", "Git1").as_deref(),
            Some("git")
        );
        assert_eq!(
            closest_command_word("tool run 界ab", "界ba").as_deref(),
            Some("界ab")
        );
    }
}
