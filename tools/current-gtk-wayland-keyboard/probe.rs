//! Native private Wayland keyboard probe using the normal terminal widget.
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

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 2, "keyboard witness plus private root");
    let root = PathBuf::from(&args[1]);
    let app = gtk4::Application::builder()
        .application_id("io.github.beamiter.NativeWaylandKeyboardProbe")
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
            .title("JTerm native Wayland keyboard probe")
            .default_width(1000)
            .default_height(550)
            .child(&widget)
            .build();
        let events = gtk4::EventControllerKey::new();
        events.set_propagation_phase(gtk4::PropagationPhase::Capture);
        events.connect_key_pressed(|_, key, code, state| {
            eprintln!("GDK actual key press {key:?} hardware={code} state={state:?}");
            gtk4::glib::Propagation::Proceed
        });
        events.connect_key_released(|_, key, code, state| {
            eprintln!("GDK actual key release {key:?} hardware={code} state={state:?}");
        });
        window.add_controller(events);
        let screen = pane.screen().downgrade();
        let ready = root.join("gtk-focus.txt");
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
            let Some(screen) = screen.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            if !screen.has_focus() {
                screen.grab_focus();
            }
            if screen.has_focus() {
                std::fs::write(&ready, "GTK terminal text view owns keyboard focus\n").unwrap();
                gtk4::glib::ControlFlow::Break
            } else {
                gtk4::glib::ControlFlow::Continue
            }
        });
        window.connect_close_request(move |_| {
            pane.stop();
            gtk4::glib::Propagation::Proceed
        });
        window.present();
    });
    app.run_with_args(&["native-wayland-keyboard-probe"]);
}
