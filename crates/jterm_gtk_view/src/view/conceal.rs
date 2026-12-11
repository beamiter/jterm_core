use gtk4::{gdk, graphene, gsk, gsk::prelude::*, pango, prelude::*};
const MARKER: &str = "jterm-concealed-";
pub(super) fn tag_name() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{MARKER}{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}
pub(super) fn rectangles(view: &gtk4::TextView) -> Vec<graphene::Rect> {
    rectangles_excluding(view, &std::collections::HashSet::new())
}
pub(super) fn rectangles_excluding(
    view: &gtk4::TextView,
    skipped: &std::collections::HashSet<i32>,
) -> Vec<graphene::Rect> {
    let buffer = view.buffer();
    let mut visible_x = None;
    if (0..buffer.line_count()).all(|line| skipped.contains(&line)) {
        return Vec::new();
    }
    let mut tags = Vec::new();
    buffer.tag_table().foreach(|tag| {
        if tag.name().is_some_and(|name| name.starts_with(MARKER)) {
            tags.push(tag.clone());
        }
    });
    let buffer_end = buffer.end_iter();
    let mut masks = Vec::new();
    let mut paragraph_directions = std::collections::HashMap::new();
    let mut x_cache: Option<Option<RowXCache>> = None;
    for tag in tags {
        let mut position = buffer.start_iter();
        while position < buffer_end {
            if !position.has_tag(&tag) && !position.forward_to_tag_toggle(Some(&tag)) {
                break;
            }
            let mut end = position;
            if !end.forward_to_tag_toggle(Some(&tag)) {
                end = buffer_end;
            }
            while position < end {
                if skipped.contains(&position.line()) {
                    let mut stop = position;
                    stop.forward_to_line_end();
                    if stop == position {
                        stop.forward_char();
                    }
                    // This row is fully supplied by owned geometry; skip
                    // its remaining tag spans as well as this single span.
                    position = stop;
                    continue;
                }
                if position.ends_line() {
                    if !position.forward_char() {
                        break;
                    }
                    continue;
                }
                let line = *paragraph_directions
                    .entry(position.line())
                    .or_insert_with(|| {
                        let mut start = position;
                        start.set_line_offset(0);
                        let mut stop = start;
                        stop.forward_to_line_end();
                        let text = buffer.text(&start, &stop, true);
                        let rtl = match pango::find_base_dir(&text) {
                            pango::Direction::Rtl
                            | pango::Direction::WeakRtl
                            | pango::Direction::TtbRtl => true,
                            pango::Direction::Ltr
                            | pango::Direction::WeakLtr
                            | pango::Direction::TtbLtr => false,
                            _ => view.direction() == gtk4::TextDirection::Rtl,
                        };
                        let (y, height) = view.line_yrange(&position);
                        let group = if !rtl
                            && text.is_ascii()
                            && text.len() >= 64
                            && fragmented(start, stop, &tag)
                        {
                            x_cache
                                .get_or_insert_with(|| RowXCache::new(view))
                                .as_mut()
                                .and_then(|cache| cache.group(view, start, stop, &text))
                        } else {
                            None
                        };
                        (rtl, text.is_ascii(), y, height, stop, group)
                    });
                if !line.0 && line.1 {
                    // Entirely ASCII LTR paragraphs have no bidi reordering
                    // or combining clusters. Endpoint union equals cursor union.
                    // The immutable paragraph end was already found above.
                    // Rescanning segmented tag runs for every concealed span
                    // is quadratic on alternating styles.
                    let mut stop = line.4;
                    if stop > end {
                        stop = end;
                    }
                    let first = if let Some(cache) = x_cache.as_mut().and_then(Option::as_mut) {
                        cache.location(view, &position, line.5)
                    } else {
                        let r = view.iter_location(&position);
                        (r.x(), r.width())
                    };
                    let mut final_char = stop;
                    final_char.backward_char();
                    let last = if final_char == position {
                        first
                    } else {
                        if let Some(cache) = x_cache.as_mut().and_then(Option::as_mut) {
                            cache.location(view, &final_char, line.5)
                        } else {
                            let r = view.iter_location(&final_char);
                            (r.x(), r.width())
                        }
                    };
                    let left = first.0.min(first.0 + first.1);
                    let right = last.0.max(last.0 + last.1);
                    let (x, y) =
                        view.buffer_to_window_coords(gtk4::TextWindowType::Widget, left, line.2);
                    if right > left {
                        masks.push(graphene::Rect::new(
                            x as f32,
                            y as f32,
                            (right - left) as f32,
                            line.3 as f32,
                        ));
                    }
                    position = stop;
                    continue;
                }
                let mut part_end = position;
                if !part_end.forward_cursor_position() || part_end > end {
                    part_end = end;
                }
                let first = view.iter_location(&position);
                let mut left = first.x().min(first.x() + first.width());
                let mut right = first.x().max(first.x() + first.width());
                let mut character = position;
                while character < part_end {
                    let area = view.iter_location(&character);
                    left = left.min(area.x()).min(area.x() + area.width());
                    right = right.max(area.x()).max(area.x() + area.width());
                    if !character.forward_char() {
                        break;
                    }
                }
                // Strong/weak carets disambiguate visual edges at bidi joins.
                // Cursor clusters also account for fallback glyphs whose ink
                // extends beyond the per-scalar rectangle (e.g. Indic tofu).
                let paragraph_rtl = line.0;
                // GTK character widths carry the resolved visual direction.
                // Strong/weak means paragraph/opposite affinity, not nearest
                // ink: fallback combining glyphs can have an independent box
                // absent from their scalar rectangle.
                let run_rtl = if first.width() < 0 {
                    true
                } else if first.width() > 0 {
                    false
                } else {
                    paragraph_rtl
                };
                let caret = |iter: &gtk4::TextIter| {
                    let (strong, weak) = view.cursor_locations(Some(iter));
                    if run_rtl == paragraph_rtl {
                        strong.x()
                    } else {
                        weak.x()
                    }
                };
                let start_x = caret(&position);
                let end_x = caret(&part_end);
                left = left.min(start_x).min(end_x);
                right = right.max(start_x).max(end_x);
                if run_rtl != paragraph_rtl
                    && part_end.offset() - position.offset() > 1
                    && position.is_cursor_position()
                    && part_end.is_cursor_position()
                {
                    // GtkTextIter rectangles and caret positions can miss
                    // part of a shaped grapheme at a bidi boundary. Check
                    // the exposed pixels against the native hit map.
                    let y = first.y().saturating_add(first.height() / 2);
                    let belongs = |x| {
                        view.iter_at_position(x, y)
                            .is_some_and(|(hit, _)| hit >= position && hit < part_end)
                    };
                    let viewport = visible_x.get_or_insert_with(|| {
                        let visible = view.visible_rect();
                        visible.x()..visible.x().saturating_add(visible.width())
                    });
                    let mut x = left.min(viewport.end);
                    while x > viewport.start && belongs(x - 1) {
                        x -= 1;
                        left = x;
                    }
                    let mut x = right.max(viewport.start);
                    while x < viewport.end && belongs(x) {
                        x += 1;
                        right = x;
                    }
                }
                let (line_y, height) = view.line_yrange(&position);
                let (x, y) =
                    view.buffer_to_window_coords(gtk4::TextWindowType::Widget, left, line_y);
                if right > left {
                    masks.push(graphene::Rect::new(
                        x as f32,
                        y as f32,
                        (right - left) as f32,
                        height as f32,
                    ));
                }
                position = part_end;
            }
        }
    }
    merge_adjacent(masks)
}

