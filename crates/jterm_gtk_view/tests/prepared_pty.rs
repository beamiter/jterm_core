#![cfg(target_os = "linux")]

use futures_channel::oneshot;
use gtk4::glib;
use jterm_gtk_view::PreparedPtySession;
use jterm_runtime::child_lifecycle::{ChildLifecycle, EscalationPolicy, ReapOwner};
use jterm_runtime::exit_status::ExitTail;
use jterm_runtime::native_pty_launch::{launch_pty, PtyLaunch, WorkingDirectory};
use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::future::pending;
use std::io;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static MAIN_CONTEXT: Mutex<()> = Mutex::new(());

fn start(command: &str) -> (PreparedPtySession, Arc<ChildLifecycle>) {
    let argv = ["sh", "-c", command].map(|arg| CString::new(arg).unwrap());
    let shell = launch_pty(PtyLaunch {
        executable: c"/bin/sh",
        argv: &argv,
        environment: &[],
        directory: WorkingDirectory::Path(c"/"),
        rows: 24,
        columns: 80,
        parent_death_signal: false,
    })
    .unwrap();
    shell
        .adopt(|master, pid| -> io::Result<_> {
            let child = ChildLifecycle::new(pid, ReapOwner::Ours)?;
            let session = PreparedPtySession::start(
                master,
                child.clone(),
                EscalationPolicy::SESSION_DRAIN,
                ChildLifecycle::poll_reap,
                16_384,
                64,
            )?;
            Ok((session, child))
        })
        .unwrap()
}

async fn wait_for(mut predicate: impl FnMut() -> bool, description: &str) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while !predicate() {
        assert!(Instant::now() < deadline, "{description}");
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

#[test]
fn ordered_session_delivers_queued_output_and_exit_after_the_held_batch() {
    let _context = MAIN_CONTEXT.lock().unwrap();
    let (session, child) =
        start("/bin/stty -echo; printf FIRST; IFS= read -r _; printf SECOND; exit 23");
    glib::MainContext::default().block_on(async {
        let (release, held) = oneshot::channel();
        let mut first_batch = Some(held);
        let output = Rc::new(RefCell::new(Vec::new()));
        let exit = Rc::new(Cell::new(None));
        let requests = output.clone();
        let exit_callback = exit.clone();
        let dispatch = session
            .attach_ordered(
                move |bytes, _read_at| {
                    requests.borrow_mut().extend(bytes);
                    let held = first_batch.take();
                    async move {
                        if let Some(held) = held {
                            held.await.unwrap();
                        }
                    }
                },
                move |status| exit_callback.set(Some(status)),
            )
            .unwrap();
        wait_for(
            || !output.borrow().is_empty(),
            "initial batch never arrived",
        )
        .await;
        assert_eq!(&*output.borrow(), b"FIRST");
        let second_consumer = session.attach(|_, _| {}, |_| {}).unwrap_err();
        assert_eq!(second_consumer.kind(), io::ErrorKind::AlreadyExists);

        session.write_input(b"continue\n".to_vec()).unwrap();
        wait_for(|| child.poll_reap().is_some(), "child did not exit").await;
        assert_eq!(&*output.borrow(), b"FIRST");
        assert!(exit.get().is_none());

        release.send(()).unwrap();
        wait_for(|| exit.get().is_some(), "queued exit did not arrive").await;
        dispatch.await.unwrap();
        assert_eq!(&*output.borrow(), b"FIRSTSECOND");
        let status = exit.get().unwrap();
        assert_eq!(status.code, 23);
        assert_eq!(status.tail, ExitTail::Complete);
    });
}

#[test]
fn synchronous_attachment_delivers_output_without_a_join_handle() {
    let _context = MAIN_CONTEXT.lock().unwrap();
    let (session, _) = start("printf OUTPUT; exit 19");
    glib::MainContext::default().block_on(async {
        let output = Rc::new(RefCell::new(Vec::new()));
        let exit = Rc::new(Cell::new(None));
        let output_callback = output.clone();
        let exit_callback = exit.clone();
        session
            .attach(
                move |bytes, _| output_callback.borrow_mut().extend(bytes),
                move |status| exit_callback.set(Some(status)),
            )
            .unwrap();
        wait_for(|| exit.get().is_some(), "synchronous exit did not arrive").await;
        assert_eq!(&*output.borrow(), b"OUTPUT");
        assert_eq!(exit.get().unwrap().code, 19);
    });
}

struct CallbackDrop(Rc<Cell<bool>>);

impl Drop for CallbackDrop {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

#[test]
fn stop_cancels_a_waiting_consumer_and_reaps_the_child() {
    let _context = MAIN_CONTEXT.lock().unwrap();
    let (session, child) = start("printf READY; exec /bin/sleep 30");
    let session = Arc::new(session);
    glib::MainContext::default().block_on(async {
        let started = Rc::new(Cell::new(false));
        let dropped = Rc::new(Cell::new(false));
        let exit = Rc::new(Cell::new(false));
        let started_callback = started.clone();
        let dropped_callback = dropped.clone();
        let exit_callback = exit.clone();
        let dispatch = session
            .attach_ordered(
                move |bytes, _| {
                    assert_eq!(bytes, b"READY");
                    let lifetime = CallbackDrop(dropped_callback.clone());
                    started_callback.set(true);
                    async move {
                        let _lifetime = lifetime;
                        pending::<()>().await;
                    }
                },
                move |_| exit_callback.set(true),
            )
            .unwrap();
        wait_for(|| started.get(), "initial callback never started").await;
        let stopped = session.clone();
        std::thread::spawn(move || stopped.stop()).join().unwrap();
        wait_for(|| dropped.get(), "stopped callback was not released").await;
        dispatch.await.unwrap();
        assert!(!exit.get());
        wait_for(
            || child.poll_reap().is_some(),
            "stopped child was not reaped",
        )
        .await;
        let error = session.attach(|_, _| {}, |_| {}).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    });
}
