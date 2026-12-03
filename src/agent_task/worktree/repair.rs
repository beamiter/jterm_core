//! Reviewed, clean fast-forward transfer. The caller holds the target lease and
//! a durable pending intent before apply. Source commits are immutable and
//! rechecked; errors never roll back or replay.
use super::*;
use crate::agent_task::{pinned_dir::PinnedDirectory, AgentTask};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;

const MAX_REPAIR_FILES: usize = 64;
const MAX_REPAIR_BYTES: u64 = 16 * 1024 * 1024;

struct Pair {
    target: WorktreeService,
    source: WorktreeService,
    target_dir: PinnedDirectory,
    source_dir: PinnedDirectory,
}
fn service(task: &AgentTask) -> Result<WorktreeService, String> {
    let parent = task
        .worktree_path
        .parent()
        .ok_or("Task has no managed parent")?;
    // Inspection must not create a missing managed root.
    let root =
        canonical_exact(parent, "existing repair managed root").map_err(|e| e.to_string())?;
    let metadata = fs::metadata(&root).map_err(|e| e.to_string())?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err("Repair managed root must be owned and private".into());
    }
    Ok(WorktreeService {
        git: trusted_git_path()?,
        archive_root: root.join(ARCHIVE_DIRECTORY),
        managed_root: root,
        timeout: Duration::from_secs(5),
        deadline: Some(Instant::now() + Duration::from_secs(15)),
        cancel: None,
    })
}
fn same_directory(pin: &PinnedDirectory, path: &Path) -> Result<(), String> {
    let pinned = fs::metadata(pin.proc_path()).map_err(|e| e.to_string())?;
    let current = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if current.file_type().is_symlink()
        || !current.is_dir()
        || pinned.dev() != current.dev()
        || pinned.ino() != current.ino()
    {
        return Err("Repair worktree directory changed".into());
    }
    Ok(())
}
impl Pair {
    fn open(target: &AgentTask, source: &AgentTask) -> Result<Self, String> {
        if target.id == source.id
            || target.branch == source.branch
            || target.worktree_path == source.worktree_path
        {
            return Err("Repair needs distinct tasks, worktrees and branches".into());
        }
        let pair = Self {
            target: service(target)?,
            source: service(source)?,
            target_dir: PinnedDirectory::open(&target.worktree_path)?,
            source_dir: PinnedDirectory::open(&source.worktree_path)?,
        };
        let target_repo = pair
            .target
            .validate_repository(&target.repo_root)
            .map_err(|e| e.to_string())?;
        let source_repo = pair
            .source
            .validate_repository(&source.repo_root)
            .map_err(|e| e.to_string())?;
        if target_repo != source_repo {
            return Err("Repair worktrees belong to different repositories".into());
        }
        pair.verify(target, source)?;
        let a = fs::metadata(pair.target_dir.proc_path()).map_err(|e| e.to_string())?;
        let b = fs::metadata(pair.source_dir.proc_path()).map_err(|e| e.to_string())?;
        if a.dev() == b.dev() && a.ino() == b.ino() {
            return Err("Repair worktrees alias one directory".into());
        }
        Ok(pair)
    }
    fn verify(&self, target: &AgentTask, source: &AgentTask) -> Result<(), String> {
        for (service, task, pin) in [
            (&self.target, target, &self.target_dir),
            (&self.source, source, &self.source_dir),
        ] {
            same_directory(pin, &task.worktree_path)?;
            service
                .verify_active_task_worktree_through(
                    &task.repo_root,
                    &task.worktree_path,
                    pin.proc_path(),
                    &task.branch,
                )
                .map_err(|e| e.to_string())?;
            service
                .reject_external_checkout_filters(&task.repo_root)
                .map_err(|e| e.to_string())?;
            // extensions.worktreeConfig can add executable filters/includes
            // that are absent from the main checkout's effective config.
            service
                .reject_external_checkout_filters(&pin.proc_path())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn capture(
        &self,
        target: &AgentTask,
        source: &AgentTask,
    ) -> Result<(WorktreeReviewSnapshot, WorktreeReviewSnapshot), String> {
        self.verify(target, source)?;
        let a = self
            .target
            .capture_task_review(target)
            .map_err(|e| e.to_string())?;
        let b = self
            .source
            .capture_task_review(source)
            .map_err(|e| e.to_string())?;
        self.verify(target, source)?;
        for review in [&a, &b] {
            if !review.status.is_empty()
                || review.untracked_files != 0
                || review.status_truncated
                || review.diff_truncated
            {
                return Err(
                    "Repair requires clean worktrees and complete bounded review evidence".into(),
                );
            }
        }
        if source.base_commit != a.head || b.base_commit != a.head || a.head == b.head {
            return Err("Repair source must start at the target HEAD and advance it".into());
        }
        let ancestry = run(
            &self.target,
            &self.target_dir,
            &["merge-base", "--is-ancestor", &a.head, &b.head],
            "repair ancestry",
        )?;
        if !ancestry.status.success() {
            return Err("Repair source is not a descendant of the target".into());
        }
        self.check_changes(&a.head, &b.head)?;
        Ok((a, b))
    }
    fn check_changes(&self, old: &str, new: &str) -> Result<(), String> {
        let output = checked(
            &self.target,
            &self.target_dir,
            &[
                "diff-tree",
                "--no-commit-id",
                "--no-renames",
                "--name-status",
                "-r",
                "-z",
                old,
                new,
            ],
            "repair changed paths",
        )?;
        let words: Vec<_> = output
            .split(|b| *b == 0)
            .filter(|b| !b.is_empty())
            .collect();
        let (entries, remainder) = words.as_chunks::<2>();
        if entries.is_empty() || !remainder.is_empty() || entries.len() > MAX_REPAIR_FILES {
            return Err("Repair exceeds the changed-file budget".into());
        }
        let mut bytes = 0u64;
        for &[kind, name] in entries {
            if !matches!(kind, b"A" | b"M" | b"D") {
                return Err("Repair contains an unsupported file type transition".into());
            }
            let name = std::str::from_utf8(name).map_err(|_| "Repair paths must be UTF-8")?;
            let path = Path::new(name);
            if path.is_absolute() || name.chars().any(char::is_control)
                || path.components().any(|p|!matches!(p,Component::Normal(s) if !s.as_encoded_bytes().eq_ignore_ascii_case(b".git"))) {
                return Err("Repair contains an unsafe path".into());
            }
            let mut current = self.target_dir.proc_path();
            for component in path.components() {
                current.push(component);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err("Repair target path crosses a symlink".into())
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            if kind == b"A" && fs::symlink_metadata(self.target_dir.proc_path().join(path)).is_ok()
            {
                return Err("Repair would overwrite an untracked or ignored target path".into());
            }
            if kind != b"D" {
                let object = checked(
                    &self.target,
                    &self.target_dir,
                    &["ls-tree", "-z", new, "--", name],
                    "repair file mode",
                )?;
                if !(object.starts_with(b"100644 blob ") || object.starts_with(b"100755 blob ")) {
                    return Err("Repair supports regular tracked files only".into());
                }
                let expression = format!("{new}:{name}");
                let size = checked(
                    &self.target,
                    &self.target_dir,
                    &["cat-file", "-s", &expression],
                    "repair file size",
                )?;
                bytes = bytes
                    .checked_add(
                        std::str::from_utf8(&size)
                            .map_err(|_| "Invalid repair size")?
                            .trim()
                            .parse::<u64>()
                            .map_err(|_| "Invalid repair size")?,
                    )
                    .ok_or("Repair size overflow")?;
                if bytes > MAX_REPAIR_BYTES {
                    return Err("Repair exceeds the content byte budget".into());
                }
            }
        }
        Ok(())
    }
}
fn run(
    service: &WorktreeService,
    pin: &PinnedDirectory,
    args: &[&str],
    label: &str,
) -> Result<ProcessOutput, String> {
    let mut command = base_git_command(&service.git, &pin.proc_path());
    command.args(args);
    let output = service
        .run(command, label, MAX_GIT_STDOUT_BYTES)
        .map_err(|e| e.to_string())?;
    if output.stdout.truncated || output.stderr.truncated {
        return Err(format!("{label} exceeded the output budget"));
    }
    Ok(output)
}
fn checked(
    service: &WorktreeService,
    pin: &PinnedDirectory,
    args: &[&str],
    label: &str,
) -> Result<Vec<u8>, String> {
    let result = run(service, pin, args, label)?;
    service
        .require_success(label, result)
        .map(|r| r.stdout.bytes)
        .map_err(|e| e.to_string())
}
fn same_review(current: &WorktreeReviewSnapshot, reviewed: &WorktreeReviewSnapshot) -> bool {
    current.fingerprint == reviewed.fingerprint
        && current.head == reviewed.head
        && current.branch == reviewed.branch
        && current.base_commit == reviewed.base_commit
}

pub(crate) fn inspect_repair_worktrees(
    target: &AgentTask,
    source: &AgentTask,
) -> Result<(WorktreeReviewSnapshot, WorktreeReviewSnapshot), String> {
    Pair::open(target, source)?.capture(target, source)
}

pub(crate) fn apply_repair_worktree(
    target: &AgentTask,
    source: &AgentTask,
    target_review: &WorktreeReviewSnapshot,
    source_review: &WorktreeReviewSnapshot,
    lease: BorrowedFd<'_>,
) -> Result<(), String> {
    let mut pair = Pair::open(target, source)?;
    let (before, repair) = pair.capture(target, source)?;
    if !same_review(&before, target_review) || !same_review(&repair, source_review) {
        return Err("Repair worktrees changed after review".into());
    }
    pair.target.timeout = GIT_COMMAND_TIMEOUT;
    pair.verify(target, source)?;
    // No merge driver, hook, cherry-pick, or display-diff interpretation.
    // Once this starts, any failure is an interrupted effect for the caller.
    checked_mutation(
        &pair.target,
        &pair.target_dir,
        &["read-tree", "-m", "-u", &before.head, &repair.head],
        "repair read-tree",
        lease,
    )?;
    same_directory(&pair.target_dir, &target.worktree_path)?;
    let branch = format!("refs/heads/{}", target.branch);
    checked_mutation(
        &pair.target,
        &pair.target_dir,
        &[
            "update-ref",
            "--no-deref",
            &branch,
            &repair.head,
            &before.head,
        ],
        "repair target ref compare-and-swap",
        lease,
    )?;
    pair.verify(target, source)?;
    let after = pair
        .target
        .capture_task_review(target)
        .map_err(|e| e.to_string())?;
    if after.head != repair.head || !after.status.is_empty() || after.untracked_files != 0 {
        return Err("Repair postimage is unconfirmed. Inspect before any further action".into());
    }
    Ok(())
}

/// The parent's task lease remains CLOEXEC; duplicate only in the child so
/// recovery cannot acquire the lease while a surviving Git writer still runs.
fn inherit_repair_lease(command: &mut Command, lease: BorrowedFd<'_>) {
    use std::os::unix::process::CommandExt;
    let fd = lease.as_raw_fd();
    // SAFETY: fcntl is async-signal-safe and the borrowed descriptor remains
    // open through spawn. Only the forked child's descriptor table is changed.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_DUPFD, 3) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}
fn checked_mutation(
    service: &WorktreeService,
    pin: &PinnedDirectory,
    args: &[&str],
    label: &str,
    lease: BorrowedFd<'_>,
) -> Result<Vec<u8>, String> {
    let mut command = base_git_command(&service.git, &pin.proc_path());
    command.args(args);
    inherit_repair_lease(&mut command, lease);
    let output = service
        .run(command, label, MAX_GIT_STDOUT_BYTES)
        .map_err(|e| e.to_string())?;
    if output.stdout.truncated || output.stderr.truncated {
        return Err(format!("{label} exceeded the output budget"));
    }
    service
        .require_success(label, output)
        .map(|r| r.stdout.bytes)
        .map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepairResolutionObservation {
    pub head: String,
    pub fingerprint: String,
    pub applied: bool,
}
fn no_git_locks(
    service: &WorktreeService,
    pin: &PinnedDirectory,
    branch: &str,
) -> Result<(), String> {
    let branch = format!("refs/heads/{branch}");
    for name in ["index", "HEAD", branch.as_str(), "packed-refs"] {
        let path = service
            .git_text(
                git_command(
                    &service.git,
                    &pin.proc_path(),
                    ["rev-parse", "--path-format=absolute", "--git-path", name],
                ),
                "repair resolution lock path",
            )
            .map_err(|e| e.to_string())?;
        let lock = PathBuf::from(format!("{path}.lock"));
        match fs::symlink_metadata(&lock) {
            Ok(_) => {
                return Err(
                    "Git operation is still in progress. Repair resolution is unavailable.".into(),
                )
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot inspect Git repair lock: {e}")),
        }
    }
    Ok(())
}

fn strict_clean(service: &WorktreeService, pin: &PinnedDirectory) -> Result<(), String> {
    for flag in ["-v", "-f"] {
        let rows = checked(
            service,
            pin,
            &["ls-files", flag, "-z"],
            "repair resolution index flags",
        )?;
        if rows
            .split(|b| *b == 0)
            .filter(|row| !row.is_empty())
            .any(|row| !row.starts_with(b"H "))
        {
            return Err("Repair resolution requires an ordinary fully observed Git index".into());
        }
    }
    let status = checked(
        service,
        pin,
        &[
            "-c",
            "core.ignoreStat=false",
            "-c",
            "core.filemode=true",
            "-c",
            "core.trustctime=true",
            "-c",
            "core.checkStat=default",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
        "repair resolution strict status",
    )?;
    if !status.is_empty() {
        return Err(
            "Repair worktree has mixed or unreviewed changes. Outcome remains unconfirmed.".into(),
        );
    }
    Ok(())
}

/// Read-only observation, never a retry, rollback or task-authority grant.
/// A read-only preview grants no writer authority. Authoritative confirmation
/// holds the original NativeSessionLease while it re-observes this evidence.
/// Only the original exact clean preimage or the exact clean repaired HEAD
/// can resolve an interrupted write. Everything else remains unconfirmed.
pub(crate) fn inspect_repair_resolution_worktree(
    target: &AgentTask,
    evidence: &crate::agent_workspace::NativeRepairEvidence,
) -> Result<RepairResolutionObservation, String> {
    let service = service(target)?;
    let pin = PinnedDirectory::open(&target.worktree_path)?;
    let verify = || -> Result<(), String> {
        same_directory(&pin, &target.worktree_path)?;
        service
            .verify_active_task_worktree_through(
                &target.repo_root,
                &target.worktree_path,
                pin.proc_path(),
                &target.branch,
            )
            .map_err(|e| e.to_string())?;
        service
            .reject_external_checkout_filters(&target.repo_root)
            .map_err(|e| e.to_string())?;
        service
            .reject_external_checkout_filters(&pin.proc_path())
            .map_err(|e| e.to_string())?;
        no_git_locks(&service, &pin, &target.branch)
    };
    verify()?;
    let original = validate_object_id(evidence.target_head.clone()).map_err(|e| e.to_string())?;
    let repaired = validate_object_id(evidence.repair_head.clone()).map_err(|e| e.to_string())?;
    if original == repaired {
        return Err("Repair preimage and postimage are not distinct".into());
    }
    strict_clean(&service, &pin)?;
    let observed = service
        .capture_task_review(target)
        .map_err(|e| e.to_string())?;
    strict_clean(&service, &pin)?;
    verify()?;
    if !observed.status.is_empty() || observed.untracked_files != 0 || observed.status_truncated {
        return Err(
            "Repair worktree has mixed or unreviewed changes. Outcome remains unconfirmed.".into(),
        );
    }
    let applied =
        if observed.head == original && observed.fingerprint == evidence.target_fingerprint {
            false
        } else if observed.head == repaired {
            true
        } else {
            return Err("Repair worktree does not match a known reviewed outcome".into());
        };
    Ok(RepairResolutionObservation {
        head: observed.head,
        fingerprint: observed.fingerprint,
        applied,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    struct Fixture {
        root: PathBuf,
        repo: PathBuf,
        target: AgentTask,
        source: AgentTask,
        lease: crate::agent_workspace::NativeSessionLease,
    }
    fn git(path: &Path, args: &[&str]) -> String {
        let git = trusted_git_path().unwrap();
        let mut command = base_git_command(&git, path);
        let result = command
            .args(args)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "fixture Git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().into()
    }
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("reviewed-repair-{}", uuid::Uuid::new_v4()));
            let repo = root.join("repo");
            fs::create_dir_all(&repo).unwrap();
            git(&repo, &["init", "-b", "main"]);
            fs::write(repo.join("tracked.txt"), "before\n").unwrap();
            git(&repo, &["add", "tracked.txt"]);
            git(&repo, &["commit", "--no-gpg-sign", "-m", "base"]);
            let service = WorktreeService::new(root.join("tasks")).unwrap();
            let create = |name: &str, branch: &str, revision: &str| {
                let created = service
                    .create(&CreateWorktreeRequest::new(&repo, name, branch, revision))
                    .unwrap();
                let mut tasks = crate::agent_task::TaskManager::new();
                let id = tasks
                    .create(crate::agent_task::NewTask {
                        title: name.into(),
                        provider: crate::agent_task::AgentProvider::Codex,
                        repo_root: repo.clone(),
                        worktree_path: created.path,
                        branch: created.branch,
                        base_commit: created.head,
                        source_context: None,
                    })
                    .unwrap();
                tasks.get(id).unwrap().clone()
            };
            let target = create("verify", "verify", "HEAD");
            let source = create("repair", "repair", &target.base_commit);
            fs::write(source.worktree_path.join("tracked.txt"), "repaired\n").unwrap();
            git(&source.worktree_path, &["add", "tracked.txt"]);
            git(
                &source.worktree_path,
                &["commit", "--no-gpg-sign", "-m", "repair"],
            );
            let lease = crate::agent_workspace::NativeSessionLease::acquire_at(
                root.join("lease-state"),
                crate::agent_sessions::SessionProvider::Codex,
                &root.join("profile"),
                "repair-fixture",
            )
            .unwrap();
            Self {
                root,
                repo,
                target,
                source,
                lease,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    #[test]
    fn reviewed_repair_advances_exact_target_without_interpreting_display_diff() {
        let f = Fixture::new();
        let before = git(&f.target.worktree_path, &["rev-parse", "HEAD"]);
        let (target, mut source) = inspect_repair_worktrees(&f.target, &f.source).unwrap();
        assert_eq!(before, git(&f.target.worktree_path, &["rev-parse", "HEAD"]));
        source.diff = "redacted display, deliberately not an applicable patch".into();
        apply_repair_worktree(&f.target, &f.source, &target, &source, f.lease.as_fd()).unwrap();
        assert_eq!(
            fs::read_to_string(f.target.worktree_path.join("tracked.txt")).unwrap(),
            "repaired\n"
        );
        assert_eq!(
            git(&f.target.worktree_path, &["rev-parse", "HEAD"]),
            source.head
        );
        assert_eq!(
            git(&f.target.worktree_path, &["branch", "--show-current"]),
            "verify"
        );
        assert!(git(&f.target.worktree_path, &["status", "--porcelain"]).is_empty());
        assert!(
            apply_repair_worktree(&f.target, &f.source, &target, &source, f.lease.as_fd()).is_err()
        );
    }
    #[test]
    fn reviewed_repair_refuses_dirty_or_changed_inputs_before_write() {
        let f = Fixture::new();
        let (target, source) = inspect_repair_worktrees(&f.target, &f.source).unwrap();
        fs::write(
            f.target.worktree_path.join("tracked.txt"),
            "external edit\n",
        )
        .unwrap();
        assert!(
            apply_repair_worktree(&f.target, &f.source, &target, &source, f.lease.as_fd()).is_err()
        );
        assert_eq!(
            fs::read_to_string(f.target.worktree_path.join("tracked.txt")).unwrap(),
            "external edit\n"
        );
        git(&f.target.worktree_path, &["checkout", "--", "tracked.txt"]);
        fs::write(f.source.worktree_path.join("extra"), "untracked").unwrap();
        assert!(inspect_repair_worktrees(&f.target, &f.source).is_err());
        assert_eq!(
            git(&f.target.worktree_path, &["rev-parse", "HEAD"]),
            target.head
        );
    }
    #[test]
    fn reviewed_repair_rejects_wrong_base_filters_and_ignored_overwrite() {
        let f = Fixture::new();
        let mut wrong = f.source.clone();
        wrong.base_commit = "HEAD".into();
        assert!(inspect_repair_worktrees(&f.target, &wrong).is_err());
        git(
            &f.repo,
            &["config", "filter.trap.smudge", "touch MUST_NOT_RUN"],
        );
        assert!(inspect_repair_worktrees(&f.target, &f.source).is_err());
        assert!(!f.repo.join("MUST_NOT_RUN").exists());
        git(&f.repo, &["config", "--remove-section", "filter.trap"]);
        fs::write(f.source.worktree_path.join("added.txt"), "approved\n").unwrap();
        git(&f.source.worktree_path, &["add", "added.txt"]);
        git(
            &f.source.worktree_path,
            &["commit", "--no-gpg-sign", "-m", "add"],
        );
        fs::write(f.repo.join(".git/info/exclude"), "added.txt\n").unwrap();
        fs::write(
            f.target.worktree_path.join("added.txt"),
            "ignored private content\n",
        )
        .unwrap();
        assert!(inspect_repair_worktrees(&f.target, &f.source).is_err());
        assert_eq!(
            fs::read_to_string(f.target.worktree_path.join("added.txt")).unwrap(),
            "ignored private content\n"
        );
    }
    #[test]
    fn reviewed_repair_refuses_same_task_and_foreign_repository() {
        let f = Fixture::new();
        assert!(inspect_repair_worktrees(&f.target, &f.target).is_err());
        let foreign = Fixture::new();
        assert!(inspect_repair_worktrees(&f.target, &foreign.source).is_err());
    }
    #[test]
    fn reviewed_repair_interrupted_after_checkout_never_rolls_back_or_reapplies() {
        let f = Fixture::new();
        let pair = Pair::open(&f.target, &f.source).unwrap();
        let (target, source) = pair.capture(&f.target, &f.source).unwrap();
        checked(
            &pair.target,
            &pair.target_dir,
            &["read-tree", "-m", "-u", &target.head, &source.head],
            "simulated pre-ref crash",
        )
        .unwrap();
        drop(pair);
        assert_eq!(
            git(&f.target.worktree_path, &["rev-parse", "HEAD"]),
            target.head
        );
        assert_eq!(
            fs::read_to_string(f.target.worktree_path.join("tracked.txt")).unwrap(),
            "repaired\n"
        );
        assert!(
            apply_repair_worktree(&f.target, &f.source, &target, &source, f.lease.as_fd()).is_err()
        );
        assert_eq!(
            git(&f.target.worktree_path, &["rev-parse", "HEAD"]),
            target.head
        );
        assert_eq!(
            fs::read_to_string(f.target.worktree_path.join("tracked.txt")).unwrap(),
            "repaired\n"
        );
    }
    #[test]
    fn reviewed_repair_disables_hooks_and_audits_worktree_local_filters() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        let sentinel = f.root.join("HOOK_MUST_NOT_RUN");
        for name in ["reference-transaction", "post-checkout"] {
            let path = f.repo.join(".git/hooks").join(name);
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf trapped > '{}'\nexit 1\n",
                    sentinel.display()
                ),
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (target, source) = inspect_repair_worktrees(&f.target, &f.source).unwrap();
        apply_repair_worktree(&f.target, &f.source, &target, &source, f.lease.as_fd()).unwrap();
        assert!(!sentinel.exists());
        let f = Fixture::new();
        git(&f.repo, &["config", "extensions.worktreeConfig", "true"]);
        git(
            &f.target.worktree_path,
            &[
                "config",
                "--worktree",
                "filter.trap.smudge",
                "touch MUST_NOT_RUN",
            ],
        );
        assert!(inspect_repair_worktrees(&f.target, &f.source).is_err());
        assert!(!f.target.worktree_path.join("MUST_NOT_RUN").exists());
    }
    fn resolution_evidence(f: &Fixture) -> crate::agent_workspace::NativeRepairEvidence {
        let (target, source) = inspect_repair_worktrees(&f.target, &f.source).unwrap();
        crate::agent_workspace::NativeRepairEvidence {
            target: crate::agent_workspace::task_id("fixture", &f.target.id.to_string()).unwrap(),
            source: crate::agent_workspace::task_id("fixture", &f.source.id.to_string()).unwrap(),
            target_sequence: 1,
            source_sequence: 2,
            target_incarnation: "target".into(),
            source_incarnation: "source".into(),
            target_head: target.head,
            repair_head: source.head,
            target_fingerprint: target.fingerprint,
            source_fingerprint: source.fingerprint,
            target_validation_run_id: "failed".into(),
            source_validation_run_id: "passed".into(),
            target_validation_attempt: 1,
            source_validation_attempt: 1,
        }
    }
    #[test]
    fn reviewed_repair_resolution_observes_only_exact_clean_preimage_or_postimage() {
        let f = Fixture::new();
        let evidence = resolution_evidence(&f);
        let index = PathBuf::from(git(
            &f.target.worktree_path,
            &["rev-parse", "--git-path", "index"],
        ));
        let bytes = fs::read(&index).unwrap();
        let original = inspect_repair_resolution_worktree(&f.target, &evidence).unwrap();
        assert!(!original.applied);
        assert_eq!(original.head, evidence.target_head);
        assert_eq!(original.fingerprint, evidence.target_fingerprint);
        assert_eq!(
            fs::read(&index).unwrap(),
            bytes,
            "read-only observation rewrote index"
        );
        let (target, source) = inspect_repair_worktrees(&f.target, &f.source).unwrap();
        apply_repair_worktree(&f.target, &f.source, &target, &source, f.lease.as_fd()).unwrap();
        let applied = inspect_repair_resolution_worktree(&f.target, &evidence).unwrap();
        assert!(applied.applied);
        assert_eq!(applied.head, evidence.repair_head);
    }
    #[test]
    fn reviewed_repair_resolution_refuses_mixed_index_and_target_ref_locks() {
        let f = Fixture::new();
        let evidence = resolution_evidence(&f);
        for name in ["index", "refs/heads/verify", "packed-refs", "HEAD"] {
            let path = git(
                &f.target.worktree_path,
                &["rev-parse", "--path-format=absolute", "--git-path", name],
            );
            let lock = PathBuf::from(format!("{path}.lock"));
            fs::write(&lock, b"in progress").unwrap();
            assert!(inspect_repair_resolution_worktree(&f.target, &evidence).is_err());
            fs::remove_file(lock).unwrap();
        }
        let pair = Pair::open(&f.target, &f.source).unwrap();
        checked(
            &pair.target,
            &pair.target_dir,
            &[
                "read-tree",
                "-m",
                "-u",
                &evidence.target_head,
                &evidence.repair_head,
            ],
            "mixed fixture",
        )
        .unwrap();
        assert!(inspect_repair_resolution_worktree(&f.target, &evidence).is_err());
        assert_eq!(
            git(&f.target.worktree_path, &["rev-parse", "HEAD"]),
            evidence.target_head
        );
        assert_eq!(
            fs::read_to_string(f.target.worktree_path.join("tracked.txt")).unwrap(),
            "repaired\n"
        );
    }
    #[test]
    fn reviewed_repair_resolution_rejects_hidden_dirty_flags_and_filemode() {
        let f = Fixture::new();
        let evidence = resolution_evidence(&f);
        git(
            &f.target.worktree_path,
            &["update-index", "--assume-unchanged", "tracked.txt"],
        );
        fs::write(f.target.worktree_path.join("tracked.txt"), "hidden edit\n").unwrap();
        assert!(inspect_repair_resolution_worktree(&f.target, &evidence).is_err());
        git(
            &f.target.worktree_path,
            &["update-index", "--no-assume-unchanged", "tracked.txt"],
        );
        git(&f.target.worktree_path, &["checkout", "--", "tracked.txt"]);
        git(
            &f.target.worktree_path,
            &["update-index", "--skip-worktree", "tracked.txt"],
        );
        assert!(inspect_repair_resolution_worktree(&f.target, &evidence).is_err());
        git(
            &f.target.worktree_path,
            &["update-index", "--no-skip-worktree", "tracked.txt"],
        );
        git(&f.repo, &["config", "core.filemode", "false"]);
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            f.target.worktree_path.join("tracked.txt"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(git(&f.target.worktree_path, &["status", "--porcelain"]).is_empty());
        assert!(inspect_repair_resolution_worktree(&f.target, &evidence).is_err());
    }
    #[test]
    fn reviewed_repair_git_child_keeps_original_task_lease_until_actual_exit() {
        let f = Fixture::new();
        let state = f.root.join("extra-lease-state");
        let home = f.root.join("profile");
        let acquire = || {
            crate::agent_workspace::NativeSessionLease::acquire_at(
                &state,
                crate::agent_sessions::SessionProvider::Codex,
                &home,
                "git-holder",
            )
        };
        let lease = acquire().unwrap();
        let fd = lease.as_fd().as_raw_fd();
        assert_ne!(
            unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        let git = trusted_git_path().unwrap();
        let mut command = base_git_command(&git, &f.target.worktree_path);
        command
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::piped());
        inherit_repair_lease(&mut command, lease.as_fd());
        let mut child = command.spawn().unwrap();
        assert_ne!(
            unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
            0,
            "parent descriptor must remain CLOEXEC"
        );
        drop(lease);
        let blocked = acquire().is_err();
        drop(child.stdin.take());
        let end = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        child.wait().unwrap();
        assert!(blocked, "surviving Git lost the original task lease");
        assert!(acquire().is_ok());
    }
}
