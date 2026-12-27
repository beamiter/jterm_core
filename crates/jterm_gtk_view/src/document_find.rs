//! Highlight byte ranges from completed-document Find and cross-block jumps.
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

const TAG: &str = "block-document-find";
const CURRENT: &str = "block-document-find-current";
const SLICE: Duration = Duration::from_millis(4);
const MAX_PER_SLICE: usize = 256;

// Both scanners emit disjoint ranges in order. Visit each UTF-8 prefix
// once, preserving the byte-to-character mapping across lines and CRLF.
fn character_ranges(text: &str, ranges: Vec<Range<usize>>) -> Vec<Range<i32>> {
    let (mut byte, mut character) = (0, 0);
    ranges
        .into_iter()
        .filter_map(|range| {
            let start = character + text.get(byte..range.start)?.chars().count() as i32;
            let end = start + text.get(range.clone())?.chars().count() as i32;
            (byte, character) = (range.end, end);
            (end > start).then_some(start..end)
        })
        .collect()
}

// Removing thousands of tag boundaries from one long line in a single GTK
// operation repeatedly walks the same fragments. Clear from the front in
// small groups, skipping unmarked text and keeping long solid spans whole.
fn remove(buffer: &gtk::TextBuffer, tag: &gtk::TextTag) {
    let mut cursor = buffer.start_iter();
    while !cursor.is_end() && (cursor.has_tag(tag) || cursor.forward_to_tag_toggle(Some(tag))) {
        let start = cursor;
        cursor.forward_to_tag_toggle(Some(tag));
        cursor.forward_chars(256);
        buffer.remove_tag(tag, &start, &cursor);
    }
    // Retire the identity checked by any pending slices.
    buffer.tag_table().remove(tag);
}

// Coalesce only the work sent to GTK. Adjacent matches can have different
// widths and must retain their original ordinal and selection boundaries.
fn paint_ranges(ranges: &[Range<i32>]) -> Vec<Range<i32>> {
    let mut spans: Vec<Range<i32>> = Vec::new();
    for range in ranges {
        if let Some(last) = spans.last_mut().filter(|last| last.end == range.start) {
            last.end = range.end;
        } else {
            spans.push(range.clone());
        }
    }
    spans
}

/// Drop the two search styles without changing user selection or ANSI tags.
pub fn clear(view: &gtk::TextView) {
    clear_buffer(&view.buffer());
}

fn clear_buffer(buffer: &gtk::TextBuffer) {
    for name in [CURRENT, TAG] {
        if let Some(tag) = buffer.tag_table().lookup(name) {
            remove(buffer, &tag);
        }
    }
}

/// One active occurrence per pane. The cursor holds no widget or buffer alive.
/// Other matches stay highlighted while stepping between finished documents.
#[derive(Clone, Default)]
pub struct DocumentCursor(Rc<Cell<Option<Marker>>>);

struct Marker {
    buffer: glib::WeakRef<gtk::TextBuffer>,
    tag: gtk::TextTag,
    range: Range<i32>,
}

impl DocumentCursor {
    /// Retire the exact mark when focus moves to a live terminal surface.
    pub fn clear(&self) {
        let Some(marker) = self.0.take() else { return };
        let Some(buffer) = marker.buffer.upgrade() else {
            return;
        };
        if buffer.tag_table().lookup(CURRENT).as_ref() != Some(&marker.tag) {
            return;
        }
        // Keep this tag available for the next step. Removing it from the
        // table on every F3 would walk the whole document for a single hit.
        if marker.range.end <= buffer.char_count() {
            let start = buffer.iter_at_offset(marker.range.start);
            if start.has_tag(&marker.tag) {
                buffer.remove_tag(
                    &marker.tag,
                    &start,
                    &buffer.iter_at_offset(marker.range.end),
                );
                return;
            }
        }
        remove(&buffer, &marker.tag);
    }

