//! Explicit durable data references. These are not execution capabilities.
use super::{
    is_valid_jsh_execution_id, is_valid_jsh_session_id, output_capture_enabled,
    read_session_history, PersistedExecution, MAX_EXECUTION_ID_BYTES, MAX_JSH_SESSION_ID_BYTES,
};
use std::{
    fmt, io,
    path::{Path, PathBuf},
};

const PREFIX: &str = "jsh-exec-v1/";

/// One exact recorded Start generation selected by a user. Possessing this
/// reference grants no terminal, provider, or command execution authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionReviewRef {
    session_id: String,
    id: String,
    seq: u64,
    started_at_ms: u64,
}
impl ExecutionReviewRef {
    pub fn parse(wire: &str) -> Option<Self> {
        if wire.len() > PREFIX.len() + MAX_JSH_SESSION_ID_BYTES + MAX_EXECUTION_ID_BYTES + 43 {
            return None;
        }
        let mut fields = wire.strip_prefix(PREFIX)?.split('/');
        let session_id = fields.next()?;
        let id = fields.next()?;
        let seq = positive(fields.next()?)?;
        let started_at_ms = positive(fields.next()?)?;
        if fields.next().is_some()
            || !is_valid_jsh_session_id(session_id)
            || !is_valid_jsh_execution_id(id)
        {
            return None;
        }
        Some(Self {
            session_id: session_id.into(),
            id: id.into(),
            seq,
            started_at_ms,
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub const fn seq(&self) -> u64 {
        self.seq
    }
    pub const fn started_at_ms(&self) -> u64 {
        self.started_at_ms
    }
}
impl fmt::Display for ExecutionReviewRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{PREFIX}{}/{}/{}/{}",
            self.session_id, self.id, self.seq, self.started_at_ms
        )
    }
}
fn positive(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value = text.parse::<u64>().ok()?;
    (value != 0 && value.to_string() == text).then_some(value)
}

/// Blocking local read for a worker. The caller must independently verify its
/// current pane and saved Mission before supplying exact canonical roots.
/// A missing generation, unknown/successful outcome, unavailable output, or
/// cwd outside those current physical roots yields no reviewable execution.
/// Original output bytes and truncation metadata are preserved for the caller
/// to redact and bound in its explicit review UI. This never restores a task.
pub fn read_project_execution(
    reference: &ExecutionReviewRef,
    verified_roots: &[PathBuf],
) -> io::Result<Option<PersistedExecution>> {
    if !output_capture_enabled() {
        return Ok(None);
    }
    let record = read_project_execution_with(reference, verified_roots, read_session_history)?;
    Ok(output_capture_enabled().then_some(record).flatten())
}

