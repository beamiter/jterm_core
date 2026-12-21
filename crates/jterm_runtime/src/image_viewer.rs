//! Open terminal pixels on explicit user action. No filename, URI, command
//! or encoded file from the terminal is ever passed to the desktop.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

struct Preview(PathBuf);

// Desktop activation may return before the viewer reads the PNG. Retire
// these files in order without holding an encoder slot for each timeout.
fn retire(preview: Preview) {
    static CLEANUP: OnceLock<mpsc::SyncSender<(Instant, Preview)>> = OnceLock::new();
    let cleanup = CLEANUP.get_or_init(|| {
        let (sender, jobs) = mpsc::sync_channel::<(Instant, Preview)>(16);
        let _ = thread::Builder::new()
            .name("image-cleanup".into())
            .spawn(move || {
                for (deadline, preview) in jobs {
                    thread::sleep(deadline.saturating_duration_since(Instant::now()));
                    drop(preview);
                }
            });
        sender
    });
    let delay = Duration::from_secs(30);
    if let Err(pending) = cleanup.try_send((Instant::now() + delay, preview)) {
        // Backpressure stays on the bounded launcher pool, never the UI.
        thread::sleep(delay);
        drop(pending);
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn save(write_png: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<Preview> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let mut random = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let path =
        std::path::absolute(dir)?.join(format!("jterm-{:032x}.png", u128::from_ne_bytes(random)));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    let preview = Preview(path);
    write_png(&mut file)?;
    file.flush()?;
    Ok(preview)
}

// Bound simultaneous encoders and launcher processes, including desktops on
// which xdg-open waits for the viewer to exit.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn acquire(active: &'a AtomicUsize) -> Option<Self> {
        let mut count = active.load(Ordering::Relaxed);
        loop {
            if count >= 8 {
                return None;
            }
            // This atomic only tracks occupancy; it publishes no preview data.
            match active.compare_exchange_weak(
                count,
                count + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self(active)),
                Err(actual) => count = actual,
            }
        }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Encode a trusted, already decoded texture off the input thread. The
/// callback must produce a fresh PNG, never forward a terminal payload.
pub fn open_png(
    write_png: impl FnOnce(&mut File) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    let slot = Slot::acquire(&ACTIVE)
        .ok_or_else(|| io::Error::other("too many image previews in progress"))?;
    thread::Builder::new()
        .name("image-viewer".into())
        .spawn(move || {
            let _slot = slot;
            let launch = || -> io::Result<()> {
                let preview = save(write_png)?;
                let status = Command::new("xdg-open")
                    .arg(&preview.0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .status()?;
                if !status.success() {
                    return Err(io::Error::other(format!("xdg-open exited with {status}")));
                }
                retire(preview);
                Ok(())
            };
            if let Err(error) = launch() {
                log::warn!("Could not open terminal image: {error}");
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn preview_slots_keep_the_eight_job_limit_and_release_capacity() {
        let active = AtomicUsize::new(0);
        let attempted = std::sync::Barrier::new(17);
        let checked = std::sync::Barrier::new(17);
        thread::scope(|scope| {
            for _ in 0..16 {
                scope.spawn(|| {
                    let slot = Slot::acquire(&active);
                    attempted.wait();
                    checked.wait();
                    drop(slot);
                });
            }
            attempted.wait();
            let occupied = active.load(Ordering::Relaxed);
            let rejected = Slot::acquire(&active).is_none();
            checked.wait();
            assert_eq!(occupied, 8);
            assert!(rejected);
        });
        assert_eq!(active.load(Ordering::Relaxed), 0);
        assert!(Slot::acquire(&active).is_some());
    }

    #[test]
    fn previews_are_private_unique_and_removed_on_failure_or_drop() {
        let first = save(|file| file.write_all(b"first")).unwrap();
        let second = save(|file| file.write_all(b"second")).unwrap();
        assert_ne!(first.0, second.0);
        let path = first.0.clone();
        assert!(path.is_absolute() && path.extension().unwrap() == "png");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&path).unwrap(), b"first");
        drop(first);
        assert!(!path.exists());
        let mut partial = PathBuf::new();
        assert!(save(|file| {
            use std::os::fd::AsRawFd;
            partial = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
            Err(io::Error::other("encode failed"))
        })
        .is_err());
        assert!(!partial.as_os_str().is_empty() && !partial.exists());
    }
}
