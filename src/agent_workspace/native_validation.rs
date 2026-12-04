//! Explicit, host-owned validation execution. Commands never enter descriptors.
use super::host::{self, RuntimeHandle, RuntimePty};
use super::model::ConversationId;
use super::ownership::{private_dir, Lease, NativeSessionLease, Paths};
use super::WorkspaceShellValidationReceipt;
use crate::agent_task::{
    prepare_task_validation, AgentTask, EvaTaskBinding, PreparedTaskValidation,
};
use crate::native_pty_launch::launch_hosted_pty;
use crate::screen_replay::{resync_ring_head, ScreenReplay};
use sha2::{Digest, Sha256};
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

const JOURNAL_PATH_ENV: &str = "JSH_WORKSPACE_JOURNAL_PATH";
const EXECUTION_ID_ENV: &str = "JSH_WORKSPACE_EXECUTION_ID";
const SESSION_ID_ENV: &str = "JSH_WORKSPACE_SESSION_ID";

pub(super) struct PreparedValidation {
    pub prepared: PreparedTaskValidation,
    pub argv: Vec<String>,
    pub evidence: super::WorkspaceValidationEvidence,
    records_shell: bool,
    pub report: Option<super::validation_report::FreshReport>,
}

pub(super) struct ShellValidationJournal {
    directory: PathBuf,
    run_id: String,
    validation_operation_id: uuid::Uuid,
    validation_attempt: u64,
    origin_operation_id: String,
    command_digest: String,
    cwd: String,
}

impl PreparedValidation {
    pub(super) fn shell_journal(
        &self,
        paths: &Paths,
        origin: Option<&EvaTaskBinding>,
        run_id: &str,
        validation_operation_id: uuid::Uuid,
        validation_attempt: u64,
    ) -> Result<Option<ShellValidationJournal>, String> {
        let Some(origin) = origin.filter(|_| self.records_shell) else {
            return Ok(None);
        };
        let cwd = self
            .prepared
            .cwd
            .to_str()
            .ok_or("Workspace shell cwd is not UTF-8")?;
        let parent = paths.runtime.join("validation-journals");
        private_dir(&parent)?;
        let directory = parent.join(run_id);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|error| format!("Could not reserve a private validation journal: {error}"))?;
        Ok(Some(ShellValidationJournal {
            directory,
            run_id: run_id.into(),
            validation_operation_id,
            validation_attempt,
            origin_operation_id: origin.operation_id.clone(),
            command_digest: format!(
                "sha256:{:x}",
                Sha256::digest(self.prepared.command.as_bytes())
            ),
            cwd: cwd.into(),
        }))
    }
}

impl ShellValidationJournal {
    fn configure(&self, command: &mut Command) {
        command
            .env(JOURNAL_PATH_ENV, self.directory.join("executions.jsonl"))
            .env(EXECUTION_ID_ENV, &self.run_id)
            .env(SESSION_ID_ENV, &self.run_id);
    }

    pub(super) fn finish(
        &self,
        supervised_exit: Option<i32>,
    ) -> Result<Option<WorkspaceShellValidationReceipt>, String> {
        let Some(shell) = crate::execution_journal::read_workspace_validation(
            &self.directory.join("executions.jsonl"),
            &self.run_id,
            &self.command_digest,
            &self.cwd,
        )
        .map_err(|error| {
            format!("Workspace validation could not verify the jsh journal: {error}")
        })?
        else {
            // Older jsh builds ignore the opt-in and keep the original PTY
            // outcome. They cannot produce a Workspace shell receipt.
            return Ok(None);
        };
        if supervised_exit != Some(shell.exit_code) {
            return Err(
                "The jsh journal exit disagrees with the supervised validation process".into(),
            );
        }
        Ok(Some(WorkspaceShellValidationReceipt {
            schema_version: 1,
            origin_operation_id: self.origin_operation_id.clone(),
            validation_operation_id: self.validation_operation_id,
            run_id: self.run_id.clone(),
            validation_attempt: self.validation_attempt,
            started_at_ms: shell.started_at_ms,
            completed_at_ms: shell.completed_at_ms,
            duration_ms: shell.duration_ms,
            exit_code: shell.exit_code,
        }))
    }
}

impl Drop for ShellValidationJournal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.directory.join("executions.jsonl"));
        let _ = std::fs::remove_file(self.directory.join("executions.lock"));
        let _ = std::fs::remove_dir(&self.directory);
    }
}

