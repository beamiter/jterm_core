#![cfg(all(target_os = "linux", feature = "image-viewer"))]

use jterm_core::image_viewer::open_rgba;
use std::{
    fs,
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const PIXELS: [u8; 8] = [3, 5, 9, 0, 17, 26, 34, 128];

fn wait<T>(label: &str, action: impl Fn() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = action() {
            return value;
        }
        assert!(Instant::now() < deadline, "{label}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn launch() -> io::Result<()> {
    open_rgba(2, 1, PIXELS.to_vec(), Vec::as_slice)
}

fn receipts(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root.join("receipts"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            PathBuf::from(fs::read_to_string(path).unwrap().trim())
        })
        .collect()
}

#[test]
fn actual_png_handoffs_respect_capacity_and_failed_launch_releases_it() {
    let root = PathBuf::from(std::env::var_os("JTERM_PREVIEW_FIXTURE").unwrap());
    assert_eq!(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), Some(root.join("runtime").as_os_str()));
    assert!(root.starts_with(std::env::temp_dir()));
    assert!(receipts(&root).is_empty());
    for _ in 0..8 {
        launch().unwrap();
    }
    let paths = wait("eight isolated desktop opener receipts", || {
        let paths = receipts(&root);
        (paths.len() == 8).then_some(paths)
    });
    let unique: std::collections::BTreeSet<_> = paths.iter().collect();
    assert_eq!(unique.len(), 8);
    for path in &paths {
        assert_eq!(path.parent(), Some(root.join("runtime").as_path()));
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
        let mut reader = png::Decoder::new(io::BufReader::new(fs::File::open(path).unwrap()))
            .read_info()
            .unwrap();
        let mut bytes = [0; 8];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!((info.width, info.height, bytes), (2, 1, PIXELS));
    }
    let err = launch().unwrap_err();
    assert_eq!(err.to_string(), "too many image previews in progress");
    assert_eq!(receipts(&root).len(), 8);
    fs::write(root.join("release"), b"let the stub return failure").unwrap();
    wait("failed external openers remove temporary images", || {
        paths.iter().all(|path| !path.exists()).then_some(())
    });
    wait("released capacity accepts another launch", || launch().ok());
    let ninth = wait("separate ninth handoff receipt", || {
        let now = receipts(&root);
        (now.len() == 9).then_some(now)
    });
    wait("retry failure also removes the private PNG", || {
        ninth.iter().all(|path| !path.exists()).then_some(())
    });
    println!("PREVIEW_HANDOFF slots=8 rejected=1 retried=1 rgba_exact=8 mode=0600 failed_open_cleanup=9");
}