// One synchronous immutable TextView snapshot only. Exact text + complete tag
// toggle runs identify shaping; no font, glyph-per-cell or ligature assumption.
const MAX_KEY: usize = 64 * 1024;
const MAX_RETAINED: usize = 256 * 1024;
struct RowEntry {
    key: Vec<u8>,
    x: Vec<Option<(i32, i32)>>,
}
struct RowXCache {
    entries: Vec<RowEntry>,
    retained: usize,
    context: pango::Context,
    serial: u32,
    font_serial: Option<u32>,
    invalid: std::rc::Rc<std::cell::Cell<bool>>,
    signals: Vec<(gtk4::glib::Object, gtk4::glib::SignalHandlerId)>,
    _tags: Vec<gtk4::TextTag>,
    selection: Option<(gtk4::TextIter, gtk4::TextIter)>,
}
impl Drop for RowXCache {
    fn drop(&mut self) {
        for (object, id) in self.signals.drain(..) {
            object.disconnect(id);
        }
    }
}
impl RowXCache {
    fn new(view: &gtk4::TextView) -> Option<Self> {
        if view.wrap_mode() != gtk4::WrapMode::None || view.direction() != gtk4::TextDirection::Ltr
        {
            return None;
        }
        let buffer = view.buffer();
        let table = buffer.tag_table();
        if table.size() > 1024 {
            return None;
        }
        let mut tags = Vec::new();
        let mut wrapped = false;
        table.foreach(|tag| {
            wrapped |= tag.property::<bool>("wrap-mode-set");
            tags.push(tag.clone());
        });
        if wrapped {
            return None;
        }
        let invalid = std::rc::Rc::new(std::cell::Cell::new(false));
        let mut signals = Vec::new();
        let flag = invalid.clone();
        signals.push((
            table.clone().upcast(),
            table.connect_tag_changed(move |_, _, _| flag.set(true)),
        ));
        let flag = invalid.clone();
        signals.push((
            table.clone().upcast(),
            table.connect_tag_added(move |_, _| flag.set(true)),
        ));
        let flag = invalid.clone();
        signals.push((
            table.clone().upcast(),
            table.connect_tag_removed(move |_, _| flag.set(true)),
        ));
        let flag = invalid.clone();
        signals.push((
            buffer.clone().upcast(),
            buffer.connect_changed(move |_| flag.set(true)),
        ));
        let flag = invalid.clone();
        signals.push((
            buffer.clone().upcast(),
            buffer.connect_mark_set(move |_, _, _| flag.set(true)),
        ));
        let selection = buffer.selection_bounds();
        let context = view.pango_context();
        let serial = context.serial();
        let font_serial = context.font_map().map(|map| map.serial());
        Some(Self {
            entries: Vec::new(),
            retained: 0,
            context,
            serial,
            font_serial,
            invalid,
            signals,
            _tags: tags,
            selection,
        })
    }
    fn valid(&self) -> bool {
        !self.invalid.get()
            && self.context.serial() == self.serial
            && self.context.font_map().map(|map| map.serial()) == self.font_serial
    }
    fn append_tags(key: &mut Vec<u8>, mut tags: Vec<gtk4::TextTag>) -> Option<()> {
        if tags.len() > 1024 {
            return None;
        }
        tags.sort_by_key(|tag| (tag.priority(), tag.as_ptr() as usize));
        let bytes = 4 + tags.len() * (std::mem::size_of::<usize>() + 4);
        if bytes > MAX_KEY.saturating_sub(key.len()) {
            return None;
        }
        key.extend_from_slice(&(tags.len() as u32).to_le_bytes());
        for tag in tags {
            key.extend_from_slice(&(tag.as_ptr() as usize).to_le_bytes());
            key.extend_from_slice(&tag.priority().to_le_bytes());
        }
        Some(())
    }
    fn group(
        &mut self,
        view: &gtk4::TextView,
        start: gtk4::TextIter,
        end: gtk4::TextIter,
        text: &str,
    ) -> Option<usize> {
        if !self.valid() || text.len() > 4096 || !text.is_ascii() {
            return None;
        }
        let mut key = Vec::with_capacity(text.len() + 512);
        key.extend_from_slice(&(text.len() as u32).to_le_bytes());
        key.extend_from_slice(text.as_bytes());
        let selected = self
            .selection
            .filter(|(a, z)| *a < end && *z > start)
            .map(|(a, z)| {
                (
                    if a < start { 0 } else { a.line_offset() },
                    if z > end {
                        text.len() as i32
                    } else {
                        z.line_offset()
                    },
                )
            });
        key.extend_from_slice(&selected.map_or(-1, |p| p.0).to_le_bytes());
        key.extend_from_slice(&selected.map_or(-1, |p| p.1).to_le_bytes());
        Self::append_tags(&mut key, start.tags())?;
        let mut at = start;
        while at.forward_to_tag_toggle(None::<&gtk4::TextTag>) && at <= end {
            if MAX_KEY.saturating_sub(key.len()) < 4 {
                return None;
            }
            key.extend_from_slice(&(at.line_offset() as u32).to_le_bytes());
            Self::append_tags(&mut key, at.toggled_tags(false))?;
            Self::append_tags(&mut key, at.toggled_tags(true))?;
        }
        if !self.valid() {
            return None;
        }
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            return Some(index);
        }
        let length = text.len() + 1;
        let bytes = key
            .capacity()
            .checked_add(length.checked_mul(std::mem::size_of::<Option<(i32, i32)>>())?)?;
        if self.entries.len() >= 16 || bytes > MAX_RETAINED.saturating_sub(self.retained) {
            return None;
        }
        self.retained += bytes;
        let index = self.entries.len();
        self.entries.push(RowEntry {
            key,
            x: vec![None; length],
        });
        let _ = view;
        Some(index)
    }
    fn location(
        &mut self,
        view: &gtk4::TextView,
        at: &gtk4::TextIter,
        group: Option<usize>,
    ) -> (i32, i32) {
        let offset = at.line_offset() as usize;
        if self.valid() {
            if let Some(value) = group
                .and_then(|i| self.entries.get(i))
                .and_then(|e| e.x.get(offset))
                .copied()
                .flatten()
            {
                return value;
            }
        }
        let r = view.iter_location(at);
        let value = (r.x(), r.width());
        if self.valid() {
            if let Some(slot) = group
                .and_then(|i| self.entries.get_mut(i))
                .and_then(|e| e.x.get_mut(offset))
            {
                *slot = Some(value);
            }
        }
        value
    }
}
fn fragmented(start: gtk4::TextIter, end: gtk4::TextIter, tag: &gtk4::TextTag) -> bool {
    let mut at = start;
    let mut ranges = 0;
    while at < end {
        if !at.has_tag(tag) && !at.forward_to_tag_toggle(Some(tag)) {
            break;
        }
        if at >= end {
            break;
        }
        ranges += 1;
        if ranges >= 8 {
            return true;
        }
        if !at.forward_to_tag_toggle(Some(tag)) {
            break;
        }
    }
    false
}

