//! Schedule authenticated Workspace reads on the GTK main context.
use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk4::{gio, glib, prelude::*};
use jterm_runtime::runtime_wake::WakeSink;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub struct WorkspaceChangeWatch {
    _monitor: Option<gio::FileMonitor>,
    drain: glib::JoinHandle<()>,
}

impl WorkspaceChangeWatch {
    /// Wake on queued host replies and private catalog file changes. Only
    /// the latter invalidate the catalog. No file content enters the model.
    pub fn watch(
        hint: Option<&Path>,
        mut on_ready: impl FnMut(bool) + 'static,
    ) -> (Self, WakeSink) {
        let (send, mut receive) = mpsc::unbounded();
        let queued = Arc::new(AtomicBool::new(false));
        let producer_queued = queued.clone();
        let reply = WakeSink::new(move || {
            // One queued item qualifies any number of completed replies or
            // changes, even while GTK is rendering a frame.
            if !producer_queued.swap(true, Ordering::AcqRel) {
                let _ = send.unbounded_send(());
            }
        });
        let changed = Arc::new(AtomicBool::new(true));
        let monitor = hint.and_then(|path| {
            let monitor = gio::File::for_path(path)
                .monitor_file(
                    gio::FileMonitorFlags::WATCH_MOVES,
                    None::<&gio::Cancellable>,
                )
                .ok()?;
            monitor.set_rate_limit(0);
            let changed = changed.clone();
            let wake = reply.clone();
            monitor.connect_changed(move |_, _, _, kind| {
                if matches!(
                    kind,
                    gio::FileMonitorEvent::Changed
                        | gio::FileMonitorEvent::Created
                        | gio::FileMonitorEvent::MovedIn
                ) {
                    changed.store(true, Ordering::Release);
                    wake.wake();
                }
            });
            Some(monitor)
        });
        let drain = glib::MainContext::default().spawn_local(async move {
            while receive.next().await.is_some() {
                queued.store(false, Ordering::Release);
                on_ready(changed.swap(false, Ordering::AcqRel));
            }
        });
        reply.wake();
        (
            Self {
                _monitor: monitor,
                drain,
            },
            reply,
        )
    }
}

impl Drop for WorkspaceChangeWatch {
    fn drop(&mut self) {
        self.drain.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        fs,
        rc::Rc,
        time::{Duration, Instant},
    };

    #[test]
    fn real_file_creation_and_in_place_write_wake_separately_from_replies() {
        let _serial = crate::DEFAULT_CONTEXT_TEST.lock().unwrap();
        let context = glib::MainContext::default();
        let _guard = context.acquire().unwrap();
        let directory = glib::mkdtemp(glib::tmp_dir().join("jterm-workspace-wake-XXXXXX")).unwrap();
        let path = directory.join("native-catalog.changed");
        let events = Rc::new(RefCell::new(Vec::new()));
        let observed = events.clone();
        let (watch, reply) = WorkspaceChangeWatch::watch(Some(&path), move |changed| {
            observed.borrow_mut().push(changed);
        });
        let poll = |expect| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !events.borrow().contains(&expect) {
                assert!(Instant::now() < deadline, "missing Workspace wake");
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(5));
            }
            events.borrow_mut().clear();
        };
        poll(true);
        for _ in 0..16 {
            reply.wake();
        }
        poll(false);
        fs::write(&path, [0]).unwrap();
        poll(true);
        use std::os::unix::fs::FileExt;
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_at(&[0], 0)
            .unwrap();
        poll(true);
        drop(watch);
        fs::remove_dir_all(directory).unwrap();
    }
}
