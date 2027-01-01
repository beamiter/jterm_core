use super::*;
use gtk4::{glib::Unichar, gsk};
use unicode_properties::{EmojiStatus, UnicodeEmoji};

// Each alternate GTK attribute costs a buffer mutation and a layout
// invalidation. Sparse rows stay in the text view's normal renderer.
pub(super) const MIN_STYLE_RUNS: usize = 32;
const STYLE_RUNS_PER_SCRIPT_CHANGE: usize = 10;
const MAX_SCRIPT_CHANGES: usize = 8;
// Bound the search even for a tall viewport of entirely distinct rows.
const REUSE_DISTANCE: usize = 8;

pub(super) struct DenseReuse<'a> {
    pub(super) recent: &'a [PresentedRow],
    pub(super) previous: Option<&'a PresentedRow>,
}

impl<'a> DenseReuse<'a> {
    pub(super) fn recent(recent: &'a [PresentedRow]) -> Self {
        Self {
            recent,
            previous: None,
        }
    }
}

pub(super) enum DenseRowPart {
    Whole,
    Top,
    Rest,
}

pub(super) struct DenseRow {
    pub(super) ascii: bool,
    pub(super) run_lengths: Box<[i32]>,
    // The terminal paper when every run uses it.
    pub(super) default_background_only: Option<gdk::RGBA>,
    layout: pango::Layout,
    context_serial: u32,
    font_serial: Option<u32>,
    rendered: RefCell<RenderedRow>,
}

struct RenderedRow {
    serial: u32,
    whole: gsk::RenderNode,
    split: Option<RowSplit>,
}

struct RowSplit {
    top: Option<gsk::RenderNode>,
    rest: Option<gsk::RenderNode>,
}

impl DenseRow {
    pub(super) fn prepare(
        context: &pango::Context,
        theme: &PaintTheme<'_>,
        source: RowSource<'_>,
        text: &str,
        styles: &[Rc<StyleTag>],
        run_lengths: &[i32],
        reuse: DenseReuse<'_>,
    ) -> Option<Rc<Self>> {
        if styles.len() < MIN_STYLE_RUNS || source.has_image() {
            return None;
        }
        let ascii = text.is_ascii();
        let mut colors = None;
        for row in reuse.recent.iter().rev().take(REUSE_DISTANCE) {
            let Some(dense) = &row.dense else {
                continue;
            };
            if dense.run_lengths.as_ref() != run_lengths
                || row.tags.len() != styles.len()
                || !row.tags.iter().zip(styles).all(|(a, b)| Rc::ptr_eq(a, b))
            {
                continue;
            }
            if dense.ascii == ascii && dense.matches_text(text) && dense.matches_context(context) {
                return Some(Rc::clone(dense));
            }
            // Color ranges are byte offsets. Equal scalar runs are sufficient
            // for two ASCII rows, even when they need different glyphs.
            if colors.is_none() && ascii && dense.ascii {
                if let Some(attributes) = dense.layout.attributes() {
                    colors = Some((attributes, dense.default_background_only));
                }
            }
        }
        let paper = theme.background();
        if !supports_dense_text(text, ascii, styles.len())
            || !opaque_rgb(paper)
            || styles.iter().any(|run| !color_only(run.style))
        {
            return None;
        }
        let mut font = theme.configured.font.clone();
        font.set_weight(pango::Weight::Normal);
        font.set_style(pango::Style::Normal);
        let (attributes, default_background_only) =
            colors.or_else(|| color_attributes(text, ascii, styles, run_lengths, paper))?;
        let layout = pango::Layout::new(context);
        layout.set_font_description(Some(&font));
        layout.set_text(text);
        layout.set_single_paragraph_mode(true);
        layout.set_attributes(Some(&attributes));
        // Keep current attributes even when a previous row supplies the
        // glyphs. Pango shapes lazily, including after a context change.
        let cached = reuse.previous.filter(|_| ascii).and_then(|old| {
            let dense = old.dense.as_ref()?;
            if !dense.ascii
                || dense.run_lengths.as_ref() != run_lengths
                || !dense.matches_text(text)
                || !dense.matches_context(context)
                || dense.layout.font_description().as_ref() != Some(&font)
            {
                return None;
            }
            let rendered = dense.rendered.borrow();
            if rendered.serial != dense.layout.serial() {
                return None;
            }
            recolor(&rendered.whole, text, &old.tags, styles, run_lengths, paper)
        });
        let node = match cached {
            Some(node) => node,
            None => {
                let (ink, logical) = layout.pixel_extents();
                if ink.y() < logical.y() || ink.y() + ink.height() > logical.y() + logical.height()
                {
                    return None;
                }
                // Pango's missing-glyph placeholders rasterize differently when
                // clipped into the two paint bands. Keep their native row intact.
                if layout.unknown_glyphs_count() != 0 {
                    return None;
                }
                render(&layout)?
            }
        };
        let serial = layout.serial();
        Some(Rc::new(Self {
            context_serial: context.serial(),
            font_serial: context.font_map().map(|map| map.serial()),
            ascii,
            run_lengths: run_lengths.into(),
            default_background_only,
            layout,
            rendered: RefCell::new(RenderedRow {
                serial,
                whole: node,
                split: None,
            }),
        }))
    }

