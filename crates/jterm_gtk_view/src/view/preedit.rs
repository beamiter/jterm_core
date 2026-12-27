//! Keep preedit ink, the editing caret and the compositor's candidate
//! rectangle in the same logical coordinate system. The PTY never sees
//! provisional text and the composition cannot change the terminal grid.
use super::*;

pub(super) struct Composition {
    layer: gtk4::Fixed,
    label: gtk4::Label,
    caret: gtk4::DrawingArea,
    byte: Cell<Option<i32>>,
    placed: Cell<Option<Placement>>,
}

#[derive(Clone, Copy)]
struct Placement {
    label: (i32, i32),
    caret: (i32, i32),
    height: i32,
}

// GtkIMContext reports Unicode characters. Pango addresses UTF-8 bytes.
fn cursor_byte(text: &str, cursor: i32) -> i32 {
    text.char_indices()
        .nth(cursor.max(0) as usize)
        .map_or(text.len(), |(index, _)| index) as i32
}

// Slide a short composition inward at the edge. For a string wider than
// the pane, clip only the excess, keeping the current caret on screen.
fn place(origin: i32, extent: i32, caret: i32, thickness: i32, available: i32) -> i32 {
    let last = (available - thickness).max(0);
    origin
        .min((available - extent).max(0))
        .max(0)
        .clamp(-caret, last - caret)
}

impl Composition {
    pub(super) fn new() -> Self {
        let layer = gtk4::Fixed::builder()
            .can_target(false)
            .visible(false)
            .build();
        let label = gtk4::Label::builder().can_target(false).build();
        label.update_property(&[gtk4::accessible::Property::Description(
            "Terminal composition",
        )]);
        let caret = gtk4::DrawingArea::builder()
            .can_target(false)
            .content_width(1)
            .build();
        layer.put(&label, 0.0, 0.0);
        layer.put(&caret, 0.0, 0.0);
        Self {
            layer,
            label,
            caret,
            byte: Cell::new(None),
            placed: Cell::new(None),
        }
    }

    pub(super) fn attach(&self, viewport: &gtk4::Overlay) {
        viewport.add_overlay(&self.layer);
        viewport.set_clip_overlay(&self.layer, true);
        viewport.set_measure_overlay(&self.layer, false);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.byte.get().is_none()
    }

    pub(super) fn set(
        &self,
        text: &str,
        attributes: &pango::AttrList,
        cursor: i32,
        ink: gdk::RGBA,
    ) {
        self.byte.set(Some(cursor_byte(text, cursor)));
        self.label.set_attributes(Some(attributes));
        self.label.set_text(text);
        self.caret.set_draw_func(move |_, cr, _, _| {
            cr.set_source_rgba(
                ink.red().into(),
                ink.green().into(),
                ink.blue().into(),
                ink.alpha().into(),
            );
            let _ = cr.paint();
        });
    }

    pub(super) fn hide(&self) {
        self.layer.set_visible(false);
    }

    pub(super) fn clear(&self) {
        self.hide();
        self.byte.set(None);
        self.label.set_text("");
        self.label.set_attributes(None);
    }