pub(super) fn merge_adjacent(mut areas: Vec<graphene::Rect>) -> Vec<graphene::Rect> {
    areas.sort_by(|a, b| {
        a.y()
            .total_cmp(&b.y())
            .then(a.height().total_cmp(&b.height()))
            .then(a.x().total_cmp(&b.x()))
    });
    let mut merged: Vec<graphene::Rect> = Vec::with_capacity(areas.len());
    for area in areas {
        if let Some(last) = merged.last_mut().filter(|last| {
            last.y() == area.y()
                && last.height() == area.height()
                && area.x() <= last.x() + last.width()
        }) {
            *last = last.union(&area);
        } else {
            merged.push(area);
        }
    }
    merged
}

// Intersect a glyph's logical advance with the union of concealed cells.
// Partial coverage must clip, whether the hidden part leads or trails a
// shaped ligature; its starting pen alone does not determine ownership.
fn coverage(
    start: graphene::Point,
    end: graphene::Point,
    masks: &[graphene::Rect],
) -> (bool, bool) {
    let mut intervals = Vec::new();
    for area in masks {
        let mut lo = 0f32;
        let mut hi = 1f32;
        let mut hit = true;
        for (origin, delta, min, max) in [
            (
                start.x(),
                end.x() - start.x(),
                area.x(),
                area.x() + area.width(),
            ),
            (
                start.y(),
                end.y() - start.y(),
                area.y(),
                area.y() + area.height(),
            ),
        ] {
            if delta.abs() < f32::EPSILON {
                if origin < min || origin >= max {
                    hit = false;
                    break;
                }
            } else {
                let a = (min - origin) / delta;
                let b = (max - origin) / delta;
                lo = lo.max(a.min(b));
                hi = hi.min(a.max(b));
            }
        }
        if hit && hi > lo {
            intervals.push((lo.max(0.), hi.min(1.)));
        }
    }
    if intervals.is_empty() {
        return (false, false);
    }
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered = 0f32;
    for (start, end) in intervals {
        if start > covered + 0.00001 {
            return (false, true);
        }
        covered = covered.max(end);
    }
    (covered >= 0.99999, true)
}