    fn mark(&self, buffer: &gtk::TextBuffer, range: Range<i32>) {
        if range.is_empty() {
            return;
        }
        let table = buffer.tag_table();
        let tag = table.lookup(CURRENT).unwrap_or_else(|| {
            // Give the active occurrence both a distinct color and underline.
            // Avoid font-size or weight changes that would alter line wrapping.
            let tag = gtk::TextTag::builder()
                .name(CURRENT)
                .background("#6adbd1")
                .foreground("#062225")
                .underline(gtk::pango::Underline::Single)
                .build();
            table.add(&tag);
            tag
        });
        self.0.set(Some(Marker {
            buffer: buffer.downgrade(),
            tag: tag.clone(),
            range: range.clone(),
        }));
        buffer.apply_tag(
            &tag,
            &buffer.iter_at_offset(range.start),
            &buffer.iter_at_offset(range.end),
        );
    }

    /// Select a cross-block result even if the chosen occurrence lies beyond
    /// the highlight budget. Empty regex hits place a caret without painting
    /// an unrelated character. The matching surface stays read-only.
    pub fn jump(
        &self,
        view: &gtk::TextView,
        scanned: &str,
        selected: Range<usize>,
        highlights: Vec<Range<usize>>,
    ) -> bool {
        let (Some(prefix), Some(hit)) = (scanned.get(..selected.start), scanned.get(selected))
        else {
            return false;
        };
        let start = prefix.chars().count() as i32;
        let range = start..start + hit.chars().count() as i32;
        let Some(index) = DocumentMatches::build(view, Some(scanned), highlights, false) else {
            return false;
        };
        index.select_range(view, range, self)
    }
}

/// Indexed completed-document matches. The offsets are valid only for the
/// exact scan and source buffer. Deferred painting keeps the index alive
/// without retaining a closed card or a replaced buffer.
pub struct DocumentMatches {
    view: glib::WeakRef<gtk::TextView>,
    buffer: glib::WeakRef<gtk::TextBuffer>,
    tag: gtk::TextTag,
    hits: Box<[Range<i32>]>,
    changed: Rc<Cell<bool>>,
    handler: Option<glib::SignalHandlerId>,
}

impl Drop for DocumentMatches {
    fn drop(&mut self) {
        if let (Some(buffer), Some(id)) = (self.buffer.upgrade(), self.handler.take()) {
            buffer.disconnect(id);
        }
    }
}

impl DocumentMatches {
    /// Incremental Find requires one valid nonempty range per ordinal. Reject
    /// the entire index if even one range would change navigation order.
    pub fn install(
        view: &gtk::TextView,
        scanned: &str,
        ranges: Vec<Range<usize>>,
    ) -> Option<Rc<Self>> {
        Self::build(view, Some(scanned), ranges, true)
    }

    fn build(
        view: &gtk::TextView,
        scanned: Option<&str>,
        ranges: Vec<Range<usize>>,
        indexed: bool,
    ) -> Option<Rc<Self>> {
        let buffer = view.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        if scanned.is_some_and(|snapshot| snapshot != text.as_str()) {
            return None;
        }
        let count = ranges.len();
        let hits = character_ranges(&text, ranges);
        if indexed && (hits.is_empty() || hits.len() != count) {
            return None;
        }
        let tag = gtk::TextTag::builder()
            .name(TAG)
            .background("#82511d")
            .foreground("#ffffff")
            .build();
        let changed = Rc::new(Cell::new(false));
        let cancelled = changed.clone();
        let index = Rc::new(Self {
            view: view.downgrade(),
            buffer: buffer.downgrade(),
            tag,
            hits: hits.into_boxed_slice(),
            changed,
            handler: Some(buffer.connect_changed(move |_| cancelled.set(true))),
        });
        // Only a valid scan may replace the preceding highlights. Watch
        // changes before removal because GTK callbacks can edit the text.
        clear_buffer(&buffer);
        let table = buffer.tag_table();
        if index.changed.get()
            || view.buffer() != buffer
            || table.lookup(TAG).is_some()
            || !table.add(&index.tag)
        {
            return None;
        }
        index.paint_in_slices();
        index.is_current().then_some(index)
    }

    fn owns(&self, buffer: &gtk::TextBuffer) -> bool {
        buffer.tag_table().lookup(TAG).as_ref() == Some(&self.tag)
    }

    /// A same-length edit, new search or replacement buffer retires this index.
    pub fn is_current(&self) -> bool {
        let (Some(view), Some(buffer)) = (self.view.upgrade(), self.buffer.upgrade()) else {
            return false;
        };
        !self.changed.get() && view.buffer() == buffer && self.owns(&buffer)
    }

