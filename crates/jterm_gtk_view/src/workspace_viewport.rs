//! Presentation of an authoritative Workspace viewport and host-encoded input.
use gtk4::{gdk, glib, graphene, pango, prelude::*, subclass::prelude::*};
use jterm_protocol::terminal::{self as wire, CursorShape, WireFrame};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const CELL_WIDTH: f32 = 10.0;
const CELL_HEIGHT: f32 = 20.0;
const FONT_SIZE: f64 = 14.0;

pub enum WorkspaceViewportInput {
    Key {
        name: String,
        shift: bool,
        alt: bool,
        ctrl: bool,
    },
    Text(String),
}

type Painted = Box<dyn FnOnce()>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct View {
        pub frame: RefCell<Option<WireFrame>>,
        pub presentation: Cell<u64>,
        pub painted: RefCell<Option<Painted>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for View {
        const NAME: &'static str = "JtermWorkspaceViewport";
        type Type = super::ViewportWidget;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for View {}

    impl WidgetImpl for View {
        fn measure(&self, orientation: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let frame = self.frame.borrow();
            let size = frame.as_ref().map_or(1, |frame| match orientation {
                gtk4::Orientation::Horizontal => (frame.cols as f32 * CELL_WIDTH).ceil() as i32,
                _ => (frame.rows.len() as f32 * CELL_HEIGHT).ceil() as i32,
            });
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            let frame = self.frame.borrow();
            let Some(frame) = frame.as_ref() else {
                return;
            };
            paint(&widget, snapshot, frame);
            if let Some(painted) = self.painted.borrow_mut().take() {
                let presentation = self.presentation.get();
                let weak = widget.downgrade();
                glib::idle_add_local_once(move || {
                    if weak.upgrade().is_some_and(|widget| {
                        widget.imp().presentation.get() == presentation && widget.is_mapped()
                    }) {
                        painted();
                    }
                });
            }
        }
    }
}

glib::wrapper! {
    pub struct ViewportWidget(ObjectSubclass<imp::View>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

/// One grid whose content and input modes remain owned by the Workspace host.
pub struct WorkspaceViewport {
    widget: ViewportWidget,
    input_method: gtk4::IMMulticontext,
    writable: Cell<bool>,
    composing: Cell<bool>,
    send: Box<dyn Fn(WorkspaceViewportInput)>,
}

impl WorkspaceViewport {
    pub fn new(send: impl Fn(WorkspaceViewportInput) + 'static) -> Rc<Self> {
        let widget: ViewportWidget = glib::Object::builder()
            .property("focusable", true)
            .property("focus-on-click", true)
            .build();
        widget.set_widget_name("workspace-terminal-viewport");
        widget.update_property(&[gtk4::accessible::Property::Label("Project terminal screen")]);
        let input_method = gtk4::IMMulticontext::new();
        input_method.set_client_widget(Some(&widget));
        input_method.set_input_purpose(gtk4::InputPurpose::Terminal);
        input_method.set_use_preedit(true);
        let view = Rc::new(Self {
            widget,
            input_method,
            writable: Cell::new(false),
            composing: Cell::new(false),
            send: Box::new(send),
        });
        view.connect_input();
        view
    }

    pub fn widget(&self) -> &gtk4::Widget {
        self.widget.upcast_ref()
    }

    /// The callback belongs to this precise presentation and runs after its
    /// native snapshot has been submitted. A newer frame or clear retires it.
    pub fn present(
        &self,
        frame: &WireFrame,
        painted: impl FnOnce() + 'static,
    ) -> Result<(), String> {
        validate_frame(frame)?;
        let state = self.widget.imp();
        state
            .presentation
            .set(state.presentation.get().wrapping_add(1));
        state.frame.replace(Some(frame.clone()));
        state.painted.replace(Some(Box::new(painted)));
        self.input_method.set_cursor_location(&gdk::Rectangle::new(
            (frame.cursor_col as f32 * CELL_WIDTH) as i32,
            (frame.cursor_row as f32 * CELL_HEIGHT) as i32,
            CELL_WIDTH as i32,
            CELL_HEIGHT as i32,
        ));
        self.widget.queue_resize();
        self.widget.queue_draw();
        Ok(())
    }

    pub fn clear(&self) {
        self.set_writable(false);
        let state = self.widget.imp();
        state
            .presentation
            .set(state.presentation.get().wrapping_add(1));
        state.frame.replace(None);
        state.painted.replace(None);
        self.widget.queue_resize();
        self.widget.queue_draw();
    }

    pub fn set_writable(&self, writable: bool) {
        if self.writable.replace(writable) == writable {
            return;
        }
        if !writable {
            self.composing.set(false);
            self.input_method.reset();
            self.input_method.focus_out();
        } else if self.widget.has_focus() {
            self.input_method.focus_in();
        }
    }

    fn accepts_input(&self) -> bool {
        self.writable.get() && self.widget.has_focus() && self.widget.is_mapped()
    }

    fn connect_input(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.input_method.connect_commit(move |_, text| {
            if let Some(view) = weak.upgrade().filter(|view| view.accepts_input()) {
                if !text.is_empty() && text.len() <= 4096 {
                    (view.send)(WorkspaceViewportInput::Text(text.into()));
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.input_method.connect_preedit_start(move |_| {
            if let Some(view) = weak.upgrade() {
                view.composing.set(view.accepts_input());
            }
        });
        let weak = Rc::downgrade(self);
        self.input_method.connect_preedit_end(move |_| {
            if let Some(view) = weak.upgrade() {
                view.composing.set(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.widget.connect_has_focus_notify(move |_| {
            if let Some(view) = weak.upgrade() {
                if view.accepts_input() {
                    view.input_method.focus_in();
                } else {
                    view.composing.set(false);
                    view.input_method.reset();
                    view.input_method.focus_out();
                }
            }
        });
        let keys = gtk4::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |controller, key, _, state| {
            let Some(view) = weak.upgrade().filter(|view| view.accepts_input()) else {
                return glib::Propagation::Proceed;
            };
            if state.intersects(
                gdk::ModifierType::META_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::HYPER_MASK,
            ) {
                return glib::Propagation::Proceed;
            }
            let modifiers = crate::keyboard::key_modifiers(key, state);
            let name = crate::keyboard::logical_key(key);
            let printable = key
                .to_unicode()
                .is_some_and(|character| !character.is_control());
            if view.composing.get()
                || ((printable || name.is_none()) && !modifiers.ctrl && !modifiers.alt)
            {
                if controller
                    .current_event()
                    .is_some_and(|event| view.input_method.filter_keypress(&event))
                {
                    return glib::Propagation::Stop;
                }
            }
            let Some(name) = name else {
                return glib::Propagation::Proceed;
            };
            if printable && !modifiers.ctrl && !modifiers.alt {
                (view.send)(WorkspaceViewportInput::Text(name.into_owned()));
            } else {
                (view.send)(WorkspaceViewportInput::Key {
                    name: name.into_owned(),
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    ctrl: modifiers.ctrl,
                });
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |controller, _, _, _| {
            if let Some(view) = weak.upgrade().filter(|view| view.accepts_input()) {
                if let Some(event) = controller.current_event() {
                    view.input_method.filter_keypress(&event);
                }
            }
        });
        self.widget.add_controller(keys);
        let click = gtk4::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |_, _, _, _| {
            if let Some(view) = weak.upgrade().filter(|view| view.writable.get()) {
                view.widget.grab_focus();
            }
        });
        self.widget.add_controller(click);
        let weak = Rc::downgrade(self);
        self.widget.connect_unmap(move |_| {
            if let Some(view) = weak.upgrade() {
                view.set_writable(false);
            }
        });
    }
}

fn validate_frame(frame: &WireFrame) -> Result<(), String> {
    if frame.version != wire::VERSION
        || frame.session.len() != 32
        || !frame.session.bytes().all(|byte| byte.is_ascii_hexdigit())
        || frame.epoch == 0
        || !(1..=wire::MAX_COLUMNS).contains(&frame.cols)
        || !(1..=wire::MAX_ROWS).contains(&frame.rows.len())
        || frame.cursor_col >= frame.cols
        || frame.cursor_row >= frame.rows.len()
        || frame.rows.iter().any(|row| {
            row.len() != frame.cols
                || row.iter().enumerate().any(|(index, cell)| {
                    cell.width > 2
                        || cell.text.len() > 64
                        || cell.text.chars().any(char::is_control)
                        || gdk::RGBA::parse(&cell.foreground).is_err()
                        || gdk::RGBA::parse(&cell.background).is_err()
                        || (cell.width == 2
                            && (index + 1 >= row.len() || row[index + 1].width != 0))
                        || (cell.width == 0 && (index == 0 || row[index - 1].width != 2))
                })
        })
    {
        return Err("Invalid Workspace viewport geometry or cell data".into());
    }
    Ok(())
}

fn paint(widget: &ViewportWidget, snapshot: &gtk4::Snapshot, frame: &WireFrame) {
    let layout = widget.create_pango_layout(None);
    let mut font = pango::FontDescription::from_string("Monospace");
    font.set_absolute_size(FONT_SIZE * f64::from(pango::SCALE));
    for (row_index, row) in frame.rows.iter().enumerate() {
        for (column, cell) in row.iter().enumerate() {
            let x = column as f32 * CELL_WIDTH;
            let y = row_index as f32 * CELL_HEIGHT;
            let area = graphene::Rect::new(x, y, CELL_WIDTH, CELL_HEIGHT);
            let background = gdk::RGBA::parse(&cell.background).unwrap_or(gdk::RGBA::BLACK);
            snapshot.append_color(&background, &area);
        }
        for (column, cell) in row.iter().enumerate().filter(|(_, cell)| cell.width != 0) {
            if cell.rendition & wire::RENDITION_CONCEALED != 0 {
                continue;
            }
            let x = column as f32 * CELL_WIDTH;
            let y = row_index as f32 * CELL_HEIGHT;
            let width = f32::from(cell.width) * CELL_WIDTH;
            font.set_weight(if cell.style & 1 != 0 {
                pango::Weight::Bold
            } else {
                pango::Weight::Normal
            });
            font.set_style(if cell.style & 2 != 0 {
                pango::Style::Italic
            } else {
                pango::Style::Normal
            });
            layout.set_font_description(Some(&font));
            layout.set_text(&cell.text);
            let mut foreground = gdk::RGBA::parse(&cell.foreground).unwrap_or(gdk::RGBA::WHITE);
            if cell.style & 16 != 0 {
                foreground.set_alpha(0.6);
            }
            snapshot.save();
            snapshot.push_clip(&graphene::Rect::new(x, y, width, CELL_HEIGHT));
            snapshot.translate(&graphene::Point::new(x, y + 1.0));
            snapshot.append_layout(&layout, &foreground);
            snapshot.pop();
            snapshot.restore();
            for (enabled, offset) in [
                (cell.style & 4 != 0, CELL_HEIGHT - 2.0),
                (cell.style & 8 != 0, CELL_HEIGHT * 0.55),
                (cell.rendition & wire::RENDITION_OVERLINE != 0, 1.0),
            ] {
                if enabled {
                    snapshot
                        .append_color(&foreground, &graphene::Rect::new(x, y + offset, width, 1.0));
                }
            }
        }
    }
    if frame.cursor_visible {
        let x = frame.cursor_col as f32 * CELL_WIDTH;
        let y = frame.cursor_row as f32 * CELL_HEIGHT;
        let color = frame
            .cursor_color
            .map_or(gdk::RGBA::WHITE, |wire::RgbColor(r, g, b)| {
                gdk::RGBA::new(
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                    1.0,
                )
            });
        let area = match frame.cursor_shape {
            CursorShape::Beam => graphene::Rect::new(x, y, 2.0, CELL_HEIGHT),
            CursorShape::Underline => {
                graphene::Rect::new(x, y + CELL_HEIGHT - 2.0, CELL_WIDTH, 2.0)
            }
            CursorShape::Block => graphene::Rect::new(x, y, CELL_WIDTH, CELL_HEIGHT),
        };
        let mut cursor = color;
        cursor.set_alpha(if frame.cursor_shape == CursorShape::Block {
            0.4
        } else {
            1.0
        });
        snapshot.append_color(&cursor, &area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_grid_refuses_orphan_wide_tails_and_keeps_concealed_head_geometry() {
        let mut frame = WireFrame {
            version: wire::VERSION,
            session: "a".repeat(32),
            epoch: 1,
            revision: 1,
            layout: 1,
            screen: None,
            cols: 2,
            rows: vec![vec![
                wire::WireCell {
                    text: "界".into(),
                    foreground: "#ffffff".into(),
                    background: "#000000".into(),
                    width: 2,
                    style: 0,
                    rendition: wire::RENDITION_CONCEALED,
                },
                wire::WireCell {
                    text: " ".into(),
                    foreground: "#ffffff".into(),
                    background: "#000000".into(),
                    width: 0,
                    style: 0,
                    rendition: 0,
                },
            ]],
            cursor_row: 0,
            cursor_col: 1,
            cursor_visible: true,
            cursor_shape: CursorShape::Block,
            cursor_color: None,
            pending_wrap: false,
        };
        validate_frame(&frame).unwrap();
        frame.rows[0][0].width = 1;
        assert!(validate_frame(&frame).is_err());
        frame.rows[0][1].width = 1;
        validate_frame(&frame).unwrap();
        frame.rows[0][1].text = "\u{001b}[31m".into();
        assert!(validate_frame(&frame).is_err());
        frame.rows[0][1].text = " ".into();
        frame.rows[0][1].foreground = "not-a-color".into();
        assert!(validate_frame(&frame).is_err());
    }
}
