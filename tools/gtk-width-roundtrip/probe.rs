//! Native width-reflow regression using the normal GTK terminal widget.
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

fn width_receipt(pane: &TerminalPane<RuntimeOnly>, root: &std::path::Path,
                 window: &gtk4::ApplicationWindow, width: i32, narrow: bool,
                 name: &str, pointer_name: &str) -> bool {
    if (narrow && width != 520) || (!narrow && width != 1000) || !pane.grid_matches_allocation() {
        return false;
    }
    let screen = pane.screen();
    let buffer = screen.buffer();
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
        std::fs::write(root.join(pointer_name), format!("{} {} {} {}\n",
            a.x().round(), a.y().round(), b.x().round(), b.y().round())).unwrap();
    }
    let pending = root.join("reflow-receipt.tmp");
    std::fs::write(&pending, format!("{cols} {rows} {width} {physical_lines}\n{text}")).unwrap();
    std::fs::rename(pending, root.join(name)).unwrap();
    true
}


fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 2, "synthetic producer plus private root");
    let root = PathBuf::from(&args[1]);
    let app = gtk4::Application::builder()
        .application_id("io.github.beamiter.NativeWidthCopyProbe")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let argv = vec!["/usr/bin/python3".into(), args[0].clone(), args[1].clone()];
        let runtime = RuntimeShell::spawn_program(
            &argv, &root, vec![CString::new(format!("HOME={}", root.display())).unwrap()],
        ).unwrap();
        let (widget, pane): (_, Rc<TerminalPane<RuntimeOnly>>) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime,
            Theme {
                font: pango::FontDescription::from_string("Monospace 10"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            },
            |s, _| s.into(),
            LinkActions { admit: |_, _| false, find_plain: None, attach_opener: |_| Box::new(|_| {}) },
            |_| {},
        ).unwrap();
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("Native width copy probe")
            .default_width(1000)
            .default_height(550)
            .child(&widget)
            .build();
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
        let native = window.downgrade();
        let mut stage = 0;
        glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
            let Some(window) = native.upgrade() else { return glib::ControlFlow::Break };
            let width = window.width();
            if stage == 0 && width == 1000 && probe.grid_matches_allocation() {
                let (cols, rows) = probe.grid_size();
                if cols == 121 && rows == 29 && !private.join("ready").is_file() {
                    std::fs::write(private.join("ready"), "").unwrap();
                }
            }
            let (marker, filename, pointer, narrow) = match stage {
                0 => ("ready", "reflow-wide.txt", "", false),
                1 => ("width-request", "reflow-narrow.txt", "reflow-pointer.txt", true),
                2 => ("rewiden-request", "reflow-rewide.txt", "", false),
                3 => ("width-again-request", "reflow-narrow-again.txt", "reflow-pointer-again.txt", true),
                _ => return glib::ControlFlow::Break,
            };
            let marker_ready = private.join(marker).is_file();
            if marker_ready {
                let screen = probe.screen();
                let buf = screen.buffer();
                let text = buf.text(&buf.start_iter(), &buf.end_iter(), true);
                let (cols, rows) = probe.grid_size();
                let head = text.find("JTERM-REFLOW-HEAD:");
                let tail = text.find(":JTERM-REFLOW-END");
                let physical = head.zip(tail).and_then(|(h,t)| text.get(h..t+":JTERM-REFLOW-END".len()))
                    .map(|candidate| candidate.lines().count());
                let diagnostic = format!(
                    "window={width}x{} cols={cols} rows={rows} allocation_match={} selection={} marker={marker} narrow={narrow} head={head:?} tail={tail:?} physical={physical:?}\n{}",
                    window.height(), probe.grid_matches_allocation(), probe.has_selection(), text,
                );
                let trace = private.join(format!("stage-{stage}.snapshot"));
                if std::fs::read_to_string(&trace).ok().as_deref() != Some(diagnostic.as_str()) {
                    std::fs::write(&trace, diagnostic).unwrap();
                }
            }
            if marker_ready && width_receipt(&probe, &private, &window, width, narrow, filename, pointer) {
                stage += 1;
            }
            glib::ControlFlow::Continue
        });
        window.connect_close_request(move |_| {
            pane.stop();
            glib::Propagation::Proceed
        });
        window.present();
    });
    app.run_with_args(&["native-width-copy-probe"]);
}
