use gtk4::{graphene, gsk, gsk::prelude::*, pango, prelude::*};
const MARKER: &str = "jterm-concealed-";
pub(super) fn tag_name() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{MARKER}{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}
pub(super) fn rectangles(view: &gtk4::TextView) -> Vec<graphene::Rect> {
    let buffer = view.buffer();
    let mut tags = Vec::new();
    buffer.tag_table().foreach(|tag| {
        if tag.name().is_some_and(|name| name.starts_with(MARKER)) {
            tags.push(tag.clone());
        }
    });
    let mut masks = Vec::new();
    let mut paragraph_directions = std::collections::HashMap::new();
    for tag in tags {
        let mut position = buffer.start_iter();
        while position < buffer.end_iter() {
            if !position.has_tag(&tag) && !position.forward_to_tag_toggle(Some(&tag)) {
                break;
            }
            let mut end = position;
            if !end.forward_to_tag_toggle(Some(&tag)) {
                end = buffer.end_iter();
            }
            while position < end {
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
                        (rtl, text.is_ascii(), y, height)
                    });
                if !line.0 && line.1 {
                    // Entirely ASCII LTR paragraphs have no bidi reordering
                    // or combining clusters. Endpoint union equals cursor union.
                    let mut stop = position;
                    stop.forward_to_line_end();
                    if stop > end {
                        stop = end;
                    }
                    let first = view.iter_location(&position);
                    let mut final_char = stop;
                    final_char.backward_char();
                    let last = if final_char == position {
                        first
                    } else {
                        view.iter_location(&final_char)
                    };
                    let left = first.x().min(first.x() + first.width());
                    let right = last.x().max(last.x() + last.width());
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

fn merge_adjacent(mut areas: Vec<graphene::Rect>) -> Vec<graphene::Rect> {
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
    full_mask: std::cell::OnceCell<gsk::RenderNode>,
}
impl<'a> Areas<'a> {
    fn new(all: &'a [graphene::Rect]) -> Self {
        let mut bands: Vec<Band> = Vec::new();
        let mut indexed = true;
        for (index, area) in all.iter().enumerate() {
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
                areas.coverage(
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
                    &text.color(),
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
    let source = gsk::TextNode::new(&font, &glyphs, &gtk4::gdk::RGBA::WHITE, &offset).unwrap();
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
        assert_eq!(source.color(), node.color());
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
