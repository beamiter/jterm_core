use super::*;
use gtk4::{glib::Unichar, gsk};
use unicode_properties::{EmojiStatus, UnicodeEmoji};

// Each alternate GTK attribute costs a buffer mutation and a layout
// invalidation. Sparse rows stay in the text view's normal renderer.
pub(super) const MIN_STYLE_RUNS: usize = 32;
const STYLE_RUNS_PER_SCRIPT_CHANGE: usize = 10;
const MAX_SCRIPT_CHANGES: usize = 8;

pub(super) enum DenseRowPart {
    Whole,
    Top,
    Rest,
}

pub(super) struct DenseRow {
    pub(super) run_lengths: Box<[i32]>,
    // The terminal paper when every run uses it.
    pub(super) default_background_only: Option<gdk::RGBA>,
    layout: pango::Layout,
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
    pub(super) fn new(
        context: &pango::Context,
        theme: &PaintTheme<'_>,
        source: RowSource<'_>,
        text: &str,
        styles: &[Rc<StyleTag>],
        run_lengths: &[i32],
    ) -> Option<Self> {
        if styles.len() < MIN_STYLE_RUNS || source.has_image() {
            return None;
        }
        let ascii = text.is_ascii();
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
        let layout = pango::Layout::new(context);
        layout.set_font_description(Some(&font));
        layout.set_text(text);
        layout.set_single_paragraph_mode(true);
        layout.set_attributes(Some(&attributes));
        let (ink, logical) = layout.pixel_extents();
        if ink.y() < logical.y() || ink.y() + ink.height() > logical.y() + logical.height() {
            return None;
        }
        // Pango's missing-glyph placeholders rasterize differently when
        // clipped into the two paint bands. Keep their native row intact.
        if layout.unknown_glyphs_count() != 0 {
            return None;
        }
        let node = render(&layout)?;
        let serial = layout.serial();
        Some(Self {
            run_lengths: run_lengths.into(),
            default_background_only,
            layout,
            rendered: RefCell::new(RenderedRow {
                serial,
                whole: node,
                split: None,
            }),
        })
    }

    pub(super) fn matches_text(&self, text: &str) -> bool {
        self.layout.text().as_str() == text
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
    RowSplit {
        top,
        rest: band(TOP_EDGE, bounds.y() + bounds.height()),
    }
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
