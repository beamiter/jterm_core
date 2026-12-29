//! Shared conversations and a persistent, per-user PTY session host.
//!
//! Frontends call [`run_embedded_if_requested`] before initialising their GUI,
//! launch [`managed_launch`] in their ordinary terminal pane, and use the
//! bounded [`WorkspaceClient`] for database operations. No GUI toolkit, shell
//! interpolation, or provider credentials cross this API.
//!
//! # Lifecycle and ownership
//!
//! The host is started lazily by an explicit workspace command or terminal
//! attachment. It runs outside the GUI's process group, owns each provider's
//! controlling PTY, and keeps a kernel `flock` lease for the entire runtime.
//! Both host and provider retain the lease descriptor. A stale heartbeat or
//! an exited frontend therefore never authorizes a second input writer.
//! PID and kernel process-start identity qualify every recorded owner.
//!
//! Closing an attachment or pressing **Ctrl+]** detaches; the provider keeps
//! running. Another terminal can attach after the old input lease is revoked
//! and previously accepted input has drained. Stop sends TERM, then kills the
//! owned process group before reaping its retained leader. Unknown external
//! processes are conflicts, never silently adopted or killed. A host crash
//! cannot reconstruct a lost PTY; surviving inherited leases block relaunch
//! until the old owner exits. Provider history remains resumable after that.
//!
//! # Shared storage
//!
//! The private database is `workspace.sqlite3` below
//! `$XDG_STATE_HOME/jterm/agent-workspace` (or `~/.local/state/jterm/agent-workspace`).
//! `JTERM_WORKSPACE_STATE_DIR` selects an explicit absolute private directory.
//! One host thread is the only SQLite writer. Provider history files remain
//! authoritative for CLI transcripts; discovery sends bounded metadata only.
//! API conversations use globally unique IDs, append successful turns, and
//! retain older messages outside ChatStore's bounded active context window.
//!
//! ImportChats is transactional and idempotent per legacy application/state
//! namespace and numeric ID. Restored shared numeric IDs are recognized even
//! when a window's persistence filename changes. Pre-existing truncation
//! markers remain explicit: migration cannot recover already deleted turns.
//! New shared conversations must use CreateChat rather than recycling legacy
//! numeric IDs. IndexSessions and Organize keep CLI aliases, pins, virtual
//! archives and tags in source-qualified rows shared by all frontends.
//!
//! SaveChat and SetDraft compare revisions. BeginSubmission acknowledges an
//! exact revision and returns a nonce/epoch/draft receipt **before** a frontend
//! starts its provider request. Complete/Cancel accept that receipt once and
//! never clear a newer draft. Peer credentials identify the submitting GUI;
//! a dead owner's request is revoked without replacing a live process on a
//! timer. API execution belongs to a supervised host worker; views observe
//! sequenced snapshots and detach independently from the transport.
//!
//! # Bounds and supported surface
//!
//! The host supports local Linux, same-UID Unix sockets and at most 16 live
//! provider runtimes. GUI queues, input queues and attachment output queues
//! are bounded. An output consumer that falls behind must reconnect to a
//! fresh viewport snapshot; it cannot backpressure the provider indefinitely.
//! The raw attachment restores the primary/alternate text viewports, cursor,
//! input modes and pending parser bytes from a 2 MiB ANSI snapshot. Semantic
//! attachments receive bounded paint frames and send logical input to the
//! Host. The Host answers supported terminal queries while detached and when
//! serving a semantic attachment. API history is separately paged in
//! complete user/assistant pairs and stays independent of terminal capture.

mod actions;
mod api;
mod api_host;
mod archived_failure;
mod browser_terminal;
mod cargo_validation;
mod cli_catalog;
mod client;
mod context;
pub mod controllers;
mod dependency_check;
mod host;
mod mission;
mod mission_attention;
mod mission_host;
mod mission_workbench;
mod model;
mod native;
mod native_browser;
#[cfg(target_os = "linux")]
mod native_catalog_wake;
mod native_cli;
mod node_validation;
mod project_dependency_report;
mod pytest_validation;
mod validation_analysis;
mod validation_report;
mod validation_tools;
pub use native_browser::{run_browser_native, run_browser_project_native};
mod native_handoff;
mod native_host;
mod native_repair;
mod native_validation;
mod native_view;
mod overview;
mod ownership;
mod project_working_set;
mod projection;
mod protocol;
mod query;
mod queue;
mod result;
mod search;
mod ssh;
mod store;
mod terminal_attachment;
mod terminal_viewport;