    fn matches_context(&self, context: &pango::Context) -> bool {
        self.layout.context() == *context
            && self.context_serial == context.serial()
            && self.font_serial == context.font_map().map(|map| map.serial())
    }

    pub(super) fn text(&self) -> glib::GString {
        self.layout.text()
    }

    pub(super) fn matches_text(&self, text: &str) -> bool {
        self.text().as_str() == text
    }

    pub(super) fn snapshot(&self, snapshot: &gtk4::Snapshot, part: DenseRowPart) {
        let serial = self.layout.serial();
        let mut rendered = self.rendered.borrow_mut();
        if rendered.serial != serial {
            if let Some(node) = render(&self.layout) {
                *rendered = RenderedRow {
                    serial,
                    whole: node,
                    split: None,
                };
            }
        }

        let RenderedRow { whole, split, .. } = &mut *rendered;
        let node = match part {
            DenseRowPart::Whole => Some(&*whole),
            DenseRowPart::Top => split
                .get_or_insert_with(|| split_row(whole, &self.layout))
                .top
                .as_ref(),
            DenseRowPart::Rest => split
                .get_or_insert_with(|| split_row(whole, &self.layout))
                .rest
                .as_ref(),
        };
        if let Some(node) = node {
            snapshot.append_node(node);
        }
    }
}

// A plain LTR ASCII row may have one text node per style run, preceded
// by its optional paper rectangle. Require that exact structure. The
// original glyph positions include kerning and fractional advances, so
// neither a cell-width estimate nor a second shaping pass is needed.
fn recolor(
    node: &gsk::RenderNode,
    text: &str,
    old: &[Rc<StyleTag>],
    styles: &[Rc<StyleTag>],
    lengths: &[i32],
    paper: gdk::RGBA,
) -> Option<gsk::RenderNode> {
    if old.len() != styles.len() || styles.len() != lengths.len() {
        return None;
    }
    let container = node.downcast_ref::<gsk::ContainerNode>()?;
    let count = container.n_children();
    let mut children = (0..count).map(|index| container.child(index));
    let mut nodes = Vec::with_capacity(count as usize);
    let mut glyphs = pango::GlyphString::new();
    let mut bytes = text.as_bytes();
    for ((before, after), &length) in old.iter().zip(styles).zip(lengths) {
        let (run, remaining) = bytes.split_at_checked(length as usize)?;
        bytes = remaining;
        let (from, to) = (&before.style, &after.style);
        if (from.background == paper) != (to.background == paper) {
            return None;
        }
        if from.background != paper {
            let child = children.next()?;
            let background = child.downcast_ref::<gsk::ColorNode>()?;
            if from.background == to.background {
                nodes.push(child);
            } else {
                nodes.push(gsk::ColorNode::new(&to.background, &background.bounds()).upcast());
            }
        }
        if run.iter().all(|&ch| ch == b' ') {
            continue;
        }
        let child = children.next()?;
        let ink = child.downcast_ref::<gsk::TextNode>()?;
        if ink.num_glyphs() != length as u32 || ink.has_color_glyphs() {
            return None;
        }
        // The source style supplies the color. GTK 4.16–4.20 cannot
        // reliably return the RGBA value of a text node.
        if from.foreground == to.foreground {
            nodes.push(child);
        } else {
            glyphs.set_size(length);
            glyphs.glyph_info_mut().copy_from_slice(&ink.glyphs());
            let changed = gsk::TextNode::new(&ink.font(), &glyphs, &to.foreground, &ink.offset())?;
            nodes.push(changed.upcast());
        }
    }
    if children.len() != 0 || !bytes.is_empty() {
        return None;
    }
    Some(gsk::ContainerNode::new(&nodes).upcast())
}

