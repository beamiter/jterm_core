//! Minimal fully attached GTK pane for the repository's X11 key-to-pixel probe.
use gtk4::{gdk, glib, pango, prelude::*};
use jterm_gtk_view::{default_ansi_palette, LinkActions, RuntimeShell, TerminalPane, Theme};
use std::{ffi::CString, path::PathBuf};

struct RuntimeOnly;
impl jterm_gtk_view::Pty for RuntimeOnly {
    fn write(&self, _: &[u8]) -> Result<(), String> {
        unreachable!()
    }
    fn resize(&self, _: u16, _: u16) -> Result<(), String> {
        unreachable!()
    }
    fn stop(&self) {
        unreachable!()
    }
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
    assert_eq!(
        args.len(),
        3,
        "witness script, private directory, sample count"
    );
    let root = PathBuf::from(&args[1]);
    let app = gtk4::Application::builder()
        .application_id("io.github.beamiter.EnginePixelProbe")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let argv = vec![
            "/usr/bin/python3".to_owned(),
            args[0].clone(),
            "witness".to_owned(),
            args[1].clone(),
            "--samples".to_owned(),
            args[2].clone(),
            "--stage-timing".to_owned(),
            "--await-geometry".to_owned(),
        ];
        let runtime = RuntimeShell::spawn_program(
            &argv,
            &root,
            vec![CString::new(format!("HOME={}", root.display())).unwrap()],
        )
        .unwrap();
        let (widget, pane) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime,
            Theme {
                font: pango::FontDescription::from_string("DejaVu Sans Mono 10"),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            },
            |s, _| s.to_owned(),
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
            .title("Jterm engine pixel probe")
            .default_width(992)
            .default_height(740)
            .child(&widget)
            .build();
        let close = pane.clone();
        window.connect_close_request(move |_| {
            close.stop();
            glib::Propagation::Proceed
        });
        window.present();
        pane.focus();
        let stop = root.join("stop-host");
        let window = window.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
            let Some(w) = window.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if stop.is_file() {
                w.close();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    });
    app.run_with_args(&["engine-pixel-probe"]);
}