fn read_project_execution_with(
    reference: &ExecutionReviewRef,
    verified_roots: &[PathBuf],
    read: impl FnOnce(&str) -> io::Result<Vec<PersistedExecution>>,
) -> io::Result<Option<PersistedExecution>> {
    if verified_roots.is_empty() {
        return Ok(None);
    }
    for root in verified_roots {
        if !root.is_absolute()
            || root.parent().is_none()
            || !root.is_dir()
            || root.canonicalize()?.as_os_str() != root.as_os_str()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "execution review requires current canonical project directories",
            ));
        }
    }
    // The existing fold applies replacement barriers globally before filtering
    // the requested session, so an ID reused elsewhere cannot resurrect an old row.
    let record = read(reference.session_id())?.into_iter().find(|record| {
        record.id == reference.id()
            && record.seq == reference.seq()
            && record.started_at_ms == reference.started_at_ms()
    });
    let Some(record) = record else {
        return Ok(None);
    };
    if !record.exit_code.is_some_and(|code| code != 0)
        || record
            .output
            .as_ref()
            .is_none_or(|output| output.text.trim().is_empty())
    {
        return Ok(None);
    }
    let cwd = Path::new(&record.cwd);
    let physical = match cwd.canonicalize() {
        Ok(physical) => physical,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !cwd.is_absolute()
        || !physical.is_dir()
        || physical.as_os_str() != cwd.as_os_str()
        || !verified_roots.iter().any(|root| physical.starts_with(root))
    {
        return Ok(None);
    }
    Ok(Some(record))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "jterm-execution-review-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn reference(session: &str, seq: u64, start: u64) -> ExecutionReviewRef {
        ExecutionReviewRef::parse(&format!("jsh-exec-v1/{session}/build-1/{seq}/{start}")).unwrap()
    }
    fn events(
        session: &str,
        seq: u64,
        start: u64,
        cwd: &Path,
        exit: Option<i32>,
        output: Option<&str>,
    ) -> String {
        let mut lines = vec![
            serde_json::json!({"jsh_execution_version":1,"event":"start","id":"build-1",
            "session_id":session,"seq":seq,"command":"cargo check","command_truncated":false,"cwd":cwd,"started_at_ms":start}),
        ];
        if let Some(exit) = exit {
            lines.push(
                serde_json::json!({"jsh_execution_version":1,"event":"finish","id":"build-1",
            "exit_code":exit,"duration_ms":2,"cwd_after":cwd,"ended_at_ms":start+2}),
            );
        }
        if let Some(output) = output {
            lines.push(
                serde_json::json!({"jsh_execution_version":1,"event":"output","id":"build-1",
            "text":output,"truncated":true,"total_bytes":output.len()+10,"captured_at_ms":start+3}),
            );
        }
        lines
            .into_iter()
            .map(|line| line.to_string() + "\n")
            .collect()
    }
    fn read(
        path: &Path,
        reference: &ExecutionReviewRef,
        roots: &[PathBuf],
    ) -> io::Result<Option<PersistedExecution>> {
        read_project_execution_with(reference, roots, |session| {
            super::super::read_session_history_at(session, path, true)
        })
    }
    fn write(path: &Path, bytes: &str) {
        fs::write(path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    #[test]
    fn review_reference_requires_one_canonical_positive_generation() {
        let parsed = reference("session-a", 7, 11);
        assert_eq!(
            (
                parsed.session_id(),
                parsed.id(),
                parsed.seq(),
                parsed.started_at_ms()
            ),
            ("session-a", "build-1", 7, 11)
        );
        assert_eq!(ExecutionReviewRef::parse(&parsed.to_string()), Some(parsed));
        let max = format!("jsh-exec-v1/session-a/build-1/{0}/{0}", u64::MAX);
        assert_eq!(ExecutionReviewRef::parse(&max).unwrap().to_string(), max);
        for invalid in [
            "jsh-exec-v1/session-a/build-1/0/1",
            "jsh-exec-v1/session-a/build-1/1/0",
            "jsh-exec-v1/session-a/build-1/01/1",
            "jsh-exec-v1/session-a/build-1/1/+1",
            "jsh-exec-v1/session-a/build-1/1/2/extra",
            "jsh-exec-v1/session a/build-1/1/2",
            "jsh-exec-v1/session-a/bad:id/1/2",
            "jsh-exec-v1/session-a/build-1/1/18446744073709551616",
        ] {
            assert!(ExecutionReviewRef::parse(invalid).is_none(), "{invalid}");
        }
    }
    #[test]
    fn exact_current_generation_preserves_output_and_never_falls_back_to_old_id() {
        let dir = Directory::new();
        let path = dir.0.join("executions.jsonl");
        let roots = vec![dir.0.clone()];
        let original = events("session-a", 7, 11, &dir.0, Some(7), Some("original 検証\n"));
        write(&path, &original);
        let found = read(&path, &reference("session-a", 7, 11), &roots)
            .unwrap()
            .unwrap();
        assert_eq!(found.output.as_ref().unwrap().text, "original 検証\n");
        assert!(found.output.as_ref().unwrap().truncated);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(read(&path, &reference("session-a", 8, 11), &roots)
            .unwrap()
            .is_none());
        assert!(read(&path, &reference("session-a", 7, 12), &roots)
            .unwrap()
            .is_none());
        write(
            &path,
            &(original.clone()
                + &events("session-a", 8, 21, &dir.0, Some(9), Some("new generation"))),
        );
        assert!(read(&path, &reference("session-a", 7, 11), &roots)
            .unwrap()
            .is_none());
        assert_eq!(
            read(&path, &reference("session-a", 8, 21), &roots)
                .unwrap()
                .unwrap()
                .exit_code,
            Some(9)
        );
        write(
            &path,
            &(original + &events("session-b", 7, 11, &dir.0, Some(9), Some("other session"))),
        );
        assert!(read(&path, &reference("session-a", 7, 11), &roots)
            .unwrap()
            .is_none());
        assert!(read(&path, &reference("session-b", 7, 11), &roots)
            .unwrap()
            .is_some());
    }
    #[test]
    fn scoped_lookup_requires_a_failed_complete_record_with_real_nonblank_output() {
        let dir = Directory::new();
        let path = dir.0.join("executions.jsonl");
        let roots = vec![dir.0.clone()];
        for (exit, output) in [
            (None, Some("unconfirmed")),
            (Some(0), Some("successful")),
            (Some(7), None),
            (Some(7), Some(" \n")),
        ] {
            write(&path, &events("session-a", 7, 11, &dir.0, exit, output));
            assert!(read(&path, &reference("session-a", 7, 11), &roots)
                .unwrap()
                .is_none());
        }
        write(
            &path,
            &events("session-a", 7, 11, &dir.0, Some(7), Some("failure")),
        );
        let other = Directory::new();
        assert!(read(
            &path,
            &reference("session-a", 7, 11),
            std::slice::from_ref(&other.0)
        )
        .unwrap()
        .is_none());
        assert!(
            read_project_execution_with(&reference("session-a", 7, 11), &[], |_| panic!(
                "unscoped read"
            ))
            .unwrap()
            .is_none()
        );
        let poison="{\"jsh_execution_version\":1,\"event\":\"conflict\",\"id\":\"build-1\",\"slot\":\"output\"}\n";
        let current = fs::read_to_string(&path).unwrap();
        write(&path, &(current + poison));
        assert!(read(&path, &reference("session-a", 7, 11), &roots)
            .unwrap()
            .is_none());
    }
    #[cfg(unix)]
    #[test]
    fn recorded_spelling_must_be_a_current_physical_worktree_path() {
        use std::os::unix::fs::symlink;
        let dir = Directory::new();
        let path = dir.0.join("executions.jsonl");
        let project = dir.0.join("project");
        fs::create_dir(&project).unwrap();
        let sibling = dir.0.join("project-other");
        fs::create_dir(&sibling).unwrap();
        let alias = dir.0.join("alias");
        symlink(&project, &alias).unwrap();
        write(
            &path,
            &events("session-a", 7, 11, &sibling, Some(7), Some("sibling")),
        );
        assert!(read(
            &path,
            &reference("session-a", 7, 11),
            std::slice::from_ref(&project)
        )
        .unwrap()
        .is_none());
        write(
            &path,
            &events("session-a", 7, 11, &alias, Some(7), Some("alias")),
        );
        assert!(read(
            &path,
            &reference("session-a", 7, 11),
            std::slice::from_ref(&project)
        )
        .unwrap()
        .is_none());
        write(
            &path,
            &events("session-a", 7, 11, &project, Some(7), Some("physical")),
        );
        assert!(read(&path, &reference("session-a", 7, 11), &[alias]).is_err());
        assert!(read(&path, &reference("session-a", 7, 11), &[project])
            .unwrap()
            .is_some());
    }
    #[test]
    fn disabled_lookup_does_not_touch_journal_or_roots() {
        const CHILD: &str = "JTERM_EXECUTION_REVIEW_DISABLED_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(read_project_execution(
                &reference("session-a", 7, 11),
                &[PathBuf::from("/not-a-current-review-root")]
            )
            .unwrap()
            .is_none());
            return;
        }
        let dir = Directory::new();
        let path = dir.0.join("absent.jsonl");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "execution_journal::review::tests::disabled_lookup_does_not_touch_journal_or_roots",
            ])
            .env(CHILD, "1")
            .env("JSH_EXECUTION_JOURNAL", "off")
            .env("JSH_EXECUTION_JOURNAL_PATH", &path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }
}