    /// The caller is retiring Find. Only reset the original, unchanged
    /// document. A later pass may already own the same text view.
    pub fn clear(&self) {
        let Some(buffer) = self.buffer.upgrade() else {
            return;
        };
        if self.owns(&buffer) {
            clear_buffer(&buffer);
            if !self.changed.get()
                && self
                    .view
                    .upgrade()
                    .is_some_and(|view| view.buffer() == buffer)
                && buffer.tag_table().lookup(TAG).is_none()
            {
                buffer.place_cursor(&buffer.start_iter());
            }
        }
    }

    pub fn select(&self, view: &gtk::TextView, occurrence: usize, cursor: &DocumentCursor) -> bool {
        self.hits
            .get(occurrence)
            .is_some_and(|range| self.select_range(view, range.clone(), cursor))
    }

    fn select_range(
        &self,
        view: &gtk::TextView,
        range: Range<i32>,
        cursor: &DocumentCursor,
    ) -> bool {
        if self.view.upgrade().as_ref() != Some(view) || !self.is_current() {
            return false;
        }
        cursor.clear();
        if !self.is_current() {
            return false;
        }
        let buffer = view.buffer();
        // Keep keyboard and programmatic selection independent of X11 PRIMARY.
        let primary = view.is_realized().then(|| view.primary_clipboard());
        if let Some(clipboard) = &primary {
            buffer.remove_selection_clipboard(clipboard);
        }
        if self.is_current() {
            buffer.select_range(
                &buffer.iter_at_offset(range.end),
                &buffer.iter_at_offset(range.start),
            );
        }
        if let Some(clipboard) = &primary {
            buffer.add_selection_clipboard(clipboard);
        }
        if !self.is_current() {
            return false;
        }
        cursor.mark(&buffer, range.clone());
        // Both selection and tag application can synchronously replace text.
        if !self.is_current() {
            return false;
        }
        if view
            .vadjustment()
            .is_some_and(|adj| adj.upper() - adj.lower() > adj.page_size())
        {
            // Leave room for neighboring lines near a viewport edge. Do not
            // recenter every step when the next match is already in view.
            view.scroll_to_iter(
                &mut buffer.iter_at_offset(range.start),
                0.15,
                false,
                0.0,
                0.0,
            );
        }
        self.is_current()
    }

    fn paint_in_slices(self: &Rc<Self>) {
        let mut spans = paint_ranges(&self.hits);
        let pending = self.clone();
        let mut paint_slice = move || {
            let Some(buffer) = pending.buffer.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let start = Instant::now();
            for _ in 0..MAX_PER_SLICE {
                if !pending.is_current() {
                    if pending.owns(&buffer) {
                        clear_buffer(&buffer);
                    }
                    return glib::ControlFlow::Break;
                }
                // Insert backwards to avoid repeatedly walking the growing
                // number of tag boundaries on a single very long line.
                let Some(range) = spans.pop() else {
                    return glib::ControlFlow::Break;
                };
                buffer.apply_tag(
                    &pending.tag,
                    &buffer.iter_at_offset(range.start),
                    &buffer.iter_at_offset(range.end),
                );
                if start.elapsed() >= SLICE {
                    break;
                }
            }
            glib::ControlFlow::Continue
        };
        if paint_slice().is_continue() {
            glib::idle_add_local(paint_slice);
        }
    }
}

