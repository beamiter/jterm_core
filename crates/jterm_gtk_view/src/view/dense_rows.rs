use super::*;
use gtk4::gsk;

// Each alternate GTK attribute costs a buffer mutation and a layout
// invalidation. Sparse rows stay in the text view's normal renderer.
const MIN_STYLE_RUNS: usize = 32;

pub(super) struct DenseRow {
    pub(super) run_lengths: Box<[i32]>,
    layout: pango::Layout,
    rendered: RefCell<(u32, gsk::RenderNode)>,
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
        if styles.len() < MIN_STYLE_RUNS
            || source.has_image()
            || !text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
            || !text.bytes().any(|byte| byte.is_ascii_alphabetic())
            || !opaque_rgb(theme.background())
            || styles.iter().any(|run| !color_only(run.style))
        {
            return None;
        }
        let mut font = theme.configured.font.clone();
        font.set_weight(pango::Weight::Normal);
        font.set_style(pango::Style::Normal);
        let attributes = pango::AttrList::new();
        let paper = theme.background();
        let mut start = 0;
        for (run, &length) in styles.iter().zip(run_lengths) {
            let end = start + length as u32;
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
            rendered: RefCell::new((serial, node)),
        })
    }

    pub(super) fn snapshot(&self, snapshot: &gtk4::Snapshot) {
        let serial = self.layout.serial();
        let mut rendered = self.rendered.borrow_mut();
        if rendered.0 != serial {
            if let Some(node) = render(&self.layout) {
                *rendered = (serial, node);
            }
        }
        snapshot.append_node(&rendered.1);
    }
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