struct Band {
    y: f32,
    bottom: f32,
    start: usize,
    end: usize,
}
struct Areas<'a> {
    all: &'a [graphene::Rect],
    bands: Vec<Band>,
    indexed: bool,
    integer_x_edges: bool,
    full_mask: std::cell::OnceCell<gsk::RenderNode>,
}
impl<'a> Areas<'a> {
    fn new(all: &'a [graphene::Rect]) -> Self {
        let mut bands: Vec<Band> = Vec::new();
        let mut indexed = true;
        let mut integer_x_edges = true;
        for (index, area) in all.iter().enumerate() {
            integer_x_edges &= area.x().fract() == 0.0 && area.width().fract() == 0.0;
            if let Some(last) = bands
                .last_mut()
                .filter(|last| last.y == area.y() && last.bottom == area.y() + area.height())
            {
                if all[index - 1].x() + all[index - 1].width() >= area.x() {
                    indexed = false;
                }
                last.end = index + 1;
            } else {
                if bands.last().is_some_and(|last| last.bottom > area.y()) {
                    indexed = false;
                }
                bands.push(Band {
                    y: area.y(),
                    bottom: area.y() + area.height(),
                    start: index,
                    end: index + 1,
                });
            }
        }
        Self {
            all,
            bands,
            indexed,
            integer_x_edges,
            full_mask: std::cell::OnceCell::new(),
        }
    }
    fn candidates(&self, bounds: &graphene::Rect) -> Vec<&graphene::Rect> {
        if !self.indexed {
            return self.all.iter().collect();
        }
        let first = self.bands.partition_point(|band| band.bottom < bounds.y());
        let last = self
            .bands
            .partition_point(|band| band.y <= bounds.y() + bounds.height());
        let mut result = Vec::new();
        for band in &self.bands[first..last] {
            let row = &self.all[band.start..band.end];
            let left = row.partition_point(|area| area.x() + area.width() < bounds.x());
            result.extend(
                row[left..]
                    .iter()
                    .take_while(|area| area.x() <= bounds.x() + bounds.width()),
            );
        }
        result
    }
    fn intersects(&self, bounds: &graphene::Rect) -> bool {
        self.candidates(bounds)
            .iter()
            .any(|area| area.intersection(bounds).is_some())
    }
    fn contains(&self, point: &graphene::Point) -> bool {
        self.candidates(&graphene::Rect::new(point.x(), point.y(), 0., 0.))
            .iter()
            .any(|area| area.contains_point(point))
    }
    fn glyph_coverage(&self, start: graphene::Point, end: graphene::Point) -> (bool, bool) {
        let (whole, overlap) = self.coverage(start, end);
        if whole || !overlap || !self.integer_x_edges || start.y() != end.y() {
            return (whole, overlap);
        }
        // GTK reports these cell edges with PANGO_PIXELS rounding. In a
        // boundary comparison, apply the same rounding to the advance so
        // a wholly hidden glyph loses any ink spilling beyond its cell.
        let first = (start.x() + 0.5).floor();
        let last = (end.x() + 0.5).floor();
        if first == last {
            return (whole, overlap);
        }
        self.coverage(
            graphene::Point::new(first, start.y()),
            graphene::Point::new(last, end.y()),
        )
    }

    fn coverage(&self, start: graphene::Point, end: graphene::Point) -> (bool, bool) {
        if !self.indexed || start.y() != end.y() || start.x() == end.x() {
            return coverage(start, end, self.all);
        }
        let index = self.bands.partition_point(|band| band.bottom <= start.y());
        let Some(band) = self.bands.get(index).filter(|band| band.y <= start.y()) else {
            return (false, false);
        };
        let row = &self.all[band.start..band.end];
        let left = start.x().min(end.x());
        let right = start.x().max(end.x());
        let first = row.partition_point(|area| area.x() + area.width() <= left);
        let last = row.partition_point(|area| area.x() < right);
        coverage(start, end, &row[first..last])
    }
}

pub(super) fn rewrite(
    node: &gsk::RenderNode,
    masks: &[graphene::Rect],
    matrix: &graphene::Matrix,
) -> Option<gsk::RenderNode> {
    rewrite_inner(node, &Areas::new(masks), matrix)
}

