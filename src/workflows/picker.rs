//! The searchable overlay ember, frost and forge put in front of a loaded
//! library.
//!
//! anvil folds workflows into its tiered command palette and does not use this
//! workflow-only state machine. ember and frost use it for their overlays;
//! forge uses it for its standalone Workflows palette. What is shared here is
//! a query, a highlight, a filtered view, and the invariant that binds them.
//!
//! # The invariant
//!
//! **The highlight can never point past a drawn row.** Navigation, drawing and
//! activation all read the same cached filtered-index list, so the same cap
//! applies to each; the highlight resets to the first row on every query
//! change, because a query that shrinks the result list would otherwise leave
//! the highlight selecting a workflow the user can no longer see. frost had
//! that reset written out at three separate call sites in `main.rs`; forge's
//! standalone palette instead built as many as 1,024 GTK rows on the main
//! thread. Both now share the same bounded state and drawn-row invariant.

use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;

use super::Workflow;
use super::MAX_WORKFLOW_FIELD_BYTES;

/// A query is one line a person types, not a document. Bounding it bounds the
/// per-entry fuzzy match, which is otherwise linear in query length.
pub const MAX_PICKER_QUERY_BYTES: usize = MAX_WORKFLOW_FIELD_BYTES;
/// Limit the dynamic-programming work for one candidate. Longer inputs still
/// match through Skim's linear scorer, including text after a long template.
const MAX_PICKER_SCORE_CELLS: usize = 64 * 1024;

/// What this app's picker searches and how much of it it shows.
///
/// Deliberately has no `Default`. The result cap is the one limit on this
/// surface that legitimately differs — 15 for a workflow-only overlay whose
/// keyboard navigation must match the drawn list, and a caller-chosen larger
/// value for a palette that interleaves workflows with actions and history.
/// Whether the command template itself is searchable differs too: forge alone
/// searches it, so `lsof` finds its kill-port workflow and nothing else in the
/// family finds it that way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickerPolicy {
    max_results: usize,
    search_command: bool,
}

impl PickerPolicy {
    /// `max_results` is both the drawing cap and the navigation cap — they
    /// must be the same number or the highlight can leave the drawn list.
    ///
    /// `const` so an app can pin its policy in a module-level constant. That
    /// is the shape this type exists to encourage: one named value per app
    /// rather than a literal repeated at each construction site, which is how
    /// two call sites in the same binary end up disagreeing.
    pub const fn new(max_results: usize, search_command: bool) -> Self {
        Self {
            max_results,
            search_command,
        }
    }

    pub const fn max_results(&self) -> usize {
        self.max_results
    }

    /// Whether the command template joins name, description and tags in the
    /// search haystack. Off in ember and frost: a workflow is recalled by what
    /// it is for, and the template is full of flags that match everything.
    pub const fn search_command(&self) -> bool {
        self.search_command
    }
}

// Apply the byte ceiling to the sanitized query. Stop at the first
// printable scalar that does not fit, just as truncating the complete
// filtered string at a UTF-8 boundary would do.
fn append_query(query: &mut String, text: &str) {
    for ch in text.chars() {
        if query.len() == MAX_PICKER_QUERY_BYTES {
            break;
        }
        if !ch.is_control() {
            if query.len() + ch.len_utf8() > MAX_PICKER_QUERY_BYTES {
                break;
            }
            query.push(ch);
        }
    }
}

// Both Skim scorers require an ordered subsequence. Check it on borrowed
// UTF-8 before asking Skim to expand a potentially large template to chars.
// Smart case only folds ASCII, and only for a query without ASCII capitals.
fn may_match(mut text: &str, query: &str, case_sensitive: bool) -> bool {
    if query.len() > text.len() {
        return false;
    }
    // A pasted template can contain thousands of characters. Limit the
    // probe to a short prefix so a hit does not pay for a second full scan.
    for ch in query.chars().take(8) {
        let found = if !case_sensitive && ch.is_ascii_lowercase() {
            let byte = ch as u8;
            memchr::memchr2(byte, byte.to_ascii_uppercase(), text.as_bytes())
        } else {
            text.find(ch)
        };
        let Some(at) = found else {
            return false;
        };
        text = &text[at + ch.len_utf8()..];
    }
    true
}

