use super::model::*;
use super::terminal_viewport::{WorkspaceViewportOperation, WorkspaceViewportReply};
use jterm_protocol::terminal::WireFrame;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

// All frame limits include the terminating LF.
pub(super) const MAX_FRAME_BYTES: usize = 12 * 1024 * 1024;
const FRAME_TOO_LARGE: &str = "Workspace protocol frame exceeds its limit";
pub(super) const OUTPUT_CHUNK_BYTES: usize = 16 * 1024;
pub(super) const INPUT_CHUNK_BYTES: usize = 16 * 1024;
pub(super) const REPLY_CHUNK_BYTES: usize = 64 * 1024;
// A byte is at most three decimal digits plus one separator in the wire
// array. Leave room for the bounded attachment identity and frame fields.
pub(super) const MAX_ATTACHMENT_FRAME_BYTES: usize = REPLY_CHUNK_BYTES * 4 + 2048;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum InputKind {
    #[default]
    User,
    Reply,
    Paste,
}

impl InputKind {
    pub(super) fn limit(self) -> usize {
        match self {
            Self::User | Self::Paste => INPUT_CHUNK_BYTES,
            Self::Reply => REPLY_CHUNK_BYTES,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WorkspaceCommand {
    SaveNativeDraft {
        draft: Box<super::native::NativeDraft>,
    },
    SaveEvaDraft {
        draft: Box<super::native::NativeDraft>,
    },
    StartNative {
        launch: Box<super::native::NativeLaunch>,
    },
    NativeCatalog {
        after: Option<ConversationId>,
        limit: usize,
    },
    InspectNative {
        id: ConversationId,
    },
    InspectNativeRepair {
        target: ConversationId,
        source: ConversationId,
    },
    InspectNativeRepairReceipt {
        target: ConversationId,
        operation: String,
    },
    InspectNativeRepairResolution {
        target: ConversationId,
        operation: Option<String>,
    },
    ResolveNativeRepair {
        target: ConversationId,
        operation: String,
        review_digest: String,
    },
    /// Resolve the exact durable association without acquiring task control.
    InspectEvaHandoff {
        id: Option<ConversationId>,
        task_id: crate::agent_task::TaskId,
        binding: crate::agent_task::EvaTaskBinding,
    },
    /// Check whether an approved operation was saved before the GUI could
    /// report its task UUID. The complete original binding is still required.
    InspectEvaHandoffByOperation {
        binding: crate::agent_task::EvaTaskBinding,
    },
    /// Opt in to status-only validation provenance. Older Eva readers can
    /// keep using the original recovery requests with an unchanged reply.
    InspectEvaHandoffWithShellValidation {
        binding: crate::agent_task::EvaTaskBinding,
    },
    /// Inspect status-only findings for the current verified validation attempt.
    InspectEvaHandoffWithValidationFindings {
        binding: crate::agent_task::EvaTaskBinding,
    },
    /// Opt in to the exact locally saved goal's digest, never its text. Old
    /// status-only queries retain their original wire shape and permissions.
    InspectEvaHandoffWithPreparedGoal {
        binding: crate::agent_task::EvaTaskBinding,
    },
    InspectEvaRepairApplications {
        pairs: Vec<super::EvaRepairApplicationPair>,
    },
    AttachNative {
        id: ConversationId,
        incarnation: String,
        view: String,
    },
    ListRunningNative,
    AttachProjectNative {
        target: super::ProjectNativeTarget,
        view: String,
    },
    AttachRunningNative {
        id: ConversationId,
        epoch: uuid::Uuid,
        view: String,
    },
    ReadRunningNative {
        control: super::native::NativeControlLease,
        epoch: uuid::Uuid,
    },
    PromptRunningNative {
        control: super::native::NativeControlLease,
        epoch: uuid::Uuid,
        sequence: u64,
        operation: String,
        text: super::native::NativeFollowUpText,
    },
    DeclineRunningNative {
        control: super::native::NativeControlLease,
        epoch: uuid::Uuid,
        sequence: u64,
        approval_id: crate::agent_task::ApprovalId,
        operation: String,
    },
    DetachNative {
        control: super::native::NativeControlLease,
    },
    DetachNativeView {
        view: String,
    },
    ControlNative {
        control: super::native::NativeControlLease,
        operation: String,
        action: Box<super::native::NativeAction>,
    },
    StartApi {
        launch: Box<super::api::ApiLaunch>,
    },
    InspectApi {
        id: ConversationId,
    },
    /// Resolve an uncertain admission without ever submitting HTTP again.
    ResolveApi {
        receipt: SubmissionReceipt,
    },
    AttachApi {
        id: ConversationId,
        epoch: u64,
        view: String,
    },
    DetachApi {
        control: super::api::ApiControlLease,
    },
    CancelApi {
        control: super::api::ApiControlLease,
    },
    Refresh,
    /// Stable numeric cursor, independent of changing activity timestamps.
    CatalogPage {
        before: Option<u64>,
        limit: usize,
    },
    Search {
        request: super::search::WorkspaceSearchRequest,
    },
    /// Read the exact indexed revision. This never attaches to a provider.
    ReadSearchDocument {
        conversation: ConversationId,
        event_id: String,
        revision: String,
    },
    /// Explicit read-only history import, with a bounded batch and provenance.
    IndexText {
        documents: Vec<super::search::WorkspaceTextDocument>,
    },
    ReadContext {
        id: ConversationId,
    },
    /// Read a saved packet only while its conversation and all source anchors
    /// still match the preview. This never creates a task or starts a provider.
    ReadReviewedContext {
        id: ConversationId,
        expected_revision: u64,
        expected_cwd: String,
        expected_mission: String,
        expected_mission_revision: u64,
        expected_incarnation: String,
    },
    SaveContext {
        id: ConversationId,
        expected_revision: u64,
        context: super::WorkspaceContext,
    },
    BuildHandoff {
        id: ConversationId,
        expected_revision: u64,
        target_provider: String,
    },
    QueueUpdate {
        update: super::WorkspaceQueueUpdate,
    },
    QueueSnapshot,
    /// Bounded catalog of saved delivery plans; no execution is started.
    MissionList,
    ReadMission {
        id: String,
    },
    /// Plan-only compare-and-swap. Inspection evidence is host-owned.
    SaveMission {
        expected_revision: u64,
        mission: super::WorkspaceMission,
    },
    InspectMission {
        id: String,
    },
    /// Read dependency contracts in the exact saved Mission's repositories.
    InspectProjectDependencies {
        project_id: String,
    },
    InspectResult {
        id: ConversationId,
    },
    /// Bounded provider discovery projection; no transcript or credentials.
    /// Existing local organization takes precedence over refreshed metadata.
    IndexSessions {
        sessions: Vec<WorkspaceRow>,
    },
    ImportChats {
        namespace: String,
        snapshot_json: String,
    },
    LoadChat {
        id: ConversationId,
    },
    CreateChat {
        title: String,
    },
    SaveChat {
        id: ConversationId,
        expected_revision: u64,
        snapshot_json: String,
    },
    /// Compare against StoredChat::draft_revision, not conversation revision.
    SetDraft {
        id: ConversationId,
        expected_revision: u64,
        text: String,
    },
    Rename {
        id: ConversationId,
        title: String,
    },
    Archive {
        id: ConversationId,
        archived: bool,
    },
    Pin {
        id: ConversationId,
        pinned: bool,
    },
    Tags {
        id: ConversationId,
        tags: Vec<String>,
    },
    Organize {
        changes: Vec<WorkspaceOrganization>,
    },
    Delete {
        id: ConversationId,
    },
    /// Remove local workspace evidence for one source-qualified CLI session.
    DeleteCliSession {
        id: ConversationId,
        session: Box<crate::agent_sessions::AgentSession>,
    },
    History {
        id: ConversationId,
        before: Option<u64>,
        limit: usize,
    },
    SetReadPosition {
        id: ConversationId,
        view: String,
        position: f64,
    },
    BeginSubmission {
        id: ConversationId,
        expected_revision: u64,
        draft_revision: u64,
        text: String,
    },
    CompleteSubmission {
        receipt: SubmissionReceipt,
        text: String,
    },
    CancelSubmission {
        receipt: SubmissionReceipt,
        restore_draft: bool,
    },
    Stop {
        id: ConversationId,
    },
    Runtime {
        id: ConversationId,
    },
    /// Ephemeral inventory of existing provider PTYs on this host.
    ListLiveTerminals,
    /// Observe one existing project on the owning host.
    InspectProjectWorkingSet {
        root: String,
    },
    /// Read a single visible frame of an exact reviewed, running provider PTY.
    InspectProjectTerminal {
        root: String,
        revision: String,
        conversation: ConversationId,
        epoch: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WorkspaceReply {
    ProjectDependencies {
        report: Box<super::ProjectDependencyReport>,
    },
    ProjectWorkingSet {
        snapshot: Box<super::ProjectWorkingSet>,
    },
    ProjectTerminal {
        snapshot: Box<super::ProjectTerminalSnapshot>,
    },
    EvaRepairApplications {
        applications: Vec<super::EvaRepairApplication>,
    },
    EvaHandoff {
        evidence: Option<super::native::EvaHandoffEvidence>,
    },
    Native {
        snapshot: Box<super::native::NativeSnapshot>,
        control: Option<super::native::NativeControlLease>,
    },
    NativeRepairReview {
        review: Box<super::NativeRepairReview>,
    },
    NativeRepairReceipt {
        receipt: Option<Box<super::NativeRepairReceipt>>,
    },
    NativeRepairResolution {
        review: Box<super::NativeRepairResolutionReview>,
    },
    NativeCatalog {
        entries: Vec<super::native::NativeCatalogEntry>,
        next_after: Option<ConversationId>,
    },
    RunningNative {
        sessions: Vec<super::native::RunningNativeSession>,
    },
    Api {
        snapshot: super::api::ApiSnapshot,
        control: Option<super::api::ApiControlLease>,
    },
    Catalog {
        rows: Vec<WorkspaceRow>,
    },
    CatalogPage {
        rows: Vec<WorkspaceRow>,
        next_before: Option<u64>,
        total: usize,
    },
    Search {
        page: super::search::WorkspaceSearchPage,
    },
    SearchDocument {
        document: super::search::WorkspaceTextDocument,
    },
    Context {
        context: super::WorkspaceContext,
    },
    Handoff {
        packet: super::WorkspaceHandoff,
    },
    Queue {
        snapshot: super::WorkspaceQueueSnapshot,
    },
    Missions {
        missions: Vec<super::WorkspaceMission>,
    },
    Mission {
        mission: super::WorkspaceMission,
        report: Option<super::WorkspaceMissionReport>,
    },
    Result {
        report: Box<super::WorkspaceResultReport>,
    },
    Imported {
        mappings: Vec<LegacyChatMapping>,
    },
    Chat {
        chat: StoredChat,
    },
    Submission {
        receipt: SubmissionReceipt,
    },
    Messages {
        messages: Vec<StoredMessage>,
        next_before: Option<u64>,
    },
    Runtime {
        snapshot: RuntimeSnapshot,
    },
    LiveTerminals {
        sessions: Vec<LiveTerminalSession>,
    },
    Ack,
}

#[derive(Clone, Debug)]
pub enum WorkspaceEvent {
    Reply {
        request_id: u64,
        result: Result<WorkspaceReply, String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Request {
    Command {
        version: u32,
        command: WorkspaceCommand,
    },
    Attach {
        version: u32,
        launch: Box<ManagedLaunch>,
        client: String,
    },
    Reattach {
        version: u32,
        epoch: uuid::Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation: Option<ConversationId>,
        client: String,
        cols: u16,
        rows: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u32>,
    },
    ReattachProject {
        version: u32,
        target: super::project_working_set::ProjectTerminalTarget,
        client: String,
        cols: u16,
        rows: u16,
        generation: u32,
    },
    AttachViewport {
        version: u32,
        launch: Box<ManagedLaunch>,
        client: String,
        generation: u32,
    },
    AttachOwned {
        version: u32,
        terminal: super::native::OwnedTerminalDescriptor,
        client: String,
        cols: u16,
        rows: u16,
    },
    Input {
        client: String,
        epoch: String,
        bytes: Vec<u8>,
        #[serde(default, skip_serializing_if = "is_user_input")]
        kind: InputKind,
    },
    Resize {
        client: String,
        epoch: String,
        cols: u16,
        rows: u16,
    },
    Viewport {
        client: String,
        epoch: String,
        operation: WorkspaceViewportOperation,
    },
    Detach {
        client: String,
        epoch: String,
    },
}

fn is_user_input(kind: &InputKind) -> bool {
    matches!(kind, InputKind::User)
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Response {
    Reply(Box<Result<WorkspaceReply, String>>),
    Attached {
        snapshot: RuntimeSnapshot,
        screen: Vec<u8>,
        truncated: bool,
    },
    ViewportAttached {
        snapshot: RuntimeSnapshot,
        frame: Box<WireFrame>,
    },
    Viewport(Result<Box<WorkspaceViewportReply>, String>),
    Output {
        sequence: u64,
        bytes: Vec<u8>,
    },
    Exited {
        sequence: u64,
        code: Option<i32>,
    },
    Error(String),
}

/// Stage one complete message before touching the socket. Stop serialization
/// at the wire limit even when JSON escaping expands a small source field.
pub(super) fn encode_frame(
    value: &impl Serialize,
    limit: usize,
    overflow: &'static str,
) -> Result<Vec<u8>, String> {
    encode_frame_reusing(Vec::new(), value, limit, overflow)
}

// The per-connection scratch buffer is returned only after a complete write.
// Release unusually large snapshots rather than pinning their capacity for
// the lifetime of an idle remote terminal.
pub(super) fn recycle_frame(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.capacity() > 64 * 1024 {
        return Vec::new();
    }
    bytes.clear();
    bytes
}

pub(super) fn encode_frame_reusing(
    mut bytes: Vec<u8>,
    value: &impl Serialize,
    limit: usize,
    overflow: &'static str,
) -> Result<Vec<u8>, String> {
    bytes.clear();
    bytes.reserve(128.min(limit));
    struct FrameWriter {
        bytes: Vec<u8>,
        limit: usize,
        overflow: &'static str,
    }

    impl Write for FrameWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.len() >= self.limit.saturating_sub(self.bytes.len()) {
                return Err(std::io::Error::other(self.overflow));
            }
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut frame = FrameWriter {
        bytes,
        limit,
        overflow,
    };
    serde_json::to_writer(&mut frame, value).map_err(|e| e.to_string())?;
    frame.bytes.push(b'\n');
    Ok(frame.bytes)
}

pub(super) fn write_frame(writer: &mut impl Write, value: &impl Serialize) -> Result<(), String> {
    write_frame_bounded(writer, value, MAX_FRAME_BYTES)
}

pub(super) fn write_frame_bounded(
    writer: &mut impl Write,
    value: &impl Serialize,
    limit: usize,
) -> Result<(), String> {
    let bytes = encode_frame(value, limit, FRAME_TOO_LARGE)?;
    writer
        .write_all(&bytes)
        .and_then(|_| writer.flush())
        .map_err(|e| e.to_string())
}

/// Examine only newly received bytes. A full budget without LF cannot
/// become a valid frame, even if the peer keeps the stream open.
pub(super) fn frame_end(
    chunk: &[u8],
    remaining: usize,
    overflow: &'static str,
) -> Result<Option<usize>, String> {
    match memchr::memchr(b'\n', &chunk[..remaining.min(chunk.len())]) {
        Some(end) => Ok(Some(end + 1)),
        None if chunk.len() >= remaining => Err(overflow.into()),
        None => Ok(None),
    }
}

pub(super) fn read_frame<T: serde::de::DeserializeOwned>(
    reader: &mut impl BufRead,
) -> Result<Option<T>, String> {
    read_frame_bounded(reader, MAX_FRAME_BYTES)
}

pub(super) fn read_frame_bounded<T: serde::de::DeserializeOwned>(
    reader: &mut impl BufRead,
    max_bytes: usize,
) -> Result<Option<T>, String> {
    let mut bytes = Vec::new();
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        };
        if buf.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err("Incomplete workspace frame".into())
            };
        }
        if let Some(count) = frame_end(buf, max_bytes - bytes.len(), FRAME_TOO_LARGE)? {
            let frame = if bytes.is_empty() {
                &buf[..count]
            } else {
                bytes.extend_from_slice(&buf[..count]);
                &bytes[..]
            };
            let result = serde_json::from_slice(frame)
                .map(Some)
                .map_err(|e| format!("Invalid workspace frame: {e}"));
            reader.consume(count);
            return result;
        }
        bytes.extend_from_slice(buf);
        let count = buf.len();
        reader.consume(count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reused_frames_keep_exact_limits_and_release_large_allocations() {
        let initial = encode_frame(&"界".repeat(1024), 4096, "limit").unwrap();
        let ptr = initial.as_ptr();
        let small = encode_frame_reusing(recycle_frame(initial), &"a", 4, "limit").unwrap();
        assert_eq!(small, b"\"a\"\n");
        assert_eq!(small.as_ptr(), ptr);
        assert_eq!(
            encode_frame_reusing(small, &"a", 3, "limit").unwrap_err(),
            "limit"
        );
        assert_eq!(recycle_frame(Vec::with_capacity(65537)).capacity(), 0);
    }

    #[test]
    fn frame_budget_counts_the_delimiter_and_json_escaping() {
        let value = "界\n\"";
        let mut expected = serde_json::to_vec(value).unwrap();
        expected.push(b'\n');
        let limit = expected.len();
        assert_eq!(encode_frame(&value, limit, "limit").unwrap(), expected);
        assert_eq!(
            encode_frame(&value, limit - 1, "limit").unwrap_err(),
            "limit"
        );
        assert_eq!(
            read_frame_bounded::<String>(&mut expected.as_slice(), limit - 1).unwrap_err(),
            FRAME_TOO_LARGE
        );

        let stream = [expected.as_slice(), b"42\n"].concat();
        for size in 1..=stream.len() {
            let mut reader = std::io::BufReader::with_capacity(size, stream.as_slice());
            assert_eq!(
                read_frame_bounded::<String>(&mut reader, limit)
                    .unwrap()
                    .as_deref(),
                Some(value)
            );
            assert_eq!(read_frame_bounded::<u8>(&mut reader, 3).unwrap(), Some(42));
            assert_eq!(read_frame::<u8>(&mut reader).unwrap(), None);
        }
    }

    #[test]
    fn bounded_frames_retry_interrupted_fragments_and_stage_the_whole_reply() {
        struct Fragments(&'static [u8], bool);
        impl std::io::Read for Fragments {
            fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                self.0.read(&mut output[..1])
            }
        }
        let mut input = std::io::BufReader::new(Fragments(b"12\n3\n", false));
        assert_eq!(read_frame_bounded::<u8>(&mut input, 3).unwrap(), Some(12));
        assert_eq!(read_frame_bounded::<u8>(&mut input, 2).unwrap(), Some(3));
        assert_eq!(read_frame_bounded::<u8>(&mut input, 2).unwrap(), None);

        let mut output = Vec::new();
        write_frame_bounded(&mut output, &12, 3).unwrap();
        assert!(write_frame_bounded(&mut output, &"a\nb", 6).is_err());
        assert_eq!(output, b"12\n");
    }

    #[test]
    fn incomplete_and_oversized_frames_fail_without_waiting_for_an_extra_byte() {
        assert_eq!(
            read_frame_bounded::<u8>(&mut &b"42"[..], 2).unwrap_err(),
            FRAME_TOO_LARGE
        );
        assert_eq!(
            read_frame_bounded::<u8>(&mut &b"42"[..], 3).unwrap_err(),
            "Incomplete workspace frame"
        );
        let mut input = &b"invalid\n7\n"[..];
        assert!(read_frame::<u8>(&mut input).is_err());
        assert_eq!(read_frame::<u8>(&mut input).unwrap(), Some(7));
    }

    #[test]
    fn attachment_input_preserves_the_legacy_wire_and_bounds_protocol_replies() {
        let legacy = serde_json::json!({"Input": {
            "client": "client",
            "epoch": "epoch",
            "bytes": [1, 2, 3]
        }});
        let decoded = serde_json::from_value::<Request>(legacy.clone()).unwrap();
        assert!(matches!(
            &decoded,
            Request::Input {
                kind: InputKind::User,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);

        let reply = Request::Input {
            client: "client".into(),
            epoch: "epoch".into(),
            bytes: vec![255; REPLY_CHUNK_BYTES],
            kind: InputKind::Reply,
        };
        let mut encoded = Vec::new();
        write_frame(&mut encoded, &reply).unwrap();
        let rejected = read_frame_bounded::<Request>(&mut encoded.as_slice(), INPUT_CHUNK_BYTES);
        assert!(rejected.is_err());
        assert!(matches!(
            read_frame_bounded::<Request>(&mut encoded.as_slice(), MAX_ATTACHMENT_FRAME_BYTES)
                .unwrap(),
            Some(Request::Input { bytes, kind: InputKind::Reply, .. })
                if bytes.len() == REPLY_CHUNK_BYTES
        ));
    }

    #[test]
    fn boxed_result_replies_preserve_the_legacy_wire_frame() {
        // Protocol 2 clients must still read result replies from a new host.
        let legacy = serde_json::json!({"Reply": {"Ok": {"Result": {"report": {
            "conversation": "task:00000000-0000-4000-8000-000000000001",
            "task_id": "00000000-0000-4000-8000-000000000001",
            "run_id": "run-1",
            "source_sequence": 7,
            "baseline": null,
            "current": null,
            "validation": null,
            "validation_current": false,
            "validation_status": "Not run",
            "validation_output": "",
            "validation_output_truncated": false,
            "error": null
        }}}}});
        let mut frame = serde_json::to_vec(&legacy).unwrap();
        frame.push(b'\n');
        let response: Response = read_frame(&mut frame.as_slice()).unwrap().unwrap();
        let Response::Reply(result) = &response else {
            panic!("legacy result reply was not recognized");
        };
        let Ok(WorkspaceReply::Result { report }) = result.as_ref() else {
            panic!("legacy result evidence was not recognized");
        };
        assert_eq!(report.source_sequence, 7);
        let mut emitted = Vec::new();
        write_frame(&mut emitted, &response).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&emitted).unwrap(),
            legacy
        );
    }
}
