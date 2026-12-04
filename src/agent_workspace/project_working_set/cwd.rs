//! Best-effort observation of the host's live launch process, never persisted cwd.
#[cfg(target_os = "linux")]
use super::super::ownership;
use super::super::RuntimeSnapshot;

/// Observe only matching live kernel identity and a stable, host-usable directory.
/// This is a bounded observation, not a lease or a promise about subsequent chdir.
pub(super) fn live_runtime_cwd(snapshot: &RuntimeSnapshot) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        use std::{fs, os::unix::fs::MetadataExt};
        if !snapshot.state.is_live() || snapshot.cleanup_verified || snapshot.pid == 0 {
            return None;
        }
        let matches = || ownership::process_matches(snapshot.pid, &snapshot.process_start);
        if !matches() {
            return None;
        }
        let proc_cwd = format!("/proc/{}/cwd", snapshot.pid);
        let before = fs::read_link(&proc_cwd).ok()?;
        let display = display_cwd(&before)?;
        let first = fs::File::open(&proc_cwd).ok()?;
        let first_metadata = first.metadata().ok()?;
        let identity = |metadata: &fs::Metadata| (metadata.dev(), metadata.ino());
        if !first_metadata.is_dir()
            || identity(&fs::metadata(&before).ok()?) != identity(&first_metadata)
            || !matches()
        {
            return None;
        }
        let second = fs::File::open(&proc_cwd).ok()?;
        let second_metadata = second.metadata().ok()?;
        let after = fs::read_link(&proc_cwd).ok()?;
        if after != before
            || !second_metadata.is_dir()
            || identity(&second_metadata) != identity(&first_metadata)
            || identity(&fs::metadata(&after).ok()?) != identity(&first_metadata)
            || !matches()
        {
            return None;
        }
        Some(display.to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = snapshot;
        None
    }
}

#[cfg(target_os = "linux")]
fn display_cwd(path: &std::path::Path) -> Option<&str> {
    let text = path.to_str()?;
    if !path.is_absolute()
        || text.len() > 4096
        || text.ends_with(" (deleted)")
        || text.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(text)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::agent_workspace::{ConversationId, RuntimeState};
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        path::PathBuf,
        process::{Child, Command, Stdio},
    };

    struct Fixture {
        child: Child,
        directory: PathBuf,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn live_process_observation_follows_chdir_and_rejects_stale_or_deleted_cwd() {
        let directory = std::env::temp_dir().join(format!(
            "jterm-live-cwd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&directory).unwrap();
        let directory = directory.canonicalize().unwrap();
        let original = directory.join("original");
        let changed = directory.join("changed");
        fs::create_dir(&original).unwrap();
        fs::create_dir(&changed).unwrap();
        let child = Command::new("/bin/sh")
            .arg("-c")
            .arg("printf 'ready\\n'; while IFS= read -r next; do cd -- \"$next\" || exit 1; printf 'changed\\n'; done")
            .current_dir(&original)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut fixture = Fixture { child, directory };
        let mut output = BufReader::new(fixture.child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        let snapshot = RuntimeSnapshot {
            cleanup_verified: false,
            id: ConversationId("jterm:cli:v1:cwd-test".into()),
            state: RuntimeState::Running,
            pid: fixture.child.id(),
            process_start: ownership::process_start(fixture.child.id()).unwrap(),
            epoch: "cwd-test".into(),
            event_sequence: 0,
            cols: 80,
            rows: 24,
            exit_code: None,
            detail: String::new(),
        };
        assert_eq!(live_runtime_cwd(&snapshot).as_deref(), original.to_str());
        writeln!(
            fixture.child.stdin.as_mut().unwrap(),
            "{}",
            changed.display()
        )
        .unwrap();
        line.clear();
        output.read_line(&mut line).unwrap();
        assert_eq!(line, "changed\n");
        assert_eq!(live_runtime_cwd(&snapshot).as_deref(), changed.to_str());
        let mut bad = snapshot.clone();
        bad.process_start.push('0');
        assert!(live_runtime_cwd(&bad).is_none());
        bad = snapshot.clone();
        bad.pid = u32::MAX;
        assert!(live_runtime_cwd(&bad).is_none());
        bad = snapshot.clone();
        bad.state = RuntimeState::Exited;
        assert!(live_runtime_cwd(&bad).is_none());
        bad = snapshot.clone();
        bad.cleanup_verified = true;
        assert!(live_runtime_cwd(&bad).is_none());
        fs::remove_dir(&changed).unwrap();
        assert!(live_runtime_cwd(&snapshot).is_none());
        // A replacement at the same pathname is not the process's original cwd.
        fs::create_dir(&changed).unwrap();
        assert!(live_runtime_cwd(&snapshot).is_none());
        fixture.child.kill().unwrap();
        fixture.child.wait().unwrap();
        assert!(live_runtime_cwd(&snapshot).is_none());
    }

    #[test]
    fn only_bounded_absolute_display_safe_utf8_paths_are_usable() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::Path};
        for path in [
            "",
            "relative",
            "(unreachable)/cwd",
            "/cwd (deleted)",
            "/cwd\nother",
            "/cwd\u{202e}other",
        ] {
            assert!(display_cwd(Path::new(path)).is_none());
        }
        assert!(display_cwd(Path::new(&format!("/{}", "a".repeat(4096)))).is_none());
        assert!(display_cwd(Path::new(&OsString::from_vec(vec![b'/', 0xff]))).is_none());
        assert_eq!(display_cwd(Path::new("/")), Some("/"));
        assert_eq!(
            display_cwd(Path::new("/tmp/项目 space")),
            Some("/tmp/项目 space")
        );
    }
}
