//! Startup policy for Linux hosts where GTK would compile shaders on the CPU.
use std::{ffi::OsStr, fs, io, path::Path};

/// Prefer Cairo only for a local X11 session with no visible GPU devices.
/// Call before GTK starts. The caller owns any process environment update.
pub fn prefer_cairo_renderer() -> bool {
    local_x11(std::env::vars_os()) && no_gpu(Path::new("/dev"), Path::new("/sys/class/drm"))
}

fn local_x11<K: AsRef<OsStr>, V: AsRef<OsStr>>(vars: impl IntoIterator<Item = (K, V)>) -> bool {
    let mut display = false;
    for (key, value) in vars {
        let Some(key) = key.as_ref().to_str() else {
            continue;
        };
        let value = value.as_ref();
        match key {
            "DISPLAY" => {
                let Some(local) = value.to_str().and_then(|s| s.strip_prefix(':')) else {
                    return false;
                };
                let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
                display = match local.split_once('.') {
                    Some((server, screen)) => digits(server) && digits(screen),
                    None => digits(local),
                };
            }
            "GDK_BACKEND" | "XDG_SESSION_TYPE" if value != "x11" => return false,
            // Respect deliberate renderer choices, remote displays, GL/Vulkan
            // driver overrides and wrappers that can proxy device access.
            "GSK_RENDERER"
            | "GDK_GL"
            | "GDK_DISABLE"
            | "JTERM_MEDIA_GTK"
            | "WAYLAND_SOCKET"
            | "WAYLAND_DISPLAY"
            | "SSH_CONNECTION"
            | "SSH_CLIENT"
            | "SSH_TTY"
            | "REMOTEHOST"
            | "LD_PRELOAD"
            | "LD_AUDIT"
            | "DRI_PRIME"
            | "NVIDIA_VISIBLE_DEVICES" => return false,
            _ if [
                "LIBGL_", "MESA_", "GALLIUM_", "EGL_", "GLX_", "__GL", "__EGL", "VK_", "VGL_",
                "PRIMUS_", "GSK_GPU_",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix)) =>
            {
                return false
            }
            _ => {}
        }
    }
    display
}

fn no_gpu(dev: &Path, drm: &Path) -> bool {
    // A container may see the host's DRM catalog without the corresponding
    // device nodes. Leave GTK in control whenever discovery is inconclusive.
    for node in [
        "dri",
        "nvidiactl",
        "nvidia0",
        "dxg",
        "kfd",
        "mali",
        "mali0",
        "galcore",
        "vchiq",
        "pvrsrvkm",
        "kgsl-3d0",
    ] {
        if !matches!(dev.join(node).try_exists(), Ok(false)) {
            return false;
        }
    }
    match fs::read_dir(drm) {
        Ok(mut entries) => entries.all(|entry| entry.is_ok_and(|e| e.file_name() == "version")),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_x11_requires_an_unambiguous_local_display() {
        for name in [":0", ":1.0", ":100"] {
            assert!(local_x11([("DISPLAY", name), ("GDK_BACKEND", "x11")]));
        }
        for name in [
            ":",
            ":1.",
            ":.0",
            ":0.1.2",
            "server:0",
            "localhost:10.0",
            "",
        ] {
            assert!(!local_x11([("DISPLAY", name)]));
        }
        assert!(!local_x11([("XDG_SESSION_TYPE", "x11")]));
    }

    #[test]
    fn renderer_and_transport_overrides_have_priority() {
        for (key, value) in [
            ("GSK_RENDERER", "gl"),
            ("GSK_RENDERER", ""),
            ("GDK_BACKEND", "wayland,x11"),
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("JTERM_MEDIA_GTK", "auto"),
            ("SSH_CONNECTION", "host"),
            ("LD_PRELOAD", "wrapper"),
            ("LIBGL_ALWAYS_SOFTWARE", "1"),
            ("MESA_LOADER_DRIVER_OVERRIDE", "zink"),
            ("VK_DRIVER_FILES", "driver"),
            ("DRI_PRIME", "1"),
            ("VGL_DISPLAY", ":1"),
        ] {
            assert!(!local_x11([("DISPLAY", ":0"), (key, value)]), "{key}");
        }
    }

    #[test]
    fn unknown_or_present_devices_keep_gtk_defaults() {
        let root = std::env::temp_dir().join(format!("jterm-renderer-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let drm = root.join("sys-drm");
        assert!(no_gpu(&root, &drm));
        fs::create_dir(&drm).unwrap();
        fs::write(drm.join("version"), "").unwrap();
        assert!(no_gpu(&root, &drm));
        for node in ["dri", "nvidiactl", "dxg", "kfd", "mali0"] {
            let path = root.join(node);
            fs::write(&path, "").unwrap();
            assert!(!no_gpu(&root, &drm));
            fs::remove_file(path).unwrap();
        }
        fs::write(drm.join("renderD128"), "").unwrap();
        assert!(!no_gpu(&root, &drm));
        assert!(!no_gpu(&root, &drm.join("version")));
        fs::remove_dir_all(root).unwrap();
    }
}
