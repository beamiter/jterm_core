//! Filename and source coordinate projection for the copy-only picker.
use super::{
    position,
    tokens::{diagnostic_location, has_fragment_marker},
    windows_path,
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PositionRange {
    pub first: u32,
    pub last: u32,
}

impl PositionRange {
    pub fn single(line: u32) -> Self {
        Self {
            first: line,
            last: line,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::parse_with(text, position)
    }

    fn parse_with(text: &str, number: impl Fn(&str) -> Option<u32>) -> Option<Self> {
        let Some((first, last)) = text.split_once('-') else {
            return number(text).map(Self::single);
        };
        let (first, last) = (number(first)?, number(last)?);
        (first <= last).then_some(Self { first, last })
    }

    fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last
    }
}

/// A source link can cover multiple lines. Keep columns paired with their
/// own line: a later line is allowed to end at a smaller column.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceSpan {
    pub lines: PositionRange,
    pub columns: Option<(u32, u32)>,
}

impl SourceSpan {
    pub fn point(line: u32, column: Option<u32>) -> Self {
        Self {
            lines: PositionRange::single(line),
            columns: column.map(|c| (c, c)),
        }
    }

    /// Accept #L7, #L7-9, #L7-L9, #L7C2 and #L7C2-L9C4. Both ends
    /// of a column range must be complete. Never salvage a malformed prefix.
    pub fn anchor(fragment: &str) -> Option<Self> {
        fn endpoint(text: &str) -> Option<(u32, Option<u32>)> {
            match text.split_once(['C', 'c']) {
                Some((line, col)) => Some((position(line)?, Some(position(col)?))),
                None => Some((position(text)?, None)),
            }
        }
        let body = fragment.strip_prefix(['L', 'l'])?;
        let Some((start, end)) = body.split_once('-') else {
            let (line, column) = endpoint(body)?;
            return Some(Self::point(line, column));
        };
        let (first, start_column) = endpoint(start)?;
        let (last, end_column) = match end.strip_prefix(['L', 'l']) {
            Some(end) => endpoint(end)?,
            None => (position(end)?, None),
        };
        if last < first {
            return None;
        }
        let columns = match (start_column, end_column) {
            (None, None) => None,
            (Some(a), Some(b)) if first < last || a <= b => Some((a, b)),
            _ => return None,
        };
        Some(Self {
            lines: PositionRange { first, last },
            columns,
        })
    }
}

/// The picker also labels sandbox: links as paths. Skip URIs and host:path
/// references, but preserve drive roots and UNC paths. A plain //host/share
/// can be a UNC path. Userinfo, ports and queries indicate a URL instead.
pub fn local_root(value: &str) -> bool {
    if value
        .split_once(['/', '\\'])
        .is_some_and(|(root, _)| root.contains(':') && !windows_path(value))
    {
        return false;
    }
    if let Some(rest) = value.strip_prefix("//") {
        let authority = rest.split_once('/').map_or(rest, |(host, _)| host);
        if !authority.is_empty() && (authority.contains(['@', ':', '#']) || rest.contains('?')) {
            return false;
        }
    }
    true
}

// Require an explicit path. A bare sibling such as app.rs:80-90 could be
// a host with a port range. Only a complete :start-end is a line range.
pub(super) fn local_line_range<'a>(value: &str, leaf: &'a str) -> Option<(&'a str, PositionRange)> {
    if value.len() == leaf.len() {
        return None;
    }
    let (name, range) = leaf.split_once(':')?;
    if !range.contains('-')
        || matches!(name, "" | "." | "..")
        || name.contains('?')
        || has_fragment_marker(name)
        || diagnostic_location(name).is_some()
        || !local_root(value)
    {
        return None;
    }
    Some((name, PositionRange::parse(range)?))
}

/// Byte offsets in the supplied search key. A filename can be recognized
/// even for a zero position. Only a validated span allows a suffix to be
/// removed from a copied local path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileReference {
    pub name: Range<usize>,
    /// First directory byte after a URL authority, drive or share host.
    pub dir_start: usize,
    pub span: Option<SourceSpan>,
}