/// Paint arbitrary match ranges without moving the selection or taking focus.
/// Cross-block searches permit empty regular-expression hits.
pub fn paint(view: &gtk::TextView, ranges: Vec<Range<usize>>) {
    let _ = DocumentMatches::build(view, None, ranges, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_ranges_follow_scalar_offsets_after_unicode_and_line_breaks() {
        let text = "🙂e\u{301}错 \r\n界错\n错 ";
        let hits = text
            .match_indices('错')
            .map(|(i, c)| i..i + c.len())
            .collect();
        assert_eq!(character_ranges(text, hits), vec![3..4, 8..9, 10..11]);
    }

    #[test]
    fn dense_hits_merge_for_paint_only() {
        let text = "界🙂".repeat(5_000);
        let hits = text
            .char_indices()
            .map(|(i, c)| i..i + c.len_utf8())
            .collect();
        let ranges = character_ranges(&text, hits);
        let spans = paint_ranges(&ranges);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0], 0..10_000);
        assert_eq!(ranges.len(), 10_000);
        assert_eq!(ranges[9_999], 9_999..10_000);
        assert_eq!(paint_ranges(&[1..2, 2..3, 4..5, 5..6]), vec![1..3, 4..6]);
    }

    #[test]
    fn invalid_or_empty_ranges_do_not_shift_later_highlights() {
        assert_eq!(
            character_ranges("甲 x 乙", vec![0..1, 1..3, 0..0, 0..3, 7..20, 4..5, 6..9]),
            vec![0..1, 2..3, 4..5]
        );
        assert!(character_ranges("", vec![]).is_empty());
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn only_the_current_match_stands_out_across_cards_and_replaced_searches() {
        gtk::init().unwrap();
        let cursor = DocumentCursor::default();
        let view = gtk::TextView::new();
        let buffer = view.buffer();
        let text = "a界界 e\u{301}🙂";
        buffer.set_text(text);
        let hits = || vec![1..4, 4..7, 8..11];
        let index = DocumentMatches::install(&view, text, hits()).unwrap();
        assert!(index.select(&view, 1, &cursor));
        let current = buffer.tag_table().lookup(CURRENT).unwrap();
        let normal = buffer.tag_table().lookup(TAG).unwrap();
        assert!(current.priority() > normal.priority());
        assert_ne!(current.background_rgba(), normal.background_rgba());
        assert_eq!(current.underline(), gtk::pango::Underline::Single);
        for offset in [1, 2] {
            let at = buffer.iter_at_offset(offset);
            assert!(at.has_tag(&normal));
            assert_eq!(at.has_tag(&current), offset == 2);
        }
        assert!(index.select(&view, 2, &cursor));
        assert!(!buffer.iter_at_offset(2).has_tag(&current));
        assert!(buffer.iter_at_offset(4).has_tag(&current));
        assert!(buffer.iter_at_offset(5).has_tag(&current));

        // Stale input cannot take the current styles or selection away.
        assert!(!cursor.jump(&view, "abc", 1..2, vec![]));
        assert!(!cursor.jump(&view, text, 2..4, vec![]));
        assert!(index.is_current());
        assert!(buffer.iter_at_offset(4).has_tag(&current));

        let other = gtk::TextView::new();
        let second = other.buffer();
        second.set_text(text);
        let first_only = || std::iter::once(1..4).collect();
        // The chosen hit lies beyond the background paint budget.
        assert!(cursor.jump(&other, text, 11..15, first_only()));
        assert!(!buffer.iter_at_offset(4).has_tag(&current));
        assert!(buffer.iter_at_offset(4).has_tag(&normal));
        let selected = second.tag_table().lookup(CURRENT).unwrap();
        assert!(second.iter_at_offset(6).has_tag(&selected));
        let (start, end) = second.selection_bounds().unwrap();
        assert_eq!(second.text(&start, &end, true), "🙂");
        cursor.clear();
        assert!(!second.iter_at_offset(6).has_tag(&selected));
        assert!(cursor.jump(&other, text, 7..7, first_only()));
        assert!(!second.has_selection());
        assert_eq!(second.cursor_position(), 3);
        assert!(second.tag_table().lookup(CURRENT).is_none());

        // Reinstalling an identical query still retires the old pass.
        let newer = DocumentMatches::install(&view, text, hits()).unwrap();
        assert!(newer.select(&view, 0, &cursor));
        assert!(!index.select(&view, 1, &cursor));
        index.clear();
        assert!(newer.is_current() && buffer.has_selection());
        newer.clear();
        assert!(!buffer.has_selection());
        assert!(buffer.tag_table().lookup(CURRENT).is_none());
        assert!(buffer.tag_table().lookup(TAG).is_none());
        clear(&other);

        let weak = view.downgrade();
        drop(view);
        assert!(weak.upgrade().is_none());
        assert!(!newer.is_current());
    }
}