/// Prepare one nonempty query. Both the matrix budget and the case rule
/// apply to the full strings, even when scoring only a prefix of an entry.
fn query_scorer(query: &str) -> impl Fn(&str) -> Option<i64> + '_ {
    let case_sensitive = query.bytes().any(|b| b.is_ascii_uppercase());
    let last = query.chars().next_back().unwrap();
    // Score-only Skim uses two rows. Scale the allowed width by the
    // pattern length to bound the work as well as the allocation.
    let columns = (MAX_PICKER_SCORE_CELLS / query.chars().count()).max(1);
    let matcher = SkimMatcherV2::default().element_limit(2 * columns);

    // Skim 0.3.7 reuses a bonus at positions matching the first character
    // of the query. A later match of that character can inherit a bonus
    // from another entry. Give such patterns a fresh matrix per match.
    let mut chars = query.chars();
    let first = chars.next().unwrap();
    let repeats_first = chars.any(|ch| ch.eq_ignore_ascii_case(&first));

    move |text| {
        if !may_match(text, query, case_sensitive) {
            return None;
        }
        // Include the initial empty column. Trimming a long candidate
        // first could accidentally switch Skim's linear scorer to a matrix.
        if text.len() >= columns && text.chars().count() >= columns {
            return matcher.fuzzy_match(text, query);
        }

        // No alignment can finish beyond the last occurrence of the final
        // character. Earlier scores depend only on preceding characters.
        let end = if !case_sensitive && last.is_ascii_lowercase() {
            let byte = last as u8;
            memchr::memrchr2(byte, byte.to_ascii_uppercase(), text.as_bytes())
        } else {
            text.rfind(last)
        }?;
        let prefix = &text[..end + last.len_utf8()];
        if repeats_first {
            SkimMatcherV2::default().fuzzy_match(prefix, query)
        } else {
            matcher.fuzzy_match(prefix, query)
        }
    }
}

#[derive(Default)]
struct QueryResults {
    query: String,
    /// All matches, including rows below the drawing cap.
    candidates: Vec<bool>,
    /// Indices into `entries`, in exactly the order callers draw them.
    visible: Vec<usize>,
}

/// Query, highlight and filtered view over one loaded library.
pub struct WorkflowPicker {
    entries: Vec<Workflow>,
    policy: PickerPolicy,
    current: QueryResults,
    // The library and policy are immutable for this picker's lifetime.
    // A single undo can restore the exact list, including hidden hits.
    previous: QueryResults,
    selected: usize,
}

impl WorkflowPicker {
    /// Take the library as loaded.
    ///
    /// Deliberately does **not** sort: ember's picker re-sorted by name at
    /// construction, which silently overrode whatever
    /// [`LoadOrder`](super::LoadOrder) the caller chose. Order is the loader's
    /// decision, stated once.
    pub fn new(entries: Vec<Workflow>, policy: PickerPolicy) -> Self {
        let visible = (0..entries.len()).take(policy.max_results).collect();
        Self {
            entries,
            policy,
            current: QueryResults {
                visible,
                ..QueryResults::default()
            },
            previous: QueryResults::default(),
            selected: 0,
        }
    }

    pub fn policy(&self) -> PickerPolicy {
        self.policy
    }

    pub fn entries(&self) -> &[Workflow] {
        &self.entries
    }

    /// Whether the library itself is empty — not whether the query matches
    /// anything.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn query(&self) -> &str {
        &self.current.query
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Replace the query; the highlight returns to the first row.
    pub fn set_query(&mut self, query: impl Into<String>) {
        // This is the boundary used by text widgets and programmatic callers,
        // not only by the raw-key helper below. Keeping the filter here means
        // a pasted newline cannot bypass the one-line query contract.
        let text = query.into();
        let mut query = String::with_capacity(text.len().min(MAX_PICKER_QUERY_BYTES));
        append_query(&mut query, &text);
        self.replace_query(query);
    }

