#![cfg(target_os = "linux")]
use gtk4::{gdk, glib, pango, prelude::*};
use jterm_gtk_view::{default_ansi_palette, LinkActions, Pty, RuntimeShell, TerminalPane, Theme};
use std::{
    path::Path,
    time::{Duration, Instant},
};

struct RuntimeOnly;
impl Pty for RuntimeOnly {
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
        unreachable!("runtime owns output")
    }
}

async fn wait_for(mut ready: impl FnMut() -> bool, stage: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "{stage}");
        glib::timeout_future(Duration::from_millis(5)).await;
    }
}

#[test]
#[ignore = "requires a private GTK display and a fresh process"]
fn authorized_empty_osc52_releases_the_private_clipboard_selection() {
    gtk4::init().unwrap();
    let display = gdk::Display::default().unwrap();
    let foreign_display = gdk::Display::open(Some(display.name().as_str())).unwrap();
    assert_ne!(display, foreign_display);
    glib::MainContext::default().block_on(async {
        for (allowed, foreign) in [(false, false), (false, true), (true, false), (true, true)] {
            let script = r#"
import os, select, termios, tty
saved = termios.tcgetattr(0)
try:
    tty.setraw(0)
    assert os.ttyname(0).startswith('/dev/pts/')
    os.write(1, b'CLIP_READY\r\n')
    assert os.read(0, 1) == b'B'
    os.write(1, b'\x1b]52;c;U0VFRA==\x07\r\nSEED_SENT\r\n')
    assert os.read(0, 1) == b'B'
    os.write(1, b'\x1b]52;c;\x1b\\\r\nCLEAR_SENT\r\n')
    assert os.read(0, 1) == b'B'
    os.write(1, b'\x1b]52;c;?\x1b\\\x1b[5n')
    reply = b''
    while len(reply) < 13:
        assert select.select([0], [], [], 3)[0], reply
        reply += os.read(0, 4096)
    assert reply == b'\x1b]52;c;\x1b\\\x1b[0n', reply
    os.write(1, b'\r\nQUERY_DENIED_OK\r\n')
finally:
    termios.tcsetattr(0, termios.TCSANOW, saved)
"#;
            let argv = [
                "/usr/bin/python3".to_owned(),
                "-c".to_owned(),
                script.to_owned(),
            ];
            let runtime = RuntimeShell::spawn_program(&argv, Path::new("/tmp"), Vec::new()).unwrap();
            let (widget, pane) = TerminalPane::<RuntimeOnly>::with_runtime(
                runtime,
                Theme {
                    font: pango::FontDescription::from_string("Monospace 10"),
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
            let window = gtk4::Window::builder()
                .default_width(500)
                .default_height(200)
                .child(&widget)
                .build();
            window.present();
            let text = || {
                let buffer = pane.screen().buffer();
                buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string()
            };
            wait_for(|| pane.screen().is_mapped() && text().contains("CLIP_READY"), "child ready").await;
            let clipboard = pane.screen().clipboard();
            clipboard.set_text("HOST_SEED");
            let ticket = pane.view_attachment().unwrap();
            pane.set_remote_clipboard_write_for(&ticket, allowed, |_| false).unwrap();
            pane.write_text("B").unwrap();
            wait_for(|| text().contains("SEED_SENT"), "nonempty SET").await;
            let selected = clipboard.read_text_future().await.unwrap().unwrap();
            assert_eq!(selected.as_str(), if allowed { "SEED" } else { "HOST_SEED" });
            if foreign {
                foreign_display.clipboard().set_text("FOREIGN");
                foreign_display.flush();
                wait_for(|| clipboard.content().is_none(), "foreign owner").await;
                assert_eq!(clipboard.read_text_future().await.unwrap().unwrap().as_str(), "FOREIGN");
            }
            pane.write_text("B").unwrap();
            wait_for(|| text().contains("CLEAR_SENT"), "empty SET").await;
            if allowed && !foreign {
                assert!(clipboard.content().is_none());
                let observed = clipboard.read_text_future().await;
                println!("Authorized clear GDK result {observed:?}");
                assert!(observed.ok().flatten().is_none());
            } else {
                assert_eq!(clipboard.read_text_future().await.unwrap().unwrap().as_str(), if foreign { "FOREIGN" } else { "HOST_SEED" });
            }
            pane.write_text("B").unwrap();
            wait_for(|| text().contains("QUERY_DENIED_OK"), "independent read denial").await;
            println!(
                "OSC52 private GTK clipboard allowed={allowed}, foreign_owner={foreign}, local_release={}, denied_read_frame=exact",
                allowed && !foreign
            );
            pane.stop();
            window.close();
        }
    });
    foreign_display.close();
}
