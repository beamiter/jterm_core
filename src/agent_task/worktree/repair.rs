//! Reviewed, clean fast-forward transfer. The caller owns both task leases and
//! a durable pending intent before apply; errors never roll back or replay.
use super::*;
use crate::agent_task::{pinned_dir::PinnedDirectory, AgentTask};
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
    checked(
        &pair.target,
        &pair.target_dir,
        &["read-tree", "-m", "-u", &before.head, &repair.head],
        "repair read-tree",
    )?;
    same_directory(&pair.target_dir, &target.worktree_path)?;
    let branch = format!("refs/heads/{}", target.branch);
    checked(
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

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        root: PathBuf,
        repo: PathBuf,
        target: AgentTask,
        source: AgentTask,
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
            Self {
                root,
                repo,
                target,
                source,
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
        apply_repair_worktree(&f.target, &f.source, &target, &source).unwrap();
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
        assert!(apply_repair_worktree(&f.target, &f.source, &target, &source).is_err());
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
        assert!(apply_repair_worktree(&f.target, &f.source, &target, &source).is_err());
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
        assert!(apply_repair_worktree(&f.target, &f.source, &target, &source).is_err());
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
        apply_repair_worktree(&f.target, &f.source, &target, &source).unwrap();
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
}
