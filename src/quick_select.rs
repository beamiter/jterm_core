//! Copy-only extraction from terminal text. Feed one snapshot in priority
//! order, normally the displayed grid followed by recent completed output.
//! The scanner has no file, network, clipboard or command access. Consumers
//! decide which sources are available, how to filter items and what to copy.
//!
//! The same spelling is emitted once. The first source to supply it owns
//! the result, regardless of what later sources contain.
use std::{collections::HashSet, ops::Range, sync::Arc};

mod copy;
mod endpoint;
mod location;
mod pattern;
mod tokens;
mod trace;
pub use copy::{copy_path, path_components, unique_lines, PathComponents};
pub use endpoint::{PortGroup, SchemeFilter};
pub use location::{
    local_root, matches_endpoints, matches_location, FileReference, PositionGroup, PositionRange,
    SourceSpan,
};
pub use pattern::WildcardPattern;
pub use tokens::{
    explicit_port, grep_location, path_text, position, unsafe_path_text, windows_path, PathText,
    URL_SCHEMES,
};

/// Upper bounds shared by all sources in one frozen snapshot.
pub const MAX_BYTES: usize = 128 * 1024;
pub const MAX_ITEMS: usize = 128;
pub const MAX_VALUE: usize = 2048;

/// An inert candidate. Its value is never a hidden hyperlink destination.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    /// Stable family label used for display and type filters.
    pub kind: &'static str,
    pub value: Arc<str>,
}

impl Candidate {
    /// Lowercase the display label and text together. Offsets into the key
    /// must never be used to slice the original value (for example, İ).
    pub fn search_key(&self) -> String {
        let mut search = String::with_capacity(self.kind.len() + 1 + self.value.len());
        search.push_str(self.kind);
        search.push(' ');
        search.push_str(&self.value);
        if search.is_ascii() {
            search.make_ascii_lowercase();
            search
        } else {
            search.to_lowercase()
        }
    }
}

/// One logical line. Counting bytes while reading the cells also bounds
/// memory when a wrapped row contains thousands of multi-scalar clusters.
pub struct GridLine {
    text: String,
    truncated: bool,
    remaining: usize,
}

impl GridLine {
    /// Stop reading the logical line on `None`. A prefix cannot be used.
    pub fn push(&mut self, text: &str) -> Option<()> {
        let Some(left) = self.remaining.checked_sub(text.len()) else {
            self.remaining = 0;
            self.truncated = true;
            return None;
        };
        self.remaining = left;
        self.text.push_str(text);
        Some(())
    }
}

/// Capture state for a single invocation of Quick Select.
pub struct Scanner {
    seen: HashSet<Arc<str>>,
    remaining: usize,
    limited: bool,
}

impl Default for Scanner {
    fn default() -> Self {
        Self::with_budget(MAX_BYTES)
    }
}

impl Scanner {
    /// Allow a host to tighten the snapshot budget, never to widen it.
    pub fn with_budget(bytes: usize) -> Self {
        Self {
            seen: HashSet::new(),
            remaining: bytes.min(MAX_BYTES),
            limited: false,
        }
    }

    pub fn remaining_bytes(&self) -> usize {
        self.remaining
    }

    pub fn exhausted(&self) -> bool {
        self.remaining == 0 || self.seen.len() == MAX_ITEMS
    }

    /// The host can report inaccessible, clipped or otherwise skipped rows.
    pub fn mark_limited(&mut self) {
        self.limited = true;
    }

    pub fn limited(&self) -> bool {
        self.limited
    }

