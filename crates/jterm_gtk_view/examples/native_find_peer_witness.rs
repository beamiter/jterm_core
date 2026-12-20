use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{gdk, pango};
use jterm_gtk_view::{default_ansi_palette, LinkActions, RuntimeShell, TerminalFindStatus, TerminalPane, Theme};
use std::{ffi::CString, path::PathBuf};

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
    assert_eq!(args.len(), 2);
    let root = PathBuf::from(&args[1]);
    glib::set_application_name("JTerm Native Find Test");
    let app = gtk4::Application::builder().application_id("io.github.beamiter.NativeFindProbe")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(move |app| {
        let runtime = RuntimeShell::spawn_program(
            &["/usr/bin/python3".into(), args[0].clone()], &root,
            [format!("HOME={}", root.display()), "TERM=xterm-256color".into(), "LC_ALL=C.UTF-8".into()]
                .into_iter().map(|s| CString::new(s).unwrap()).collect(),
        ).unwrap();
        let theme = Theme {
            font: pango::FontDescription::from_string("DejaVu Sans Mono 11"),
            foreground: gdk::RGBA::WHITE, background: gdk::RGBA::BLACK,
            palette: default_ansi_palette(), cursor: None,
        };
        let (widget, pane) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime, theme, |s, _| s.into(),
            LinkActions { admit: |_, _| false, find_plain: None, attach_opener: |_| Box::new(|_| {}) },
            |_| {},
        ).unwrap();
        pane.set_history_row_limit(12_000);
        let find = pane.find_controller();
        let entry = gtk4::SearchEntry::new();
        entry.set_visible(false);
        // Overlay the diagnostic search control like the compared peer:
        // entering Find must not resize the terminal grid or reclassify rows.
        let content = gtk4::Overlay::new();
        content.set_child(Some(&widget));
        entry.set_halign(gtk4::Align::End);
        entry.set_valign(gtk4::Align::Start);
        entry.set_width_request(330);
        content.add_overlay(&entry);
        let count = gtk4::Label::new(None);
        count.set_halign(gtk4::Align::End);
        count.set_valign(gtk4::Align::Start);
        count.set_margin_top(38);
        count.set_margin_end(10);
        count.set_can_target(false);
        content.add_overlay(&count);
        find.set_status_handler(move |status| {
            let label = match status {
                TerminalFindStatus::Results { current, total, truncated: false } =>
                    format!("{current}/{total}"),
                TerminalFindStatus::Results { truncated: true, .. } => "Incomplete".into(),
                TerminalFindStatus::Idle => String::new(),
                TerminalFindStatus::Error(message) => message,
            };
            count.set_text(&label);
        });
        let window = gtk4::ApplicationWindow::builder().application(app)
            .title("JTerm Find Native Witness").default_width(900).default_height(580)
            .child(&content).build();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let for_key = entry.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if modifiers.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
                && matches!(key, gdk::Key::F | gdk::Key::f) {
                for_key.set_visible(true);
                for_key.grab_focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let probe = find.clone();
        entry.connect_activate(move |e| {
            let activate_us = glib::monotonic_time();
            probe.set_query(e.text().as_str(), false, true);
            eprintln!("FIND_NATIVE_TIMELINE_ACTIVATE {activate_us} {}",glib::monotonic_time());
        });
        let private = root.clone();
        let watch = pane.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            let buffer = watch.screen().buffer();
            if find.status() == (TerminalFindStatus::Results { current: 1, total: 1, truncated: false })
                && buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).contains("archivedprobeXYZexact") {
                if let Some(tag) = buffer.tag_table().lookup("jterm-screen-find-current") {
                    let mut from = buffer.start_iter();
                    if (from.has_tag(&tag) || from.forward_to_tag_toggle(Some(&tag))) && from.has_tag(&tag) {
                        let mut to = from;
                        to.forward_to_tag_toggle(Some(&tag));
                        if buffer.text(&from, &to, true) == "archivedprobeXYZexact" {
                            let (cols, rows) = watch.grid_size();
                            assert_eq!((cols, rows), (97, 29), "visible grid must not change for Find");
                            std::fs::write(private.join("selected.tmp"), format!("{cols} {rows}\n")).unwrap();
                            std::fs::rename(private.join("selected.tmp"), private.join("selected.txt")).unwrap();
                            return glib::ControlFlow::Break;
                        }
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        let painted_once = std::cell::Cell::new(false);
        let for_frame = pane.clone();
        let for_status = pane.find_controller();
        window.connect_map(move |window| {
            let watched = for_frame.clone();
            let status = for_status.clone();
            let first = painted_once.clone();
            let frame = window.frame_clock().expect("mapped GTK surface has frame clock");
            let frame_start = std::rc::Rc::new(std::cell::Cell::new((-1, 0)));
            let before = frame_start.clone();
            frame.connect_before_paint(move |clock| {
                before.set((clock.frame_counter(), glib::monotonic_time()));
            });
            frame.connect_after_paint(move |clock| {
                if first.get() || status.status() != (TerminalFindStatus::Results { current: 1,total: 1,truncated:false }) { return; }
                let buffer = watched.screen().buffer();
                let Some(tag) = buffer.tag_table().lookup("jterm-screen-find-current") else { return; };
                let mut from = buffer.start_iter();
                if (from.has_tag(&tag) || from.forward_to_tag_toggle(Some(&tag))) && from.has_tag(&tag) {
                    let mut to = from;
                    to.forward_to_tag_toggle(Some(&tag));
                    if buffer.text(&from,&to,true) == "archivedprobeXYZexact" {
                        first.set(true);
                        let (counter, started) = frame_start.get();
                        assert!(started > 0 && counter == clock.frame_counter());
                        eprintln!("FIND_NATIVE_TIMELINE_AFTER_PAINT {} {} {}",glib::monotonic_time(),started,counter);
                    }
                }
            });
        });
        window.connect_close_request(move |_| { pane.stop(); glib::Propagation::Proceed });
        window.present();
    });
    app.run_with_args(&["native-find-peer-witness"]);
}