fn text_color(text: &gsk::TextNode) -> Option<gdk::RGBA> {
    // GTK 4.16–4.20 can return the address of its color-state pointer
    // instead of the RGBA channels. Read the serialized sRGB color only
    // when a partially concealed text node needs to be rebuilt.
    if gtk4::major_version() != 4 || !(16..22).contains(&gtk4::minor_version()) {
        return Some(text.color());
    }
    let serialized = text.upcast_ref().serialize();
    let node = std::str::from_utf8(serialized.as_ref()).ok()?;
    let first_property = node.split_once("text {\n")?.1.lines().next()?.trim();
    if first_property.starts_with("font: ") {
        return Some(gdk::RGBA::BLACK); // The GSK format omits the default black.
    }
    let value = first_property.strip_prefix("color: ")?.strip_suffix(';')?;
    let Some(channels) = value
        .strip_prefix("color(srgb ")
        .and_then(|v| v.strip_suffix(')'))
    else {
        return gdk::RGBA::parse(value).ok();
    };
    let mut parts = channels.split_ascii_whitespace();
    let red = parts.next()?.parse().ok()?;
    let green = parts.next()?.parse().ok()?;
    let blue = parts.next()?.parse().ok()?;
    let alpha = match parts.next() {
        None => 1.0,
        Some("/") => parts.next()?.parse().ok()?,
        _ => return None,
    };
    Some(gdk::RGBA::new(red, green, blue, alpha))
}

