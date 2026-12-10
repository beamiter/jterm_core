//! Diagnostic only: project actual RuntimeShell rows onto a fixed GTK surface.
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{gdk, pango};
use jterm_gtk_view::{default_ansi_palette, LinkActions, RuntimeShell, TerminalPane, Theme};
use std::{ffi::CString, path::PathBuf, rc::Rc};

struct RuntimeOnly;
impl jterm_gtk_view::Pty for RuntimeOnly {
    fn write(&self, _: &[u8]) -> Result<(), String> { unreachable!() }
    fn resize(&self, _: u16, _: u16) -> Result<(), String> { unreachable!() }
    fn stop(&self) { unreachable!() }
    fn start_reader(
        &self,
        _: impl FnMut(Vec<u8>) + 'static,
        _: impl FnOnce(jterm_gtk_view::PtyExit) + 'static,
    ) -> Result<(), String> {
        unreachable!()
    }
}

mod fixed_overlay {
    use gtk4::{glib, prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Imp {
        pub rows: std::cell::RefCell<Vec<(gtk4::pango::Layout, f32)>>,
        pub marker: std::cell::RefCell<Option<(i32, gtk4::gdk::RGBA)>>,
        pub pitch: std::cell::Cell<i32>,
        pub marker_width: std::cell::Cell<f32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Imp {
        const NAME: &'static str = "JtermFixedRowProbe";
        type Type = super::FixedOverlay;
        type ParentType = gtk4::Widget;
    }
    impl ObjectImpl for Imp {}
    impl WidgetImpl for Imp {
        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            snapshot.append_color(
                &gtk4::gdk::RGBA::BLACK,
                &gtk4::graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32),
            );
            let pitch = self.pitch.get() as f32;
            if let Some((row, color)) = self.marker.borrow().as_ref() {
                snapshot.append_color(
                    color,
                    &gtk4::graphene::Rect::new(6.0, 6.0 + *row as f32 * pitch, self.marker_width.get(), pitch),
                );
            }
            for (row, (layout, shift)) in self.rows.borrow().iter().enumerate() {
                snapshot.save();
                snapshot.translate(&gtk4::graphene::Point::new(6.0, 6.0 + row as f32 * pitch + shift));
                snapshot.append_layout(layout, &gtk4::gdk::RGBA::WHITE);
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct FixedOverlay(ObjectSubclass<fixed_overlay::Imp>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

fn update_overlay(pane: &TerminalPane<RuntimeOnly>, overlay: &FixedOverlay, root: &std::path::Path,
                  font: &pango::FontDescription, resized: bool, last: &mut String) -> glib::ControlFlow {
    use gtk4::subclass::prelude::ObjectSubclassIsExt;
    let (cols, rows) = pane.grid_size();
    let allocation_matches = pane.grid_matches_allocation();
    let height = overlay.height();
    let mut status = |phase: &str| {
        if resized {
            let text = format!("{phase}: grid={cols}x{rows} overlay_height={height} allocation_matches={allocation_matches}");
            if text != *last {
                eprintln!("resize-probe {text}");
                *last = text;
            }
        }
    };
    if !allocation_matches || cols < 40 || rows < 24 {
        status("waiting for valid grid");
        return glib::ControlFlow::Continue;
    }
    if !root.join("ready").is_file() {
        std::fs::write(root.join("ready"), format!("{cols} {rows}")).unwrap();
    }
    if resized && height != 550 {
        status("waiting for height 550");
        return glib::ControlFlow::Continue;
    }
    if resized && pane.has_selection() {
        // A production text selection deliberately pins the presentation.
        // Preserve it during resize; the test will release it via real input.
        let held = root.join("resize-selection-held");
        if !held.is_file() {
            std::fs::write(held, "").unwrap();
        }
        status("selection pins the previous frame");
        return glib::ControlFlow::Continue;
    }
    let token = if resized { "JTERM-FIXED-RESIZED" } else { "JTERM-FIXED-GRID" };
    let buffer = pane.screen().buffer();
    if !buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).contains(token) {
        status("waiting for resized PTY bytes");
        return glib::ControlFlow::Continue;
    }
    let imp = overlay.imp();
    let unit = pane.screen().create_pango_layout(Some(" "));
    unit.set_font_description(Some(font));
    let pitch = unit.pixel_size().1;
    let cell_width = unit.pixel_size().0;
    let mut layouts = Vec::new();
    let mut marker = None;
    let mut selection_row = None;
    let mut supported = true;
    for row in 0..i32::from(rows) {
        let Some(start) = buffer.iter_at_line(row) else { break };
        let mut end = start;
        end.forward_to_line_end();
        let text = buffer.text(&start, &end, true);
        if text.contains(token) {
            selection_row = Some(row);
        }
        let layout = pane.screen().create_pango_layout(Some(&text));
        layout.set_font_description(Some(font));
        let (ink, _) = layout.pixel_extents();
        if ink.height() > pitch {
            supported = false;
            break;
        }
        let shift = 0.clamp(-ink.y(), pitch - ink.height() - ink.y());
        if let Some(background) = start.tags().into_iter().filter_map(|t| t.background_rgba())
            .find(|c| c.red() > 0.8 && c.green() < 0.25 && c.blue() > 0.50)
        {
            marker = Some((row, background));
        }
        layouts.push((layout, shift as f32));
    }
    if !supported || marker.is_none() || selection_row.is_none() || layouts.len() != usize::from(rows) {
        status(&format!("layout rejected support={supported} layouts={} marker={marker:?} selection={selection_row:?}", layouts.len()));
        return glib::ControlFlow::Continue;
    }
    imp.pitch.set(pitch);
    imp.marker_width.set(36.0 * cell_width as f32);
    let marker_row = marker.as_ref().unwrap().0;
    imp.marker.replace(marker);
    imp.rows.replace(layouts);
    overlay.queue_draw();
    let selected = selection_row.unwrap();
    let receipt = format!("cols={cols} rows={rows} pitch={pitch} marker_row={marker_row} selection_row={selected} lens_height={}\n",
        overlay.height());
    let name = if resized { "resize-frame-receipt" } else { "frame-receipt" };
    let pending = root.join("frame-receipt.tmp");
    std::fs::write(&pending, receipt).unwrap();
    std::fs::rename(pending, root.join(name)).unwrap();
    glib::ControlFlow::Break
}

// Diagnostic: inspect the native GTK text widget after the real PTY emitted
// one line. The width change itself cannot re-emit any bytes.
fn width_receipt(pane: &TerminalPane<RuntimeOnly>, root: &std::path::Path,
                 window: &gtk4::ApplicationWindow, width: i32, narrow: bool) -> bool {
    if (narrow && width != 520) || (!narrow && width != 1000) || !pane.grid_matches_allocation() {
        return false;
    }
    let buffer = pane.screen().buffer();
    let screen = pane.screen();
    let full = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let Some(start) = full.find("JTERM-REFLOW-HEAD:") else { return false };
    let text = &full[start..];
    let Some(end) = text.find(":JTERM-REFLOW-END") else { return false };
    let text = &text[..end + ":JTERM-REFLOW-END".len()];
    let physical_lines = text.lines().count();
    if physical_lines != if narrow { 2 } else { 1 } {
        return false;
    }
    let (cols, rows) = pane.grid_size();
    if narrow {
        let start_offset = full[..start].chars().count() as i32;
        let end_offset = start_offset + text.chars().count() as i32;
        let point = |offset| {
            let iter = buffer.iter_at_offset(offset);
            let bounds = screen.iter_location(&iter);
            let (x, y) = screen.buffer_to_window_coords(
                gtk4::TextWindowType::Widget,
                bounds.x(),
                bounds.y() + bounds.height() / 2,
            );
            screen.compute_point(window, &gtk4::graphene::Point::new(x as f32, y as f32))
        };
        let (Some(a), Some(b)) = (point(start_offset), point(end_offset)) else { return false };
        if b.y() <= a.y() {
            return false;
        }
        std::fs::write(root.join("reflow-pointer.txt"), format!("{} {} {} {}\n",
            a.x().round(), a.y().round(), b.x().round(), b.y().round())).unwrap();
    }
    let name = if narrow { "reflow-narrow.txt" } else { "reflow-wide.txt" };
    let pending = root.join("reflow-receipt.tmp");
    std::fs::write(&pending, format!("{cols} {rows} {width} {physical_lines}\n{text}")).unwrap();
    std::fs::rename(pending, root.join(name)).unwrap();
    true
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 2, "synthetic Python producer path plus private root");
    let root = PathBuf::from(&args[1]);
    let app = gtk4::Application::builder()
        .application_id("io.github.beamiter.FixedRuntimeGridProbe")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(move |app| {
        let argv = vec!["/usr/bin/python3".into(), args[0].clone(), args[1].clone()];
        let runtime = RuntimeShell::spawn_program(
            &argv, &root, vec![CString::new(format!("HOME={}", root.display())).unwrap()],
        ).unwrap();
        let font = pango::FontDescription::from_string("Monospace 10");
        let (widget, pane): (_, Rc<TerminalPane<RuntimeOnly>>) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime,
            Theme { font: font.clone(), foreground: gdk::RGBA::WHITE, background: gdk::RGBA::BLACK,
                    palette: default_ansi_palette(), cursor: None },
            |s, _| s.into(),
            LinkActions { admit: |_, _| false, find_plain: None, attach_opener: |_| Box::new(|_| {}) },
            |_| {},
        ).unwrap();
        let holder = gtk4::Overlay::new();
        holder.set_child(Some(&widget));
        let overlay: FixedOverlay = glib::Object::new();
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);
        overlay.set_can_target(false);
        holder.add_overlay(&overlay);
        overlay.set_opacity(0.0);
        // Diagnostic only: use the displayed row map (not the taller
        // TextView paragraph positions) for a whole-row selection.
        let pick = gtk4::GestureClick::new();
        pick.set_button(1);
        let fixed = overlay.clone();
        let selection = pane.clone();
        pick.connect_pressed(move |_, _, x, y| {
            use gtk4::subclass::prelude::ObjectSubclassIsExt;
            let inner = fixed.imp();
            let pitch = f64::from(inner.pitch.get());
            if x < 6.0 || y < 6.0 || pitch <= 0.0 {
                return;
            }
            let row = ((y - 6.0) / pitch).floor() as i32;
            if row as usize >= inner.rows.borrow().len() {
                return;
            }
            let buffer = selection.screen().buffer();
            let Some(start) = buffer.iter_at_line(row) else { return };
            let mut end = start;
            end.forward_to_line_end();
            selection.focus();
            buffer.select_range(&start, &end);
        });
        overlay.add_controller(pick);
        let window = gtk4::ApplicationWindow::builder().application(app)
            .title("Fixed runtime grid probe").default_width(1000).default_height(700)
            .child(&holder).build();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let copied = pane.clone();
        keys.connect_key_pressed(move |_, key, _, mods| {
            if mods.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
                && matches!(key, gdk::Key::c | gdk::Key::C)
            {
                copied.copy();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);
        let probe = pane.clone();
        let private = root.clone();
        let mut painted_initial = false;
        let mut last_status = String::new();
        let mut painted_resized = false;
        let mut width_ready = false;
        let native_window = window.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
            if painted_resized {
                if !private.join("width-setup").is_file() {
                    return glib::ControlFlow::Continue;
                }
                let Some(native_window) = native_window.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !width_ready {
                    overlay.set_opacity(0.0);
                    overlay.set_can_target(false);
                    width_ready = width_receipt(&probe, &private, &native_window, overlay.width(), false);
                } else if private.join("width-request").is_file()
                    && width_receipt(&probe, &private, &native_window, overlay.width(), true)
                {
                    return glib::ControlFlow::Break;
                }
                return glib::ControlFlow::Continue;
            }
            if painted_initial && !private.join("resize-request").is_file() {
                return glib::ControlFlow::Continue;
            }
            let state = update_overlay(&probe, &overlay, &private, &font, painted_initial, &mut last_status);
            if state == glib::ControlFlow::Break && !painted_initial {
                overlay.set_opacity(1.0);
                overlay.set_can_target(true);
                painted_initial = true;
                return glib::ControlFlow::Continue;
            }
            if state == glib::ControlFlow::Break {
                painted_resized = true;
            }
            glib::ControlFlow::Continue
        });
        window.connect_close_request(move |_| { pane.stop(); glib::Propagation::Proceed });
        window.present();
    });
    app.run_with_args(&["fixed-runtime-grid-probe"]);
}
