use super::pen::{
    apply_sgr, supported_archive_sgr, Color, Pen, BLINK, BOLD, DIM, INVISIBLE, ITALIC, OVERLINE,
    REVERSE, STRIKE,
};
use super::{
    parser::Params, push_cell_text, Replay, ScreenReplay, MAX_COLS, MAX_COMPLETED_CAPTURE_BYTES,
    MAX_ROWS,
};
use jterm_engine::archived_text::{
    is_literal_archive_unicode, ArchiveAnnotationBuilder, ArchiveLink, ArchiveSpan, ArchiveStyle,
    ArchivedText, MAX_ARCHIVE_FILE_REFERENCE_BLOCKERS,
};
use jterm_engine::grid::{Color as GridColor, StyleFlags, UnderlineStyle};
use std::ops::Range;
use unicode_width::UnicodeWidthChar;

// The view retains a text buffer plus indexing and layout for each paragraph.
// Charge empty paragraphs too, so a small newline flood cannot build an
// unbounded GTK document. The host retains the original capture separately.
const MAX_LAYOUT_UNITS: usize = 256 * 1024;
const UNITS_PER_PARAGRAPH: usize = 64;
const EXTRA_TAB_UNITS: usize = 7; // one visible tab can occupy eight cells
pub(super) const MAX_SPANS: usize = 512;
pub(super) const MAX_LINKS: usize = 128;

fn literal_run_layout_units(text: &str) -> usize {
    text.bytes().fold(text.len(), |cost, byte| {
        cost + match byte {
            b'\n' => UNITS_PER_PARAGRAPH,
            b'\t' => EXTRA_TAB_UNITS,
            _ => 0,
        }
    })
}

fn is_literal_run(text: &str) -> bool {
    text.chars().all(is_literal_char)
}

fn is_literal_char(ch: char) -> bool {
    matches!(ch, '\n' | '\t' | ' '..='~') || is_literal_archive_unicode(ch)
}

fn checked_literal_units(text: &str) -> Option<usize> {
    if !text.is_ascii() {
        return is_literal_run(text).then(|| literal_run_layout_units(text));
    }
    let mut units = text.len();
    for byte in text.bytes() {
        match byte {
            b' '..=b'~' => {}
            b'\n' => units += UNITS_PER_PARAGRAPH,
            b'\t' => units += EXTRA_TAB_UNITS,
            _ => return None,
        }
    }
    Some(units)
}

pub(super) fn is_bounded_document_text(text: &str) -> bool {
    text.len() <= MAX_LAYOUT_UNITS
        && checked_literal_units(text)
            .is_some_and(|units| units + UNITS_PER_PARAGRAPH <= MAX_LAYOUT_UNITS)
}

/// Project a bounded finalized capture of plain text and supported SGR into
/// immutable text and style ranges. The caller still owns the retained bytes
/// and the legacy replay decision. No terminal state or reply channel is used.
///
/// Accept explicit OSC 8 targets through the same opener policy as the live
/// terminal. Plain HTTP(S) targets remain in the text for exact hit-testing.
/// Other OSC commands, cursor movement and unsupported SGR require
/// terminal replay. File references stay as literal document text.
pub fn project_bounded_archive(capture: &str) -> Option<ArchivedText> {
    project_literal_archive(capture)
}

/// A finished card's document, including horizontal terminal edits within a
/// retained line. The card's recorded column count owns the edit coordinates;
/// GTK can subsequently wrap and select the resulting logical text.
pub fn project_finished_output(capture: &str, columns: usize) -> Option<ArchivedText> {
    project_literal_archive(capture).or_else(|| {
        if capture.len() > MAX_COMPLETED_CAPTURE_BYTES || !has_safe_horizontal_edits(capture) {
            return None;
        }
        // With only horizontal edits, one screen row provides the same line
        // semantics. Scrolled rows go into the bounded capture history.
        let mut replay = ScreenReplay::with_budget(columns.clamp(1, MAX_COLS), 1, MAX_LAYOUT_UNITS);
        replay.feed(capture.as_bytes());
        let replay = replay.finish();
        if replay.head_dropped {
            return None;
        }
        let mut archive =
            project_literal_archive(&replay.to_ansi_with_budget(MAX_COMPLETED_CAPTURE_BYTES)?)?;
        archive.file_reference_blockers = replay_file_reference_blockers(&replay, &archive.text);
        Some(archive)
    })
}

/// The read-only fallback walks the final replay grid directly, with no
/// second ANSI serialization and no effects such as queries or clipboard I/O.
pub(super) fn project_replayed_output(capture: &str, size: (u16, u16)) -> (ArchivedText, bool) {
    let (cols, rows) = (usize::from(size.0), usize::from(size.1));
    let width = if cols == 0 { 80 } else { cols.min(MAX_COLS) };
    let height = if rows == 0 { 24 } else { rows }
        .min(MAX_ROWS)
        .min(MAX_LAYOUT_UNITS / width);
    let mut end = capture.len().min(MAX_COMPLETED_CAPTURE_BYTES);
    while !capture.is_char_boundary(end) {
        end -= 1;
    }
    let mut replay = ScreenReplay::with_budget(width, height, MAX_LAYOUT_UNITS);
    replay.feed(&capture.as_bytes()[..end]);
    let replay = replay.finish();
    let mut clipped = replay.head_dropped || end != capture.len() || width < cols || height < rows;
    let mut text = String::new();
    let mut annotations = ArchiveAnnotationBuilder::default();
    let mut units = UNITS_PER_PARAGRAPH;
    let mut glyph = String::new();
    let mut active_link = (0, None);
    'rows: for (index, (row, end, continued)) in replay.painted_rows().enumerate() {
        if index > 0 && !continued {
            if units + UNITS_PER_PARAGRAPH + 1 > MAX_LAYOUT_UNITS {
                clipped = true;
                break;
            }
            units += UNITS_PER_PARAGRAPH + 1;
            text.push('\n');
        }
        for (cell, tab) in Replay::painted_cells(row, 0..end, continued) {
            glyph.clear();
            if tab {
                glyph.push('\t');
            } else if cell.is_tab_head() || cell.is_tab_head_fragment() {
                glyph.push(' ');
            } else {
                push_cell_text(&mut glyph, &replay.tables, cell);
                if !is_literal_run(&glyph) {
                    glyph = glyph
                        .chars()
                        .map(|ch| if is_literal_char(ch) { ch } else { '\u{fffd}' })
                        .collect();
                }
            }
            units += literal_run_layout_units(&glyph);
            if units > MAX_LAYOUT_UNITS {
                clipped = true;
                break 'rows;
            }
            let start = text.len();
            text.push_str(&glyph);
            let pen = replay.tables.pen(cell.pen);
            if active_link.0 != pen.link {
                let target = (pen.link != 0)
                    .then(|| replay.tables.link(pen.link))
                    .and_then(|fields| fields.split_once(';'))
                    .filter(|(params, target)| crate::link::is_openable_osc8(params, target))
                    .map(|(_, target)| target);
                active_link = (pen.link, target);
            }
            annotations.push(start..text.len(), project_style(pen), active_link.1);
        }
    }
    let annotations = annotations.finish().unwrap_or_default();
    let file_reference_blockers = replay_file_reference_blockers(&replay, &text);
    (
        ArchivedText {
            text,
            spans: annotations.spans,
            links: annotations.links,
            file_reference_blockers,
        },
        clipped,
    )
}