fn color_attributes(
    text: &str,
    ascii: bool,
    styles: &[Rc<StyleTag>],
    run_lengths: &[i32],
    paper: gdk::RGBA,
) -> Option<(pango::AttrList, Option<gdk::RGBA>)> {
    let attributes = pango::AttrList::new();
    // A boundary in one channel does not require another identical
    // attribute in the other channel.
    let foreground = styles[0].style.foreground;
    let background = styles[0].style.background;
    let uniform_foreground = styles.iter().all(|run| run.style.foreground == foreground);
    let uniform_background =
        background != paper && styles.iter().all(|run| run.style.background == background);
    let whole_row = 0..text.len() as u32;
    if uniform_foreground {
        add_color(
            &attributes,
            pango::AttrColor::new_foreground,
            foreground,
            whole_row.clone(),
        );
    }
    if uniform_background {
        add_color(
            &attributes,
            pango::AttrColor::new_background,
            background,
            whole_row,
        );
    }
    // GTK advances through scalars. Pango attributes use UTF-8 byte offsets.
    let mut start = 0;
    let mut default_background_only = Some(paper);
    let mut chars = text.chars();
    for (run, &length) in styles.iter().zip(run_lengths) {
        let end = if ascii {
            start + length as u32
        } else {
            chars.nth(length as usize - 1)?;
            (text.len() - chars.as_str().len()) as u32
        };
        if run.style.letter_spacing > 0 {
            let mut spacing: pango::Attribute =
                pango::AttrInt::new_letter_spacing(run.style.letter_spacing).into();
            spacing.set_start_index(start);
            spacing.set_end_index(end);
            attributes.insert(spacing);
        }
        if !uniform_foreground {
            add_color(
                &attributes,
                pango::AttrColor::new_foreground,
                run.style.foreground,
                start..end,
            );
        }
        if run.style.background != paper {
            default_background_only = None;
            if !uniform_background {
                add_color(
                    &attributes,
                    pango::AttrColor::new_background,
                    run.style.background,
                    start..end,
                );
            }
        }
        start = end;
    }
    debug_assert_eq!(start as usize, text.len());
    Some((attributes, default_background_only))
}

const TEXT_RASTER_MARGIN: f32 = 1.0;

fn split_row(node: &gsk::RenderNode, layout: &pango::Layout) -> RowSplit {
    // GTK rounds the row origin to pixels while Pango can paint a fractional
    // background into the next row. Clip the cached scene as a unit at an
    // integer edge so its original fills and glyphs composite together.
    const TOP_EDGE: f32 = 1.0;
    let bounds = node.bounds().round_extents();
    let band = |top, bottom| {
        (top < bottom).then(|| {
            let clip = graphene::Rect::new(bounds.x(), top, bounds.width(), bottom - top);
            gsk::ClipNode::new(node, &clip).upcast()
        })
    };
    let ink_top = layout.extents().0.y() as f32 / pango::SCALE as f32;
    let top = if ink_top < TOP_EDGE + TEXT_RASTER_MARGIN {
        top_band(node, TOP_EDGE)
    } else {
        band(bounds.y(), TOP_EDGE)
    };
    let rest = band(TOP_EDGE, bounds.y() + bounds.height());
    // Test-only experiment. The failing native comparison persists after
    // rebuilding the frame, but disappears when row 5 uses native ink.
    // Try retaining unclipped interior glyph nodes while clipping only
    // crossing leaves in the lower band. Do not change the production
    // renderer until the exact-pixel controls prove this route.
    #[cfg(test)]
    let rest = if LEAF_CLIP_EXPERIMENT.get() {
        let candidate = experimental_lower_band(node, TOP_EDGE, bounds);
        LEAF_CLIP_COUNTS.with(|counts| {
            let (attempts, admitted) = counts.get();
            counts.set((
                attempts.saturating_add(1),
                admitted.saturating_add(u32::from(candidate.is_some())),
            ));
        });
        candidate.or(rest)
    } else {
        rest
    };
    RowSplit { top, rest }
}

