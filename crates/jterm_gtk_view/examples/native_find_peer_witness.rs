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


fn retained_modal_trace(widget: &gtk4::Widget, root: &gtk4::Widget, trace: &mut Vec<String>) {
    if let Some(button) = widget.downcast_ref::<gtk4::Button>() {
        if let Some(bounds) = button.compute_bounds(root) {
            trace.push(format!("button={:?}/{}@{},{}", button.label(), button.is_sensitive(),
                (bounds.x() + bounds.width() * 0.5) as i32,
                (bounds.y() + bounds.height() * 0.5) as i32));
        }
    }
    if let Some(label) = widget.downcast_ref::<gtk4::Label>() {
        trace.push(format!("label={}", label.text()));
    }
    if let Some(entry) = widget.downcast_ref::<gtk4::Entry>() {
        trace.push(format!("entry_selection={:?}", entry.selection_bounds()));
    }
    if widget.has_focus() {
        if let Some(button) = widget.downcast_ref::<gtk4::Button>() {
            trace.push(format!("focused_button={}", button.label().as_deref().unwrap_or("")));
        }
        trace.push(format!("focus={}", widget.type_().name()));
    }
    let mut child = widget.first_child();
    while let Some(row) = child {
        retained_modal_trace(&row, root, trace);
        child = row.next_sibling();
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(args.len() == 2 || args.len() == 3);
    let large = args.get(2).is_some_and(|arg| arg == "--large");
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
        pane.set_history_row_limit(if large { 120_000 } else { 12_000 });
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
        let action_screen = pane.screen().clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if modifiers.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
                && matches!(key, gdk::Key::F | gdk::Key::f) {
                for_key.set_visible(true);
                for_key.grab_focus();
                return glib::Propagation::Stop;
            }
            if large && modifiers.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
                && matches!(key, gdk::Key::H | gdk::Key::h) {
                // Diagnostic key only: invoke the identical GTK menu action,
                // not an alternate implementation or private search code.
                action_screen.activate_action("terminal.find-retained-history", None).unwrap();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let probe = find.clone();
        entry.connect_activate(move |e| {
            probe.set_query(e.text().as_str(), false, true);
            if large {
                println!("LARGE_FIND_STATUS query={} status={:?}", e.text(), probe.status());
            }
        });
        let private = root.clone();
        let watch = pane.clone();
        let mut last_modal = String::new();
        glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            if large {
                for top in gtk4::Window::list_toplevels() {
                    if top.downcast_ref::<gtk4::Window>().is_some_and(|w|
                        w.is_visible() && w.title().as_deref() == Some("Find terminal history"))
                    {
                        let mut trace = Vec::new();
                        retained_modal_trace(&top, &top, &mut trace);
                        let trace = trace.join("|");
                        if trace != last_modal {
                            println!("LARGE_MODAL_TRACE {trace}");
                            last_modal = trace;
                        }
                    }
                }
            }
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
        window.connect_close_request(move |_| { pane.stop(); glib::Propagation::Proceed });
        window.present();
    });
    app.run_with_args(&["native-find-peer-witness"]);
}
