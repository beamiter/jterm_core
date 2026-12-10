//! Private prototype: real RuntimeShell/TerminalPane and normal product copy.
use gtk4::{gdk, glib, pango, prelude::*};
use jterm_gtk_view::{default_ansi_palette, LinkActions, RuntimeShell, TerminalPane, Theme};
use std::{ffi::CString, path::PathBuf};
// Only the Runtime backend is constructed; this type satisfies the generic
// host adapter parameter and none of its transport methods may execute.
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
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(args.len(), 2, "producer script and private fixture root");
    let root = PathBuf::from(&args[1]);
    let app = gtk4::Application::builder()
        .application_id("io.github.beamiter.RectanglePrototype")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let argv = vec!["/usr/bin/python3".into(), args[0].clone(), args[1].clone()];
        let runtime = RuntimeShell::spawn_program(
            &argv,
            &root,
            vec![CString::new(format!("HOME={}", root.display())).unwrap()],
        )
        .unwrap();
        let links = LinkActions {
            admit: |_, uri| uri.starts_with("https://example.test/"),
            find_plain: None,
            attach_opener: |_| Box::new(|uri| eprintln!("RECT_OSC8_OPEN {uri}")),
        };
        let (widget, pane) = TerminalPane::<RuntimeOnly>::with_runtime(
            runtime,
            Theme {
                font: pango::FontDescription::from_string(
                    &std::env::var("JTERM_NATIVE_PROBE_FONT").unwrap_or_else(|_| "Monospace 10".into()),
                ),
                foreground: gdk::RGBA::WHITE,
                background: gdk::RGBA::BLACK,
                palette: default_ansi_palette(),
                cursor: None,
            },
            |s, _| s.into(),
            links,
            |_| {},
        )
        .unwrap();
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("Native rectangle prototype")
            .default_width(1000)
            .default_height(700)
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
        let control=pane.clone();let control_root=root.clone();
        let saved=std::rc::Rc::new(std::cell::RefCell::new(None));let previous=saved.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(20),move|| {
            let path=control_root.join("control");
            if let Ok(action)=std::fs::read_to_string(&path) {
                std::fs::remove_file(&path).unwrap();
                if matches!(action.trim(), "diagnose-follow-output" | "snapshot-geometry") {
                    let snapshot = || {
                        let screen = control.screen();
                        let buffer = screen.buffer();
                        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
                        let scroll = screen
                            .vadjustment()
                            .map(|a| (a.value(), a.upper(), a.page_size()));
                        let visible = screen.visible_rect();
                        let rows = (0..buffer.line_count())
                            .filter_map(|row| {
                                let start = buffer.iter_at_line(row)?;
                                let mut end = start;
                                end.forward_to_line_end();
                                let line = buffer.text(&start, &end, true);
                                let (y, height) = screen.line_yrange(&start);
                                Some((
                                    row,
                                    y,
                                    height,
                                    !line.is_ascii(),
                                    line.contains("visible sample"),
                                ))
                            })
                            .collect::<Vec<_>>();
                        format!(
                            "grid={:?} cell={:?} visible={visible:?} scroll={scroll:?} \
                             rows(row,y,height,non_ascii,marker)={rows:?} text={text:?}",
                            control.grid_size(),
                            control.cell_metrics()
                        )
                    };
                    let before = snapshot();
                    let report = if action.trim() == "diagnose-follow-output" {
                        control.follow_output();
                        let after = snapshot();
                        format!("before: {before}\nafter: {after}\n")
                    } else {
                        before + "\n"
                    };
                    let receipt = control_root.join("control-result");
                    let staging = control_root.join("control-result.tmp");
                    std::fs::write(&staging, report).unwrap();
                    std::fs::rename(&staging, &receipt).unwrap();
                    return glib::ControlFlow::Continue;
                }
                let before=control.selected_text();
                let result=match action.trim() {
                    "detach"=>{
                        let ticket=control.view_attachment().unwrap();*previous.borrow_mut()=Some(ticket.clone());
                        control.switch_view_attachment(&ticket,false).map(|_|())
                    },
                    "attach"=>{
                        let ticket=control.view_attachment().unwrap();control.switch_view_attachment(&ticket,true).map(|_|())
                    },
                    "stale-detach"=>control.switch_view_attachment(previous.borrow().as_ref().unwrap(),false).map(|_|()),
                    _=>Err("unknown test control".into()),
                };
                let state=format!("action={} result={result:?} before={before:?} after={:?} selected={} attached={}\n",action.trim(),control.selected_text(),control.has_selection(),control.view_is_attached());
                std::fs::write(control_root.join("control-result"),state).unwrap();
            }
            glib::ControlFlow::Continue
        });
        window.connect_close_request(move |_| {
            pane.stop();
            glib::Propagation::Proceed
        });
        window.present();
    });
    app.run_with_args(&["native-rectangle-probe"]);
}