#[cfg(test)]
thread_local! {
    static LEAF_CLIP_EXPERIMENT: Cell<bool> = const { Cell::new(false) };
    static LEAF_CLIP_COUNTS: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

#[cfg(test)]
pub(super) fn with_leaf_clip_experiment<T>(operation: impl FnOnce() -> T) -> (T, (u32, u32)) {
    struct Reset(bool, (u32, u32));
    impl Drop for Reset {
        fn drop(&mut self) {
            LEAF_CLIP_EXPERIMENT.set(self.0);
            LEAF_CLIP_COUNTS.set(self.1);
        }
    }
    let _reset = Reset(
        LEAF_CLIP_EXPERIMENT.replace(true),
        LEAF_CLIP_COUNTS.replace((0, 0)),
    );
    let result = operation();
    (result, LEAF_CLIP_COUNTS.get())
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
enum LowerLeaf {
    Keep,
    Clip,
    Omit,
}

// Use the same integer clip as the current whole-row path. The margin
// prevents drawing an unclipped hinted glyph at the seam.
#[cfg(test)]
fn lower_leaf(top: f32, bottom: f32, edge: f32, text: bool) -> LowerLeaf {
    if text {
        if top >= edge + TEXT_RASTER_MARGIN {
            LowerLeaf::Keep
        } else {
            LowerLeaf::Clip
        }
    } else if bottom <= edge {
        LowerLeaf::Omit
    } else if top >= edge {
        LowerLeaf::Keep
    } else {
        LowerLeaf::Clip
    }
}

#[cfg(test)]
fn experimental_lower_band(
    node: &gsk::RenderNode,
    edge: f32,
    bounds: graphene::Rect,
) -> Option<gsk::RenderNode> {
    let container = node.downcast_ref::<gsk::ContainerNode>()?;
    let bottom = bounds.y() + bounds.height();
    if bottom <= edge {
        return None;
    }
    let clip = graphene::Rect::new(bounds.x(), edge, bounds.width(), bottom - edge);
    let mut leaves = Vec::with_capacity(container.n_children() as usize);
    for index in 0..container.n_children() {
        let child = container.child(index);
        let text = match child.node_type() {
            gsk::RenderNodeType::TextNode => true,
            gsk::RenderNodeType::ColorNode => false,
            // Unknown render-node structures retain the original path;
            // don't flatten an effect or a nested opacity group.
            _ => return None,
        };
        let area = child.bounds();
        match lower_leaf(area.y(), area.y() + area.height(), edge, text) {
            LowerLeaf::Keep => leaves.push(child),
            LowerLeaf::Clip => leaves.push(gsk::ClipNode::new(&child, &clip).upcast()),
            LowerLeaf::Omit => {}
        }
    }
    if leaves.is_empty() {
        return None;
    }
    Some(gsk::ContainerNode::new(&leaves).upcast())
}

#[cfg(test)]
#[test]
fn lower_leaf_keeps_interior_ink_but_clips_seam() {
    use LowerLeaf::*;
    assert_eq!(lower_leaf(2.0, 9.0, 1.0, true), Keep);
    assert_eq!(lower_leaf(1.99, 9.0, 1.0, true), Clip);
    assert_eq!(lower_leaf(-1.0, 0.0, 1.0, true), Clip);
    assert_eq!(lower_leaf(-1.0, 1.0, 1.0, false), Omit);
    assert_eq!(lower_leaf(1.0, 2.0, 1.0, false), Keep);
    assert_eq!(lower_leaf(0.25, 2.0, 1.0, false), Clip);
}

fn top_band(node: &gsk::RenderNode, edge: f32) -> Option<gsk::RenderNode> {
    if let Some(container) = node.downcast_ref::<gsk::ContainerNode>() {
        let children = (0..container.n_children())
            .filter_map(|index| top_band(&container.child(index), edge))
            .collect::<Vec<_>>();
        return (!children.is_empty()).then(|| gsk::ContainerNode::new(&children).upcast());
    }

    let bounds = node.bounds();
    if node.node_type() == gsk::RenderNodeType::TextNode {
        if bounds.y() >= edge + TEXT_RASTER_MARGIN {
            return None;
        }
        // Hinted glyphs can reach above their reported ink bounds. A clip at
        // the seam can drop that coverage before it is rasterized. Give the
        // glyphs room to render and mask the lower band after painting.
        let padded = bounds
            .inset_r(-TEXT_RASTER_MARGIN, -TEXT_RASTER_MARGIN)
            .round_extents();
        let mask_height = padded.y() + padded.height() - edge;
        if mask_height <= 0.0 {
            return Some(node.clone());
        }
        let transparent = gsk::ColorNode::new(&gdk::RGBA::TRANSPARENT, &padded).upcast();
        let source = gsk::ContainerNode::new(&[transparent, node.clone()]);
        let mask_area = graphene::Rect::new(padded.x(), edge, padded.width(), mask_height);
        let mask = gsk::ColorNode::new(&gdk::RGBA::WHITE, &mask_area);
        return Some(
            gsk::MaskNode::new(
                source.upcast_ref(),
                mask.upcast_ref(),
                gsk::MaskMode::InvertedAlpha,
            )
            .upcast(),
        );
    }

    // Draw backgrounds directly in Pango's original order. An isolated
    // mask group for the entire band would change antialiasing at fill edges.
    if bounds.y() >= edge {
        return None;
    }
    if bounds.y() + bounds.height() <= edge {
        return Some(node.clone());
    }
    let rounded = bounds.round_extents();
    let clip = graphene::Rect::new(
        rounded.x(),
        rounded.y(),
        rounded.width(),
        edge - rounded.y(),
    );
    Some(gsk::ClipNode::new(node, &clip).upcast())
}

fn supports_dense_text(text: &str, ascii: bool, style_runs: usize) -> bool {
    if ascii {
        return text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
            && text.bytes().any(|byte| byte.is_ascii_alphabetic());
    }
    // GTK still shapes the buffer for hit testing. Require more saved
    // style runs to justify a second layout with more script changes.
    let mut remaining_changes = (style_runs / STYLE_RUNS_PER_SCRIPT_CHANGE).min(MAX_SCRIPT_CHANGES);
    let mut script = None;
    for ch in text.chars() {
        if ch.is_control()
            || matches!(ch, '\u{61c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            || uses_emoji_presentation(ch)
        {
            return false;
        }
        let next = ch.script();
        if !matches!(
            next,
            glib::UnicodeScript::Common | glib::UnicodeScript::Inherited
        ) && script
            .replace(next)
            .is_some_and(|previous| previous != next)
        {
            if remaining_changes == 0 {
                return false;
            }
            remaining_changes -= 1;
        }
    }
    pango::find_base_dir(text) == pango::Direction::Ltr
}

#[cfg(test)]
#[test]
fn dense_text_requires_more_style_runs_for_script_changes() {
    let three_changes = "字 1 e\u{301} 猫 o\u{308}";
    assert!(supports_dense_text(three_changes, false, MIN_STYLE_RUNS));

    let four_changes = three_changes.to_owned() + " 字";
    assert!(!supports_dense_text(&four_changes, false, 39));
    assert!(supports_dense_text(&four_changes, false, 40));

    let eight_changes = "字 e\u{301} ".repeat(4) + "猫";
    assert!(!supports_dense_text(&eight_changes, false, 79));
    assert!(supports_dense_text(&eight_changes, false, 80));

    let nine_changes = eight_changes + " e\u{301}";
    assert!(!supports_dense_text(&nine_changes, false, 120));
    assert!(!supports_dense_text("אa", false, 80));
    assert!(!supports_dense_text("猫❤\u{fe0f}", false, 80));
}

fn uses_emoji_presentation(ch: char) -> bool {
    // The GTK buffer already shapes these glyphs for hit testing. Shaping
    // their color presentation again regresses densely colored emoji rows.
    matches!(ch, '\u{20e3}' | '\u{fe0f}')
        || (!ch.is_ascii()
            && matches!(
                ch.emoji_status(),
                EmojiStatus::EmojiPresentation
                    | EmojiStatus::EmojiPresentationAndModifierBase
                    | EmojiStatus::EmojiPresentationAndEmojiComponent
                    | EmojiStatus::EmojiPresentationAndModifierAndEmojiComponent
            ))
}

fn color_only(style: Style) -> bool {
    !style.concealed
        && !style.bold
        && !style.italic
        && !style.fixed_space
        && style.underline == pango::Underline::None
        && style.underline_color.is_none()
        && !style.strikethrough
        && !style.overline
        && opaque_rgb(style.foreground)
        && opaque_rgb(style.background)
}

fn opaque_rgb(color: gdk::RGBA) -> bool {
    color.alpha() == 1.0
        && [color.red(), color.green(), color.blue()]
            .into_iter()
            .all(|component| ((component * 255.0).round() / 255.0) == component)
}

fn add_color(
    attributes: &pango::AttrList,
    make: impl FnOnce(u16, u16, u16) -> pango::AttrColor,
    color: gdk::RGBA,
    bytes: Range<u32>,
) {
    let [r, g, b] = rgb16(color);
    let mut attribute: pango::Attribute = make(r, g, b).into();
    attribute.set_start_index(bytes.start);
    attribute.set_end_index(bytes.end);
    attributes.insert(attribute);
}

fn render(layout: &pango::Layout) -> Option<gsk::RenderNode> {
    let snapshot = gtk4::Snapshot::new();
    // Every visible run carries an explicit foreground.
    snapshot.append_layout(layout, &gdk::RGBA::BLACK);
    snapshot.to_node()
}