    fn replace_query(&mut self, query: String) -> bool {
        self.selected = 0;
        // A widget may send the same value after normalization.
        if query == self.current.query {
            return false;
        }
        std::mem::swap(&mut self.current, &mut self.previous);
        if query != self.current.query {
            self.current.query = query;
            self.rebuild_filtered();
        }
        true
    }

    /// Append typed text, dropping control characters. Returns whether the
    /// query changed, so a key handler can tell "typed into the picker" from
    /// "swallow this key".
    ///
    /// A whole `&str` rather than a `char` because iced delivers key text as a
    /// string; frost had this filter inline in a 16,000-line `main.rs`.
    pub fn push_query_text(&mut self, text: &str) -> bool {
        let mut query =
            String::with_capacity((self.query().len() + text.len()).min(MAX_PICKER_QUERY_BYTES));
        query.push_str(self.query());
        append_query(&mut query, text);
        self.replace_query(query)
    }

    /// Delete the last character of the query. Returns whether anything was
    /// deleted.
    pub fn backspace(&mut self) -> bool {
        let Some((end, _)) = self.query().char_indices().next_back() else {
            return false;
        };
        self.replace_query(self.query()[..end].to_owned())
    }

    /// The rows to draw, capped by the policy. An empty query keeps the
    /// library's own order; otherwise entries rank by fuzzy score, with equal
    /// scores keeping library order (the sort is stable).
    pub fn filtered(&self) -> Vec<&Workflow> {
        self.current
            .visible
            .iter()
            .map(|index| &self.entries[*index])
            .collect()
    }