fn replay_file_reference_blockers(replay: &Replay, text: &str) -> Vec<Range<usize>> {
    let mut uncertain = replay.uncertain_file_reference_lines().peekable();
    collect_file_reference_blockers(text, |index, _| {
        let blocked = uncertain.peek() == Some(&index);
        while uncertain.peek() == Some(&index) {
            uncertain.next();
        }
        blocked
    })
}

/// Older metadata retains the capture width and logical text, but may already
/// include an erased wrap-edge blank. Keep unrelated legacy references openable.
pub(super) fn legacy_file_reference_blockers(text: &str, columns: usize) -> Vec<Range<usize>> {
    if columns < 2 {
        return Vec::new();
    }
    collect_file_reference_blockers(text, |_, line| {
        let mut column = 0;
        let mut chars = line.chars().peekable();
        while let Some(character) = chars.next() {
            if character == '\t' {
                column = ((column / 8 + 1) * 8).min(columns - 1);
                continue;
            }
            let width = character.width().unwrap_or(0).min(2);
            if column + width > columns {
                column = 0;
            }
            if character == ' '
                && column + 1 == columns
                && chars.peek().is_some_and(|next| next.width() == Some(2))
            {
                return true;
            }
            column += width;
        }
        false
    })
}

fn collect_file_reference_blockers(
    text: &str,
    mut blocked: impl FnMut(usize, &str) -> bool,
) -> Vec<Range<usize>> {
    let mut result = Vec::new();
    let mut start = 0;
    for (index, line) in text.split('\n').enumerate() {
        let end = start + line.len();
        if blocked(index, line) && start < end {
            if result.len() == MAX_ARCHIVE_FILE_REFERENCE_BLOCKERS {
                return std::iter::once(0..text.len()).collect();
            }
            result.push(start..end);
        }
        start = end + 1;
    }
    result
}

fn archive_link(fields: &str) -> Option<(Option<&str>, &str)> {
    let end = fields.find(['\x07', '\x1b'])?;
    let (params, uri) = fields[..end].split_once(';')?;
    let tail = fields[end..]
        .strip_prefix('\x07')
        .or_else(|| fields[end..].strip_prefix("\x1b\\"))?;
    let target = if uri.is_empty() && params.is_empty() {
        None
    } else if crate::link::is_openable_osc8(params, uri) {
        Some(uri)
    } else {
        return None;
    };
    Some((target, tail))
}

fn skip_device_status_query(input: &str) -> Option<&str> {
    ["\x1b[5n", "\x1b[6n", "\x1b[?6n"]
        .into_iter()
        .find_map(|query| input.strip_prefix(query))
}

/// Admit edits only when their meaning is independent of the live viewport
/// height and its modes. Unknown controls keep the existing replay route.
fn has_safe_horizontal_edits(mut capture: &str) -> bool {
    let mut has_edit = false;
    let mut link = None;
    while !capture.is_empty() {
        if let Some(rest) = skip_device_status_query(capture) {
            capture = rest;
        } else if let Some(sequence) = capture.strip_prefix("\x1b[") {
            let Some(end) =
                sequence.find(|ch: char| !ch.is_ascii_digit() && ch != ';' && ch != ':')
            else {
                return false;
            };
            let (parameters, final_and_tail) = sequence.split_at(end);
            let Some((&final_byte, _)) = final_and_tail.as_bytes().split_first() else {
                return false;
            };
            match final_byte {
                b'm' if Params::archive_sgr(parameters.as_bytes())
                    .is_some_and(|params| supported_archive_sgr(&params)) => {}
                b'@' | b'C' | b'D' | b'G' | b'K' | b'P' | b'X' | b'\x60'
                    if parameters.bytes().all(|byte| byte.is_ascii_digit()) =>
                {
                    has_edit = true;
                }
                _ => return false,
            }
            capture = &final_and_tail[1..];
        } else if let Some(fields) = capture.strip_prefix("\x1b]8;") {
            let Some((target, tail)) = archive_link(fields) else {
                return false;
            };
            link = target;
            capture = tail;
        } else {
            let end = capture.find('\x1b').unwrap_or(capture.len());
            if end == 0 {
                return false;
            }
            let text = &capture[..end];
            for (index, ch) in text.char_indices() {
                match ch {
                    '\x08' => has_edit = true,
                    '\r' => has_edit |= text.as_bytes().get(index + 1) != Some(&b'\n'),
                    '\n' | '\t' | ' '..='~' => {}
                    ch if is_literal_archive_unicode(ch) => {}
                    _ => return false,
                }
            }
            capture = &capture[end..];
        }
    }
    has_edit && link.is_none()
}