impl FileReference {
    pub fn parse(kind: &str, value: &str) -> Self {
        if kind == "URL" || (kind == "Path" && value.starts_with(crate::artifact_uri::PREFIX)) {
            // Ports and query parameters are never source locations.
            let (path, fragment) = value.split_once('#').unwrap_or((value, ""));
            let (path, dir_start) = if kind == "URL" {
                let path = path.split_once('?').map_or(path, |(path, _)| path);
                let Some((scheme, rest)) = path.split_once("://") else {
                    return Self::default();
                };
                let Some((_, tail)) = rest.split_once('/') else {
                    return Self::default();
                };
                // Only a slash separates URL components. A backslash in a
                // file: URL is part of the leaf and cannot advance dir_start.
                let tail = if scheme.eq_ignore_ascii_case("file")
                    && windows_path(tail)
                    && tail.as_bytes().get(1..3) == Some(b":/")
                {
                    &tail[3..]
                } else {
                    tail
                };
                (path, path.len() - tail.len())
            } else {
                (path, "sandbox:".len())
            };
            let start = path.rfind('/').map_or(0, |slash| slash + 1);
            return Self {
                dir_start,
                name: start..path.len(),
                span: SourceSpan::anchor(fragment).filter(|_| start < path.len()),
            };
        }
        if kind != "Path" {
            return Self::default();
        }
        let leaf = value.rsplit(['/', '\\']).next().unwrap_or_default();
        let start = value.len() - leaf.len();
        let dir_start = if let Some(unc) = value.strip_prefix(r"\\") {
            unc.split_once('\\')
                .map_or(start, |(_, tail)| value.len() - tail.len())
        } else if windows_path(value) {
            3
        } else {
            0
        };
        let (name, span) = match local_line_range(value, leaf) {
            Some((name, lines)) => (
                name,
                Some(SourceSpan {
                    lines,
                    columns: None,
                }),
            ),
            None => local_file_parts(leaf, start == 0),
        };
        Self {
            dir_start,
            name: start..start + name.len(),
            span,
        }
    }
}