pub(super) fn prepare(task: &AgentTask) -> Result<PreparedValidation, String> {
    let prepared = prepare_task_validation(task).map_err(|e| e.to_string())?;
    let shell = crate::host::resolve_configured_program(&prepared.source_shell, None)
        .ok_or("Validation source shell is no longer executable")?;
    let resolved = std::fs::canonicalize(&shell).map_err(|e| e.to_string())?;
    let family = resolved
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut argv = vec![resolved
        .to_str()
        .ok_or("Validation shell path is not UTF-8")?
        .to_owned()];
    match family.as_str() {
        "bash" => argv.extend(["--noprofile".into(), "--norc".into()]),
        "zsh" => argv.push("-f".into()),
        "fish" => argv.push("--no-config".into()),
        "jsh" => argv.push("--norc".into()),
        "sh" | "dash" | "ksh" | "ksh93" | "mksh" => {}
        _ => return Err("Unsupported source shell for isolated validation".into()),
    }
    argv.extend(["-c".into(), prepared.command.clone()]);
    let review = crate::agent_task::worktree::capture_task_review(task)?;
    let evidence = super::WorkspaceValidationEvidence {
        fingerprint: review.fingerprint,
        head: review.head,
        base_commit: review.base_commit,
        command: prepared.command.clone(),
        cwd: prepared.cwd.to_string_lossy().into_owned(),
        shell: prepared.source_shell.clone(),
        started_at_ms: review.captured_at_ms,
        completed_at_ms: None,
        unchanged_after_run: false,
        detail: None,
    };
    let report = if family == "jsh" && task.eva_handoff.is_some() {
        super::pytest_validation::recipe(&prepared.command).and_then(|recipe| {
            super::validation_report::FreshReport::prepare(
                prepared.pinned_cwd.as_fd(),
                recipe.report,
            )
        })
    } else {
        None
    };
    Ok(PreparedValidation {
        prepared,
        argv,
        evidence,
        records_shell: family == "jsh",
        report,
    })
}

pub(super) fn spawn(
    paths: &Paths,
    id: ConversationId,
    prepared: PreparedValidation,
    task_lease: Arc<NativeSessionLease>,
    search_path: Option<&str>,
    shell_journal: Option<&ShellValidationJournal>,
) -> Result<RuntimeHandle, String> {
    let lease = Lease::acquire(&paths.lease(&id))?;
    let mut command = Command::new(&prepared.argv[0]);
    command
        .args(&prepared.argv[1..])
        .env("TERM", "xterm-256color")
        .env("BASH_ENV", "/dev/null")
        .env("ENV", "/dev/null")
        .env("ZDOTDIR", "/dev/null")
        .env_remove(JOURNAL_PATH_ENV)
        .env_remove(EXECUTION_ID_ENV)
        .env_remove(SESSION_ID_ENV);
    if let Some(journal) = shell_journal {
        journal.configure(&mut command);
    }
    if let Some(path) = search_path {
        command.env("PATH", path);
    }
    // A validation recipe does not inherit another provider's access grants.
    for key in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "KIMI_API_KEY",
    ] {
        command.env_remove(key);
    }
    let (master, child) = launch_hosted_pty(
        &command,
        Some(prepared.prepared.pinned_cwd.as_fd()),
        30,
        100,
        &[lease.as_fd(), task_lease.as_ref().as_fd()],
    )
    .map_err(|e| format!("Could not start validation: {e}"))?;
    host::register_pty(
        id,
        (100, 30),
        "jterm-validation-pty",
        "Host-owned validation PTY",
        RuntimePty {
            master,
            child,
            lease,
            guard: (prepared, task_lease),
        },
    )
    .map_err(|e| e.to_string())
}

pub(super) fn output(runtime: &RuntimeHandle, redact: bool) -> (String, bool) {
    let capture = runtime.output.lock();
    let raw = capture.raw.iter().copied().collect::<Vec<_>>();
    let mut replay = ScreenReplay::with_budget(100, 30, 64 * 1024);
    let mut truncated = capture.truncated;
    replay.feed(if truncated {
        resync_ring_head(&raw)
    } else {
        &raw
    });
    let mut text = replay.finish().to_plain();
    if redact {
        text = crate::redact::redact_secrets(&text);
    }
    if text.len() > 64 * 1024 {
        let mut start = text.len() - 64 * 1024;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text = text[start..].to_owned();
        truncated = true;
    }
    (text, truncated)
}