/// Project a historical command heading whose logical text must match the
/// retained command, including shell punctuation and paths.
pub fn project_bounded_command_archive(capture: &str, command: &str) -> Option<ArchivedText> {
    if command.is_empty() || command.len() > jterm_engine::shell_markers::MAX_OSC133_COMMAND_BYTES {
        return None;
    }
    if command.ends_with('\n') {
        if let Some(archive) =
            project_literal_runs(capture, false).filter(|archive| archive.text == command)
        {
            return Some(archive);
        }
    }
    let archive = project_literal_archive(capture)?;
    (archive.text == command).then_some(archive)
}

fn project_literal_archive(capture: &str) -> Option<ArchivedText> {
    project_literal_runs(capture, true)
}

// A CRLF costs one byte plus a paragraph, so the original byte count
// is a lower bound even before normalization. Only the final string needs
// storage. A rejected run discards the entire partial projection.
fn append_literal_run(output: &mut String, raw: &str, units: &mut usize) -> Option<()> {
    if raw.len() > MAX_LAYOUT_UNITS - *units {
        return None;
    }
    let mut start = 0;
    for end in memchr::memchr_iter(b'\r', raw.as_bytes()).chain(std::iter::once(raw.len())) {
        if end < raw.len() && raw.as_bytes().get(end + 1) != Some(&b'\n') {
            return None;
        }
        // Leave the LF at the start of the next slice for layout accounting.
        let part = &raw[start..end];
        *units += checked_literal_units(part)?;
        if *units > MAX_LAYOUT_UNITS {
            return None;
        }
        if start == 0 {
            output.reserve(raw.len());
        }
        output.push_str(part);
        start = end + 1;
    }
    Some(())
}

fn project_literal_runs(capture: &str, strip_final_line_end: bool) -> Option<ArchivedText> {
    if capture.len() > MAX_COMPLETED_CAPTURE_BYTES {
        return None;
    }
    let capture = if strip_final_line_end {
        capture
            .strip_suffix("\r\n")
            .or_else(|| capture.strip_suffix('\n'))
            .unwrap_or(capture)
    } else {
        capture
    };
    let mut output = ArchivedText::default();
    let mut pen = Pen::default();
    let mut style_changes = 0;
    let mut layout_units = UNITS_PER_PARAGRAPH;
    let mut link = None;
    let mut rest = capture;
    while !rest.is_empty() {
        // A status query has no painted cells. Keep the exact raw range on
        // the execution source while rendering the surrounding text and styles.
        if let Some(tail) = skip_device_status_query(rest) {
            rest = tail;
            continue;
        }
        if let Some(sequence) = rest.strip_prefix("\x1b[") {
            style_changes += 1;
            if style_changes >= MAX_SPANS {
                return None;
            }
            let (parameters, tail) = sequence.split_once('m')?;
            let parameters = Params::archive_sgr(parameters.as_bytes())?;
            if !supported_archive_sgr(&parameters) {
                return None;
            }
            apply_sgr(&mut pen, &parameters);
            rest = tail;
            continue;
        }
        if let Some(fields) = rest.strip_prefix("\x1b]8;") {
            (link, rest) = archive_link(fields)?;
            continue;
        }

        let end = rest.find('\x1b').unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        let start = output.text.len();
        append_literal_run(&mut output.text, &rest[..end], &mut layout_units)?;
        if let Some(target) = link {
            if let Some(previous) = output
                .links
                .last_mut()
                .filter(|previous| previous.target == target && previous.bytes.end == start)
            {
                previous.bytes.end = output.text.len();
            } else {
                if output.links.len() >= MAX_LINKS {
                    return None;
                }
                output.links.push(ArchiveLink {
                    bytes: start..output.text.len(),
                    target: target.to_owned(),
                });
            }
        }
        let style = project_style(&pen);
        if style != ArchiveStyle::default() {
            if let Some(last) = output
                .spans
                .last_mut()
                .filter(|last| last.style == style && last.bytes.end == start)
            {
                last.bytes.end = output.text.len();
            } else {
                if output.spans.len() == MAX_SPANS {
                    return None;
                }
                output.spans.push(ArchiveSpan {
                    bytes: start..output.text.len(),
                    style,
                });
            }
        }
        rest = &rest[end..];
    }
    link.is_none().then_some(output)
}

fn project_style(pen: &Pen) -> ArchiveStyle {
    let mut flags = StyleFlags::new();
    flags.set_bold(pen.flags & BOLD != 0);
    flags.set_dim(pen.flags & DIM != 0);
    flags.set_italic(pen.flags & ITALIC != 0);
    flags.set_inverse(pen.flags & REVERSE != 0);
    flags.set_blink(pen.flags & BLINK != 0);
    flags.set_concealed(pen.flags & INVISIBLE != 0);
    flags.set_overline(pen.flags & OVERLINE != 0);
    flags.set_strikethrough(pen.flags & STRIKE != 0);
    flags.set_underline(match pen.underline() {
        1 | 4 | 5 => UnderlineStyle::Single,
        2 => UnderlineStyle::Double,
        3 => UnderlineStyle::Curly,
        _ => UnderlineStyle::None,
    });
    // Both finished VTE configurations enable bold-is-bright for the legacy
    // color codes. Explicitly indexed colors retain the chosen index.
    let foreground = match pen.fg {
        Color::Legacy(index @ 0..=7) if flags.bold() => GridColor::Indexed(index + 8),
        color => project_color(color),
    };
    ArchiveStyle {
        foreground,
        background: project_color(pen.bg),
        underline_color: project_color(pen.ul),
        flags,
    }
}

fn project_color(color: Color) -> GridColor {
    match color {
        Color::Default => GridColor::Default,
        Color::Legacy(index) | Color::Indexed(index) => GridColor::Indexed(index),
        Color::Rgb(r, g, b) => GridColor::Rgb(r, g, b),
    }
}