    pub(super) fn anchor(
        &self,
        widget: &impl IsA<gtk4::Widget>,
        cell: gdk::Rectangle,
    ) -> gdk::Rectangle {
        let Some(index) = self.byte.get() else {
            return cell;
        };
        let Some(plane) = self.layer.parent() else {
            return cell;
        };
        let start = graphene::Point::new(cell.x() as f32, cell.y() as f32);
        let Some(point) = widget.compute_point(&plane, &start) else {
            return cell;
        };
        let (x, y) = (point.x().round() as i32, point.y().round() as i32);
        let layout = self.label.layout();
        let (width, height) = layout.pixel_size();
        let (strong, _) = layout.cursor_pos(index);
        let pixels = |u: i32| (u as f64 / pango::SCALE as f64).round() as i32;
        let dx = pixels(strong.x());
        let dy = pixels(strong.y());
        let h = pixels(strong.height()).clamp(1, plane.height().max(1));
        let left = place(x, width, dx, 1, plane.width());
        let top = place(y, height, dy, h, plane.height());
        let placement = Placement {
            label: (left, top),
            caret: (left + dx, top + dy),
            height: h,
        };
        let previous = self.placed.replace(Some(placement));
        // Called from after-paint too. Moving unchanged GtkFixed children
        // there would perpetually queue a new frame.
        if previous.is_none_or(|old| old.label != placement.label) {
            self.layer.move_(&self.label, left.into(), top.into());
        }
        if previous.is_none_or(|old| old.height != h) {
            self.caret.set_content_height(h);
        }
        if previous.is_none_or(|old| old.caret != placement.caret) {
            self.layer
                .move_(&self.caret, (left + dx).into(), (top + dy).into());
        }
        self.layer.set_visible(true);
        // IMContext uses the client widget, not its containing overlay.
        gdk::Rectangle::new(cell.x() + left + dx - x, cell.y() + top + dy - y, 1, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preedit_offsets_count_characters_and_keep_the_caret_visible() {
        assert_eq!(cursor_byte("你e\u{301}好", 1), 3);
        assert_eq!(cursor_byte("你e\u{301}好", 3), 6);
        assert_eq!(cursor_byte("你e\u{301}好", 42), 9);
        assert_eq!(cursor_byte("你", -1), 0);
        assert_eq!(place(9, 11, 4, 1, 80), 9);
        assert_eq!(place(72, 15, 5, 1, 80), 65);
        assert_eq!(place(72, 15, 15, 1, 80), 64);
        assert_eq!(place(72, 120, 100, 1, 80), -21);
        assert_eq!(place(72, 14, 0, 14, 80), 66);
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn preedit_caret_and_candidate_share_the_clipped_gtk_layout() {
        gtk4::init().expect("GTK display");
        let content = gtk4::TextView::new();
        content.set_margin_start(17);
        content.set_margin_top(11);
        content.buffer().set_text("terminal");
        let overlay = gtk4::Overlay::new();
        overlay.set_child(Some(&content));
        let composition = Composition::new();
        composition.attach(&overlay);
        let window = gtk4::Window::builder()
            .default_width(440)
            .default_height(180)
            .resizable(false)
            .child(&overlay)
            .build();
        window.present();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let wait_for = |ready: &dyn Fn() -> bool| {
            while !ready() {
                assert!(std::time::Instant::now() < deadline, "overlay layout");
                glib::MainContext::default().iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        wait_for(&|| content.width() > 200);
        let cell = gdk::Rectangle::new(48, 32, 9, 17);
        let attrs = pango::AttrList::new();
        let ink = gdk::RGBA::WHITE;
        assert_eq!(composition.anchor(&content, cell), cell);
        composition.set("你hao", &attrs, 1, ink);
        let middle = composition.anchor(&content, cell);
        assert!(middle.x() > cell.x());
        let cursor_matches = |rect: gdk::Rectangle| {
            let Some(point) = composition
                .caret
                .compute_point(&content, &graphene::Point::new(0., 0.))
            else {
                return false;
            };
            point.x().round() as i32 == rect.x()
                && point.y().round() as i32 == rect.y()
                && composition.caret.height() == rect.height()
        };
        wait_for(&|| cursor_matches(middle));
        composition.set("你hao", &attrs, 4, ink);
        let end = composition.anchor(&content, cell);
        assert!(end.x() > middle.x());
        wait_for(&|| cursor_matches(end));
        // Measure after the compositor has configured the toplevel.
        let size = (content.width(), content.height());
        let edge = gdk::Rectangle::new(size.0 - 3, size.1 - 4, 9, 17);
        let text = "中文拼音".repeat(128);
        composition.set(&text, &attrs, 350, ink);
        let near = composition.anchor(&content, edge);
        wait_for(&|| cursor_matches(near));
        assert!((0..size.0).contains(&near.x()));
        assert!(near.y() >= 0 && near.y() + near.height() <= size.1);
        assert_eq!(size, (content.width(), content.height()));
        assert_eq!(content.buffer().char_count(), 8);
        composition.clear();
        assert_eq!(composition.anchor(&content, cell), cell);
        assert!(!composition.layer.is_visible());
        window.close();
    }
}
