//! Bounded, read-only comparison of two retained command-output snapshots.
//!
//! Hosts own command identities, capture availability, and native presentation.
//! A missing snapshot must not be supplied as an empty string. The comparison
//! never reads a terminal, runs a command, or changes a persisted history format.

/// Maximum UTF-8 source bytes examined from either snapshot.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
/// Maximum physical lines examined from either snapshot.
pub const MAX_INPUT_LINES: usize = 4096;
/// Maximum logical cells for dense alignment, comparisons for Myers search,
/// or mask and LCS word operations for checkpointed alignment.
pub const MAX_ALIGNMENT_CELLS: usize = 1024 * 1024;
/// Maximum insertions plus deletions tried when the full matrix would be too large.
const MAX_SPARSE_EDITS: usize = 128;
/// Maximum bytes in the rendered comparison, including its limitation notice.
pub const MAX_RENDER_BYTES: usize = 512 * 1024;

const RENDER_LIMIT_NOTICE: &str =
    "\n[Comparison display clipped; counts describe the bounded input, not only the lines shown.]\n";

/// Already-captured, plain terminal output. An empty *available* capture is valid.
#[derive(Clone, Copy, Debug)]
pub struct OutputSnapshot<'a> {
    pub text: &'a str,
    /// The host knows that part of this command's output was not retained.
    pub truncated: bool,
}

/// An owned report that remains stable while the originating terminal changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputComparison {
    pub text: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub unchanged_lines: usize,
    pub before_limited: bool,
    pub after_limited: bool,
    pub alignment_limited: bool,
    pub rendering_limited: bool,
}

impl OutputComparison {
    /// False whenever capture, input, alignment, or display limits apply.
    pub fn is_complete(&self) -> bool {
        !self.before_limited
            && !self.after_limited
            && !self.alignment_limited
            && !self.rendering_limited
    }

    /// Compact native-dialog heading. Never claims equality of missing output.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "+{} added / -{} removed / {} unchanged lines",
            self.added_lines, self.removed_lines, self.unchanged_lines
        );
        if self.before_limited || self.after_limited {
            summary.push_str("; partial captured output");
        }
        if self.alignment_limited {
            summary.push_str("; coarse alignment");
        }
        if self.rendering_limited {
            summary.push_str("; display clipped");
        }
        summary
    }
}

struct BoundedLines<'a> {
    lines: Vec<&'a str>,
    limited: bool,
}

