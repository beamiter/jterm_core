//! A native catalog wake hint never supplies facts or authorizes an action.
use crate::runtime_wake::WakeSink;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::thread::{self, JoinHandle};

const CATALOG_EVENTS: u32 = libc::IN_MODIFY | libc::IN_CREATE | libc::IN_MOVED_TO;
const WATCH_ENDED: u32 = libc::IN_IGNORED | libc::IN_UNMOUNT | libc::IN_DELETE_SELF;

/// Owns the blocking Linux marker observer. Keep the ordinary catalog poll
/// as a fallback for an old host or an unavailable filesystem notification.
#[must_use]
pub struct NativeCatalogWatch {
    cancel: UnixDatagram,
    worker: Option<JoinHandle<()>>,
}

/// Wake when the private Workspace host may have committed native facts.
/// Clients must still verify facts through authenticated Workspace IPC.
pub fn watch_native_catalog_hint(wake: WakeSink) -> Result<NativeCatalogWatch, String> {
    let hint = super::native_catalog_hint_path()?;
    watch(&hint, wake).map_err(|error| error.to_string())
}

fn watch(hint: &Path, wake: WakeSink) -> io::Result<NativeCatalogWatch> {
    let parent = hint.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let marker = hint.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let marker = marker.as_bytes().to_owned();
    let parent = CString::new(parent.as_os_str().as_bytes())?;
    // The descriptor is fresh and is transferred to File on success.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let watch = unsafe { File::from_raw_fd(fd) };
    // The C path remains alive throughout the call. Observe a directory
    // so we see a marker from a host that starts after the frontend.
    if unsafe {
        libc::inotify_add_watch(
            watch.as_raw_fd(),
            parent.as_ptr(),
            CATALOG_EVENTS | libc::IN_DELETE_SELF | libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let (cancel, cancellation) = UnixDatagram::pair()?;
    cancel.set_nonblocking(true)?;
    let worker = thread::Builder::new()
        .name("jterm-native-catalog".into())
        .spawn(move || read_hints(watch, cancellation, &marker, wake))?;
    Ok(NativeCatalogWatch {
        cancel,
        worker: Some(worker),
    })
}

impl Drop for NativeCatalogWatch {
    fn drop(&mut self) {
        while self
            .cancel
            .send(&[0])
            .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
        {}
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn read_hints(mut watch: File, cancellation: UnixDatagram, marker: &[u8], wake: WakeSink) {
    let mut buffer = [0; 4096];
    loop {
        let mut sockets = [watch.as_raw_fd(), cancellation.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        // Both descriptors and the two poll slots stay live for the call.
        let status = unsafe { libc::poll(sockets.as_mut_ptr(), sockets.len() as libc::nfds_t, -1) };
        if status < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if status <= 0 || sockets[1].revents != 0 || sockets[0].revents & libc::POLLIN == 0 {
            return;
        }
        match watch.read(&mut buffer) {
            Ok(length) if length > 0 => {
                let (changed, ended) = scan_events(&buffer[..length], marker);
                if changed {
                    wake.wake();
                }
                if ended {
                    return;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            _ => return,
        }
    }
}

fn scan_events(mut events: &[u8], marker: &[u8]) -> (bool, bool) {
    let mut changed = false;
    let mut ended = false;
    let header = std::mem::size_of::<libc::inotify_event>();
    while events.len() >= header {
        // inotify provides the machine layout, but the byte array need not
        // have its alignment. The complete fixed header is in bounds.
        let event =
            unsafe { std::ptr::read_unaligned(events.as_ptr().cast::<libc::inotify_event>()) };
        let Some((name, rest)) = events[header..].split_at_checked(event.len as usize) else {
            break;
        };
        ended |= event.mask & WATCH_ENDED != 0;
        changed |= event.mask & libc::IN_Q_OVERFLOW != 0
            || (event.mask & CATALOG_EVENTS != 0
                && name.starts_with(marker)
                && name.get(marker.len()) == Some(&0));
        events = rest;
    }
    (changed, ended)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileExt;
    use std::time::Duration;

    #[test]
    fn marker_creation_and_in_place_updates_wake_without_other_file_events() {
        let directory =
            std::env::temp_dir().join(format!("jterm-catalog-{}", uuid::Uuid::new_v4()));
        super::super::ownership::private_dir(&directory).unwrap();
        let path = directory.join("native-catalog.changed");
        let (sender, receiver) = std::sync::mpsc::channel();
        let watch = watch(
            &path,
            WakeSink::new(move || {
                let _ = sender.send(());
            }),
        )
        .unwrap();
        std::fs::write(directory.join("native-catalog.changed.other"), [0]).unwrap();
        assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
        File::create(&path).unwrap();
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        let marker = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        for _ in 0..2 {
            marker.write_at(&[0], 0).unwrap();
            receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        drop(watch);
        assert!(receiver.try_recv().is_err());
        std::fs::remove_dir_all(directory).unwrap();
    }
}