fn rewrite_inner(
    node: &gsk::RenderNode,
    areas: &Areas<'_>,
    matrix: &graphene::Matrix,
) -> Option<gsk::RenderNode> {
    let bounds = matrix.transform_bounds(&node.bounds());
    if !areas.intersects(&bounds) {
        return Some(node.clone());
    }
    if let Some(text) = node.downcast_ref::<gsk::TextNode>() {
        let glyphs = text.glyphs();
        let mut hidden = Vec::with_capacity(glyphs.len());
        let mut pen = text.offset().x();
        let mut changed = false;
        let mut clips_partial_glyph = false;
        let mut previous_hidden = false;
        for original in &glyphs {
            let width = original.geometry().width() as f32 / pango::SCALE as f32;
            let (whole, partial) = if width != 0. {
                let end = matrix
                    .transform_point(&graphene::Point::new(pen + width, text.offset().y() - 0.5));
                areas.glyph_coverage(
                    matrix.transform_point(&graphene::Point::new(pen, text.offset().y() - 0.5)),
                    end,
                )
            } else {
                (false, false)
            };
            let hide = if width == 0. {
                let (ink, _) = text.font().glyph_extents(original.glyph());
                if ink.width() == 0 {
                    previous_hidden
                } else {
                    let x = pen
                        + (original.geometry().x_offset() + ink.x() + ink.width() / 2) as f32
                            / pango::SCALE as f32;
                    let anchor =
                        matrix.transform_point(&graphene::Point::new(x, text.offset().y() - 0.5));
                    areas.contains(&anchor)
                }
            } else {
                whole
            };
            if width != 0. {
                previous_hidden = hide;
            }
            clips_partial_glyph |= !whole && partial;
            hidden.push(hide);
            changed |= hide;
            pen += width;
        }
        let output = if changed {
            if hidden.iter().all(|hide| *hide) {
                return None;
            }
            let Some(color) = text_color(text) else {
                return Some(exclude_logical_cells(node, areas, matrix));
            };
            // TextNode::new discards GLYPH_EMPTY advances. Instead start every
            // visible run at its original absolute pen position: neither font
            // shaping nor the positions after a concealed run can move.
            let mut children = Vec::new();
            let mut index = 0;
            let mut pen = text.offset().x();
            while index < glyphs.len() {
                if hidden[index] {
                    pen += glyphs[index].geometry().width() as f32 / pango::SCALE as f32;
                    index += 1;
                    continue;
                }
                let start = index;
                let x = pen;
                while index < glyphs.len() && !hidden[index] {
                    pen += glyphs[index].geometry().width() as f32 / pango::SCALE as f32;
                    index += 1;
                }
                let mut run = pango::GlyphString::new();
                run.set_size((index - start) as i32);
                for (to, from) in run.glyph_info_mut().iter_mut().zip(&glyphs[start..index]) {
                    *to = from.clone();
                }
                if let Some(run) = gsk::TextNode::new(
                    &text.font(),
                    &run,
                    &color,
                    &graphene::Point::new(x, text.offset().y()),
                ) {
                    children.push(run.upcast());
                }
            }
            (!children.is_empty()).then(|| gsk::ContainerNode::new(&children).upcast())
        } else {
            Some(node.clone())
        };
        return output.map(|node| {
            if clips_partial_glyph {
                exclude_logical_cells(&node, areas, matrix)
            } else {
                node
            }
        });
    }
    if let Some(n) = node.downcast_ref::<gsk::ContainerNode>() {
        let children: Vec<_> = (0..n.n_children())
            .filter_map(|i| rewrite_inner(&n.child(i), areas, matrix))
            .collect();
        return (!children.is_empty()).then(|| gsk::ContainerNode::new(&children).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::TransformNode>() {
        let combined = n.transform().to_matrix().multiply(matrix);
        return rewrite_inner(&n.child(), areas, &combined)
            .map(|c| gsk::TransformNode::new(&c, Some(&n.transform())).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::ClipNode>() {
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::ClipNode::new(&c, &n.clip()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::RoundedClipNode>() {
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::RoundedClipNode::new(&c, &n.clip()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::OpacityNode>() {
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::OpacityNode::new(&c, n.opacity()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::DebugNode>() {
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::DebugNode::new(&c, n.message()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::ColorMatrixNode>() {
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::ColorMatrixNode::new(&c, &n.color_matrix(), &n.color_offset()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::BlurNode>() {
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::BlurNode::new(&c, n.radius()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::ShadowNode>() {
        let shadows: Vec<_> = (0..n.n_shadows()).map(|i| n.shadow(i)).collect();
        return rewrite_inner(&n.child(), areas, matrix)
            .map(|c| gsk::ShadowNode::new(&c, &shadows).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::BlendNode>() {
        let bottom = rewrite_inner(&n.bottom_child(), areas, matrix)
            .unwrap_or_else(|| empty(&n.bottom_child()));
        let top =
            rewrite_inner(&n.top_child(), areas, matrix).unwrap_or_else(|| empty(&n.top_child()));
        return Some(gsk::BlendNode::new(&bottom, &top, n.blend_mode()).upcast());
    }
    if let Some(n) = node.downcast_ref::<gsk::CrossFadeNode>() {
        let start = rewrite_inner(&n.start_child(), areas, matrix)
            .unwrap_or_else(|| empty(&n.start_child()));
        let end =
            rewrite_inner(&n.end_child(), areas, matrix).unwrap_or_else(|| empty(&n.end_child()));
        return Some(gsk::CrossFadeNode::new(&start, &end, n.progress()).upcast());
    }
    // Known non-text leaves preserve paper, images and ordinary decorations.
    // Opaque/future child-bearing nodes cannot be safely inspected: suppress
    // their intersecting subtree instead of exposing potentially concealed ink.
    match node.node_type() {
        gsk::RenderNodeType::ColorNode
        | gsk::RenderNodeType::TextureNode
        | gsk::RenderNodeType::LinearGradientNode
        | gsk::RenderNodeType::RepeatingLinearGradientNode
        | gsk::RenderNodeType::RadialGradientNode
        | gsk::RenderNodeType::RepeatingRadialGradientNode
        | gsk::RenderNodeType::ConicGradientNode
        | gsk::RenderNodeType::BorderNode
        | gsk::RenderNodeType::InsetShadowNode
        | gsk::RenderNodeType::OutsetShadowNode => Some(node.clone()),
        _ => Some(empty(node)),
    }
}

fn exclude_logical_cells(
    node: &gsk::RenderNode,
    areas: &Areas<'_>,
    matrix: &graphene::Matrix,
) -> gsk::RenderNode {
    // A ligature may straddle a semantic style boundary. Keep its original
    // shaping outside concealed cells while excluding the concealed portion.
    let Some(inverse) = matrix.inverse() else {
        return empty(node);
    };
    // Retain the complete mask union: pruning by source bounds is not
    // assumed equivalent for inverse-mask rendering. Share one immutable
    // full mask per snapshot instead of rebuilding it for every partial node.
    let mask = areas.full_mask.get_or_init(|| {
        let boxes: Vec<_> = areas
            .all
            .iter()
            .map(|area| gsk::ColorNode::new(&gtk4::gdk::RGBA::WHITE, area).upcast())
            .collect();
        gsk::ContainerNode::new(&boxes).upcast()
    });
    let transform = gsk::Transform::new().matrix(&inverse);
    let local = gsk::TransformNode::new(mask, Some(&transform));
    gsk::MaskNode::new(node, local.upcast_ref(), gsk::MaskMode::InvertedAlpha).upcast()
}

fn empty(node: &gsk::RenderNode) -> gsk::RenderNode {
    gsk::ColorNode::new(&gtk4::gdk::RGBA::TRANSPARENT, &node.bounds()).upcast()
}

#[cfg(test)]
#[test]
#[ignore = "requires a private GTK display"]
fn glyph_admission_preserves_geometry_and_fails_closed_for_opaque_nodes() {
    gtk4::init().unwrap();
    let view = gtk4::TextView::new();
    let layout = view.create_pango_layout(Some("ABCD"));
    layout.set_font_description(Some(&pango::FontDescription::from_string("Monospace 12")));
    let runs = layout.line_readonly(0).unwrap().runs();
    let glyphs = runs[0].glyph_string();
    assert_eq!(glyphs.num_glyphs(), 4);
    let font = runs[0].item().analysis().font();
    let offset = graphene::Point::new(0., 20.);
    let color = gdk::RGBA::new(0.125, 0.34567, 0.75, 0.52345);
    let source = gsk::TextNode::new(&font, &glyphs, &color, &offset).unwrap();
    for foreground in [gdk::RGBA::BLACK, gdk::RGBA::WHITE, color] {
        let node = gsk::TextNode::new(&font, &glyphs, &foreground, &offset).unwrap();
        assert_eq!(text_color(&node), Some(foreground));
    }
    let width = glyphs.glyph_info()[0].geometry().width() as f32 / pango::SCALE as f32;
    let mask = graphene::Rect::new(width, 0., width, 40.);
    let painted = rewrite(
        source.upcast_ref(),
        &[mask],
        &graphene::Matrix::new_identity(),
    )
    .unwrap();
    fn texts(node: &gsk::RenderNode) -> Vec<gsk::TextNode> {
        if let Some(text) = node.downcast_ref::<gsk::TextNode>() {
            return vec![text.clone()];
        }
        if let Some(container) = node.downcast_ref::<gsk::ContainerNode>() {
            return (0..container.n_children())
                .flat_map(|i| texts(&container.child(i)))
                .collect();
        }
        panic!("unexpected glyph node {:?}", node.node_type());
    }
    let after = texts(&painted);
    // The visible-run representation may split nodes. Its actual remaining
    // glyph positions must match the original shaping exactly.
    let positions = |node: &gsk::TextNode| {
        let mut pen = node.offset().x();
        node.glyphs()
            .into_iter()
            .map(|glyph| {
                let value = (
                    glyph.glyph(),
                    pen + glyph.geometry().x_offset() as f32 / pango::SCALE as f32,
                    node.offset().y() + glyph.geometry().y_offset() as f32 / pango::SCALE as f32,
                );
                pen += glyph.geometry().width() as f32 / pango::SCALE as f32;
                value
            })
            .collect::<Vec<_>>()
    };
    let expected: Vec<_> = positions(&source)
        .into_iter()
        .enumerate()
        .filter_map(|(index, value)| (index != 1).then_some(value))
        .collect();
    assert_eq!(
        after.iter().flat_map(&positions).collect::<Vec<_>>(),
        expected
    );
    for node in &after {
        assert_eq!(text_color(node), Some(color));
        assert_eq!(source.font(), node.font());
    }
    let transform = gsk::Transform::new().translate(&graphene::Point::new(100., 10.));
    let translated = gsk::TransformNode::new(source.upcast_ref(), Some(&transform));
    let painted = rewrite(
        translated.upcast_ref(),
        &[graphene::Rect::new(width + 100., 10., width, 40.)],
        &graphene::Matrix::new_identity(),
    )
    .unwrap();
    let child = painted
        .downcast_ref::<gsk::TransformNode>()
        .unwrap()
        .child();
    assert_eq!(
        texts(&child)
            .iter()
            .flat_map(&positions)
            .collect::<Vec<_>>(),
        expected
    );
    let bounds = graphene::Rect::new(0., 0., 40., 40.);
    let paper = gsk::ColorNode::new(&gtk4::gdk::RGBA::GREEN, &bounds);
    let kept = rewrite(
        paper.upcast_ref(),
        &[mask],
        &graphene::Matrix::new_identity(),
    )
    .unwrap();
    assert_eq!(kept.as_ptr(), paper.upcast_ref().as_ptr());
    let opaque = gsk::CairoNode::new(&bounds);
    let masked = rewrite(
        opaque.upcast_ref(),
        &[mask],
        &graphene::Matrix::new_identity(),
    )
    .unwrap();
    assert_eq!(masked.bounds(), opaque.bounds());
    assert_eq!(
        masked
            .downcast_ref::<gsk::ColorNode>()
            .unwrap()
            .color()
            .alpha(),
        0.
    );
    let kept = rewrite(
        opaque.upcast_ref(),
        &[graphene::Rect::new(100., 100., 20., 20.)],
        &graphene::Matrix::new_identity(),
    )
    .unwrap();
    assert_eq!(kept.as_ptr(), opaque.upcast_ref().as_ptr());
}

#[cfg(test)]
#[test]
fn clip_admission_ignores_rounding_overlap_at_native_cell_edges() {
    let rect = [graphene::Rect::new(15., 0., 21., 20.)];
    let mask = Areas::new(&rect);
    let point = |x| graphene::Point::new(x, 10.);
    let classify = |first, last| mask.glyph_coverage(point(first), point(last));
    assert_eq!(classify(35.5547, 45.1875), (false, false));
    assert_eq!(classify(31.25, 40.5), (false, true));
    assert_eq!(classify(33., 36.39), (true, true));
    assert_eq!(classify(33., 36.51), (false, true));
    assert_eq!(classify(35.75, 36.25), (false, true));
    assert_eq!(classify(15.2, 35.5547), (true, true));

    let fractional = [graphene::Rect::new(15.125, 0., 20.875, 20.)];
    assert_eq!(
        Areas::new(&fractional).glyph_coverage(point(35.5547), point(45.1875)),
        (false, true)
    );
}

#[cfg(test)]
#[test]
fn logical_advance_coverage_requires_union_not_just_starting_pen() {
    let start = graphene::Point::new(0., 10.);
    let end = graphene::Point::new(30., 10.);
    let area = |left, width| graphene::Rect::new(left, 0., width, 20.);
    assert_eq!(
        coverage(start, end, &[area(0., 10.)]),
        (false, true),
        "leading hidden"
    );
    assert_eq!(
        coverage(start, end, &[area(10., 20.)]),
        (false, true),
        "trailing hidden"
    );
    assert_eq!(coverage(start, end, &[area(0., 30.)]), (true, true));
    assert_eq!(
        coverage(start, end, &[area(0., 10.), area(20., 10.)]),
        (false, true),
        "visible middle gap"
    );
    assert_eq!(
        coverage(start, end, &[area(0., 10.), area(10., 20.)]),
        (true, true),
        "adjacent hidden ranges"
    );
    assert_eq!(
        coverage(end, start, &[area(0., 10.)]),
        (false, true),
        "reverse advance"
    );
    assert_eq!(coverage(start, end, &[area(40., 10.)]), (false, false));
}

#[cfg(test)]
#[test]
fn merged_rectangles_preserve_union_without_crossing_rows_or_gaps() {
    let input = vec![
        graphene::Rect::new(10., 0., 10., 20.),
        graphene::Rect::new(0., 0., 10., 20.),
        graphene::Rect::new(30., 0., 5., 20.),
        graphene::Rect::new(15., 0., 10., 20.),
        graphene::Rect::new(0., 20., 20., 10.),
        graphene::Rect::new(0., 0., 20., 10.),
    ];
    let output = merge_adjacent(input.clone());
    for y in 0..30 {
        for x in 0..40 {
            let point = graphene::Point::new(x as f32 + 0.5, y as f32 + 0.5);
            assert_eq!(
                input.iter().any(|r| r.contains_point(&point)),
                output.iter().any(|r| r.contains_point(&point))
            );
        }
    }
    assert!(output.iter().any(|r| r.x() == 30. && r.width() == 5.));
}

#[cfg(test)]
#[test]
fn row_index_matches_generic_union_at_boundaries_and_transforms() {
    let input = vec![
        graphene::Rect::new(0., 0., 10., 20.),
        graphene::Rect::new(20., 0., 10., 20.),
        graphene::Rect::new(5., 20., 10., 25.),
        graphene::Rect::new(40., 20., 20., 25.),
    ];
    let areas = Areas::new(&input);
    assert!(areas.indexed);
    for y in [-1., 0., 10., 19.5, 20., 30., 44.5, 45., 46.] {
        for x in -2..65 {
            let point = graphene::Point::new(x as f32 + 0.5, y);
            assert_eq!(
                areas.contains(&point),
                input.iter().any(|area| area.contains_point(&point))
            );
            for width in [0., 0.5, 5., 15., 40.] {
                let end = graphene::Point::new(point.x() + width, y);
                assert_eq!(areas.coverage(point, end), coverage(point, end, &input));
                assert_eq!(areas.coverage(end, point), coverage(end, point, &input));
            }
            let bounds = graphene::Rect::new(x as f32, y, 8., 9.);
            assert_eq!(
                areas.intersects(&bounds),
                input
                    .iter()
                    .any(|area| area.intersection(&bounds).is_some())
            );
        }
    }
    let a = graphene::Point::new(-1., -1.);
    let b = graphene::Point::new(65., 44.);
    assert_eq!(areas.coverage(a, b), coverage(a, b, &input));
    let overlapping = vec![
        graphene::Rect::new(10., 20., 10., 20.),
        graphene::Rect::new(0., 0., 40., 50.),
    ];
    let fallback = Areas::new(&overlapping);
    assert!(!fallback.indexed);
    assert_eq!(fallback.coverage(a, b), coverage(a, b, &overlapping));
}

#[cfg(test)]
#[test]
#[ignore = "requires a fresh private GTK display"]
fn snapshot_row_cache_uses_exact_tags_selection_and_native_coordinates() {
    use std::time::{Duration, Instant};
    gtk4::init().unwrap();
    let view = gtk4::TextView::new();
    view.set_wrap_mode(gtk4::WrapMode::None);
    view.set_direction(gtk4::TextDirection::Ltr);
    let buffer = view.buffer();
    let row = "M".repeat(120);
    let text = vec![row.clone(); 24].join("\n");
    buffer.set_text(&text);
    let base = gtk4::TextTag::builder()
        .font_desc(&pango::FontDescription::from_string("Monospace 12"))
        .build();
    buffer.tag_table().add(&base);
    buffer.apply_tag(&base, &buffer.start_iter(), &buffer.end_iter());
    let bold = gtk4::TextTag::builder().weight(700).build();
    buffer.tag_table().add(&bold);
    buffer.apply_tag(
        &bold,
        &buffer.iter_at_line(1).unwrap(),
        &buffer.iter_at_line(2).unwrap(),
    );
    let selected = buffer.iter_at_line(3).unwrap();
    let mut selected_end = selected;
    selected_end.forward_chars(7);
    buffer.select_range(&selected, &selected_end);
    let window = gtk4::Window::builder()
        .default_width(1400)
        .default_height(600)
        .child(&view)
        .build();
    window.present();
    let clock = window.frame_clock().unwrap();
    let ready = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = ready.clone();
    let id = clock.connect_after_paint(move |_| flag.set(true));
    view.queue_draw();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready.get() {
        assert!(Instant::now() < deadline);
        gtk4::glib::MainContext::default().iteration(false);
    }
    clock.disconnect(id);
    let mut cache = RowXCache::new(&view).unwrap();
    let mut groups = Vec::new();
    for line in 0..24 {
        let start = buffer.iter_at_line(line).unwrap();
        let mut end = start;
        end.forward_to_line_end();
        let group = cache.group(&view, start, end, &row);
        groups.push(group);
        for offset in [0, 1, 7, 31, 64, 119] {
            let mut at = start;
            at.set_line_offset(offset);
            let native = view.iter_location(&at);
            assert_eq!(
                cache.location(&view, &at, group),
                (native.x(), native.width()),
                "row {line} offset {offset}"
            );
        }
    }
    assert_eq!(groups[0], groups[2]);
    assert_eq!(groups[0], groups[4]);
    assert_ne!(groups[0], groups[1]);
    assert_ne!(groups[0], groups[3]);
    assert_ne!(groups[0], groups[23]);
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true),
        text
    );
    assert_eq!(buffer.text(&selected, &selected_end, true), "MMMMMMM");
    assert!(cache.retained <= MAX_RETAINED && cache.entries.len() <= 16);
    bold.set_weight(400);
    assert!(!cache.valid());
    let at = buffer.start_iter();
    let native = view.iter_location(&at);
    assert_eq!(
        cache.location(&view, &at, groups[0]),
        (native.x(), native.width())
    );
    drop(cache);
    let wrapping = gtk4::TextTag::builder()
        .wrap_mode(gtk4::WrapMode::Word)
        .build();
    buffer.tag_table().add(&wrapping);
    assert!(RowXCache::new(&view).is_none());
    window.close();
}