fn bounded_lines(snapshot: OutputSnapshot<'_>) -> BoundedLines<'_> {
    let mut end = snapshot.text.len().min(MAX_INPUT_BYTES);
    while !snapshot.text.is_char_boundary(end) {
        end -= 1;
    }
    let mut remaining = snapshot.text[..end].split_inclusive('\n');
    let lines = remaining.by_ref().take(MAX_INPUT_LINES).collect();
    BoundedLines {
        lines,
        limited: snapshot.truncated || end < snapshot.text.len() || remaining.next().is_some(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    Same,
    Removed,
    Added,
}

// The sparse search can never match more than one bounded input.
const _: () = assert!(MAX_INPUT_LINES <= u16::MAX as usize);
const SPARSE_WIDTH: usize = MAX_SPARSE_EDITS + 1;

/// Search for a short exact edit script (Myers). A frontier entry (removed,
/// added) stores the most matching lines reached on that diagonal. Starting
/// at the end lets us reconstruct in display order.
fn sparse_distance(old: &[&str], new: &[&str], matches: &mut [u16]) -> Option<(usize, usize)> {
    let mut budget = MAX_ALIGNMENT_CELLS;
    for distance in 0..=MAX_SPARSE_EDITS {
        for removed in 0..=distance {
            let added = distance - removed;
            let cell = removed * SPARSE_WIDTH + added;
            let mut same = 0;
            if removed > 0 {
                same = usize::from(matches[cell - SPARSE_WIDTH]);
            }
            if added > 0 {
                same = same.max(usize::from(matches[cell - 1]));
            }
            while removed + same < old.len() && added + same < new.len() {
                if budget == 0 {
                    return None;
                }
                budget -= 1;
                if old[old.len() - 1 - removed - same] != new[new.len() - 1 - added - same] {
                    break;
                }
                same += 1;
            }
            matches[cell] = same as u16;
            if removed + same == old.len() && added + same == new.len() {
                return Some((removed, added));
            }
        }
    }
    None
}

/// Append only a complete shortest path. On exhaustion the caller can safely
/// fall back to a single coarse replacement without undoing partial edits.
fn align_sparse(old: &[&str], new: &[&str], edits: &mut Vec<Kind>) -> bool {
    if old.len().abs_diff(new.len()) > MAX_SPARSE_EDITS {
        return false;
    }
    let mut matches = vec![0u16; SPARSE_WIDTH * SPARSE_WIDTH];
    let Some((mut removed, mut added)) = sparse_distance(old, new, &mut matches) else {
        return false;
    };
    while removed + added > 0 {
        let cell = removed * SPARSE_WIDTH + added;
        // Prefer deletions on ties, as in the dense alignment.
        let delete =
            added == 0 || (removed > 0 && matches[cell - SPARSE_WIDTH] >= matches[cell - 1]);
        let previous_cell = if delete {
            cell - SPARSE_WIDTH
        } else {
            cell - 1
        };
        let same = usize::from(matches[cell] - matches[previous_cell]);
        edits.extend(std::iter::repeat_n(Kind::Same, same));
        if delete {
            edits.push(Kind::Removed);
            removed -= 1;
        } else {
            edits.push(Kind::Added);
            added -= 1;
        }
    }
    // The zero-edit frontier holds the initial run matched from the end.
    edits.extend(std::iter::repeat_n(Kind::Same, usize::from(matches[0])));
    true
}

// Hunt–Szymanski LCS handles logs with many edits but few equal line pairs.
// Index later positions as descending lists in one flat array. Count pairs
// before building any paths so repeated lines cannot cause quadratic work.
const MAX_MATCH_PAIRS: usize = 16 * 1024;
const _: () = assert!(MAX_MATCH_PAIRS <= u16::MAX as usize);

fn align_pairs(old: &[&str], new: &[&str], edits: &mut Vec<Kind>) -> bool {
    const NONE: u16 = u16::MAX;
    let mut lists = std::collections::HashMap::with_capacity(new.len());
    let mut prev = Vec::with_capacity(new.len());
    for (j, &line) in new.iter().enumerate() {
        let (head, count) = lists.entry(line).or_insert((NONE, 0u16));
        prev.push(*head);
        *head = j as u16;
        *count += 1;
    }
    let mut starts = Vec::with_capacity(old.len());
    let mut pairs = 0;
    for line in old {
        let (head, count) = lists.get(line).copied().unwrap_or((NONE, 0));
        pairs += usize::from(count);
        starts.push(head);
    }
    drop(lists);

    // When only the log messages change, all old lines that occur at all
    // in the new log may still occur in order. Matching every such line
    // reaches an upper bound on the LCS, regardless of duplicate counts.
    // Discard the trial path if even one of them cannot be placed.
    let prefix = edits.len();
    let mut j = 0;
    let ordered = starts.iter().zip(old).all(|(&head, &line)| {
        if head == NONE {
            edits.push(Kind::Removed);
            return true;
        }
        let Some(skip) = new[j..].iter().position(|&other| other == line) else {
            return false;
        };
        edits.extend(std::iter::repeat_n(Kind::Added, skip));
        edits.push(Kind::Same);
        j += skip + 1;
        true
    });
    if ordered {
        edits.extend(std::iter::repeat_n(Kind::Added, new.len() - j));
        return true;
    }
    edits.truncate(prefix);
    if pairs > MAX_MATCH_PAIRS {
        return false;
    }

    // tails[k] points at the smallest later index ending a subsequence of
    // length k + 1. Descending positions prevent reusing an earlier line.
    struct Link {
        old: u16,
        new: u16,
        parent: u16,
    }
    let mut links: Vec<Link> = Vec::with_capacity(pairs);
    let mut tails: Vec<u16> = Vec::with_capacity(old.len().min(new.len()).min(pairs));
    for (i, mut j) in starts.into_iter().enumerate() {
        while j != NONE {
            let k = tails.partition_point(|&id| links[id as usize].new < j);
            let id = links.len() as u16;
            links.push(Link {
                old: i as u16,
                new: j,
                parent: if k == 0 { NONE } else { tails[k - 1] },
            });
            if k == tails.len() {
                tails.push(id);
            } else {
                tails[k] = id;
            }
            j = prev[j as usize];
        }
    }

    // Walk the longest path backwards. Reverse only this middle and emit
    // deletions before insertions in the final display order.
    let start = edits.len();
    let (mut i, mut j) = (old.len(), new.len());
    let mut id = tails.last().copied().unwrap_or(NONE);
    while id != NONE {
        let link = &links[id as usize];
        edits.extend(std::iter::repeat_n(Kind::Added, j - link.new as usize - 1));
        edits.extend(std::iter::repeat_n(
            Kind::Removed,
            i - link.old as usize - 1,
        ));
        edits.push(Kind::Same);
        (i, j) = (link.old as usize, link.new as usize);
        id = link.parent;
    }
    edits.extend(std::iter::repeat_n(Kind::Added, j));
    edits.extend(std::iter::repeat_n(Kind::Removed, i));
    edits[start..].reverse();
    true
}

/// Bit-parallel suffix LCS. In column j, bit k records whether including
/// old[old.len() - 1 - k] increases the LCS with new[j..] by one. At a
/// mismatch that means inserting is strictly better than deleting. A clear
/// bit preserves the existing deletion-first tie break.
fn align_dense(old: &[&str], new: &[&str], edits: &mut Vec<Kind>) {
    let words = old.len().div_ceil(64);
    let mut bits = vec![0u64; (new.len() + 1) * words];

    // Build exact line-match masks in the first column for each line.
    // Processing columns right to left consumes every duplicate before
    // overwriting its mask. For less than a word of old lines, a table
    // of distinct new lines can cost more than the original LCS matrix.
    // Also skip hashing when only a few new columns will use the index.
    let mut first = std::collections::HashMap::new();
    if old.len() >= 64 && new.len() >= 32 {
        for (j, &line) in new.iter().enumerate() {
            first.entry(line).or_insert(j);
        }
        for (k, line) in old.iter().rev().enumerate() {
            if let Some(&j) = first.get(line) {
                bits[j * words + k / 64] |= 1 << (k % 64);
            }
        }
    }
    for (j, &line) in new.iter().enumerate().rev() {
        let column = j * words;
        let mask = if first.is_empty() {
            for (k, &other) in old.iter().rev().enumerate() {
                bits[column + k / 64] |= u64::from(line == other) << (k % 64);
            }
            column
        } else {
            first[line] * words
        };
        update_column(&mut bits, column, mask, words);
    }
    let i = trace_columns(old, new, &bits, words, 0, edits);
    edits.extend(std::iter::repeat_n(Kind::Removed, old.len() - i));
}

// The match mask may occupy the destination column itself.
fn update_column(bits: &mut [u64], column: usize, mask: usize, words: usize) {
    // Allison-Dix recurrence for all 64 positions in a word. Subtracting
    // (previous << 1 | 1) selects the first possible match after each
    // previous increase. Carry both the shift and subtraction across words.
    let mut shift = 1;
    let mut borrow = false;
    for w in 0..words {
        let previous = bits[column + words + w];
        let x = previous | bits[mask + w];
        let y = (previous << 1) | shift;
        shift = previous >> 63;
        let (diff, b1) = x.overflowing_sub(y);
        let (diff, b2) = diff.overflowing_sub(u64::from(borrow));
        borrow = b1 || b2;
        bits[column + w] = x & !diff;
    }
}

// Stop at the right edge of a strip. Deletions there depend on the first
// column of the next strip, so carry the old-line index into the next call.
fn trace_columns(
    old: &[&str],
    new: &[&str],
    bits: &[u64],
    words: usize,
    mut i: usize,
    edits: &mut Vec<Kind>,
) -> usize {
    let mut j = 0;
    while i < old.len() && j < new.len() {
        let k = old.len() - 1 - i;
        if old[i] == new[j] {
            edits.push(Kind::Same);
            i += 1;
            j += 1;
        } else if bits[j * words + k / 64] & (1 << (k % 64)) != 0 {
            edits.push(Kind::Added);
            j += 1;
        } else {
            edits.push(Kind::Removed);
            i += 1;
        }
    }

    edits.extend(std::iter::repeat_n(Kind::Added, new.len() - j));
    i
}

// Repeated log lines can exhaust both sparse searches. Keep a suffix LCS
// checkpoint every 64 columns, then replay each strip in display order.
// This bounds the trace to 65 working columns and at most 64 checkpoints.
fn align_repeated(old: &[&str], new: &[&str], edits: &mut Vec<Kind>) -> bool {
    const STRIP: usize = 64;
    const NONE: u16 = u16::MAX;
    let words = old.len().div_ceil(64);
    // Two passes, each with at most one mask word and one LCS update per
    // 64 old lines. Check the work limit before appending any edits.
    if 4 * words * new.len() > MAX_ALIGNMENT_CELLS {
        return false;
    }

    // Store only nonzero mask words. A line repeated 4096 times needs
    // 64 entries, and all lists together have at most old.len() entries.
    struct Mask {
        word: u16,
        bits: u64,
        next: u16,
    }
    let mut masks: Vec<Mask> = Vec::with_capacity(old.len());
    let mut heads = std::collections::HashMap::new();
    for (k, &line) in old.iter().rev().enumerate() {
        let (head, _) = heads.entry(line).or_insert((NONE, NONE));
        let word = (k / 64) as u16;
        if *head == NONE || masks[*head as usize].word != word {
            masks.push(Mask {
                word,
                bits: 0,
                next: *head,
            });
            *head = (masks.len() - 1) as u16;
        }
        masks[*head as usize].bits |= 1 << (k % 64);
    }
    // Duplicates in one strip can share a single expanded mask. Keep it
    // in the leftmost occurrence's column. Right-to-left evaluation only
    // overwrites that column once all other occurrences have used it.
    struct Column {
        head: u16,
        slot: u16,
    }
    let columns: Vec<_> = new
        .iter()
        .enumerate()
        .map(|(j, line)| {
            let Some((head, first)) = heads.get_mut(line) else {
                return Column {
                    head: NONE,
                    slot: 0,
                };
            };
            if usize::from(*first) / STRIP != j / STRIP {
                *first = j as u16;
            }
            Column {
                head: *head,
                slot: *first % STRIP as u16,
            }
        })
        .collect();
    drop(heads);

    let mut bits = vec![0u64; (STRIP + 1) * words];
    let mut checkpoints = vec![0u64; new.len().div_ceil(STRIP) * words];
    let fill = |bits: &mut [u64], strip: &[Column], right: &[u64]| {
        let words = right.len();
        let end = strip.len() * words;
        bits[end..end + words].copy_from_slice(right);
        for (j, column) in strip.iter().enumerate() {
            if column.head != NONE && j == usize::from(column.slot) {
                let mask = &mut bits[j * words..(j + 1) * words];
                mask.fill(0);
                let mut id = column.head;
                while let Some(entry) = masks.get(id as usize) {
                    if let Some(word) = mask.get_mut(entry.word as usize) {
                        *word = entry.bits;
                    }
                    id = entry.next;
                }
            }
        }
        for (j, column) in strip.iter().enumerate().rev() {
            let dest = j * words;
            if column.head == NONE {
                // An unmatched later line cannot change any LCS length.
                bits.copy_within(dest + words..dest + 2 * words, dest);
            } else {
                update_column(bits, dest, usize::from(column.slot) * words, words);
            }
        }
    };

    // The final strip has an empty suffix. Earlier strips inherit the
    // first column of the strip immediately to their right.
    for (index, strip) in columns.chunks(STRIP).enumerate().skip(1).rev() {
        let right = index * words;
        fill(&mut bits, strip, &checkpoints[right..right + words]);
        checkpoints[right - words..right].copy_from_slice(&bits[..words]);
    }
    let mut i = 0;
    for (index, strip) in columns.chunks(STRIP).enumerate() {
        let start = index * STRIP;
        if i == old.len() {
            edits.extend(std::iter::repeat_n(Kind::Added, new.len() - start));
            return true;
        }
        // The trace only moves forward through old. Consumed lines
        // occupy the high words, and carries move from low to high, so
        // those words cannot affect any future decision.
        let active = (old.len() - i).div_ceil(64);
        let right = index * words;
        fill(&mut bits, strip, &checkpoints[right..right + active]);
        i = trace_columns(
            old,
            &new[start..start + strip.len()],
            &bits,
            active,
            i,
            edits,
        );
    }
    edits.extend(std::iter::repeat_n(Kind::Removed, old.len() - i));
    true
}

fn align(before: &[&str], after: &[&str]) -> (Vec<Kind>, bool) {
    let common = before.len().min(after.len());
    let mut prefix = 0;
    while prefix < common && before[prefix] == after[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < common - prefix
        && before[before.len() - 1 - suffix] == after[after.len() - 1 - suffix]
    {
        suffix += 1;
    }
    // A shared line occupies only one entry in the edit script.
    let mut edits = Vec::with_capacity(before.len() + after.len() - prefix - suffix);
    edits.resize(prefix, Kind::Same);
    let old = &before[prefix..before.len() - suffix];
    let new = &after[prefix..after.len() - suffix];
    let mut alignment_limited = false;

    if old.is_empty() {
        edits.extend(std::iter::repeat_n(Kind::Added, new.len()));
    } else if new.is_empty() {
        edits.extend(std::iter::repeat_n(Kind::Removed, old.len()));
    } else if (old.len() + 1) * (new.len() + 1) <= MAX_ALIGNMENT_CELLS {
        align_dense(old, new, &mut edits);
    } else if !align_sparse(old, new, &mut edits)
        && !align_pairs(old, new, &mut edits)
        && !align_repeated(old, new, &mut edits)
    {
        // Preserve every bounded line, with an explicit non-minimal alignment
        // notice. Common prefix/suffix still provide useful surrounding context.
        alignment_limited = true;
        edits.extend(std::iter::repeat_n(Kind::Removed, old.len()));
        edits.extend(std::iter::repeat_n(Kind::Added, new.len()));
    }
    edits.extend(std::iter::repeat_n(Kind::Same, suffix));
    (edits, alignment_limited)
}

// Each edit consumes the next line of one or both inputs. Only store the
// operation (at most 8192 bytes), without a second set of string references.
fn edit_lines<'a>(
    edits: &'a [Kind],
    before: &'a [&'a str],
    after: &'a [&'a str],
) -> impl Iterator<Item = (Kind, &'a str)> + 'a {
    let (mut i, mut j) = (0, 0);
    edits.iter().map(move |&kind| {
        let line = if kind == Kind::Added {
            after[j]
        } else {
            before[i]
        };
        i += usize::from(kind != Kind::Added);
        j += usize::from(kind != Kind::Removed);
        (kind, line)
    })
}

struct ReportWriter {
    text: String,
    clipped: bool,
}

impl ReportWriter {
    fn new(raw_bytes: usize) -> Self {
        // Include room for the headings and an optional final-line notice.
        let capacity = (raw_bytes + 256).min(MAX_RENDER_BYTES);
        Self {
            text: String::with_capacity(capacity),
            clipped: false,
        }
    }

    // Use the full budget until the report actually overflows. Geometric
    // growth stays bounded even when control escapes expand a small input.
    fn take_budget(&mut self, bytes: usize) -> usize {
        let remaining = MAX_RENDER_BYTES - self.text.len();
        self.clipped = bytes > remaining;
        let count = bytes.min(remaining);
        let needed = self.text.len() + count;
        if needed > self.text.capacity() {
            let capacity = (2 * self.text.capacity()).max(needed).min(MAX_RENDER_BYTES);
            self.text.reserve_exact(capacity - self.text.len());
        }
        count
    }

    fn push(&mut self, text: &str) {
        if self.clipped {
            return;
        }
        let mut end = self.take_budget(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&text[..end]);
    }

    fn line(&mut self, kind: Kind, line: &str) {
        self.push(match kind {
            Kind::Same => " ",
            Kind::Removed => "-",
            Kind::Added => "+",
        });
        if self.clipped {
            return;
        }
        let contents = line.strip_suffix('\n').unwrap_or(line);
        // Copy ordinary UTF-8 runs together, keeping escaping and the
        // display cap at the same boundary as individual control characters.
        // Printable ASCII except backslash can be copied without decoding.
        // The first other byte always begins a UTF-8 scalar.
        let printable = |b: u8| (b' '..=b'~').contains(&b) && b != b'\\';
        let (blocks, _) = contents.as_bytes().as_chunks::<16>();
        let blocks = blocks
            .iter()
            .take_while(|block| block.iter().fold(true, |ok, &b| ok & printable(b)))
            .count();
        let prefix = blocks * 16;
        let plain = contents.as_bytes()[prefix..]
            .iter()
            .position(|&b| !printable(b))
            .map_or(contents.len(), |n| prefix + n);
        let mut start = 0;
        for (index, character) in contents[plain..].char_indices() {
            let offset = plain + index;
            if character == '\\'
                || character.is_control()
                || (!character.is_ascii()
                    && crate::review_input::is_terminal_visual_spoofing_character(character))
            {
                if start != offset {
                    self.push(&contents[start..offset]);
                    if self.clipped {
                        return;
                    }
                }
                start = offset + character.len_utf8();
                // escape_default only produces ASCII, so each escaped
                // character takes exactly one byte of display budget.
                let escape = character.escape_default();
                let count = self.take_budget(escape.len());
                self.text.extend(escape.take(count));
                if self.clipped {
                    return;
                }
            }
        }
        self.push(&contents[start..]);
        self.push("\n");
        if !line.ends_with('\n') {
            self.push("\\ No newline at end of compared text\n");
        }
    }

    fn finish(mut self) -> (String, bool) {
        if self.clipped {
            // Only a clipped report needs space for the notice. Keep the
            // longest prefix ending on a UTF-8 boundary.
            let mut end = MAX_RENDER_BYTES - RENDER_LIMIT_NOTICE.len();
            while !self.text.is_char_boundary(end) {
                end -= 1;
            }
            self.text.truncate(end);
            self.text.reserve_exact(RENDER_LIMIT_NOTICE.len());
            self.text.push_str(RENDER_LIMIT_NOTICE);
        }
        (self.text, self.clipped)
    }
}

/// Compare two available snapshots, earlier first. Exact line endings matter:
/// CR is shown as an escape and a missing final newline is explicitly marked.
///
/// The common prefix/suffix is found in linear time. The middle is aligned by
/// LCS within a fixed cell budget. Larger middles get a bounded shortest-edit
/// search, then an exact search over a bounded number of matching line
/// pairs. Highly repetitive output uses a bounded, checkpointed bit-parallel
/// search before falling back to marked coarse edits.
/// All limits apply before expensive alignment or expanded display allocation.
pub fn compare(before: OutputSnapshot<'_>, after: OutputSnapshot<'_>) -> OutputComparison {
    let before = bounded_lines(before);
    let after = bounded_lines(after);
    let (edits, alignment_limited) = align(&before.lines, &after.lines);
    // Each common line uses one edit instead of two. Compute counts up
    // front so clipping never requires traversing the rest of the script.
    let unchanged_lines = before.lines.len() + after.lines.len() - edits.len();
    let mut report = OutputComparison {
        text: String::new(),
        added_lines: after.lines.len() - unchanged_lines,
        removed_lines: before.lines.len() - unchanged_lines,
        unchanged_lines,
        before_limited: before.limited,
        after_limited: after.limited,
        alignment_limited,
        rendering_limited: false,
    };
    let lines = || edit_lines(&edits, &before.lines, &after.lines);
    let raw_bytes = lines().map(|(_, line)| 1 + line.len()).sum();
    let mut writer = ReportWriter::new(raw_bytes);
    writer.push("--- Earlier retained output\n+++ Later retained output\n");
    if before.limited {
        writer.push("[Earlier output is partial: capture or comparison input limit reached.]\n");
    }
    if after.limited {
        writer.push("[Later output is partial: capture or comparison input limit reached.]\n");
    }
    if alignment_limited {
        writer.push(
            "[Coarse comparison: alignment budget reached; changed-region counts are not a minimal edit distance.]\n",
        );
    }
    writer.push(&format!(
        "@@ -{},{} +{},{} @@\n",
        usize::from(!before.lines.is_empty()),
        before.lines.len(),
        usize::from(!after.lines.is_empty()),
        after.lines.len()
    ));
    for (kind, line) in lines() {
        writer.line(kind, line);
        if writer.clipped {
            break;
        }
    }
    if report.added_lines == 0 && report.removed_lines == 0 {
        writer.push(if before.limited || after.limited {
            "[No differences in the compared text; uncaptured or unexamined output may differ.]\n"
        } else {
            "[The two available output snapshots are identical.]\n"
        });
    }
    (report.text, report.rendering_limited) = writer.finish();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(text: &str) -> OutputSnapshot<'_> {
        OutputSnapshot {
            text,
            truncated: false,
        }
    }

    #[test]
    fn replacement_keeps_unchanged_context() {
        let report = compare(snapshot("start\nold\nend\n"), snapshot("start\nnew\nend\n"));
        assert_eq!(report.added_lines, 1);
        assert_eq!(report.removed_lines, 1);
        assert_eq!(report.unchanged_lines, 2);
        assert!(report.text.contains(" start\n-old\n+new\n end\n"));
        assert!(report.is_complete());
    }

    #[test]
    fn insertion_does_not_shift_every_following_line() {
        let report = compare(snapshot("a\nb\nc\n"), snapshot("a\ninserted\nb\nc\n"));
        assert_eq!((report.added_lines, report.removed_lines), (1, 0));
        assert_eq!(report.unchanged_lines, 3);
        assert!(report.text.contains("+inserted\n b\n"));
    }

    #[test]
    fn dense_insertions_preserve_deletion_first_tie_order() {
        for padding in [1, 31, 32, 63, 64, 65, 127, 128, 129] {
            let first = "first\n".repeat(padding);
            let second = "second\n".repeat(padding);
            let later = format!("{first}a\n{second}b\ny\nx\n");
            let report = compare(snapshot("a\nb\nx\ny\n"), snapshot(&later));
            // Both x and y can extend the LCS. The earlier deletion wins.
            let expected = format!(
                "{} a\n{} b\n-x\n y\n+x\n",
                "+first\n".repeat(padding),
                "+second\n".repeat(padding)
            );
            assert!(report.is_complete());
            assert!(report.text.ends_with(&expected), "padding = {padding}");
        }
    }

    #[test]
    fn dense_repeated_lines_carry_matches_across_words_and_reuse_masks() {
        // Cover the direct and indexed masks, then exercise borrow and shift
        // propagation across adjacent words and a partly filled last word.
        for length in [31, 32, 63, 64, 65, 127, 128, 129, 257, 1023] {
            let body = "界\n".repeat(length - 3);
            let before = format!("old\n{body}x\ny\n");
            let after = format!("new\n{body}y\nx\n");
            let report = compare(snapshot(&before), snapshot(&after));
            assert!(report.is_complete());
            assert_eq!(report.unchanged_lines, length - 2);
            let expected = format!("-old\n+new\n{}-x\n y\n+x\n", " 界\n".repeat(length - 3));
            assert!(report.text.ends_with(&expected), "length = {length}");
        }
    }

    #[test]
    fn empty_available_captures_and_blank_lines_are_distinct() {
        let empty = compare(snapshot(""), snapshot(""));
        assert_eq!(empty.unchanged_lines, 0);
        assert!(empty.text.contains("identical"));
        assert!(empty.text.contains("@@ -0,0 +0,0 @@"));
        let blank = compare(snapshot(""), snapshot("\n"));
        assert_eq!((blank.added_lines, blank.removed_lines), (1, 0));
        let removed = compare(snapshot("\n"), snapshot(""));
        assert_eq!((removed.added_lines, removed.removed_lines), (0, 1));
    }

    #[test]
    fn final_newline_and_crlf_differences_are_visible() {
        let report = compare(snapshot("same"), snapshot("same\n"));
        assert_eq!((report.added_lines, report.removed_lines), (1, 1));
        assert!(report
            .text
            .contains("\\ No newline at end of compared text"));
        let crlf = compare(snapshot("line\r\n"), snapshot("line\n"));
        assert_eq!((crlf.added_lines, crlf.removed_lines), (1, 1));
        assert!(crlf.text.contains("-line\\r\n+line\n"));
    }

    #[test]
    fn unicode_is_readable_and_controls_cannot_spoof_diff_markers() {
        let report = compare(
            snapshot("\u{1b}[2J\u{202e}你好\t\u{fff9}\n"),
            snapshot("世界\n"),
        );
        assert!(!report.text.contains('\u{1b}'));
        assert!(!report.text.contains('\u{202e}'));
        assert!(!report.text.contains('\u{fff9}'));
        assert!(report.text.contains("你好\\t"));
        assert!(report.text.contains("+世界"));
        assert!(report.text.contains("\\u{202e}"));
    }

    #[test]
    fn upstream_truncation_does_not_claim_full_equality() {
        let report = compare(
            OutputSnapshot {
                text: "same\n",
                truncated: true,
            },
            snapshot("same\n"),
        );
        assert!(!report.is_complete());
        assert!(report.before_limited);
        assert!(!report.after_limited);
        assert!(report.summary().contains("partial"));
        assert!(!report.text.contains("are identical"));
        assert!(report.text.contains("may differ"));
    }

    #[test]
    fn literal_escape_sequences_remain_distinct_from_controls() {
        let report = compare(snapshot("\t\u{202e}\n"), snapshot("\\t\\u{202e}\n"));
        assert!(report.text.contains("-\\t\\u{202e}\n"));
        assert!(report.text.contains("+\\\\t\\\\u{202e}\n"));
        assert_eq!((report.added_lines, report.removed_lines), (1, 1));
    }

    #[test]
    fn byte_limit_is_utf8_safe_and_limit_flags_are_independent() {
        let long = format!("{}界tail", "a".repeat(MAX_INPUT_BYTES - 1));
        let report = compare(snapshot(""), snapshot(&long));
        assert!(!report.before_limited);
        assert!(report.after_limited);
        assert!(!report.text.contains('界'));
        assert!(!report.text.contains('�'));
        assert!(report.text.len() <= MAX_RENDER_BYTES);
    }

    #[test]
    fn physical_line_limit_cannot_be_evaded_with_tiny_lines() {
        let long = "x\n".repeat(MAX_INPUT_LINES + 1);
        let report = compare(snapshot(&long), snapshot(&long));
        assert_eq!(report.unchanged_lines, MAX_INPUT_LINES);
        assert!(report.before_limited && report.after_limited);
        assert!(!report.alignment_limited);
        assert!(!report.text.contains("are identical"));
    }

    #[test]
    fn distant_edits_in_a_full_terminal_capture_retain_context() {
        let body = "编译成功\n".repeat(MAX_INPUT_LINES - 3);
        let before = format!("old\n{body}end\n");
        let after = format!("new\ninserted\n{body}finish\n");
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(report.is_complete());
        assert_eq!((report.added_lines, report.removed_lines), (3, 2));
        assert_eq!(report.unchanged_lines, MAX_INPUT_LINES - 3);
        assert!(report.text.contains("-old\n+new\n+inserted\n 编译成功\n"));
        assert!(report.text.ends_with("-end\n+finish\n"));
    }

    #[test]
    fn sparse_search_honours_the_edit_limit_without_leaking_partial_results() {
        let old = vec!["old\n"; MAX_SPARSE_EDITS / 2];
        for extra in [0, 1] {
            let new = vec!["new\n"; MAX_SPARSE_EDITS / 2 + extra];
            let mut edits = vec![Kind::Same];
            assert_eq!(align_sparse(&old, &new, &mut edits), extra == 0);
            assert_eq!(
                edits.len(),
                if extra == 0 { MAX_SPARSE_EDITS + 1 } else { 1 }
            );
        }
    }

    #[test]
    fn large_input_algorithms_match_dense_lcs_and_reconstruct_both_inputs() {
        // All binary sequences through length five, including repeated,
        // shifted and reordered lines. Optimal scripts need not be unique.
        let inputs: Vec<Vec<_>> = (1..64u32)
            .map(|n| {
                (0..n.ilog2())
                    .map(|bit| if n & (1 << bit) == 0 { "a" } else { "b" })
                    .collect()
            })
            .collect();
        for old in &inputs {
            for new in &inputs {
                let (dense, _) = align(old, new);
                for search in [align_sparse, align_pairs, align_repeated] {
                    let mut sparse = Vec::new();
                    assert!(search(old, new, &mut sparse));
                    let matches = |edits: &[Kind]| {
                        edits
                            .iter()
                            .filter(|kind| matches!(kind, Kind::Same))
                            .count()
                    };
                    assert_eq!(matches(&sparse), matches(&dense));
                    for (source, omitted) in [(old, Kind::Added), (new, Kind::Removed)] {
                        let recovered: Vec<_> = edit_lines(&sparse, old, new)
                            .filter_map(|(kind, line)| (kind != omitted).then_some(line))
                            .collect();
                        assert_eq!(&recovered, source);
                    }
                }
            }
        }
    }

    #[test]
    fn pair_limit_is_inclusive_and_failure_preserves_prefix() {
        // More old copies than new ones prevent the linear shortcut.
        let mut old = vec!["x"; 256];
        let new = vec!["x"; MAX_MATCH_PAIRS / old.len()];
        let mut edits = vec![Kind::Added];
        assert!(align_pairs(&old, &new, &mut edits));
        assert!(edits[0] == Kind::Added);
        assert_eq!(edits.len(), old.len() + 1);
        assert_eq!(
            edits.iter().filter(|e| **e == Kind::Same).count(),
            new.len()
        );
        let prefix = edits.clone();
        old.push("x");
        assert!(!align_pairs(&old, &new, &mut edits));
        assert!(edits == prefix);
    }

    #[test]
    fn disjoint_large_middles_have_a_known_exact_edit_count() {
        let before = format!("start\n{}end\n", "old\n".repeat(1024));
        let after = format!("start\n{}end\n", "new\n".repeat(1024));
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(report.is_complete());
        assert_eq!((report.added_lines, report.removed_lines), (1024, 1024));
        assert_eq!(report.unchanged_lines, 2);
        assert!(!report.text.contains("Coarse comparison"));
    }

    #[test]
    fn widespread_changes_keep_unchanged_log_lines() {
        let mut before = String::new();
        let mut after = String::new();
        for i in 0..MAX_INPUT_LINES {
            let line = format!("step {i} passed\n");
            before.push_str(&line);
            if i % 3 == 0 {
                after.push_str(&format!("step {i} failed\n"));
            } else {
                after.push_str(&line);
            }
        }
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(report.is_complete());
        assert_eq!((report.added_lines, report.removed_lines), (1366, 1366));
        assert_eq!(report.unchanged_lines, 2730);
        assert!(report
            .text
            .contains(" step 1 passed\n step 2 passed\n-step 3 passed\n+step 3 failed\n"));
        assert!(report
            .text
            .ends_with("-step 4095 passed\n+step 4095 failed\n"));
    }

    #[test]
    fn repetitive_large_middle_preserves_the_moved_run() {
        let before = format!("start\n{}{}end\n", "old\n".repeat(1024), "x\n".repeat(1024));
        let after = format!("start\n{}{}end\n", "x\n".repeat(1024), "new\n".repeat(1024));
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(report.is_complete());
        assert_eq!((report.added_lines, report.removed_lines), (1024, 1024));
        assert_eq!(report.unchanged_lines, 1026);
        assert!(report.text.contains(&" x\n".repeat(1024)));
        assert!(!report.text.contains("Coarse comparison"));
    }

    #[test]
    fn reordered_repetitions_use_exact_alignment_at_the_full_limit() {
        // Reordering excludes the in-order shortcut. Every pair of runs
        // would exceed the pair budget on its own.
        let run = MAX_INPUT_LINES / 2;
        let a = "甲\n".repeat(run);
        let b = "乙\n".repeat(run);
        let before = format!("{a}{b}");
        let after = format!("{b}{a}");
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(report.is_complete());
        assert_eq!(report.unchanged_lines, run);
        assert_eq!((report.added_lines, report.removed_lines), (run, run));
        assert!(report.text.ends_with(&format!(
            "{}{}{}",
            "-甲\n".repeat(run),
            " 乙\n".repeat(run),
            "+甲\n".repeat(run),
        )));
    }

    #[test]
    fn checkpoints_match_dense_ties_across_partial_words_and_strips() {
        let mut state = 13u32;
        let mut lines = |n| {
            (0..n)
                .map(|_| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    ["abc", "ß", "界", "a", "又"][(state as usize >> 16) % 5]
                })
                .collect::<Vec<_>>()
        };
        for m in [1, 63, 64, 65, 127, 128, 129, 513] {
            let old = lines(m);
            for n in [1, 63, 64, 65, 127, 128, 129, 513] {
                let new = lines(n);
                let mut expected = vec![Kind::Same];
                let mut actual = expected.clone();
                align_dense(&old, &new, &mut expected);
                assert!(align_repeated(&old, &new, &mut actual));
                assert!(actual == expected, "old={m} new={n}");
            }
        }
    }

    #[test]
    fn replay_reuses_masks_after_skipping_whole_unmatched_strips() {
        // Replaying a partial last strip must ignore consumed high words
        // without changing which duplicate wins a tie.
        for pad in [63, 64, 65, 129] {
            let old = ["a", "b", "a", "c"].repeat(130);
            let mut new = ["a", "c", "b"].repeat(53);
            new.extend(std::iter::repeat_n("unmatched", pad));
            new.extend(["c", "b", "b", "a"].repeat(87));
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            align_dense(&old, &new, &mut expected);
            assert!(align_repeated(&old, &new, &mut actual));
            assert!(actual == expected, "pad={pad}");
        }
    }

    #[test]
    fn excessive_checkpoint_work_leaves_the_prefix_untouched() {
        // Exercise the guard directly. Public snapshots stop at 4096 lines.
        let old = vec!["a"; MAX_INPUT_LINES];
        let new = vec!["a"; MAX_INPUT_LINES + 1];
        let mut edits = vec![Kind::Same];
        assert!(!align_repeated(&old, &new, &mut edits));
        assert!(edits == [Kind::Same]);
    }

    #[test]
    fn common_context_avoids_unnecessary_quadratic_alignment() {
        let before = format!(
            "{}old\n{}",
            "prefix\n".repeat(1800),
            "suffix\n".repeat(1800)
        );
        let after = before.replacen("old\n", "new\n", 1);
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(!report.alignment_limited);
        assert_eq!((report.added_lines, report.removed_lines), (1, 1));
        assert_eq!(report.unchanged_lines, 3600);
    }

    #[test]
    fn printable_prefix_preserves_escaping_at_every_ascii_boundary() {
        for ch in (0..=127u8)
            .map(char::from)
            .chain(['界', '\u{2066}', '\u{fff9}', '\u{80}'])
        {
            if ch == '\n' {
                continue;
            }
            let escaped = if ch == '\\'
                || ch.is_control()
                || crate::review_input::is_terminal_visual_spoofing_character(ch)
            {
                ch.escape_default().to_string()
            } else {
                ch.to_string()
            };
            let line = format!(" ~prefix{ch}\\end\n");
            let report = compare(snapshot(""), snapshot(&line));
            assert!(
                report
                    .text
                    .ends_with(&format!("+ ~prefix{escaped}\\\\end\n")),
                "{ch:?}"
            );
        }
    }

    #[test]
    fn complete_reports_can_use_the_entire_display_budget() {
        let earlier = format!("{}\n", "a".repeat(MAX_INPUT_BYTES - 1));
        let fixed = compare(snapshot(&earlier), snapshot("b\n")).text.len() - 1;
        for size in [MAX_RENDER_BYTES - 1, MAX_RENDER_BYTES, MAX_RENDER_BYTES + 1] {
            let later = format!("{}\n", "b".repeat(size - fixed));
            let report = compare(snapshot(&earlier), snapshot(&later));
            assert_eq!(report.text.len(), size.min(MAX_RENDER_BYTES));
            assert!(report.text.capacity() <= MAX_RENDER_BYTES);
            assert_eq!(report.is_complete(), size <= MAX_RENDER_BYTES);
            assert_eq!(report.rendering_limited, size > MAX_RENDER_BYTES);
            assert_eq!(
                report.text.ends_with(RENDER_LIMIT_NOTICE),
                report.rendering_limited
            );
            if report.is_complete() {
                assert!(report.text.ends_with(&later));
            }
        }
    }

    #[test]
    fn printable_blocks_stop_at_every_escape_and_unicode_lane() {
        for pad in 0..48 {
            let plain = "a".repeat(pad);
            let tail = "b".repeat(48 - pad);
            for (value, displayed) in [
                ("\\", "\\\\"),
                ("\t", "\\t"),
                ("\u{7f}", "\\u{7f}"),
                ("\u{202e}", "\\u{202e}"),
                ("中", "中"),
                ("🙂", "🙂"),
            ] {
                let input = format!("{plain}{value}{tail}\n");
                let report = compare(snapshot(""), snapshot(&input));
                assert!(report
                    .text
                    .ends_with(&format!("+{plain}{displayed}{tail}\n")));
            }
        }
    }

    #[test]
    fn clipping_keeps_full_counts_and_bounds_the_retained_buffer() {
        let huge = "\u{1b}".repeat(MAX_INPUT_BYTES / 2);
        let before = format!("{huge}\nold\nsame\n");
        let after = format!("{huge}\nnew\nsame\n");
        let report = compare(snapshot(&before), snapshot(&after));
        assert!(report.rendering_limited);
        assert!(!report.text.contains("new"));
        assert_eq!(
            (
                report.removed_lines,
                report.added_lines,
                report.unchanged_lines
            ),
            (1, 1, 2)
        );
        assert_eq!(report.text.len(), MAX_RENDER_BYTES);
        assert!(report.text.capacity() <= MAX_RENDER_BYTES);
        assert!(report.text.ends_with(RENDER_LIMIT_NOTICE));
    }

    #[test]
    fn clipped_unicode_and_escape_runs_use_the_remaining_bytes_exactly() {
        for (input, expected) in [("a界", "a"), ("a\t", "a\\"), ("\u{2066}", "\\u")] {
            let mut writer = ReportWriter::new(MAX_RENDER_BYTES);
            let pad = MAX_RENDER_BYTES - RENDER_LIMIT_NOTICE.len() - 3;
            writer.push(&"x".repeat(pad));
            writer.line(Kind::Added, input);
            writer.push(&"y".repeat(RENDER_LIMIT_NOTICE.len()));
            let (text, clipped) = writer.finish();
            assert!(clipped);
            assert_eq!(&text[pad..], format!("+{expected}{RENDER_LIMIT_NOTICE}"));
            assert!(text.capacity() <= MAX_RENDER_BYTES);
        }
    }

    #[test]
    fn expanded_controls_cannot_exceed_render_budget() {
        let hostile = "\u{1b}".repeat(MAX_INPUT_BYTES);
        let report = compare(snapshot(""), snapshot(&hostile));
        assert!(report.rendering_limited);
        assert_eq!(report.added_lines, 1);
        assert!(report.text.ends_with(RENDER_LIMIT_NOTICE));
        assert!(report.text.len() <= MAX_RENDER_BYTES);
        assert!(!report.text.contains('\u{1b}'));
    }

    #[test]
    fn exact_alignment_reconstructs_both_sides_for_small_adversarial_inputs() {
        // Exercise duplicate and reordered lines, not only an example that
        // mirrors the alignment implementation. Removing added lines must
        // recover before; removing deleted lines must recover after.
        let inputs = ["", "a\n", "b\n", "a\na\n", "a\nb\n", "b\na\n", "a\nb\na\n"];
        for before in inputs {
            for after in inputs {
                let before_lines = bounded_lines(snapshot(before));
                let after_lines = bounded_lines(snapshot(after));
                let (edits, limited) = align(&before_lines.lines, &after_lines.lines);
                assert!(!limited);
                let edits: Vec<_> =
                    edit_lines(&edits, &before_lines.lines, &after_lines.lines).collect();
                let recovered_before: String = edits
                    .iter()
                    .filter(|(kind, _)| !matches!(kind, Kind::Added))
                    .map(|(_, line)| *line)
                    .collect();
                let recovered_after: String = edits
                    .iter()
                    .filter(|(kind, _)| !matches!(kind, Kind::Removed))
                    .map(|(_, line)| *line)
                    .collect();
                assert_eq!(recovered_before, before);
                assert_eq!(recovered_after, after);
            }
        }
    }
}