    /// Visit complete logical lines, newest first. If part of a line is
    /// hidden or missing, discard the entire line, never a partial address.
    /// The grid and all later text sources share one byte budget.
    /// `wrapped(i)` means row i continues on the following row. Return
    /// `None` from `read` to exclude the whole logical line.
    pub fn scan_grid(
        &mut self,
        rows: usize,
        wrapped: impl Fn(usize) -> bool,
        mut read: impl FnMut(usize, &mut GridLine) -> Option<()>,
        mut emit: impl FnMut(Candidate),
    ) {
        let mut line = GridLine {
            text: String::new(),
            truncated: false,
            remaining: self.remaining,
        };
        let mut start = rows;
        while start > 0 {
            if line.remaining == 0 || self.seen.len() == MAX_ITEMS {
                self.mark_limited();
                break;
            }
            let end = start;
            start -= 1;
            while start > 0 && wrapped(start - 1) {
                start -= 1;
            }
            line.text.clear();
            if wrapped(end - 1)
                || !(start..end).all(|row| read(row, &mut line).is_some())
                || line.truncated
            {
                self.mark_limited();
                continue;
            }
            self.scan_line(&line.text, &mut emit);
        }
        self.remaining = line.remaining;
    }

    /// Scan one source, newest logical line first. Supply non-overlapping
    /// concealed spans in increasing UTF-8 byte order, relative to the
    /// original source. Discard entire affected lines before tokenization.
    /// Never join commands or offer a suffix bisected by the byte limit.
    pub fn scan(
        &mut self,
        text: &str,
        hidden: impl DoubleEndedIterator<Item = Range<usize>>,
        mut emit: impl FnMut(Candidate),
    ) {
        if self.exhausted() {
            self.limited |= !text.is_empty();
            return;
        }
        let mut hidden = hidden.rev().peekable();
        let mut line_end = text.strip_suffix('\n').unwrap_or(text).len();
        let start = text.len().saturating_sub(self.remaining);
        self.remaining = self.remaining.saturating_sub(text.len());
        let text = if start == 0 {
            text
        } else {
            self.mark_limited();
            // The cut may be in the middle of a scalar. A newline is ASCII
            // and always ends at a character boundary.
            let Some(offset) = memchr::memchr(b'\n', &text.as_bytes()[start - 1..]) else {
                return;
            };
            &text[start + offset..]
        };
        for line in text.rsplit_terminator('\n') {
            let line_start = line_end - line.len();
            while hidden.next_if(|span| span.start >= line_end).is_some() {}
            line_end = line_start.saturating_sub(1);
            if hidden.peek().is_some_and(|span| span.end > line_start) {
                self.mark_limited();
                continue;
            }
            self.scan_line(line.strip_suffix('\r').unwrap_or(line), &mut emit);
            if self.seen.len() == MAX_ITEMS && line_start > 0 {
                self.mark_limited();
                break;
            }
        }
    }

    fn scan_line(&mut self, line: &str, emit: &mut impl FnMut(Candidate)) {
        let mut rest = line;
        if let Some(frame) = trace::frame(line) {
            let size = frame.path.len() + 1 + frame.coordinates.len();
            if size > MAX_VALUE {
                self.mark_limited();
            } else {
                let value = format!("{}:{}", frame.path, frame.coordinates);
                self.admit("Path", &value, emit);
            }
            rest = frame.rest;
        }
        while !rest.is_empty() {
            if self.seen.len() == MAX_ITEMS {
                self.mark_limited();
                return;
            }
            let Some((kind, value, after)) = tokens::next(line, rest, &mut self.limited) else {
                break;
            };
            debug_assert!(after.len() < rest.len());
            rest = after;
            self.admit(kind, value, emit);
        }
    }

    fn admit(&mut self, kind: &'static str, value: &str, emit: &mut impl FnMut(Candidate)) {
        if self.seen.contains(value) {
            return;
        }
        let invalid = match kind {
            "Path" => unsafe_path_text(value),
            _ => value.chars().any(crate::artifact_uri::unsafe_character),
        };
        if invalid {
            return;
        }
        let value: Arc<str> = value.into();
        self.seen.insert(value.clone());
        emit(Candidate { kind, value });
    }
}

#[cfg(test)]
mod tests;