fn local_file_parts(mut leaf: &str, bare: bool) -> (&str, Option<SourceSpan>) {
    if let Some((name, fragment)) = leaf.rsplit_once('#') {
        if let Some(span) = SourceSpan::anchor(fragment) {
            // Reject mixed suffixes instead of guessing which position wins.
            if name.contains([':', '?']) || has_fragment_marker(name) {
                return (leaf, None);
            }
            return (name, (!name.is_empty()).then_some(span));
        }
    }
    if let Some((name, line, column)) = diagnostic_location(leaf) {
        return (name, Some(SourceSpan::point(line, column)));
    }
    // A numeric suffix may be zero-based. Retain the filename for name
    // and extension filters, but reject malformed or ambiguous coordinates.
    let mut line = None;
    let mut column = None;
    let mut valid = true;
    for _ in 0..2 {
        let Some((name, number)) = leaf.rsplit_once(':') else {
            break;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        column = line;
        line = position(number);
        valid &= line.is_some();
        leaf = name;
    }
    if !valid
        || leaf.is_empty()
        || leaf.contains([':', '?'])
        || has_fragment_marker(leaf)
        || (bare && column.is_some() && leaf.parse::<std::net::Ipv4Addr>().is_ok())
    {
        return (leaf, None);
    }
    (leaf, line.map(|line| SourceSpan::point(line, column)))
}

/// One comma-separated union. Distinct groups intersect. A malformed
/// term, including an exclusion, must fail before any results are copied.
#[derive(Debug)]
pub struct PositionGroup {
    exclude: bool,
    ranges: Vec<PositionRange>,
}

impl PositionGroup {
    pub fn parse(list: &str, exclude: bool) -> Option<Self> {
        Self::parse_with(list, exclude, position)
    }

    /// The caller can supply a domain-specific parser, e.g. for ports.
    pub fn parse_with(
        list: &str,
        exclude: bool,
        number: impl Fn(&str) -> Option<u32>,
    ) -> Option<Self> {
        let mut ranges = list
            .split([',', '，', '、'])
            .map(|part| PositionRange::parse_with(part, &number))
            .collect::<Option<Vec<_>>>()?;
        ranges.sort_unstable_by_key(|range| range.first);
        ranges.dedup_by(|next, prev| {
            if next.first > prev.last.saturating_add(1) {
                return false;
            }
            prev.last = prev.last.max(next.last);
            true
        });
        Some(Self { exclude, ranges })
    }

    fn overlaps(&self, span: PositionRange) -> bool {
        // Both ends increase after merging. Only the first range
        // ending at or beyond the start can decide the match.
        let i = self.ranges.partition_point(|range| range.last < span.first);
        self.ranges.get(i).is_some_and(|range| range.overlaps(span))
    }

    pub fn matches(&self, span: Option<PositionRange>) -> bool {
        span.is_some_and(|span| self.overlaps(span)) != self.exclude
    }
}

impl SourceSpan {
    // For a multi-line span, every interior line covers all columns.
    // At most two boundary lines need checking, even for a huge range.
    fn lines_at_columns(self, group: &PositionGroup) -> Option<PositionRange> {
        let (start, end) = self.columns?;
        let mut lines = self.lines;
        if lines.first == lines.last {
            return group
                .overlaps(PositionRange {
                    first: start,
                    last: end,
                })
                .then_some(lines);
        }
        if group.ranges.last().is_none_or(|range| range.last < start) {
            lines.first += 1;
        }
        if group.ranges.first().is_none_or(|range| range.first > end) {
            lines.last -= 1;
        }
        (lines.first <= lines.last).then_some(lines)
    }
}

/// Match every line predicate against the reference, then check columns
/// only where their lines can satisfy the selected line groups. Interior
/// lines of a multi-line selection span all columns.
pub fn matches_location(
    location: Option<SourceSpan>,
    lines: &[PositionGroup],
    columns: &[PositionGroup],
) -> bool {
    let matches_lines = |span: PositionRange| {
        lines
            .iter()
            .all(|group| group.overlaps(span) != group.exclude)
    };
    let Some(location) = location else {
        return lines.iter().chain(columns).all(|group| group.exclude);
    };
    // Each column predicate must match on the requested lines. In
    // particular a column on the final line cannot satisfy a query
    // restricted to the first line, or exclude that line's results.
    if !matches_lines(location.lines) {
        return false;
    }
    // A column group can only remove the first or last line (or both).
    // Check each possible subspan once, keeping many filters linear.
    let mut trimmed = [[None; 2]; 2];
    trimmed[0][0] = Some(true);
    columns.iter().all(|group| {
        let hit = location.lines_at_columns(group).is_some_and(|span| {
            let first = usize::from(span.first != location.lines.first);
            let last = usize::from(span.last != location.lines.last);
            *trimmed[first][last].get_or_insert_with(|| matches_lines(span))
        });
        hit != group.exclude
    })
}

/// Match explicit endpoints only. A link from line 7 to 9 can match
/// line 8 but does not state any particular column on that line.
pub fn matches_endpoints(
    location: Option<SourceSpan>,
    lines: &[PositionGroup],
    columns: &[PositionGroup],
) -> bool {
    let matches_lines = |span: Option<PositionRange>| {
        lines
            .iter()
            .all(|group| span.is_some_and(|s| group.overlaps(s)) != group.exclude)
    };
    if !matches_lines(location.map(|s| s.lines)) {
        return false;
    }
    if columns.is_empty() {
        return true;
    }
    let Some(SourceSpan {
        lines: span,
        columns: Some((a, b)),
    }) = location
    else {
        return columns.iter().all(|group| group.exclude);
    };
    // Column filters see only explicit endpoints on matching lines.
    // #L7C2-L9C4 matches both "col:2 col:4" and "line:7 -col:4".
    // The interior line 8 has no explicit column.
    let included =
        |line| span.first == span.last || matches_lines(Some(PositionRange::single(line)));
    let first = included(span.first);
    let last = included(span.last);
    // Separate line groups can each hit a different end of the span.
    // An exclusion must still apply to every explicitly requested end.
    let requested = |line| {
        lines
            .iter()
            .any(|g| !g.exclude && g.overlaps(PositionRange::single(line)))
    };
    let check_first = first || requested(span.first);
    let check_last = last || requested(span.last);
    columns.iter().all(|g| {
        let (start, end) = if g.exclude {
            (check_first, check_last)
        } else {
            (first, last)
        };
        ((start && g.overlaps(PositionRange::single(a)))
            || (end && g.overlaps(PositionRange::single(b))))
            != g.exclude
    })
}