// Merge overlapping or adjacent windows by examining only the gaps between
// selected lines. Each gap includes both bordering newlines. If we cannot
// cut off context + 1 newlines at each end, no unselected line remains.
// No per-line offset table, even for regexes and unbounded context.
fn with_context(
    text: &str,
    context: usize,
    mut lines: impl Iterator<Item = Range<usize>>,
) -> Option<Vec<Range<usize>>> {
    let mut retained = Vec::new();
    let Some(mut current) = lines.next() else {
        return Some(retained);
    };
    // Bytes on each side bound the number of neighboring lines.
    if context >= current.start.max(text.len() - current.end) {
        return None;
    }
    let bytes = text.as_bytes();
    if context != 0 {
        current.start = memchr::memrchr_iter(b'\n', &bytes[..current.start])
            .nth(context)
            .map_or(0, |pos| pos + 1);
    }
    for mut line in lines {
        if current.end + 1 == line.start {
            current.end = line.end;
            continue;
        }
        if context != 0 {
            let mut gap = memchr::memchr_iter(b'\n', &bytes[current.end..line.start]);
            if let (Some(left), Some(right)) = (gap.nth(context), gap.nth_back(context)) {
                line.start = current.end + right + 1;
                current.end += left;
            } else {
                current.end = line.end;
                continue;
            }
        }
        retained.push(current);
        current = line;
    }
    if context != 0 {
        current.end = memchr::memchr_iter(b'\n', &bytes[current.end..])
            .nth(context)
            .map_or(text.len(), |pos| current.end + pos);
    }
    if retained.is_empty() && current == (0..text.len()) {
        return None;
    }
    retained.push(current);
    Some(retained)
}

fn retained_line_ranges(
    text: &str,
    context: usize,
    mut keep: impl FnMut(&str) -> bool,
) -> Option<Vec<Range<usize>>> {
    // Include the final, possibly empty line just like split('\n').
    let ends = memchr::memchr_iter(b'\n', text.as_bytes()).chain(std::iter::once(text.len()));
    let mut start = 0;
    let lines = ends.filter_map(|end| {
        let line = start..end;
        start = end + 1;
        keep(&text[line.clone()]).then_some(line)
    });
    with_context(text, context, lines)
}