    /// Recompute the drawn-order index once, when the query changes.
    fn rebuild_filtered(&mut self) {
        self.current.visible.clear();
        self.current.candidates.clear();
        if self.policy.max_results == 0 {
            return;
        }
        let query = &self.current.query;
        if query.is_empty() {
            self.current
                .visible
                .extend((0..self.entries.len()).take(self.policy.max_results));
            return;
        }
        let score_entry = query_scorer(query);
        let mut haystack = String::new();
        // Skim requires a complete subsequence before choosing either
        // scorer. Appending can only tighten smart case, so prior misses
        // remain misses. Rescore every survivor: even a hidden row can win.
        let extends_previous =
            !self.previous.query.is_empty() && query.starts_with(&self.previous.query);
        self.current.candidates.resize(self.entries.len(), false);
        let mut scored = Vec::new();
        for (index, workflow) in self.entries.iter().enumerate() {
            if extends_previous && !self.previous.candidates[index] {
                continue;
            }
            self.write_haystack(workflow, &mut haystack);
            if let Some(score) = score_entry(&haystack) {
                self.current.candidates[index] = true;
                scored.push((score, index));
            }
        }
        // Index is the stable tie-breaker from the original full stable sort.
        // Partition before sorting so hidden matches do not add sorting work.
        let compare =
            |a: &(i64, usize), b: &(i64, usize)| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1));
        if scored.len() > self.policy.max_results {
            scored.select_nth_unstable_by(self.policy.max_results, compare);
            scored.truncate(self.policy.max_results);
        }
        scored.sort_unstable_by(compare);
        self.current
            .visible
            .extend(scored.into_iter().map(|(_, index)| index));
    }

    /// Name, description and tags — plus the command template when the policy
    /// says so.
    fn write_haystack(&self, workflow: &Workflow, haystack: &mut String) {
        haystack.clear();
        haystack.push_str(&workflow.name);
        if !workflow.description.is_empty() {
            haystack.push(' ');
            haystack.push_str(&workflow.description);
        }
        for tag in &workflow.tags {
            haystack.push(' ');
            haystack.push_str(tag);
        }
        if self.policy.search_command {
            haystack.push(' ');
            haystack.push_str(&workflow.command);
        }
    }

    /// Move the highlight down, wrapping within the drawn rows.
    pub fn select_next(&mut self) {
        let len = self.current.visible.len();
        self.selected = if len == 0 {
            0
        } else {
            (self.selected + 1) % len
        };
    }

    /// Move the highlight up, wrapping within the drawn rows.
    pub fn select_prev(&mut self) {
        let len = self.current.visible.len();
        self.selected = match len {
            0 => 0,
            _ if self.selected == 0 => len - 1,
            _ => self.selected - 1,
        };
    }

    /// Point the highlight at a drawn row — a mouse click. Out-of-range
    /// indices are ignored rather than clamped, so a click on a row that has
    /// just been filtered away does not silently select a different workflow.
    pub fn select(&mut self, index: usize) -> bool {
        if index < self.current.visible.len() {
            self.selected = index;
            return true;
        }
        false
    }

    /// The highlighted workflow, if the filtered list is non-empty.
    pub fn selected_workflow(&self) -> Option<&Workflow> {
        self.current
            .visible
            .get(self.selected)
            .map(|index| &self.entries[*index])
    }

    /// The workflow at a position in the drawn list — mouse-click dispatch.
    pub fn workflow_at_filtered(&self, index: usize) -> Option<&Workflow> {
        self.current
            .visible
            .get(index)
            .map(|index| &self.entries[*index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::testing::workflow;

    const OVERLAY: PickerPolicy = PickerPolicy {
        max_results: 15,
        search_command: false,
    };

    fn described(name: &str, description: &str, tags: &[&str]) -> Workflow {
        let mut workflow = workflow(name, "echo ok", &[]);
        workflow.description = description.to_string();
        workflow.tags = tags.iter().map(|tag| (*tag).to_string()).collect();
        workflow
    }

    fn names(picker: &WorkflowPicker) -> Vec<&str> {
        picker
            .filtered()
            .iter()
            .map(|workflow| workflow.name.as_str())
            .collect()
    }

    #[test]
    fn an_empty_query_keeps_the_library_order_it_was_given() {
        // ember's picker re-sorted by name at construction, which silently
        // overrode the LoadOrder its loader had already applied. Order is
        // decided once, by the caller.
        let picker = WorkflowPicker::new(
            vec![
                described("zeta", "", &[]),
                described("alpha", "", &[]),
                described("mid", "", &[]),
            ],
            OVERLAY,
        );
        assert_eq!(names(&picker), ["zeta", "alpha", "mid"]);
        assert_eq!(
            picker.selected_workflow().map(|w| w.name.as_str()),
            Some("zeta")
        );
    }

    #[test]
    fn a_query_matches_name_description_and_tags() {
        let mut picker = WorkflowPicker::new(
            vec![
                described("deploy", "Ship the service", &["ops"]),
                described("rebase", "Rewrite history", &["git"]),
            ],
            OVERLAY,
        );
        picker.set_query("ship");
        assert_eq!(names(&picker), ["deploy"]);
        picker.set_query("git");
        assert_eq!(names(&picker), ["rebase"]);
    }

    #[test]
    fn bounded_ranking_keeps_short_query_scores_and_library_order_ties() {
        let entries = (0..256)
            .map(|index| {
                described(
                    &format!("workflow-{index:03}"),
                    if index % 3 == 0 {
                        "deploy 中文 service"
                    } else {
                        "development tools"
                    },
                    &["ops"],
                )
            })
            .collect::<Vec<_>>();
        for query in ["deploy", "dev", "中文", "ops"] {
            let matcher = SkimMatcherV2::default();
            let mut expected = entries
                .iter()
                .enumerate()
                .filter_map(|(index, workflow)| {
                    let text = format!(
                        "{} {} {}",
                        workflow.name,
                        workflow.description,
                        workflow.tags.join(" ")
                    );
                    matcher
                        .fuzzy_match(&text, query)
                        .map(|score| (score, index))
                })
                .collect::<Vec<_>>();
            expected.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            for limit in [0, 1, 2, 15, 255, 256, 300] {
                let mut picker =
                    WorkflowPicker::new(entries.clone(), PickerPolicy::new(limit, false));
                picker.set_query(query);
                assert_eq!(
                    picker.current.visible,
                    expected
                        .iter()
                        .take(limit)
                        .map(|(_, index)| *index)
                        .collect::<Vec<_>>(),
                    "query={query:?}, limit={limit}"
                );
            }
        }
    }

    #[test]
    fn extending_a_query_can_promote_hidden_hits_and_backspace_restores_misses() {
        let entries = vec![
            described("ab", "", &[]),
            described("abz", "", &[]),
            described("abZ界", "", &[]),
        ];
        let mut picker = WorkflowPicker::new(entries, PickerPolicy::new(1, false));
        picker.set_query("ab");
        assert_eq!(names(&picker), ["ab"]);
        assert!(picker.push_query_text("z"));
        assert_eq!(names(&picker), ["abz"]);
        assert!(picker.push_query_text("界"));
        assert_eq!(names(&picker), ["abZ界"]);
        picker.set_query("abZ");
        assert_eq!(picker.current.candidates, [false, false, true]);
        assert!(picker.backspace());
        assert_eq!(picker.current.candidates, [true, true, true]);
        picker.set_query("");
        picker.set_query("z");
        assert_eq!(picker.current.candidates, [false, true, true]);
    }

    #[test]
    fn typing_and_pasting_choose_the_same_workflow() {
        // A previous search for "aa" used to change Skim's score for
        // "baaa" enough to promote it above the fresh winner.
        let entries = ["baaa", "caaa", "abc-a-a"].map(|name| described(name, "", &[]));
        let mut pasted = WorkflowPicker::new(entries.to_vec(), OVERLAY);
        pasted.set_query("aaa");
        assert_eq!(names(&pasted), ["abc-a-a", "baaa", "caaa"]);
        let mut typed = WorkflowPicker::new(entries.to_vec(), OVERLAY);
        typed.set_query("aa");
        typed.select_next();
        assert!(typed.push_query_text("a"));
        assert_eq!(names(&typed), names(&pasted));
        assert_eq!(typed.selected_workflow(), pasted.selected_workflow());
    }

    #[test]
    fn unrelated_entries_cannot_break_a_tie_between_equal_scores() {
        // "a-a-a" used to lend a bonus to whichever name followed it.
        for (first, second) in [("baaa", "caaa"), ("caaa", "baaa")] {
            let entries = [first, "a-a-a", second].map(|name| described(name, "", &[]));
            let mut picker = WorkflowPicker::new(entries.into(), PickerPolicy::new(2, false));
            picker.set_query("aaa");
            assert_eq!(names(&picker), ["a-a-a", first]);
        }
    }

    #[test]
    fn trimmed_scores_match_independent_full_entries_at_the_linear_cutoff() {
        for (query, head) in [
            ("ops", "Ops / deploy ops"),
            ("aaa", "a-a-a"),
            ("aab", "baab"),
            ("opS", "opS ops"),
            ("界🎯", "界-🎯"),
            ("é", "café"),
        ] {
            let score = query_scorer(query);
            let columns = MAX_PICKER_SCORE_CELLS / query.chars().count();
            for count in [columns, 0, columns - 1, columns + 1, 17] {
                let text = format!(
                    "{head}{}",
                    "中".repeat(count.saturating_sub(head.chars().count()))
                );
                let expected = SkimMatcherV2::default()
                    .element_limit(2 * columns)
                    .fuzzy_match(&text, query);
                assert_eq!(score(&text), expected, "{query:?} at {count}");
            }
        }
    }

    #[test]
    fn undo_restores_hidden_matches_before_a_different_extension() {
        let entries = vec![
            described("run", "", &[]),
            described("run界", "", &[]),
            described("runZ", "", &[]),
        ];
        let mut picker = WorkflowPicker::new(entries, PickerPolicy::new(1, false));
        picker.set_query("run");
        assert_eq!(names(&picker), ["run"]);
        let visible = picker.current.visible.as_ptr();
        picker.push_query_text("界");
        assert_eq!(names(&picker), ["run界"]);
        assert!(picker.backspace());
        assert_eq!(picker.current.visible.as_ptr(), visible);
        assert_eq!(picker.current.candidates, [true; 3]);
        picker.push_query_text("Z");
        assert_eq!(names(&picker), ["runZ"]);
        picker.set_query("run\n");
        assert_eq!(names(&picker), ["run"]);
        picker.set_query("runZ");
        assert_eq!(names(&picker), ["runZ"]);
        picker.set_query("missing");
        assert!(names(&picker).is_empty());
        picker.set_query("");
        assert_eq!(names(&picker), ["run"]);
    }

    #[test]
    fn prefilter_keeps_skim_matches_across_field_and_utf8_boundaries() {
        let entries = vec![
            described("Compile", "Déployer", &["Ops", "界"]),
            described("COMPILE", "déployer", &["ops", "🎯"]),
            described("compile", "DÉPLOYER", &["ops", "界"]),
        ];
        let mut picker = WorkflowPicker::new(entries.clone(), PickerPolicy::new(3, true));
        for query in [
            "c",
            "co",
            "coM",
            "C D",
            "cé",
            "É",
            "🎯 e",
            "界 echo",
            " o",
            "compile d",
            "compile D",
            "compile Déployer O界 ok",
            "compile 🎯!",
            "compile",
        ] {
            let matcher = SkimMatcherV2::default();
            let mut expected = Vec::new();
            for entry in &entries {
                let text = format!(
                    "{} {} {} {}",
                    entry.name,
                    entry.description,
                    entry.tags.join(" "),
                    entry.command
                );
                if let Some(score) = matcher.fuzzy_match(&text, query) {
                    expected.push((score, entry));
                }
            }
            expected.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            picker.set_query(query);
            let expected: Vec<_> = expected.into_iter().map(|(_, entry)| entry).collect();
            assert_eq!(picker.filtered(), expected, "query={query:?}");
        }
    }

    #[test]
    fn incremental_search_matches_full_rescoring_across_the_skim_budget() {
        // At 64 query characters the first row exactly fits the matrix.
        // Appending one more switches to the linear scorer and smart case.
        let prefix = "界".repeat(64);
        let width = MAX_PICKER_SCORE_CELLS / 64 - 1;
        let padding = "x".repeat(width - "First ".len() - prefix.chars().count() - 1);
        let entries = vec![
            workflow("First", &format!("{padding}{prefix}A"), &[]),
            workflow("Second", &format!("{prefix}a"), &[]),
            workflow("Third", &format!("{prefix}A"), &[]),
            described("Fallback", &prefix, &["A"]),
        ];
        for commands in [false, true] {
            let policy = PickerPolicy::new(2, commands);
            let mut picker = WorkflowPicker::new(entries.clone(), policy);
            for suffix in ["", "A", "A🦀", "A🦀A", "a", "a界", ""] {
                let query = format!("{prefix}{suffix}");
                picker.set_query(&query);
                let mut fresh = WorkflowPicker::new(entries.clone(), policy);
                fresh.set_query(&query);
                assert_eq!(picker.current.candidates, fresh.current.candidates);
                assert_eq!(picker.current.visible, fresh.current.visible);
            }
        }
    }

    #[test]
    fn long_queries_match_the_full_template_and_keep_the_command_search_policy() {
        for query in [
            "ab".repeat(MAX_PICKER_QUERY_BYTES / 2),
            "界".repeat(MAX_PICKER_QUERY_BYTES / 3),
        ] {
            let command = format!("echo {} {query}", "x".repeat(40_000));
            let entries = vec![workflow("Long template", &command, &[])];
            let mut metadata_only =
                WorkflowPicker::new(entries.clone(), PickerPolicy::new(15, false));
            metadata_only.set_query(query.clone());
            assert!(metadata_only.filtered().is_empty());

            let mut picker = WorkflowPicker::new(entries, PickerPolicy::new(15, true));
            picker.set_query(query.clone());
            assert_eq!(picker.query(), query);
            assert_eq!(picker.selected_workflow().unwrap().command, command);
            picker.set_query("Long");
            assert_eq!(names(&picker), ["Long template"]);
            picker.set_query("not-present");
            assert!(picker.filtered().is_empty());
        }
    }

    #[test]
    fn whether_the_command_is_searchable_is_the_policy_s_call() {
        // forge alone searched the command template, so `lsof` found its
        // kill-port workflow and found nothing at all in the other three. The
        // difference stays expressible, and stops being accidental.
        let entries = || {
            let mut workflow = workflow("Kill port", "lsof -ti tcp:{port} | xargs -r kill", &[]);
            workflow.description = "Free a listening port".to_string();
            vec![workflow]
        };

        let mut metadata_only = WorkflowPicker::new(entries(), OVERLAY);
        metadata_only.set_query("lsof");
        assert!(metadata_only.filtered().is_empty());

        let mut with_command = WorkflowPicker::new(entries(), PickerPolicy::new(15, true));
        with_command.set_query("lsof");
        assert_eq!(names(&with_command), ["Kill port"]);
    }

    #[test]
    fn results_are_capped_so_navigation_matches_the_drawn_list() {
        let entries = (0..OVERLAY.max_results() + 5)
            .map(|index| described(&format!("wf-{index:02}"), "", &[]))
            .collect();
        let mut picker = WorkflowPicker::new(entries, OVERLAY);
        assert_eq!(picker.filtered().len(), OVERLAY.max_results());

        picker.select_prev();
        assert_eq!(picker.selected(), OVERLAY.max_results() - 1);
        picker.select_next();
        assert_eq!(picker.selected(), 0);
        assert_eq!(
            picker.selected_workflow().map(|w| w.name.as_str()),
            Some("wf-00")
        );
    }

    #[test]
    fn the_highlight_returns_to_the_first_row_on_every_query_change() {
        // frost kept this reset written out at three separate call sites; a
        // query that shrinks the list would otherwise leave the highlight
        // pointing at a workflow the user can no longer see.
        let mut picker = WorkflowPicker::new(
            vec![described("alpha", "", &[]), described("beta", "", &[])],
            OVERLAY,
        );
        picker.select_next();
        assert_eq!(picker.selected(), 1);

        assert!(picker.push_query_text("a"));
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.query(), "a");

        picker.select_next();
        assert!(picker.backspace());
        assert_eq!(picker.selected(), 0);
        assert!(picker.query().is_empty());
        assert!(!picker.backspace(), "an empty query has nothing to delete");
    }

    #[test]
    fn an_unchanged_normalized_query_resets_without_rebuilding() {
        // forge writes a normalized query back into SearchEntry, which emits
        // its change signal a second time. Keep the public setter's established
        // highlight reset, but reuse the already computed result index.
        let mut picker = WorkflowPicker::new(
            vec![described("alpha", "", &[]), described("beta", "", &[])],
            OVERLAY,
        );
        picker.select_next();
        assert_eq!(picker.selected(), 1);
        let cached = picker.current.visible.clone();

        picker.set_query("\n\t");
        assert!(picker.query().is_empty());
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.current.visible, cached);
        assert_eq!(
            picker
                .selected_workflow()
                .map(|workflow| workflow.name.as_str()),
            Some("alpha")
        );
    }

    #[test]
    fn all_read_paths_share_the_cached_filtered_order() {
        let entries = (0..1_024)
            .map(|index| described(&format!("workflow-{index:04}"), "deploy service", &[]))
            .collect();
        let mut picker = WorkflowPicker::new(entries, OVERLAY);
        picker.set_query("deploy");

        let cached = picker.current.visible.clone();
        assert_eq!(cached.len(), OVERLAY.max_results());
        assert_eq!(picker.filtered().len(), cached.len());
        assert_eq!(
            picker
                .selected_workflow()
                .map(|workflow| workflow.name.as_str()),
            Some("workflow-0000")
        );
        assert_eq!(
            picker
                .workflow_at_filtered(14)
                .map(|workflow| workflow.name.as_str()),
            Some("workflow-0014")
        );
        picker.select_next();
        picker.select_prev();
        assert_eq!(picker.current.visible, cached);
    }

    #[test]
    fn typed_text_is_filtered_to_printable_characters() {
        let mut picker = WorkflowPicker::new(vec![described("alpha", "", &[])], OVERLAY);
        assert!(!picker.push_query_text("\r\n\u{1b}"));
        assert!(picker.query().is_empty());
        assert!(picker.push_query_text("al\tpha"));
        assert_eq!(picker.query(), "alpha");

        picker.set_query("be\nta\u{1b}");
        assert_eq!(
            picker.query(),
            "beta",
            "widget/paste input must cross the same one-line boundary"
        );
    }

    #[test]
    fn oversized_pastes_keep_only_the_bounded_printable_prefix() {
        let mut picker = WorkflowPicker::new(Vec::new(), OVERLAY);
        let prefix = "a".repeat(MAX_PICKER_QUERY_BYTES - 2);
        let paste = format!("{prefix}\t界b{}", "c".repeat(1024 * 1024));
        picker.set_query(paste.clone());
        assert_eq!(picker.query(), prefix);
        assert!(picker.current.query.capacity() <= MAX_PICKER_QUERY_BYTES);

        picker.set_query("");
        assert!(picker.push_query_text(&paste));
        assert_eq!(picker.query(), prefix);
        assert!(!picker.push_query_text("\n界x"));
        assert!(picker.push_query_text("\né"));
        assert_eq!(picker.query(), format!("{prefix}é"));
    }

    #[test]
    fn a_query_is_bounded_and_stays_valid_utf8() {
        let mut picker = WorkflowPicker::new(vec![described("alpha", "", &[])], OVERLAY);
        picker.set_query("界".repeat(MAX_PICKER_QUERY_BYTES));
        assert!(picker.query().len() <= MAX_PICKER_QUERY_BYTES);
        assert!(picker.query().chars().all(|ch| ch == '界'));

        picker.set_query("x".repeat(MAX_PICKER_QUERY_BYTES));
        let full = picker.query().to_string();
        assert!(
            !picker.push_query_text("more"),
            "a push truncated back to the same bounded query is not a change"
        );
        assert_eq!(picker.query(), full);
    }

    #[test]
    fn selection_wraps_and_click_indices_resolve() {
        let mut picker = WorkflowPicker::new(
            vec![described("one", "", &[]), described("two", "", &[])],
            OVERLAY,
        );
        picker.select_prev();
        assert_eq!(picker.selected(), 1);
        assert_eq!(
            picker.workflow_at_filtered(1).map(|w| w.name.as_str()),
            Some("two")
        );
        picker.select_next();
        assert_eq!(picker.selected(), 0);
        assert!(picker.workflow_at_filtered(2).is_none());

        assert!(picker.select(1));
        assert_eq!(picker.selected(), 1);
        // A click on a row that has just been filtered away must not select a
        // different workflow instead.
        assert!(!picker.select(9));
        assert_eq!(picker.selected(), 1);
    }

    #[test]
    fn an_empty_library_navigates_without_panicking() {
        let mut picker = WorkflowPicker::new(Vec::new(), OVERLAY);
        assert!(picker.is_empty());
        picker.select_next();
        picker.select_prev();
        assert_eq!(picker.selected(), 0);
        assert!(picker.selected_workflow().is_none());
    }
}
