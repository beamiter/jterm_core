use super::*;
use gtk4::{glib::Unichar, gsk};
use unicode_properties::{EmojiStatus, UnicodeEmoji};

// Each alternate GTK attribute costs a buffer mutation and a layout
// invalidation. Sparse rows stay in the text view's normal renderer.
const MIN_STYLE_RUNS: usize = 32;

pub(super) enum DenseRowPart {
    Whole,
    Top,
    Rest,
}

pub(super) struct DenseRow {
    pub(super) run_lengths: Box<[i32]>,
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
        if !supports_dense_text(text, ascii)
            || !opaque_rgb(paper)
            || styles.iter().any(|run| !color_only(run.style))
        {
            return None;
        }
        let mut font = theme.configured.font.clone();
        font.set_weight(pango::Weight::Normal);
        font.set_style(pango::Style::Normal);
        let attributes = pango::AttrList::new();
        // GTK advances through scalars. Pango attributes use UTF-8 byte offsets.
        let mut start = 0;
        let mut chars = text.chars();
        for (run, &length) in styles.iter().zip(run_lengths) {
            let end = if ascii {
                start + length as u32
            } else {
                chars.nth(length as usize - 1)?;
                (text.len() - chars.as_str().len()) as u32
            };
            add_color(
                &attributes,
                pango::AttrColor::new_foreground,
                run.style.foreground,
                start..end,
            );
            if run.style.background != paper {
                add_color(
                    &attributes,
                    pango::AttrColor::new_background,
                    run.style.background,
                    start..end,
                );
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
        let node = render(&layout)?;
        let serial = layout.serial();
        Some(Self {
            run_lengths: run_lengths.into(),
            layout,
            rendered: RefCell::new(RenderedRow {
                serial,
                whole: node,
                split: None,
            }),
        })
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
            DenseRowPart::Top => split.get_or_insert_with(|| split_row(whole)).top.as_ref(),
            DenseRowPart::Rest => split.get_or_insert_with(|| split_row(whole)).rest.as_ref(),
        };
        if let Some(node) = node {
            snapshot.append_node(node);
        }
    }
}

fn split_row(node: &gsk::RenderNode) -> RowSplit {
    let top = gtk4::Snapshot::new();
    let rest = gtk4::Snapshot::new();
    append_split(node, &top, &rest);
    RowSplit {
        top: top.to_node(),
        rest: rest.to_node(),
    }
}

fn append_split(node: &gsk::RenderNode, top: &gtk4::Snapshot, rest: &gtk4::Snapshot) {
    // GTK rounds the row origin to pixels while Pango can paint a fractional
    // background into the next row. Keep the original fills and glyphs in
    // order within each band to preserve color at antialiased boundaries.
    const TOP_EDGE: f32 = 1.0;
    let bounds = node.bounds();
    let start = bounds.y();
    let end = start + bounds.height();
    if end <= TOP_EDGE {
        top.append_node(node);
    } else if start >= TOP_EDGE {
        rest.append_node(node);
    } else if let Some(container) = node.downcast_ref::<gsk::ContainerNode>() {
        for index in 0..container.n_children() {
            append_split(&container.child(index), top, rest);
        }
    } else {
        let fill = node
            .downcast_ref::<gsk::ColorNode>()
            .map(|fill| fill.color());
        for (snapshot, y, height) in [
            (top, start, TOP_EDGE - start),
            (rest, TOP_EDGE, end - TOP_EDGE),
        ] {
            let area = graphene::Rect::new(bounds.x(), y, bounds.width(), height);
            if let Some(fill) = fill {
                snapshot.append_color(&fill, &area);
            } else {
                snapshot.push_clip(&area);
                snapshot.append_node(node);
                snapshot.pop();
            }
        }
    }
}

fn supports_dense_text(text: &str, ascii: bool) -> bool {
    if ascii {
        return text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
            && text.bytes().any(|byte| byte.is_ascii_alphabetic());
    }
    let mut script = None;
    for ch in text.chars() {
        if ch.is_control()
            || matches!(ch, '\u{61c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            || uses_emoji_presentation(ch)
        {
            return false;
        }
        // GTK also shapes the buffer for pointer geometry. Keep mixed
        // scripts in that single layout, including frequent font fallback.
        let next = ch.script();
        if !matches!(
            next,
            glib::UnicodeScript::Common | glib::UnicodeScript::Inherited
        ) && script
            .replace(next)
            .is_some_and(|previous| previous != next)
        {
            return false;
        }
    }
    pango::find_base_dir(text) == pango::Direction::Ltr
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
    !style.bold
        && !style.italic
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