// A nonempty exact needle without LF cannot cross a logical line. Jump
// directly to the next hit and skip the remainder of its line, even if
// it contains thousands of occurrences.
fn exact_line_ranges(
    text: &str,
    context: usize,
    finder: &memchr::memmem::Finder<'_>,
) -> Option<Vec<Range<usize>>> {
    let bytes = text.as_bytes();
    let mut start = 0;
    let lines = std::iter::from_fn(|| {
        let rest = bytes.get(start..)?;
        let hit = finder.find(rest)?;
        // For consecutive hits a single newline search bounds the line.
        let end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
        let line = if hit < end {
            start..start + end
        } else {
            let first = memchr::memrchr(b'\n', &rest[..hit]).unwrap() + 1;
            let after = hit + finder.needle().len();
            let end = memchr::memchr(b'\n', &rest[after..]).map_or(rest.len(), |pos| after + pos);
            start + first..start + end
        };
        start = line.end + 1;
        Some(line)
    });
    with_context(text, context, lines)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LiteralCase {
    Exact,
    Ascii,
    Unicode,
}

// Select the least conversion that can create a match for this lowercase
// needle. Uncased text such as Han ideographs can be sought verbatim.
// Non-ASCII lowercase mappings introduce ASCII only via the Kelvin sign
// and capital dotted I. The latter emits i followed by U+0307, so its i
// can match without the dot only at the end of the needle.
fn literal_case(lower: &str) -> LiteralCase {
    if lower.ends_with('i') {
        return LiteralCase::Unicode;
    }
    let mut mode = LiteralCase::Exact;
    for ch in lower.chars() {
        match ch {
            'k' | '\u{307}' => return LiteralCase::Unicode,
            'a'..='z' => mode = LiteralCase::Ascii,
            _ if ch.is_lowercase() => return LiteralCase::Unicode,
            _ => {}
        }
    }
    mode
}

/// Filter the same logical lines that the document presents. Offsets are
/// translated from the immutable source, so a removed line cannot reset
/// inherited colors or leave an OSC 8 link open over another result.
pub fn filter_archived_output(
    document: &ArchivedText,
    query: &str,
    use_regex: bool,
    case_sensitive: bool,
    invert: bool,
    context: usize,
) -> Result<Option<ArchivedText>, regex::Error> {
    if query.is_empty() || document.text.is_empty() {
        return Ok(None);
    }
    let retained = if use_regex {
        let matcher = regex::RegexBuilder::new(query)
            .case_insensitive(!case_sensitive)
            .build()?;
        retained_line_ranges(&document.text, context, |line| {
            matcher.is_match(line) ^ invert
        })
    } else {
        let lower = (!case_sensitive).then(|| query.to_lowercase());
        let finder = memchr::memmem::Finder::new(lower.as_deref().unwrap_or(query));
        let mode = lower.as_deref().map_or(LiteralCase::Exact, literal_case);
        if query.contains('\n') {
            return Ok((!invert).then(ArchivedText::default));
        }
        if mode == LiteralCase::Exact && !invert {
            exact_line_ranges(&document.text, context, &finder)
        } else {
            if mode == LiteralCase::Exact && finder.find(document.text.as_bytes()).is_none() {
                return Ok(None);
            }
            let mut scratch = String::new();
            retained_line_ranges(&document.text, context, |line| {
                if mode == LiteralCase::Exact {
                    return finder.find(line.as_bytes()).is_some() ^ invert;
                }
                if !line.is_ascii() {
                    // A verbatim match of the lowercase needle survives lowercasing.
                    if finder.find(line.as_bytes()).is_some() {
                        return !invert;
                    }
                    if mode == LiteralCase::Unicode {
                        // Final sigma depends on surrounding characters.
                        return finder.find(line.to_lowercase().as_bytes()).is_some() ^ invert;
                    }
                }
                scratch.clear();
                scratch.push_str(line);
                scratch.make_ascii_lowercase();
                finder.find(scratch.as_bytes()).is_some() ^ invert
            })
        }
    };
    let Some(retained) = retained else {
        return Ok(None);
    };
    // Every cut can split at most one range in each sorted, disjoint
    // annotation list. When this could exceed the history format's limits,
    // keep fragments of the same original range together. Only synthetic
    // newlines separate them, never text from a different target.
    let cuts = retained.len().saturating_sub(1);
    let compact_links = cuts > MAX_LINKS.saturating_sub(document.links.len());
    let compact_blockers = cuts
        > MAX_ARCHIVE_FILE_REFERENCE_BLOCKERS
            .saturating_sub(document.file_reference_blockers.len());
    let mut last_span = None;
    let mut last_link = None;
    let mut last_blocker = None;
    let mut filtered = ArchivedText::default();
    filtered
        .text
        .reserve(retained.iter().map(Range::len).sum::<usize>() + retained.len().saturating_sub(1));
    for (index, source) in retained.into_iter().enumerate() {
        if index > 0 {
            filtered.text.push('\n');
        }
        let dest_start = filtered.text.len();
        filtered.text.push_str(&document.text[source.clone()]);
        let remap = |range: &Range<usize>| {
            let start = range.start.max(source.start);
            let end = range.end.min(source.end);
            (start < end)
                .then(|| dest_start + start - source.start..dest_start + end - source.start)
        };
        let start = document
            .spans
            .partition_point(|span| span.bytes.end <= source.start);
        for span in &document.spans[start..] {
            if span.bytes.start >= source.end {
                break;
            }
            if let Some(bytes) = remap(&span.bytes) {
                if let Some(last) = filtered.spans.last_mut().filter(|last| {
                    last.style == span.style
                        && (last_span == Some(span.bytes.start)
                            || filtered.text.as_bytes().get(last.bytes.end..bytes.start)
                                == Some(b"\n"))
                }) {
                    last.bytes.end = bytes.end;
                } else {
                    filtered.spans.push(ArchiveSpan {
                        bytes,
                        style: span.style,
                    });
                }
                last_span = Some(span.bytes.start);
            }
        }
        let start = document
            .links
            .partition_point(|link| link.bytes.end <= source.start);
        for link in &document.links[start..] {
            if link.bytes.start >= source.end {
                break;
            }
            if let Some(bytes) = remap(&link.bytes) {
                if compact_links && last_link == Some(link.bytes.start) {
                    filtered.links.last_mut().unwrap().bytes.end = bytes.end;
                } else {
                    filtered.links.push(ArchiveLink {
                        bytes,
                        target: link.target.clone(),
                    });
                    last_link = Some(link.bytes.start);
                }
            }
        }
        let start = document
            .file_reference_blockers
            .partition_point(|range| range.end <= source.start);
        for blocker in &document.file_reference_blockers[start..] {
            if blocker.start >= source.end {
                break;
            }
            if let Some(bytes) = remap(blocker) {
                if compact_blockers && last_blocker == Some(blocker.start) {
                    filtered.file_reference_blockers.last_mut().unwrap().end = bytes.end;
                } else {
                    filtered.file_reference_blockers.push(bytes);
                    last_blocker = Some(blocker.start);
                }
            }
        }
    }
    Ok(Some(filtered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_replay_blocks_only_unproven_wrap_lines() {
        let good = "   [x](<./docs/中文手册.md>)";
        let written = "   [x](<./docs/中文 手册.md>)";
        let edited = "\x1b[20G\x1b[X\r";
        for (projection, notice) in [("", false), ("\x1b[2J\x1b[H", true)] {
            let capture = format!(
                "{projection}stale\r\x1b[K{good}\r\n{written}\r\n{edited}{good}\r\n./README.md"
            );
            let document =
                crate::screen_replay::FinishedDocument::project_for_display(&capture, (20, 8));
            assert_eq!(document.document.projection_notice().is_some(), notice);
            let archive = document.document.archive;
            let text = format!("{good}\n{written}\n{written}\n./README.md");
            assert_eq!(archive.text, text);
            assert_eq!(
                archive.file_reference_blockers,
                std::slice::from_ref(
                    &(good.len() + written.len() + 2..text.len() - "\n./README.md".len())
                )
            );
            let filtered = filter_archived_output(&archive, "中文 手册", false, true, false, 0)
                .unwrap()
                .unwrap();
            assert_eq!(filtered.text, format!("{written}\n{written}"));
            assert_eq!(
                filtered.file_reference_blockers,
                std::slice::from_ref(&(written.len() + 1..filtered.text.len()))
            );
        }
    }

    #[test]
    fn command_archive_keeps_shell_punctuation_and_requires_exact_text() {
        let command = "$ printf '%s' ./notes.txt";
        let marked = format!("\x1b[1;32m{command}\x1b[0m");
        let archive = project_bounded_command_archive(&marked, command).unwrap();
        assert_eq!(archive.text, command);
        assert_eq!(archive.spans[0].bytes, 0..command.len());
        assert_eq!(archive.spans[0].style.foreground, GridColor::Indexed(10));
        assert_eq!(project_bounded_archive(&marked).unwrap(), archive);
        assert!(project_bounded_command_archive(&marked, "printf changed").is_none());
        assert!(project_bounded_command_archive(&format!("{marked}\x1b[2J"), command).is_none());
        let padded = "  printf value \t\n";
        let marked = "\x1b[32m  printf value \t\x1b[0m\r\n";
        let archive = project_bounded_command_archive(marked, padded).unwrap();
        assert_eq!(archive.text, padded);
        assert_eq!(
            &archive.text[archive.spans[0].bytes.clone()],
            "  printf value \t"
        );
    }

    #[test]
    fn canonical_sgr_projects_exact_text_and_style_ranges() {
        let document = project_bounded_archive(
            "a \x1b[1;31mred\x1b[0m\r\n\x1b[38:2::10:20:30;48;5;230;4:2;58;5;33mink\x1b[m\r\n",
        )
        .unwrap();
        assert_eq!(document.text, "a red\nink");
        assert_eq!(document.spans.len(), 2);
        let red = &document.spans[0];
        assert_eq!(&document.text[red.bytes.clone()], "red");
        assert_eq!(red.style.foreground, GridColor::Indexed(9));
        assert!(red.style.flags.bold());
        let ink = &document.spans[1];
        assert_eq!(&document.text[ink.bytes.clone()], "ink");
        assert_eq!(ink.style.foreground, GridColor::Rgb(10, 20, 30));
        assert_eq!(ink.style.background, GridColor::Indexed(230));
        assert_eq!(ink.style.underline_color, GridColor::Indexed(33));
        assert_eq!(ink.style.flags.underline(), UnderlineStyle::Double);
    }

    #[test]
    fn completed_capture_preserves_unicode_clusters_and_style_byte_ranges() {
        let document =
            project_bounded_archive("结果 \x1b[32me\u{301} 👩‍💻\x1b[m\r\n翌日\r\n").unwrap();
        assert_eq!(document.text, "结果 e\u{301} 👩‍💻\n翌日");
        assert_eq!(document.spans.len(), 1);
        let span = &document.spans[0];
        assert_eq!(&document.text[span.bytes.clone()], "e\u{301} 👩‍💻");
        assert_eq!(span.style.foreground, GridColor::Indexed(2));
    }

    #[test]
    fn archive_link_ranges_preserve_the_exact_label_across_sgr_and_unicode() {
        let document = project_bounded_archive(
            "指南 \x1b]8;id=one;https://example.test/a?q=b\x1b\\查看\x1b[32m页面\x1b[m\x1b]8;;\x07 today",
        ).unwrap();
        assert_eq!(document.text, "指南 查看页面 today");
        assert_eq!(document.links.len(), 1);
        let link = &document.links[0];
        assert_eq!(&document.text[link.bytes.clone()], "查看页面");
        assert_eq!(link.target, "https://example.test/a?q=b");
    }

    #[test]
    fn plain_urls_and_paths_can_cross_sgr_runs() {
        let document =
            project_bounded_archive("see (https://example.test/\x1b[32ma?b=c\x1b[m).\r\n").unwrap();
        let url = "https://example.test/a?b=c";
        let offset = document.text.find(url).unwrap();
        let hit = crate::link::plain_url_at(&document.text, offset + 22).unwrap();
        assert_eq!(&document.text[hit], url);
        assert_eq!(&document.text[document.spans[0].bytes.clone()], "a?b=c");
        let text = "https://example.test/ and folder/path";
        assert_eq!(project_bounded_archive(text).unwrap().text, text);
        let text = "https://user:token@example.test";
        assert_eq!(project_bounded_archive(text).unwrap().text, text);
        assert!(crate::link::document_url_at(text, 1).is_none());
    }

    #[test]
    fn status_queries_leave_literal_and_replayed_output_unchanged() {
        let capture = "tag \x1b[31mline\x1b[0m\r\n";
        let queried = "tag \x1b[5n\x1b[31mli\x1b[6nne\x1b[?6n\x1b[0m\r\n";
        assert_eq!(
            project_finished_output(queried, 80),
            project_finished_output(capture, 80)
        );
        assert_eq!(
            project_finished_output("old\x1b[5n\r\x1b[Knew", 80),
            project_finished_output("old\r\x1b[Knew", 80)
        );
    }

    #[test]
    fn ineligible_legacy_archive_bytes_cannot_enter_the_document() {
        for input in [
            "capture \x1b[2J after repaint",
            "capture \x1b[51m unsupported framing",
            "capture \x1b[4:5m dash",
            "capture \x1b[38;2;100m invalid",
            "capture \x1b]8;;file:///tmp/item\x1b\\linked\x1b]8;;\x07",
            "capture \x1b]8;;https://user@example.test\x07linked",
            "capture \x1b]8;;https://example.test\x1b[0mlinked",
            "capture \x1b]8;;https://example.test\x07unclosed",
            "unsafe\rreplacement",
            "spoof \u{202e}name",
            "line\u{2028}separator",
            "capture \x1b[",
        ] {
            assert!(project_bounded_archive(input).is_none(), "{input:?}");
        }
        assert_eq!(
            project_bounded_archive("").unwrap(),
            ArchivedText::default()
        );
    }

    #[test]
    fn finished_output_replays_rewrites_and_preserves_tabs_and_color() {
        let capture = "heading\tvalue\r\nprogress 0%\r\x1b[2K\x1b[31mready\x1b[0m!\r\n\
                       paylod\x08ad\r\nstart \x1b[7mhighlight\x1b[27m end";
        assert!(project_bounded_archive(capture).is_none());
        let document = project_finished_output(capture, 80).unwrap();
        assert_eq!(
            document.text,
            "heading\tvalue\nready!\npayload\nstart highlight end"
        );
        let [ready, highlight] = document.spans.as_slice() else {
            panic!("unexpected styles: {:?}", document.spans);
        };
        assert_eq!(&document.text[ready.bytes.clone()], "ready");
        assert_eq!(ready.style.foreground, GridColor::Indexed(1));
        assert_eq!(&document.text[highlight.bytes.clone()], "highlight");
        assert!(highlight.style.flags.inverse());
        assert!(project_finished_output("\r\x1b[2Jmust use screen geometry", 80).is_none());
        assert!(project_finished_output("\r\x1b]0;title\x07outside the archive", 80).is_none());
        assert!(project_finished_output("\r\u{202e}spoofed", 80).is_none());
        let faint = project_finished_output("old\r\x1b[K\x1b[2mfaint\x1b[22m strong", 80).unwrap();
        assert_eq!(faint.text, "faint strong");
        assert_eq!(faint.spans.len(), 1);
        assert_eq!(faint.spans[0].bytes, 0..5);
        assert!(faint.spans[0].style.flags.dim());
    }

    #[test]
    fn filtering_uses_replayed_text_and_remaps_spans_and_multiline_links() {
        let capture = "\x1b]8;;https://example.test\x07\x1b[31m保留 一\r\nremove this\r\n保留 二\
              \x1b[0m\x1b]8;;\x07\r\nplain";
        let archive = project_finished_output(capture, 80).unwrap();
        let filtered = filter_archived_output(&archive, "^保留", true, true, false, 0)
            .unwrap()
            .unwrap();
        assert_eq!(filtered.text, "保留 一\n保留 二");
        assert_eq!(filtered.spans.len(), 1);
        assert_eq!(filtered.spans[0].bytes, 0..filtered.text.len());
        assert_eq!(filtered.spans[0].style.foreground, GridColor::Indexed(1));
        assert_eq!(filtered.links.len(), 2);
        assert_eq!(&filtered.text[filtered.links[0].bytes.clone()], "保留 一");
        assert_eq!(&filtered.text[filtered.links[1].bytes.clone()], "保留 二");
        assert!(filtered
            .links
            .iter()
            .all(|link| link.target == "https://example.test"));
        assert!(filter_archived_output(&archive, ".", true, true, false, 0)
            .unwrap()
            .is_none());
        assert!(filter_archived_output(&archive, "[", true, true, false, 0).is_err());
    }

    #[test]
    fn filtering_keeps_blank_lines_between_distinct_style_runs_unstyled() {
        let doc =
            project_bounded_archive("\x1b[31mkeep\x1b[m\n\n\x1b[31mkeep\x1b[m\ndrop").unwrap();
        let filtered = filter_archived_output(&doc, "keep|^$", true, true, false, 0)
            .unwrap()
            .unwrap();
        assert_eq!(filtered.text, "keep\n\nkeep");
        assert_eq!(filtered.spans, doc.spans);
    }

    #[test]
    fn large_filters_keep_multiline_annotations_within_history_limits() {
        use crate::screen_replay::{FinishedDocument, FinishedHistoryFrame};

        let target = format!("https://example.org/{}", "x".repeat(2028));
        let rows = "保留\nskip\n\nskip\n".repeat(750);
        let capture = format!(
            "\x1b[31m\x1b]8;;{target}\x07{rows}\x1b]8;;\x07\x1b[mplain 保留\n\
             \x1b]8;;https://second.test\x07保留\x1b]8;;\x07"
        );
        let mut document = FinishedDocument::capture(&capture, (80, 24)).unwrap();
        document.archive.file_reference_blockers.push(0..rows.len());
        let filtered = filter_archived_output(&document.archive, "保留|^$", true, true, false, 0)
            .unwrap()
            .unwrap();
        let prefix = "保留\n\n".repeat(750);
        assert_eq!(filtered.text, format!("{prefix}plain 保留\n保留"));
        assert_eq!(filtered.spans.len(), 1);
        assert_eq!(filtered.links.len(), 2);
        let first = &filtered.links[0];
        assert_eq!(first.target, target);
        assert_eq!(first.bytes, 0..prefix.len() - 2);
        assert_eq!(filtered.spans[0].bytes, first.bytes);
        assert_eq!(
            filtered.file_reference_blockers,
            std::slice::from_ref(&first.bytes)
        );
        assert_eq!(filtered.links[1].target, "https://second.test");
        assert_eq!(&filtered.text[filtered.links[1].bytes.clone()], "保留");
        document.archive = filtered;
        let frame = document.attach(&document.archive.text, b"record");
        let restored = FinishedHistoryFrame::read(&frame)
            .document(&document.archive.text)
            .unwrap();
        assert_eq!(restored.archive, document.archive);
    }

    #[test]
    fn sparse_and_streamed_filters_match_a_line_oracle_for_every_small_gap() {
        for mask in 0..256u32 {
            let lines: Vec<_> = (0..8)
                .map(|n| {
                    if mask & (1 << n) != 0 {
                        "甲x甲"
                    } else if n % 2 == 0 {
                        ""
                    } else {
                        "🙂"
                    }
                })
                .collect();
            let doc = ArchivedText {
                text: lines.join("\n"),
                ..ArchivedText::default()
            };
            for invert in [false, true] {
                for context in [0, 1, 2, 3, 7, usize::MAX] {
                    let kept: Vec<_> = lines
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &line)| {
                            lines
                                .iter()
                                .enumerate()
                                .any(|(j, text)| {
                                    i.abs_diff(j) <= context && (text.contains('甲') ^ invert)
                                })
                                .then_some(line)
                        })
                        .collect();
                    let expected = (kept.len() < lines.len()).then(|| kept.join("\n"));
                    let actual = filter_archived_output(&doc, "甲", false, true, invert, context)
                        .unwrap()
                        .map(|d| d.text);
                    assert_eq!(
                        actual, expected,
                        "mask={mask} invert={invert} context={context}"
                    );
                    let streamed =
                        retained_line_ranges(&doc.text, context, |s| s.contains('甲') ^ invert);
                    assert_eq!(
                        streamed.map(|ranges| ranges
                            .into_iter()
                            .map(|r| &doc.text[r])
                            .collect::<Vec<_>>()
                            .join("\n")),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn normalized_runs_charge_tabs_and_crlf_at_the_exact_document_limit() {
        let suffix = "\r\n\t界";
        let normalized = "\n\t界";
        let remaining =
            MAX_LAYOUT_UNITS - UNITS_PER_PARAGRAPH - literal_run_layout_units(normalized);
        let prefix = "x".repeat(remaining);
        let capture = format!("{prefix}\x1b[31m{suffix}\x1b[m\r\n");
        let doc = project_bounded_archive(&capture).unwrap();
        assert!(is_bounded_document_text(&doc.text));
        assert_eq!(&doc.text[doc.spans[0].bytes.clone()], normalized);
        assert_eq!(doc.spans[0].bytes.start, remaining);
        assert!(project_bounded_archive(&format!("x{capture}")).is_none());
        for text in [
            "\r\r\nx",
            "\r\nx\r",
            "\r\x1b[m\n",
            "\r\n\u{202e}",
            "\r\n\x7f",
        ] {
            assert!(project_bounded_archive(text).is_none(), "{text:?}");
        }
        for byte in 0..=127u8 {
            let text = char::from(byte).to_string();
            assert_eq!(
                checked_literal_units(&text),
                is_literal_run(&text).then(|| literal_run_layout_units(&text))
            );
        }
    }

    #[test]
    fn filtering_merges_adjacent_context_and_keeps_empty_boundary_lines() {
        let doc = ArchivedText {
            text: "\nA\n1\n2\na\n3\ndrop\n4\nA\n".into(),
            ..ArchivedText::default()
        };
        let filter = |q, regex, invert, context| {
            filter_archived_output(&doc, q, regex, false, invert, context)
                .unwrap()
                .map(|result| result.text)
        };
        assert_eq!(
            filter("a", false, false, 1).unwrap(),
            "\nA\n1\n2\na\n3\n4\nA\n"
        );
        assert_eq!(filter("^$", true, false, 0).unwrap(), "\n");
        assert_eq!(filter("^$", true, true, 0).unwrap(), doc.text.trim());
        assert_eq!(filter("A", false, false, usize::MAX), None);
        assert_eq!(filter("missing", false, false, usize::MAX).unwrap(), "");
        assert_eq!(filter("A\n1", false, false, 0).unwrap(), "");
    }

    #[test]
    fn unicode_filter_preserves_original_byte_offsets_for_blocked_references() {
        let mut doc = project_bounded_archive("drop\r\nİ.py\r\nΟΣ\r\nI.PY").unwrap();
        let start = doc.text.find('İ').unwrap();
        doc.file_reference_blockers.push(start..doc.text.len());
        let filter = |q| {
            filter_archived_output(&doc, q, false, false, false, 0)
                .unwrap()
                .unwrap()
        };
        let filtered = filter("i");
        assert_eq!(filtered.text, "İ.py\nI.PY");
        assert_eq!(filtered.file_reference_blockers, [0..5, 6..10]);
        assert_eq!(filter("i\u{307}").text, "İ.py");
        assert_eq!(filter("ος").text, "ΟΣ");
        // A raw uppercase sigma can occur in a final position even when
        // the needle alone would lowercase to the non-final form.
        assert_eq!(filter("Σ").text, "");
        assert_eq!(filter("İ").text, "İ.py");
        let mixed = project_bounded_archive("中文 ABC\n中文 abc\nother").unwrap();
        let inverse = filter_archived_output(&mixed, "中文 abc", false, false, true, 0)
            .unwrap()
            .unwrap();
        assert_eq!(inverse.text, "other");
    }

    #[test]
    fn literal_case_covers_the_toolchains_non_ascii_lowercase_mappings() {
        // Guard the shortcuts against changes to Rust's Unicode tables.
        // A non-ASCII mapping must force full conversion for every output
        // character, including either half of an expansion.
        for ch in '\u{80}'..=char::MAX {
            let lower = ch.to_lowercase();
            if lower.clone().eq([ch]) {
                continue;
            }
            for scalar in lower {
                let mut buf = [0; 4];
                assert!(
                    literal_case(scalar.encode_utf8(&mut buf)) == LiteralCase::Unicode,
                    "{ch:?}"
                );
                if scalar == 'i' {
                    assert!(ch.to_lowercase().eq(['i', '\u{307}']));
                }
            }
        }
    }

    #[test]
    fn literal_filters_match_whole_line_lowercasing_across_scripts() {
        let doc = ArchivedText {
            text: "中文 I.PY\n中文 İ.py\nİ\nKelvin\nAΣ\nΑΣΑ\nÉ\n\n末行\n".into(),
            ..ArchivedText::default()
        };
        let lines: Vec<_> = doc.text.split('\n').collect();
        for query in [
            "中文",
            "失踪",
            "中文 i.py",
            "i",
            "i.",
            "\u{307}",
            "K",
            "Σ",
            "ς",
            "é",
            "É\n",
        ] {
            let lower = query.to_lowercase();
            for invert in [false, true] {
                for context in [0, 1, 3, usize::MAX] {
                    let mut keep = vec![false; lines.len()];
                    for (i, line) in lines.iter().enumerate() {
                        if line.to_lowercase().contains(&lower) ^ invert {
                            let end = i.saturating_add(context).min(lines.len() - 1);
                            keep[i.saturating_sub(context)..=end].fill(true);
                        }
                    }
                    let expected = lines
                        .iter()
                        .zip(keep)
                        .filter_map(|(line, keep)| keep.then_some(*line))
                        .collect::<Vec<_>>();
                    let actual =
                        filter_archived_output(&doc, query, false, false, invert, context).unwrap();
                    assert_eq!(
                        actual.map(|doc| doc.text),
                        (expected.len() < lines.len()).then(|| expected.join("\n")),
                        "{query:?}, invert={invert}, context={context}"
                    );
                }
            }
        }
    }

    #[test]
    fn long_outputs_keep_their_tail_and_charge_blank_paragraphs() {
        let capture = format!(
            "{}\x1b[31mtail witness\x1b[0m\r\n",
            "visible line\r\n".repeat(1200)
        );
        let document = project_bounded_archive(&capture).expect("full archived text");
        assert_eq!(document.text.lines().count(), 1201);
        assert!(document.text.ends_with("\ntail witness"));
        assert_eq!(
            &document.text[document.spans[0].bytes.clone()],
            "tail witness"
        );

        let empty_paragraphs = "\n".repeat(MAX_LAYOUT_UNITS / UNITS_PER_PARAGRAPH + 1);
        assert!(project_bounded_archive(&empty_paragraphs).is_none());
        assert!(project_bounded_archive(&"a".repeat(MAX_LAYOUT_UNITS + 1)).is_none());
    }
}