pub use actions::{WorkspaceAction, WorkspaceActionDescriptor, WorkspaceInputScope};
pub use api::{
    ApiControlLease, ApiLaunch, ApiObservation, ApiObservationToken, ApiRequest, ApiSnapshot,
    ApiState, HostedApiClient,
};
pub use archived_failure::{review_archived_failure, ArchivedFailureReview};
pub use browser_terminal::{run_browser_project_terminal, run_browser_terminal};
pub use cli_catalog::WorkspaceCliCatalogIndex;
pub use client::{
    managed_launch, managed_session_running, owned_terminal_launch, run_embedded_if_requested,
    WorkspaceClient,
};
pub use context::*;
pub use dependency_check::{
    inspect_project_dependencies, DependencyCheckState, DependencyIssue, DependencyIssueKind,
    DependencyUnavailableReason, ProjectDependencyCheck,
};
pub use mission::*;
pub use mission_attention::*;
pub use mission_workbench::MissionWorkbench;
pub use model::*;
pub use native::{
    EvaHandoffEvidence, HostedValidationSnapshot, NativeAction, NativeCatalogEntry,
    NativeControlLease, NativeDraft, NativeFollowUpText, NativeLaunch, NativeLaunchContext,
    NativeReportEvent, NativeSnapshot, NativeTaskMutation, OwnedTerminalDescriptor,
    RunningNativeSession,
};
#[cfg(target_os = "linux")]
pub use native_catalog_wake::{watch_native_catalog_hint, NativeCatalogWatch};
pub(crate) use native_repair::failed_target as failed_repair_target;
pub use native_repair::{
    EvaRepairApplication, EvaRepairApplicationConfirmation, EvaRepairApplicationPair,
    NativeRepairEvidence, NativeRepairReceipt, NativeRepairResolutionOutcome,
    NativeRepairResolutionReview, NativeRepairReview,
};
pub use overview::WorkspaceOverview;
pub use ownership::NativeSessionLease;
pub use project_dependency_report::{ProjectDependencyReport, ProjectDependencyRepository};
pub use project_working_set::{
    normalize_project_working_set_root, ProjectNativeTarget, ProjectTerminalSnapshot,
    ProjectTerminalTarget, ProjectWorkingSet, ProjectWorkingSetEntry, ProjectWorkingSetState,
};
pub use projection::{
    workspace_attention_counts, WorkspaceAttention, WorkspaceCapabilities, WorkspaceFacts,
    WorkspacePresentation, WorkspacePrimaryAction,
};
pub use protocol::{WorkspaceCommand, WorkspaceEvent, WorkspaceReply};
pub use query::{WorkspaceQuery, WorkspaceSearchIndex, WorkspaceSort, WORKSPACE_QUERY_MAX_BYTES};
pub use queue::{
    WorkspaceExecutionLocation, WorkspaceQueueChange, WorkspaceQueueIntent, WorkspaceQueueRow,
    WorkspaceQueueSnapshot, WorkspaceQueueState, WorkspaceQueueUpdate, WorkspaceQueuedIntent,
    WORKSPACE_QUEUE_DEPENDENCIES, WORKSPACE_QUEUE_LIMIT,
};
pub use result::*;
pub use search::*;
pub use ssh::{RemoteWorkspaceViewportAttachment, WorkspaceSshHost};
pub(crate) use store::filter_deleted_cli_sessions;
pub use terminal_attachment::{WorkspaceTerminalAttachment, WorkspaceTerminalEvent};
pub use terminal_viewport::{
    WorkspaceViewportAttachment, WorkspaceViewportOperation, WorkspaceViewportPoll,
    WorkspaceViewportReply,
};
pub use validation_analysis::{WorkspaceValidationFinding, WorkspaceValidationFindingKind};

/// Host wire version. Mission commands are additive: legacy commands remain
/// usable with a live V2 host, which does not know the new command variants.
/// Mission clients surface that capability error without restarting a host or
/// replaying a write. SQLite schema 6 prevents an older host opening new data.
pub const PROTOCOL_VERSION: u32 = 2;

/// Private filesystem location for native catalog wake hints. A change is
/// only a scheduling signal. Read the catalog from the authenticated host.
pub fn native_catalog_hint_path() -> Result<std::path::PathBuf, String> {
    Ok(ownership::Paths::discover()?.native_catalog_hint())
}

/// Worker-only location for durable, isolated native provider profiles.
pub fn native_profiles_directory() -> Result<std::path::PathBuf, String> {
    let path = ownership::Paths::discover()?.state.join("native-profiles");
    ownership::private_dir(&path)?;
    Ok(path)
}

/// Shared private root for newly prepared native worktrees.
pub fn native_worktrees_directory() -> Result<std::path::PathBuf, String> {
    let path = ownership::Paths::discover()?.state.join("native-worktrees");
    ownership::private_dir(&path)?;
    Ok(path)
}

/// Tests proving the final close of a kernel lease must create that lease
/// after exec. Other parallel fixtures intentionally pause forked children
/// before exec, where ordinary CLOEXEC descriptors are still inherited.
#[cfg(test)]
pub(crate) fn isolated_lease_test(name: &str) -> bool {
    const PROBE: &str = "JTERM_ISOLATED_LEASE_TEST";
    if std::env::var(PROBE).as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(PROBE, name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "isolated lease test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    true
}

pub(crate) fn cleanup_cli_grant(profile: &std::path::Path) -> Result<(), String> {
    native_handoff::cleanup_stale_grant(profile)
}

pub(crate) use native::safe_snapshot_projection;
