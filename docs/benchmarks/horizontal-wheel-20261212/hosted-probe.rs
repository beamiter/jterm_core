use gtk4::{gdk, glib, pango, prelude::*};
use jterm_gtk_view::{default_ansi_palette, LinkActions, RuntimeShell, TerminalPane, Theme};
use std::path::PathBuf;

struct RuntimeOnly;

impl jterm_gtk_view::Pty for RuntimeOnly {
    fn write(&self, _: &[u8]) -> Result<(), String> {
        unreachable!("runtime owns input")
    }
    fn resize(&self, _: u16, _: u16) -> Result<(), String> {
        unreachable!("runtime owns resize")
    }
    fn stop(&self) {
        unreachable!("runtime owns stop")
    }
    fn start_reader(
        &self,
        _: impl FnMut(Vec<u8>) + 'static,
        _: impl FnOnce(jterm_gtk_view::PtyExit) + 'static,
    ) -> Result<(), String> {
        unreachable!("runtime owns reader")
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(
        args.len() >= 2,
        "usage: native_pixel_probe CWD PROGRAM [ARG ...]"
    );
    let root = PathBuf::from(&args[0]);
    let app = gtk4::Application::builder()
        .application_id("io.github.beamiter.JtermPixelProbe")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let runtime = RuntimeShell::spawn_program(&args[1..], &root, Vec::new()).unwrap();
        let (widget, pane) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime,
            Theme {
                font: pango::FontDescription::from_string("DejaVu Sans Mono 11"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            },
            |message, _| message.to_owned(),
            LinkActions {
                admit: |_, _| false,
                find_plain: None,
                attach_opener: |_| Box::new(|_| {}),
            },
            |_| {},
        )
        .unwrap();
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("Hosted pixel probe")
            .default_width(1100)
            .default_height(850)
            .child(&widget)
            .build();
        pane.screen().grab_focus();
        window.connect_close_request(move |_| {
            pane.stop();
            glib::Propagation::Proceed
        });
        window.present();
    });
    app.run_with_args(&["native-pixel-probe"]);
}
