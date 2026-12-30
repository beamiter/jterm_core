//! The host thread is the sole writer. ChatStore is a bounded active window;
//! this database keeps complete successful turns and pages older messages.
use super::model::*;
use super::ownership::{private_file, process_matches, Lease, Paths};
use super::protocol::{WorkspaceCommand, WorkspaceReply};
use crate::ai::{ChatSnapshot, ConversationSnapshot, Role, Turn};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::path::Path;
use std::time::Duration;
mod context;
mod deleted_cli;
mod hosted_api;
mod hosted_native;
mod mission;
mod queue;
mod search;

pub(crate) use deleted_cli::filter_deleted_cli_sessions;

const MAX_MESSAGE: usize = super::api::API_RESULT_BYTES;
const MAX_DRAFT: usize = 64 * 1024;
const MAX_ROWS: usize = 4096;

pub(super) struct Store {
    db: Connection,
    _writer: Lease,
    paths: Paths,
    native_catalog_hint: Option<std::fs::File>,
    trace_native_draft_commit: bool,
    template_cache: std::cell::RefCell<TemplateCache>,
}

// The raw window is authoritative for overlap checks. Keep the draft and
// block context borrowed while SQLite and the decoded template are alive.
struct ChatWindow<'a, T> {
    row: WorkspaceRow,
    revision: u64,
    numeric: u64,
    turns: Vec<T>,
    draft: &'a str,
    context: Option<&'a crate::ai::BlockContext>,
    truncated: bool,
    draft_revision: u64,
    epoch: u64,
    api_job: Option<super::api::ApiSnapshot>,
    read_position: Option<ReadPosition>,
}

// Only the context is needed from a validated template. The host reads
// the current messages, draft and revision from SQLite on every request.
#[derive(Default)]
struct TemplateCache {
    json: String,
    context: Option<crate::ai::BlockContext>,
}

fn history_turn(_: u64, role: &str, text: &str) -> Turn {
    Turn {
        role: if role == "user" {
            Role::User
        } else {
            Role::Assistant
        },
        text: text.to_owned(),
    }
}

// SQLite TEXT can contain malformed bytes. Validate larger fields in
// parallel chunks and defer malformed or non-text values to rusqlite so
// the caller still gets the same conversion errors and UTF-8 offsets.
fn chat_text(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<&str> {
    match value {
        rusqlite::types::ValueRef::Text(bytes) if bytes.len() >= 512 => {
            simdutf8::basic::from_utf8(bytes).or_else(|_| value.as_str())
        }
        _ => value.as_str(),
    }
}

fn workspace_schema_version(path: &Path) -> Result<i64, String> {
    // The caller holds the writer lease. Inspect the live SQLite view, including
    // any committed WAL frames, before opening a writable SQLite connection.
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
    db.busy_timeout(Duration::from_secs(2)).map_err(err)?;
    let has_version: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='schema_version' COLLATE NOCASE)",
            [], |row| row.get(0),
        )
        .map_err(err)?;
    if has_version {
        let mut statement = db
            .prepare("SELECT version FROM schema_version LIMIT 2")
            .map_err(err)?;
        let mut rows = statement.query([]).map_err(err)?;
        if let Some(row) = rows.next().map_err(err)? {
            let version: i64 = row.get(0).map_err(err)?;
            if !(1..=7).contains(&version) {
                return Err(format!(
                    "Unsupported Agent Workspace database version {version}"
                ));
            }
            if rows.next().map_err(err)?.is_some() {
                return Err("Ambiguous Agent Workspace database version".into());
            }
            return Ok(version);
        }
    }
    // A new database can be empty or interrupted between creating the version
    // table and inserting its first row. Every initialized workspace has a version.
    let empty: bool = db
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type<>'table' OR name<>'schema_version' COLLATE NOCASE)",
            [], |row| row.get(0),
        )
        .map_err(err)?;
    if empty {
        Ok(1)
    } else {
        Err("Missing Agent Workspace database version".into())
    }
}

impl Store {
    pub fn open(paths: &Paths) -> Result<Self, String> {
        let writer = Lease::acquire(&paths.state.join("writer.lock"))?;
        let path = paths.state.join("workspace.sqlite3");
        drop(private_file(&path)?);
        let version = workspace_schema_version(&path)?;
        let db = Connection::open(&path).map_err(err)?;
        db.busy_timeout(Duration::from_secs(2)).map_err(err)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);
            INSERT INTO schema_version(version) SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM schema_version);
            CREATE TABLE IF NOT EXISTS conversations (
                numeric_id INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT NOT NULL UNIQUE, row_json TEXT NOT NULL,
                revision INTEGER NOT NULL DEFAULT 0, draft_revision INTEGER NOT NULL DEFAULT 0,
                epoch INTEGER NOT NULL DEFAULT 0, draft TEXT NOT NULL DEFAULT '',
                template TEXT NOT NULL DEFAULT '', history_truncated INTEGER NOT NULL DEFAULT 0,
                active_nonce TEXT, submitted_text TEXT, submitted_draft_revision INTEGER,
                owner_pid INTEGER, owner_start TEXT);
            -- The rowid suffix is numeric_id. Scanning backwards gives both
            -- descending keys. Surface malformed legacy rows on refresh
            -- without preventing the host from opening the database.
            CREATE INDEX IF NOT EXISTS conversations_pinned ON conversations (
                CASE WHEN json_valid(row_json) THEN COALESCE(json_extract(row_json,'$.pinned'),0) ELSE 2 END);
            -- Lease recovery checks every active request on each command.
            -- Keep only rowids here, never copies of nonces or owner data.
            CREATE INDEX IF NOT EXISTS conversations_active ON conversations(1)
                WHERE active_nonce IS NOT NULL;
            CREATE TABLE IF NOT EXISTS messages (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                role TEXT NOT NULL CHECK(role IN ('user','assistant')), body TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS messages_conversation ON messages(conversation_id,sequence);
            CREATE TABLE IF NOT EXISTS legacy_imports (
                namespace TEXT NOT NULL, legacy_id INTEGER NOT NULL,
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                PRIMARY KEY(namespace,legacy_id));
            CREATE TABLE IF NOT EXISTS read_positions (
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                view TEXT NOT NULL, position REAL NOT NULL, updated_at_ms INTEGER NOT NULL,
                PRIMARY KEY(conversation_id,view));").map_err(err)?;
        if version == 1 {
            let has_owner = db
                .prepare("SELECT owner_pid FROM conversations LIMIT 0")
                .is_ok();
            if !has_owner {
                db.execute_batch("BEGIN; ALTER TABLE conversations ADD COLUMN owner_pid INTEGER; ALTER TABLE conversations ADD COLUMN owner_start TEXT; UPDATE schema_version SET version=2; COMMIT;").map_err(err)?;
            } else {
                db.execute("UPDATE schema_version SET version=2", [])
                    .map_err(err)?;
            }
        }
        db.execute_batch(
            "BEGIN; CREATE TABLE IF NOT EXISTS api_jobs (
            id TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
            epoch INTEGER NOT NULL, nonce TEXT NOT NULL, draft_revision INTEGER NOT NULL,
            snapshot TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS native_jobs (
                id TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
                task_id TEXT NOT NULL UNIQUE, incarnation TEXT NOT NULL,
                sequence INTEGER NOT NULL, snapshot TEXT NOT NULL);
            CREATE UNIQUE INDEX IF NOT EXISTS native_jobs_eva_operation
                ON native_jobs (json_extract(snapshot, '$.task.eva_handoff.operation_id'))
                WHERE json_extract(snapshot, '$.task.eva_handoff.operation_id') IS NOT NULL;
            CREATE INDEX IF NOT EXISTS native_jobs_project_root
                ON native_jobs (json_extract(snapshot, '$.task.repo_root'), id);
            CREATE TABLE IF NOT EXISTS native_cargo_validation (
                id TEXT PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
                analysis TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS native_operations (
                conversation_id TEXT NOT NULL REFERENCES native_jobs(id) ON DELETE CASCADE,
                incarnation TEXT NOT NULL, operation TEXT NOT NULL,
                PRIMARY KEY(conversation_id,incarnation,operation));
            CREATE TABLE IF NOT EXISTS native_repair_operations (
                conversation_id TEXT NOT NULL REFERENCES native_jobs(id) ON DELETE CASCADE,
                operation TEXT NOT NULL, applied INTEGER NOT NULL, receipt TEXT NOT NULL,
                PRIMARY KEY(conversation_id,operation));
            COMMIT;",
        )
        .map_err(err)?;
        search::migrate(&db, version)?;
        deleted_cli::migrate(&db)?;
        context::migrate(&db)?;
        queue::migrate(&db)?;
        mission::migrate(&db)?;
        // A restarted host records unknown outcomes without replaying model
        // operations. Surviving worker/PTY descendants retain kernel leases;
        // a newer draft remains independent from that previous execution.
        let store = Self {
            db,
            _writer: writer,
            template_cache: std::cell::RefCell::default(),
            paths: paths.clone(),
            native_catalog_hint: private_file(&paths.native_catalog_hint()).ok(),
            trace_native_draft_commit: std::env::var_os("JTERM_WORKSPACE_NATIVE_TIMING").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        };
        store.recover_api_jobs()?;
        store.recover_native_jobs()?;
        store.reap_abandoned_requests()?;
        Ok(store)
    }

    pub fn rows(&self) -> Result<Vec<WorkspaceRow>, String> {
        // Match conversations_pinned so the limit stops the index scan.
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT c.id,c.row_json,c.active_nonce,j.nonce,j.snapshot
                 FROM conversations c LEFT JOIN api_jobs j ON j.id=c.id
                 ORDER BY CASE WHEN json_valid(c.row_json) THEN COALESCE(json_extract(c.row_json,'$.pinned'),0) ELSE 2 END DESC,
                          c.numeric_id DESC
                 LIMIT ?1",
            )
            .map_err(err)?;
        let mut records = stmt.query([MAX_ROWS as i64]).map_err(err)?;
        let mut rows = Vec::new();
        while let Some(record) = records.next().map_err(err)? {
            rows.push(Self::catalog_row(record)?);
        }
        rows.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then(b.updated_at_ms.cmp(&a.updated_at_ms))
                .then(a.id.cmp(&b.id))
        });
        Ok(rows)
    }

    pub(super) fn complete_queue_catalog(&self) -> Result<Vec<WorkspaceRow>, String> {
        let count: i64 = self
            .db
            .query_row("SELECT count(*) FROM conversations", [], |row| row.get(0))
            .map_err(err)?;
        if count > MAX_ROWS as i64 {
            return Err("The host cannot verify worktree readiness in the bounded catalog".into());
        }
        self.rows()
    }

    pub fn upsert_runtime_row(&self, row: &WorkspaceRow) -> Result<(), String> {
        let mut row = row.clone();
        if let Some(existing) = self.row(&row.id)? {
            row.title.clone_from(&existing.title);
            row.archived = existing.archived;
            row.pinned = existing.pinned;
            row.tags.clone_from(&existing.tags);
            // A provider rescan can return thousands of unchanged sessions.
            // Compare after preserving the user's local organization.
            if row == existing {
                return Ok(());
            }
        }
        let json = serde_json::to_string(&row).map_err(err)?;
        self.db
            .prepare_cached(
                "INSERT INTO conversations(id,row_json) VALUES(?1,?2)
                 ON CONFLICT(id) DO UPDATE SET row_json=excluded.row_json",
            )
            .map_err(err)?
            .execute(params![row.id.0, json])
            .map_err(err)?;
        Ok(())
    }

    pub(super) fn row(&self, id: &ConversationId) -> Result<Option<WorkspaceRow>, String> {
        self.db
            .prepare_cached("SELECT row_json FROM conversations WHERE id=?1")
            .map_err(err)?
            .query_row([&id.0], |r| r.get::<_, String>(0))
            .optional()
            .map_err(err)?
            .map(|s| Self::decode_row(&id.0, &s))
            .transpose()
    }

    #[cfg(test)]
    pub fn command(&mut self, command: WorkspaceCommand) -> Result<WorkspaceReply, String> {
        let pid = std::process::id();
        let start = super::ownership::process_start(pid)
            .ok_or("Cannot identify workspace client process")?;
        self.command_as(command, (pid, start))
    }

    pub fn command_as(
        &mut self,
        command: WorkspaceCommand,
        owner: (u32, String),
    ) -> Result<WorkspaceReply, String> {
        self.reap_abandoned_requests()?;
        match command {
            WorkspaceCommand::Refresh => Ok(WorkspaceReply::Catalog { rows: self.rows()? }),
            WorkspaceCommand::CatalogPage { before, limit } => self.catalog_page(before, limit),
            WorkspaceCommand::Search { request } => Ok(WorkspaceReply::Search {
                page: self.search(&request)?,
            }),
            WorkspaceCommand::ReadSearchDocument {
                conversation,
                event_id,
                revision,
            } => Ok(WorkspaceReply::SearchDocument {
                document: self.read_search_document(&conversation, &event_id, &revision)?,
            }),
            WorkspaceCommand::IndexText { documents } => {
                self.index_external_text(documents)?;
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::ReadContext { id } => Ok(WorkspaceReply::Context {
                context: self.read_context(&id)?,
            }),
            WorkspaceCommand::ReadReviewedContext {
                id,
                expected_revision,
                expected_cwd,
                expected_mission,
                expected_mission_revision,
                expected_incarnation,
            } => Ok(WorkspaceReply::Context {
                context: self.read_reviewed_context(
                    &id,
                    expected_revision,
                    &expected_cwd,
                    &expected_mission,
                    expected_mission_revision,
                    &expected_incarnation,
                )?,
            }),
            WorkspaceCommand::SaveContext {
                id,
                expected_revision,
                context,
            } => Ok(WorkspaceReply::Context {
                context: self.save_context(&id, expected_revision, context)?,
            }),
            WorkspaceCommand::BuildHandoff {
                id,
                expected_revision,
                target_provider,
            } => Ok(WorkspaceReply::Handoff {
                packet: self.build_handoff(&id, expected_revision, &target_provider)?,
            }),
            WorkspaceCommand::QueueUpdate { update } => self.queue_update(update),
            WorkspaceCommand::QueueSnapshot => self.queue_snapshot(),
            WorkspaceCommand::MissionList => self.mission_list(),
            WorkspaceCommand::ReadMission { id } => self.read_mission_reply(&id),
            WorkspaceCommand::SaveMission {
                expected_revision,
                mission,
            } => self.save_mission(expected_revision, mission),
            WorkspaceCommand::IndexSessions { sessions } => {
                if sessions.len() > 2048 {
                    return Err("Provider index exceeds its 2048-session budget".into());
                }
                for row in &sessions {
                    validate_index_row(row)?;
                }
                // One transaction makes a scanner refresh visible as one
                // projection, never a half-imported library after a crash.
                self.db.execute_batch("BEGIN IMMEDIATE").map_err(err)?;
                let result = (|| {
                    for mut row in sessions {
                        // Discovery is a metadata observation, not proof of
                        // a live process. Local task owners overlay their
                        // own runtime, and the host overlays managed PTYs.
                        row.runtime = RuntimeState::Idle;
                        row.facts = row.facts.recorded_only();
                        if row.kind == ConversationKind::Task
                            && self.native_snapshot(&row.id)?.is_some()
                        {
                            continue;
                        }
                        self.upsert_runtime_row(&row)?;
                    }
                    Ok(WorkspaceReply::Ack)
                })();
                if result.is_ok() {
                    self.db.execute_batch("COMMIT").map_err(err)?;
                } else {
                    let _ = self.db.execute_batch("ROLLBACK");
                }
                result
            }
            WorkspaceCommand::ImportChats {
                namespace,
                snapshot_json,
            } => self.import(&namespace, &snapshot_json),
            WorkspaceCommand::LoadChat { id } => Ok(WorkspaceReply::Chat {
                chat: self.load(&id)?,
            }),
            WorkspaceCommand::CreateChat { title } => {
                check_text(&title, 256, "title")?;
                let id = ConversationId(format!("jterm:api:{}", uuid::Uuid::new_v4()));
                let row = api_row(id.clone(), &title);
                self.upsert_runtime_row(&row)?;
                Ok(WorkspaceReply::Chat {
                    chat: self.load(&id)?,
                })
            }
            WorkspaceCommand::SaveChat {
                id,
                expected_revision,
                snapshot_json,
            } => self.save(&id, expected_revision, &snapshot_json),
            WorkspaceCommand::SetDraft {
                id,
                expected_revision,
                text,
            } => self.set_draft(&id, expected_revision, &text),
            WorkspaceCommand::Rename { id, title } => {
                check_text(&title, 256, "title")?;
                if title.trim().is_empty() {
                    return Err("Title cannot be empty".into());
                }
                self.mutate_row(&id, |r| r.title = title)?;
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::Archive { id, archived } => {
                self.ensure_idle(&id)?;
                self.mutate_row(&id, |r| r.archived = archived)?;
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::Pin { id, pinned } => {
                self.mutate_row(&id, |r| r.pinned = pinned)?;
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::Tags { id, tags } => {
                validate_tags(&tags)?;
                let mut normalized = Vec::new();
                for tag in tags {
                    let tag = tag.trim().to_owned();
                    if !normalized
                        .iter()
                        .any(|v: &String| v.eq_ignore_ascii_case(&tag))
                    {
                        normalized.push(tag);
                    }
                }
                self.mutate_row(&id, |r| r.tags = normalized)?;
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::Organize { changes } => {
                if changes.is_empty() || changes.len() > 128 {
                    return Err(
                        "Organization batches require between 1 and 128 conversations".into(),
                    );
                }
                let mut ids = std::collections::HashSet::new();
                for change in &changes {
                    if !ids.insert(change.id.clone()) {
                        return Err("Organization batch contains a duplicate identity".into());
                    }
                    if self.row(&change.id)?.is_none() {
                        return Err(
                            "An organized conversation no longer exists; refresh and retry".into(),
                        );
                    }
                    if let Some(title) = &change.title {
                        check_text(title, 256, "title")?;
                        if title.trim().is_empty() {
                            return Err("Title cannot be empty".into());
                        }
                    }
                    if let Some(tags) = &change.tags {
                        validate_tags(tags)?;
                    }
                    if change.archived.is_some() {
                        self.ensure_idle(&change.id)?;
                    }
                }
                self.db.execute_batch("BEGIN IMMEDIATE").map_err(err)?;
                let result = (|| {
                    for change in changes {
                        self.mutate_row(&change.id, |row| {
                            if let Some(title) = change.title {
                                row.title = title;
                            }
                            if let Some(pinned) = change.pinned {
                                row.pinned = pinned;
                            }
                            if let Some(archived) = change.archived {
                                row.archived = archived;
                            }
                            if let Some(tags) = change.tags {
                                row.tags = tags;
                            }
                        })?;
                    }
                    Ok(WorkspaceReply::Ack)
                })();
                if result.is_ok() {
                    self.db.execute_batch("COMMIT").map_err(err)?;
                } else {
                    let _ = self.db.execute_batch("ROLLBACK");
                }
                result
            }
            WorkspaceCommand::Delete { id } => {
                self.ensure_idle(&id)?;
                self.db
                    .execute("DELETE FROM conversations WHERE id=?1", [&id.0])
                    .map_err(err)?;
                // The single cache entry can contain the deleted conversation.
                // Drop the allocation as well as the decoded context.
                *self.template_cache.get_mut() = TemplateCache::default();
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::History { id, before, limit } => {
                let messages = self.history(&id, before, limit.clamp(2, 100) / 2 * 2)?;
                let first = messages.first().map(|m| m.sequence);
                let next_before = if let Some(first) = first {
                    let older:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE conversation_id=?1 AND sequence<?2)",params![id.0,to_i64(first)?],|r|r.get(0)).map_err(err)?;
                    older.then_some(first)
                } else {
                    None
                };
                Ok(WorkspaceReply::Messages {
                    messages,
                    next_before,
                })
            }
            WorkspaceCommand::SetReadPosition { id, view, position } => {
                check_text(&view, 64, "reader view")?;
                if view.is_empty()
                    || !position.is_finite()
                    || !(0.0..=1_000_000_000.0).contains(&position)
                {
                    return Err("Invalid conversation reading position".into());
                }
                self.db.execute("INSERT INTO read_positions(conversation_id,view,position,updated_at_ms) VALUES(?1,?2,?3,?4) ON CONFLICT(conversation_id,view) DO UPDATE SET position=excluded.position,updated_at_ms=excluded.updated_at_ms",params![id.0,view,position,now_ms() as i64]).map_err(err)?;
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::BeginSubmission {
                id,
                expected_revision,
                draft_revision,
                text,
            } => self.begin(&id, expected_revision, draft_revision, &text, owner),
            WorkspaceCommand::CompleteSubmission { receipt, text } => {
                self.complete(&receipt, &text)
            }
            WorkspaceCommand::CancelSubmission {
                receipt,
                restore_draft,
            } => self.cancel(&receipt, restore_draft),
            WorkspaceCommand::SaveNativeDraft { .. }
            | WorkspaceCommand::SaveEvaDraft { .. }
            | WorkspaceCommand::StartNative { .. }
            | WorkspaceCommand::DeleteCliSession { .. }
            | WorkspaceCommand::InspectResult { .. }
            | WorkspaceCommand::InspectMission { .. }
            | WorkspaceCommand::NativeCatalog { .. }
            | WorkspaceCommand::InspectNative { .. }
            | WorkspaceCommand::InspectNativeRepair { .. }
            | WorkspaceCommand::InspectNativeRepairReceipt { .. }
            | WorkspaceCommand::InspectNativeRepairResolution { .. }
            | WorkspaceCommand::ResolveNativeRepair { .. }
            | WorkspaceCommand::InspectEvaHandoff { .. }
            | WorkspaceCommand::InspectEvaHandoffByOperation { .. }
            | WorkspaceCommand::InspectEvaHandoffWithShellValidation { .. }
            | WorkspaceCommand::InspectEvaHandoffWithValidationFindings { .. }
            | WorkspaceCommand::InspectEvaHandoffWithPreparedGoal { .. }
            | WorkspaceCommand::InspectEvaRepairApplications { .. }
            | WorkspaceCommand::AttachNative { .. }
            | WorkspaceCommand::ListRunningNative
            | WorkspaceCommand::AttachRunningNative { .. }
            | WorkspaceCommand::AttachProjectNative { .. }
            | WorkspaceCommand::ReadRunningNative { .. }
            | WorkspaceCommand::PromptRunningNative { .. }
            | WorkspaceCommand::DeclineRunningNative { .. }
            | WorkspaceCommand::DetachNative { .. }
            | WorkspaceCommand::DetachNativeView { .. }
            | WorkspaceCommand::ControlNative { .. }
            | WorkspaceCommand::Stop { .. }
            | WorkspaceCommand::Runtime { .. }
            | WorkspaceCommand::ListLiveTerminals
            | WorkspaceCommand::InspectProjectWorkingSet { .. }
            | WorkspaceCommand::InspectProjectDependencies { .. }
            | WorkspaceCommand::InspectProjectTerminal { .. }
            | WorkspaceCommand::StartApi { .. }
            | WorkspaceCommand::InspectApi { .. }
            | WorkspaceCommand::ResolveApi { .. }
            | WorkspaceCommand::AttachApi { .. }
            | WorkspaceCommand::DetachApi { .. }
            | WorkspaceCommand::CancelApi { .. } => {
                Err("Runtime operation must be handled by the session host".into())
            }
        }
    }

    /// A dead frontend cannot leave an API conversation permanently busy.
    /// PID reuse is distinguished using the kernel process start time; live
    /// owners are never replaced merely because a heartbeat is old.
    pub fn reap_abandoned_requests(&self) -> Result<(), String> {
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT id,active_nonce,owner_pid,owner_start FROM conversations
                 WHERE active_nonce IS NOT NULL",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<u32>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(err)?;
        let mut stale = Vec::new();
        for row in rows {
            let (id, nonce, pid, start) = row.map_err(err)?;
            if !pid
                .zip(start)
                .is_some_and(|(pid, start)| process_matches(pid, &start))
                && !super::ownership::lease_is_held(&self.paths.lease(&ConversationId(id.clone())))
            {
                stale.push((id, nonce));
            }
        }
        drop(stmt);
        for (id, nonce) in stale {
            self.db.execute("UPDATE conversations SET draft=CASE WHEN draft_revision=submitted_draft_revision AND (draft='' OR draft=submitted_text) THEN COALESCE(submitted_text,draft) ELSE draft END,draft_revision=draft_revision+CASE WHEN draft_revision=submitted_draft_revision AND (draft='' OR draft=submitted_text) THEN 1 ELSE 0 END,revision=revision+1,epoch=epoch+1,active_nonce=NULL,submitted_text=NULL,submitted_draft_revision=NULL,owner_pid=NULL,owner_start=NULL WHERE id=?1 AND active_nonce=?2",params![id,nonce]).map_err(err)?;
        }
        Ok(())
    }

    fn ensure_idle(&self, id: &ConversationId) -> Result<(), String> {
        let active: Option<String> = self
            .db
            .prepare_cached("SELECT active_nonce FROM conversations WHERE id=?1")
            .map_err(err)?
            .query_row([&id.0], |r| r.get(0))
            .map_err(err)?;
        if active.is_some() {
            Err("Conversation has a request in flight".into())
        } else {
            Ok(())
        }
    }

    fn mutate_row(
        &self,
        id: &ConversationId,
        mutation: impl FnOnce(&mut WorkspaceRow),
    ) -> Result<(), String> {
        let mut row = self.row(id)?.ok_or("Conversation not found")?;
        mutation(&mut row);
        row.updated_at_ms = now_ms();
        self.db
            .execute(
                "UPDATE conversations SET row_json=?1,revision=revision+1 WHERE id=?2",
                params![serde_json::to_string(&row).map_err(err)?, id.0],
            )
            .map_err(err)?;
        Ok(())
    }

    fn import(&mut self, namespace: &str, json: &str) -> Result<WorkspaceReply, String> {
        check_text(namespace, 4096, "legacy namespace")?;
        if namespace.trim().is_empty() {
            return Err("Migration needs an application and state-file namespace".into());
        }
        let snapshot = ConversationSnapshot::from_json(json).map_err(err)?;
        let tx = self.db.transaction().map_err(err)?;
        let mut mappings = Vec::new();
        for chat in snapshot.chats() {
            // A restored window may have a new persistence filename. Shared
            // numeric IDs survive that move and must never be re-imported.
            if chat.id() >= SHARED_CHAT_ID_BASE {
                let existing: Option<(String, String)> = tx
                    .query_row(
                        "SELECT id,row_json FROM conversations WHERE numeric_id=?1",
                        [to_i64(chat.id() - SHARED_CHAT_ID_BASE)?],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(err)?;
                if let Some((id, json)) = existing {
                    let row: WorkspaceRow = serde_json::from_str(&json).map_err(err)?;
                    if row.kind == ConversationKind::Api {
                        mappings.push(LegacyChatMapping {
                            legacy_id: chat.id(),
                            id: ConversationId(id),
                        });
                    }
                }
                continue;
            }
            let existing:Option<String>=tx.query_row("SELECT conversation_id FROM legacy_imports WHERE namespace=?1 AND legacy_id=?2",params![namespace,to_i64(chat.id())?],|r|r.get(0)).optional().map_err(err)?;
            let id = if let Some(id) = existing {
                ConversationId(id)
            } else {
                let id = ConversationId(format!("jterm:api:{}", uuid::Uuid::new_v4()));
                let mut row = api_row(id.clone(), chat.title());
                row.archived = chat.archived();
                row.preview = last_preview(chat.turns());
                row.cwd = chat
                    .block_context()
                    .and_then(|c| c.cwd.clone())
                    .unwrap_or_default();
                let one =
                    ConversationSnapshot::chat_json(chat.clone()).ok_or("Invalid legacy chat")?;
                tx.execute("INSERT INTO conversations(id,row_json,draft,template,history_truncated) VALUES(?1,?2,?3,?4,?5)",params![id.0,serde_json::to_string(&row).map_err(err)?,chat.draft(),one,chat.history_truncated()]).map_err(err)?;
                append_turns(&tx, &id, chat.turns())?;
                tx.execute("INSERT INTO legacy_imports(namespace,legacy_id,conversation_id) VALUES(?1,?2,?3)",params![namespace,to_i64(chat.id())?,id.0]).map_err(err)?;
                id
            };
            mappings.push(LegacyChatMapping {
                legacy_id: chat.id(),
                id,
            });
        }
        tx.commit().map_err(err)?;
        Ok(WorkspaceReply::Imported { mappings })
    }

    pub fn load(&self, id: &ConversationId) -> Result<StoredChat, String> {
        self.load_validated(id, None)
    }

    fn with_chat_window<I, T>(
        &self,
        id: &ConversationId,
        validated: Option<(&str, &ConversationSnapshot)>,
        item: impl Fn(u64, &str, &str) -> I,
        use_window: impl FnOnce(ChatWindow<'_, I>) -> Result<T, String>,
    ) -> Result<T, String> {
        // Read the draft, submission identity and live job together. Decode
        // JSON directly from SQLite while the statement owns the row.
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT c.numeric_id, c.row_json, c.revision, c.draft_revision, c.epoch,
                        c.draft, c.template, c.history_truncated, c.submitted_text,
                        c.submitted_draft_revision,
                        (SELECT snapshot FROM api_jobs j WHERE j.id = c.id)
                 FROM conversations c WHERE c.id = ?1",
            )
            .map_err(err)?;
        let mut records = stmt.query([&id.0]).map_err(err)?;
        let record = records
            .next()
            .map_err(err)?
            .ok_or_else(|| err(rusqlite::Error::QueryReturnedNoRows))?;
        let text = |index: usize| chat_text(record.get_ref(index).map_err(err)?).map_err(err);
        let row: WorkspaceRow = serde_json::from_str(text(1)?).map_err(err)?;
        if row.id != *id {
            return Err("Catalog row belongs to another workspace conversation".into());
        }
        if row.kind != ConversationKind::Api {
            return Err(
                "CLI history remains in its provider; open the terminal to continue".into(),
            );
        }
        let turns = self.history_items(id, None, 100, item)?;
        // Only SQLite TEXT can match a previously validated UTF-8 string.
        // Compare every byte: even the same revision can contain a different
        // template after a trigger. Other values retain the usual errors.
        use rusqlite::types::ValueRef;
        let template = record.get_ref(6).map_err(err)?;
        let previous;
        let mut cache;
        let context = match (validated, template) {
            (Some((json, snapshot)), ValueRef::Text(bytes)) if bytes == json.as_bytes() => {
                snapshot.block_context()
            }
            (_, ValueRef::Text([])) => None,
            // Keep one entry for repeated large restores and draft updates.
            // The separate context already has a 512 KiB validation limit.
            (_, ValueRef::Text(bytes)) if (8 * 1024..=1024 * 1024).contains(&bytes.len()) => {
                cache = self.template_cache.borrow_mut();
                if cache.json.as_bytes() != bytes {
                    let json = chat_text(template).map_err(err)?;
                    cache.context = ConversationSnapshot::from_json(json)
                        .map_err(err)?
                        .block_context()
                        .cloned();
                    // Reuse storage across edits without geometric growth.
                    cache.json.clear();
                    cache.json.reserve_exact(json.len());
                    cache.json.push_str(json);
                }
                cache.context.as_ref()
            }
            _ => {
                previous = ConversationSnapshot::from_json(chat_text(template).map_err(err)?)
                    .map_err(err)?;
                previous.block_context()
            }
        };
        let numeric = SHARED_CHAT_ID_BASE + record.get::<_, u64>(0).map_err(err)?;
        let epoch: u64 = record.get(4).map_err(err)?;
        let draft_revision: u64 = record.get(3).map_err(err)?;
        let draft = text(5)?;
        let truncated: bool = record.get(7).map_err(err)?;
        let submitted = record
            .get_ref(8)
            .map_err(err)?
            .as_str_or_null()
            .map_err(err)?;
        let submitted_revision: Option<u64> = record.get(9).map_err(err)?;
        let api_job = record
            .get_ref(10)
            .map_err(err)?
            .as_str_or_null()
            .map_err(err)?
            .map(serde_json::from_str::<super::api::ApiSnapshot>)
            .transpose()
            .map_err(err)?;
        let pending_draft = api_job
            .as_ref()
            .is_some_and(|job| job.state.is_live() && job.epoch == epoch)
            && submitted_revision == Some(draft_revision)
            && submitted == Some(draft);
        // Hide only the acknowledged, unchanged submitted draft in the view.
        // The database retains it until completion/cleanup; later edits have
        // their own revision and remain visible even if their text is equal.
        let view_draft = if pending_draft { "" } else { draft };
        let read_position = self
            .db
            .prepare_cached(
                "SELECT view,position,updated_at_ms FROM read_positions
                 WHERE conversation_id=?1 ORDER BY updated_at_ms DESC LIMIT 1",
            )
            .map_err(err)?
            .query_row([&id.0], |r| {
                Ok(ReadPosition {
                    view: r.get(0)?,
                    position: r.get(1)?,
                    updated_at_ms: r.get::<_, i64>(2)? as u64,
                })
            })
            .optional()
            .map_err(err)?;
        use_window(ChatWindow {
            row,
            revision: record.get(2).map_err(err)?,
            numeric,
            turns,
            draft: view_draft,
            context,
            truncated,
            draft_revision,
            epoch,
            api_job,
            read_position,
        })
    }

    fn load_validated(
        &self,
        id: &ConversationId,
        validated: Option<(&str, &ConversationSnapshot)>,
    ) -> Result<StoredChat, String> {
        self.with_chat_window(id, validated, history_turn, |window| {
            let chat = ChatSnapshot::from_history(
                window.numeric,
                &window.row.title,
                window.row.archived,
                std::borrow::Cow::Owned(window.turns),
                window.context,
                window.draft,
            )
            .with_history_truncated(window.truncated);
            // Count only far enough to detect one more message than the final
            // window represents. The conversation/sequence index covers this
            // probe even when byte limits or incomplete pairs shorten the page.
            let has_older = chat.history_truncated()
                || self
                    .db
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM messages WHERE conversation_id=?1
                                   LIMIT 1 OFFSET ?2)",
                    )
                    .map_err(err)?
                    .query_row(params![id.0, chat.turns().len()], |r| r.get::<_, bool>(0))
                    .map_err(err)?;
            let snapshot_json =
                ConversationSnapshot::chat_json(chat).ok_or("Invalid stored conversation")?;
            Ok(StoredChat {
                background_api_supported: true,
                api_job: window.api_job.map(Box::new),
                row: window.row,
                revision: window.revision,
                draft_revision: window.draft_revision,
                epoch: window.epoch,
                snapshot_json,
                has_older,
                read_position: window.read_position,
            })
        })
    }

    fn history(
        &self,
        id: &ConversationId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>, String> {
        self.history_items(id, before, limit, |sequence, role, text| StoredMessage {
            sequence,
            role: role.to_owned(),
            text: text.to_owned(),
        })
    }

    // Project the same newest complete pairs into either paged messages or
    // chat turns. The latter never need an owned role or a sequence number.
    fn history_items<T>(
        &self,
        id: &ConversationId,
        before: Option<u64>,
        limit: usize,
        item: impl Fn(u64, &str, &str) -> T,
    ) -> Result<Vec<T>, String> {
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT sequence,role,body FROM messages
                 WHERE conversation_id=?1 AND sequence<?2 ORDER BY sequence DESC LIMIT ?3",
            )
            .map_err(err)?;
        let mut records = stmt
            .query(params![
                id.0,
                before.map(to_i64).transpose()?.unwrap_or(i64::MAX),
                limit.min(100) as i64
            ])
            .map_err(err)?;
        const WINDOW_BYTES: usize = 1024 * 1024;
        enum Answer<T> {
            Fits(T, usize),
            TooLarge,
        }
        let mut messages = Vec::new();
        let mut bytes = 0;
        let mut assistant = None;
        while let Some(record) = records.next().map_err(err)? {
            let sequence = record.get::<_, i64>(0).map_err(err)? as u64;
            // Borrow valid text until the next step. Use the typed read on
            // malformed columns to preserve SQLite's column-specific errors.
            let text = |i: usize| {
                chat_text(record.get_ref(i)?)
                    .map(std::borrow::Cow::Borrowed)
                    .or_else(|_| record.get::<_, String>(i).map(std::borrow::Cow::Owned))
            };
            let role = text(1).map_err(err)?;
            let body = text(2).map_err(err)?;
            if role == "assistant" {
                // An oversized answer may be unpaired or replaced by another
                // answer. Defer stopping until its user arrives, without
                // copying text that cannot fit. Always keep the first pair.
                assistant = Some(
                    if !messages.is_empty() && bytes + body.len() > WINDOW_BYTES {
                        Answer::TooLarge
                    } else {
                        Answer::Fits(item(sequence, &role, &body), body.len())
                    },
                );
                continue;
            }
            let (answer, len) = match assistant.take() {
                None => continue,
                Some(Answer::TooLarge) => break,
                Some(Answer::Fits(answer, len)) => (answer, len),
            };
            let pair_bytes = body.len() + len;
            if !messages.is_empty() && bytes + pair_bytes > WINDOW_BYTES {
                break;
            }
            bytes += pair_bytes;
            messages.push(answer);
            messages.push(item(sequence, &role, &body));
        }
        messages.reverse();
        Ok(messages)
    }

    fn set_draft(
        &self,
        id: &ConversationId,
        expected: u64,
        text: &str,
    ) -> Result<WorkspaceReply, String> {
        check_text(text, MAX_DRAFT, "draft")?;
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let changed = tx
            .prepare_cached(
                "UPDATE conversations SET draft=?1, draft_revision=draft_revision+1,
                        revision=revision+1 WHERE id=?2 AND draft_revision=?3",
            )
            .map_err(err)?
            .execute(params![text, id.0, to_i64(expected)?])
            .map_err(err)?;
        if changed != 1 {
            return Err(
                "Draft revision conflict: reload before saving; your local draft is unchanged"
                    .into(),
            );
        }
        self.commit_chat(tx, id, None)
    }

    // The reply must be restorable before publishing a new revision.
    // Dropping the transaction on failure also rolls back search triggers.
    fn commit_chat(
        &self,
        tx: rusqlite::Transaction<'_>,
        id: &ConversationId,
        validated: Option<(&str, &ConversationSnapshot)>,
    ) -> Result<WorkspaceReply, String> {
        let chat = self.load_validated(id, validated)?;
        tx.commit().map_err(err)?;
        Ok(WorkspaceReply::Chat { chat })
    }

    fn save(
        &mut self,
        id: &ConversationId,
        expected: u64,
        json: &str,
    ) -> Result<WorkspaceReply, String> {
        let incoming = ConversationSnapshot::from_json(json).map_err(err)?;
        if incoming.chats().len() != 1 {
            return Err("SaveChat requires exactly one conversation".into());
        }
        let chat = &incoming.chats()[0];
        let validated = Some((json, &incoming));
        // Validate the existing row and template before any write. Only the
        // post-write window needs a display snapshot and older-page probe.
        let (mut row, revision, expected_numeric, old_turns) =
            self.with_chat_window(id, validated, history_turn, |window| {
                Ok((window.row, window.revision, window.numeric, window.turns))
            })?;
        if chat.id() != expected_numeric {
            return Err("SaveChat snapshot belongs to a different conversation".into());
        }
        if revision != expected {
            return Err("Conversation revision conflict: reload before saving; local changes were not overwritten".into());
        }
        self.ensure_idle(id)?;
        let overlap = overlap_pairs(&old_turns, chat.turns())?;
        drop(old_turns);
        row.title = chat.title().into();
        row.archived = chat.archived();
        row.preview = last_preview(chat.turns());
        row.updated_at_ms = now_ms();
        row.cwd = chat
            .block_context()
            .and_then(|c| c.cwd.clone())
            .unwrap_or_default();
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let updated = tx
            .prepare_cached(
                "UPDATE conversations SET row_json=?1, revision=revision+1,
                        draft_revision=draft_revision+CASE WHEN draft<>?2 THEN 1 ELSE 0 END,
                        draft=?2, template=?3, history_truncated=history_truncated OR ?4
                 WHERE id=?5 AND revision=?6 AND active_nonce IS NULL",
            )
            .map_err(err)?
            .execute(params![
                serde_json::to_string(&row).map_err(err)?,
                chat.draft(),
                json,
                chat.history_truncated(),
                id.0,
                to_i64(expected)?
            ])
            .map_err(err)?;
        if updated != 1 {
            return Err("Conversation revision changed during save".into());
        }
        append_turns(&tx, id, &chat.turns()[overlap..])?;
        self.commit_chat(tx, id, validated)
    }

    fn begin(
        &mut self,
        id: &ConversationId,
        revision: u64,
        draft_revision: u64,
        text: &str,
        owner: (u32, String),
    ) -> Result<WorkspaceReply, String> {
        check_text(text, MAX_DRAFT, "message")?;
        if text.trim().is_empty() {
            return Err("Message cannot be empty".into());
        }
        // Admission must validate the same rows and stop at the same pair
        // as a load. Project to unit so it never copies the message bodies.
        let (mut row, epoch) = self.with_chat_window(
            id,
            None,
            |_, _, _| (),
            |window| {
                if window.row.archived {
                    return Err("Unarchive this conversation before sending".into());
                }
                if window.revision != revision || window.draft_revision != draft_revision {
                    return Err(
                        "Submission revision conflict: the exact draft has not been acknowledged"
                            .into(),
                    );
                }
                Ok((window.row, window.epoch))
            },
        )?;
        let nonce = uuid::Uuid::new_v4().to_string();
        if !process_matches(owner.0, &owner.1) {
            return Err("Submitting frontend exited before the request was accepted".into());
        }
        if row.title == crate::ai::DEFAULT_CHAT_TITLE {
            row.title = ChatSnapshot::from_completed_history(1, text, false, &[], None, "")
                .title()
                .chars()
                .take(52)
                .collect();
        }
        row.updated_at_ms = now_ms();
        let changed=self.db.execute("UPDATE conversations SET epoch=epoch+1,revision=revision+1,active_nonce=?1,submitted_text=?2,submitted_draft_revision=?3,owner_pid=?6,owner_start=?7,row_json=?8 WHERE id=?4 AND revision=?5 AND draft_revision=?3 AND active_nonce IS NULL",params![nonce,text,to_i64(draft_revision)?,id.0,to_i64(revision)?,owner.0,owner.1,serde_json::to_string(&row).map_err(err)?]).map_err(err)?;
        if changed != 1 {
            return Err("Conversation already has a request in flight".into());
        }
        Ok(WorkspaceReply::Submission {
            receipt: SubmissionReceipt {
                id: id.clone(),
                epoch: epoch + 1,
                nonce,
                draft_revision,
            },
        })
    }

    fn complete(
        &mut self,
        receipt: &SubmissionReceipt,
        text: &str,
    ) -> Result<WorkspaceReply, String> {
        let tx = self.db.transaction().map_err(err)?;
        complete_receipt(&tx, receipt, text)?;
        tx.commit().map_err(err)?;
        Ok(WorkspaceReply::Chat {
            chat: self.load(&receipt.id)?,
        })
    }
    fn cancel(
        &mut self,
        receipt: &SubmissionReceipt,
        restore: bool,
    ) -> Result<WorkspaceReply, String> {
        cancel_receipt(&self.db, receipt, restore)?;
        Ok(WorkspaceReply::Chat {
            chat: self.load(&receipt.id)?,
        })
    }
}

fn complete_receipt(
    db: &Connection,
    receipt: &SubmissionReceipt,
    text: &str,
) -> Result<(), String> {
    check_text(text, MAX_MESSAGE, "assistant message")?;
    let user:Option<String>=db.query_row("SELECT submitted_text FROM conversations WHERE id=?1 AND epoch=?2 AND active_nonce=?3 AND submitted_draft_revision=?4",params![receipt.id.0,to_i64(receipt.epoch)?,receipt.nonce,to_i64(receipt.draft_revision)?],|r|r.get(0)).optional().map_err(err)?.flatten();
    let user = user.ok_or("Stale submission receipt: reply discarded")?;
    append_turns(
        db,
        &receipt.id,
        &[
            Turn {
                role: Role::User,
                text: user,
            },
            Turn {
                role: Role::Assistant,
                text: text.into(),
            },
        ],
    )?;
    let row_json: String = db
        .query_row(
            "SELECT row_json FROM conversations WHERE id=?1",
            [&receipt.id.0],
            |r| r.get(0),
        )
        .map_err(err)?;
    let mut row: WorkspaceRow = serde_json::from_str(&row_json).map_err(err)?;
    row.preview = preview(text);
    row.updated_at_ms = now_ms();
    db.execute("UPDATE conversations SET row_json=?1,revision=revision+1,draft=CASE WHEN draft_revision=?2 AND draft=submitted_text THEN '' ELSE draft END,draft_revision=draft_revision+CASE WHEN draft_revision=?2 AND draft=submitted_text THEN 1 ELSE 0 END,active_nonce=NULL,submitted_text=NULL,submitted_draft_revision=NULL,owner_pid=NULL,owner_start=NULL WHERE id=?3 AND epoch=?4 AND active_nonce=?5 AND submitted_draft_revision=?2",params![serde_json::to_string(&row).map_err(err)?,to_i64(receipt.draft_revision)?,receipt.id.0,to_i64(receipt.epoch)?,receipt.nonce]).map_err(err)?;
    Ok(())
}
fn cancel_receipt(
    db: &Connection,
    receipt: &SubmissionReceipt,
    restore: bool,
) -> Result<(), String> {
    let changed=db.execute("UPDATE conversations SET draft=CASE WHEN ?1 AND draft_revision=?2 AND (draft='' OR draft=submitted_text) THEN submitted_text ELSE draft END,draft_revision=draft_revision+CASE WHEN ?1 AND draft_revision=?2 AND (draft='' OR draft=submitted_text) THEN 1 ELSE 0 END,revision=revision+1,epoch=epoch+1,active_nonce=NULL,submitted_text=NULL,submitted_draft_revision=NULL,owner_pid=NULL,owner_start=NULL WHERE id=?3 AND epoch=?4 AND active_nonce=?5 AND submitted_draft_revision=?2",params![restore,to_i64(receipt.draft_revision)?,receipt.id.0,to_i64(receipt.epoch)?,receipt.nonce]).map_err(err)?;
    if changed != 1 {
        return Err("Stale submission receipt: cancellation ignored".into());
    }
    Ok(())
}

fn api_row(id: ConversationId, title: &str) -> WorkspaceRow {
    WorkspaceRow {
        id,
        kind: ConversationKind::Api,
        title: if title.trim().is_empty() {
            "New chat".into()
        } else {
            title.trim().into()
        },
        provider: "API".into(),
        cwd: String::new(),
        preview: String::new(),
        updated_at_ms: now_ms(),
        archived: false,
        pinned: false,
        tags: Vec::new(),
        runtime: RuntimeState::Idle,
        facts: super::WorkspaceFacts {
            capabilities: super::WorkspaceCapabilities::api(),
            ..Default::default()
        },
    }
}
fn append_turns(db: &Connection, id: &ConversationId, turns: &[Turn]) -> Result<(), String> {
    for turn in turns {
        check_text(&turn.text, MAX_MESSAGE, "message")?;
        db.execute(
            "INSERT INTO messages(conversation_id,role,body) VALUES(?1,?2,?3)",
            params![
                id.0,
                if turn.role == Role::User {
                    "user"
                } else {
                    "assistant"
                },
                turn.text
            ],
        )
        .map_err(err)?;
        search::index_api_message(db, id, db.last_insert_rowid(), &turn.text)?;
    }
    Ok(())
}
fn overlap_pairs(old: &[Turn], new: &[Turn]) -> Result<usize, String> {
    if old.is_empty() {
        return Ok(0);
    }
    if new.is_empty() {
        return Err("Saving an empty active window cannot erase durable history".into());
    }
    for count in (2..=old.len().min(new.len())).rev().filter(|n| n % 2 == 0) {
        if old[old.len() - count..] == new[..count] {
            return Ok(count);
        }
    }
    Err("History conflict: active window does not overlap durable history; reload before continuing".into())
}
fn check_text(text: &str, limit: usize, label: &str) -> Result<(), String> {
    if text.len() > limit || text.contains('\0') {
        Err(format!("Invalid or oversized {label}"))
    } else {
        Ok(())
    }
}
fn to_i64(n: u64) -> Result<i64, String> {
    i64::try_from(n).map_err(|_| "Revision/ID exceeds the supported range".into())
}
fn preview(text: &str) -> String {
    crate::redact::redact_secrets(text)
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(160)
        .collect::<String>()
        .replace('\n', " ")
}
fn last_preview(turns: &[Turn]) -> String {
    turns.last().map(|t| preview(&t.text)).unwrap_or_default()
}
fn validate_tags(tags: &[String]) -> Result<(), String> {
    if tags.len() > 16 {
        return Err("A conversation supports at most 16 tags".into());
    }
    for tag in tags {
        check_text(tag, 64, "tag")?;
        if tag.trim().is_empty() || tag.chars().any(char::is_control) {
            return Err("Tags must contain visible text".into());
        }
    }
    Ok(())
}
fn validate_index_row(row: &WorkspaceRow) -> Result<(), String> {
    let valid_kind = match row.kind {
        ConversationKind::Cli => {
            row.id.0.starts_with("jterm:cli:v1:")
                && matches!(row.provider.as_str(), "Codex" | "Claude")
        }
        ConversationKind::Task => {
            row.id.0.starts_with("jterm:task:v1:")
                && !row.provider.is_empty()
                && row.provider.len() <= 64
        }
        ConversationKind::Api => false,
    };
    if !valid_kind || row.id.0.len() > 32768 {
        return Err("Invalid source-qualified session/task index row".into());
    }
    check_text(&row.title, 512, "session title")?;
    check_text(&row.cwd, 8192, "project path")?;
    check_text(&row.preview, 4096, "session preview")?;
    validate_tags(&row.tags)
}
fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_workspace_schemas_without_modifying_the_database() {
        let version_table = "CREATE TABLE schema_version(version INTEGER NOT NULL);";
        for (schema, reason) in [
            (
                format!("{version_table} INSERT INTO schema_version VALUES(8)"),
                "database version 8",
            ),
            (
                format!("{version_table} INSERT INTO schema_version VALUES(1),(6)"),
                "Ambiguous",
            ),
            (version_table.to_string(), "Missing"),
            (String::new(), "Missing"),
        ] {
            let paths =
                Paths::at(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string())).unwrap();
            let path = paths.state.join("workspace.sqlite3");
            let db = Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE retained(data); INSERT INTO retained VALUES('keep');")
                .unwrap();
            db.execute_batch(&schema).unwrap();
            drop(db);
            let before = std::fs::read(&path).unwrap();
            let error = Store::open(&paths).err().unwrap();
            assert!(error.contains(reason), "{error}");
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(!paths.state.join("workspace.sqlite3-wal").exists());
            std::fs::remove_dir_all(paths.state).unwrap();
        }
    }

    #[test]
    fn reads_the_schema_from_uncheckpointed_wal_frames() {
        let paths = Paths::at(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string())).unwrap();
        let path = paths.state.join("workspace.sqlite3");
        let wal = paths.state.join("workspace.sqlite3-wal");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE schema_version(version INTEGER NOT NULL); INSERT INTO schema_version VALUES(6);
            PRAGMA wal_checkpoint(TRUNCATE); UPDATE schema_version SET version=8;").unwrap();
        let before = (std::fs::read(&path).unwrap(), std::fs::read(&wal).unwrap());
        assert!(!before.1.is_empty());
        let error = Store::open(&paths).err().unwrap();
        assert!(error.contains("database version 8"), "{error}");
        assert_eq!(
            (std::fs::read(&path).unwrap(), std::fs::read(&wal).unwrap()),
            before
        );
        drop(db);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn resumes_first_initialization_after_creating_the_version_table() {
        let paths = Paths::at(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string())).unwrap();
        let db = Connection::open(paths.state.join("workspace.sqlite3")).unwrap();
        db.execute_batch("CREATE TABLE schema_version(version INTEGER NOT NULL)")
            .unwrap();
        drop(db);
        let mut store = Store::open(&paths).unwrap();
        create(&mut store);
        assert_eq!(
            store
                .db
                .query_row("SELECT version FROM schema_version", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            6
        );
        drop(store);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn reopening_indexes_existing_pins_without_locking_out_malformed_legacy_rows() {
        let (mut s, paths) = store();
        s.db.execute_batch(
            "DROP INDEX conversations_pinned;
             INSERT INTO conversations(id,row_json) VALUES('broken','{');",
        )
        .unwrap();
        let pinned = create(&mut s).row.id;
        s.command(WorkspaceCommand::Pin {
            id: pinned.clone(),
            pinned: true,
        })
        .unwrap();
        let recent = create(&mut s).row.id;
        drop(s);

        let s = Store::open(&paths).unwrap();
        assert!(s
            .db
            .prepare(
                "SELECT 1 FROM sqlite_schema WHERE type='index' AND name='conversations_pinned'"
            )
            .unwrap()
            .exists([])
            .unwrap());
        // Refresh still reports corruption. A page of valid rows stays usable.
        assert!(s.rows().is_err());
        let WorkspaceReply::CatalogPage { rows, total, .. } = s.catalog_page(None, 1).unwrap()
        else {
            panic!("page")
        };
        assert_eq!(total, 3);
        assert_eq!(rows[0].id, recent);
        s.db.execute("DELETE FROM conversations WHERE id='broken'", [])
            .unwrap();
        assert_eq!(s.rows().unwrap()[0].id, pinned);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn bundled_sqlite_is_patched_and_preserves_unsigned_row_decoding() {
        // RUSTSEC-2026-0459 is fixed by SQLite 3.54.0. Check the linked
        // runtime, not just Cargo's selected wrapper version.
        assert!(rusqlite::version_number() >= 3_054_000);
        let db = Connection::open_in_memory().unwrap();
        let max: u64 = db
            .query_row("SELECT 9223372036854775807", [], |row| row.get(0))
            .unwrap();
        assert_eq!(max, i64::MAX as u64);
        assert!(db
            .query_row("SELECT -1", [], |row| row.get::<_, u64>(0))
            .is_err());
    }

    fn store() -> (Store, Paths) {
        let p =
            Paths::at(std::env::temp_dir().join(format!("jterm-store-{}", uuid::Uuid::new_v4())))
                .unwrap();
        (Store::open(&p).unwrap(), p)
    }
    fn create(s: &mut Store) -> StoredChat {
        match s
            .command(WorkspaceCommand::CreateChat {
                title: "Test".into(),
            })
            .unwrap()
        {
            WorkspaceReply::Chat { chat } => chat,
            _ => panic!(),
        }
    }
    fn receipt(s: &mut Store, c: &StoredChat) -> SubmissionReceipt {
        match s
            .command(WorkspaceCommand::BeginSubmission {
                id: c.row.id.clone(),
                expected_revision: c.revision,
                draft_revision: c.draft_revision,
                text: "question".into(),
            })
            .unwrap()
        {
            WorkspaceReply::Submission { receipt } => receipt,
            _ => panic!(),
        }
    }
    #[test]
    fn exact_receipt_rejects_cancelled_epoch_and_preserves_newer_draft() {
        let (mut s, p) = store();
        let c = create(&mut s);
        let r = receipt(&mut s, &c);
        s.command(WorkspaceCommand::SetDraft {
            id: c.row.id.clone(),
            expected_revision: 0,
            text: "next question".into(),
        })
        .unwrap();
        s.command(WorkspaceCommand::CompleteSubmission {
            receipt: r.clone(),
            text: "answer".into(),
        })
        .unwrap();
        assert!(s
            .command(WorkspaceCommand::CompleteSubmission {
                receipt: r,
                text: "late duplicate".into()
            })
            .is_err());
        let c = s.load(&c.row.id).unwrap();
        let snap = ConversationSnapshot::from_json(&c.snapshot_json).unwrap();
        assert_eq!(snap.active_chat().unwrap().draft(), "next question");
        assert_eq!(snap.turns().len(), 2);
        let r = receipt(&mut s, &c);
        s.command(WorkspaceCommand::CancelSubmission {
            receipt: r.clone(),
            restore_draft: true,
        })
        .unwrap();
        assert!(s
            .command(WorkspaceCommand::CompleteSubmission {
                receipt: r,
                text: "late".into()
            })
            .is_err());
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    fn legacy_ids_are_namespaced_and_import_is_idempotent() {
        if super::super::isolated_lease_test(
            "agent_workspace::store::tests::legacy_ids_are_namespaced_and_import_is_idempotent",
        ) {
            return;
        }
        let (mut s, p) = store();
        let snapshot = ConversationSnapshot::from_completed_history(
            &[
                Turn {
                    role: Role::User,
                    text: "q".into(),
                },
                Turn {
                    role: Role::Assistant,
                    text: "a".into(),
                },
            ],
            None,
        )
        .unwrap();
        let json = snapshot.to_json().unwrap();
        for namespace in ["anvil/state", "anvil/state", "forge/state"] {
            s.import(namespace, &json).unwrap();
        }
        assert_eq!(s.rows().unwrap().len(), 2);
        drop(s);
        let s = Store::open(&p).unwrap();
        assert_eq!(s.rows().unwrap().len(), 2);
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    fn durable_history_exceeds_active_window_and_pages() {
        let (mut s, p) = store();
        let mut c = create(&mut s);
        for i in 0..65 {
            let r = receipt(&mut s, &c);
            s.command(WorkspaceCommand::CompleteSubmission {
                receipt: r,
                text: format!("answer {i}"),
            })
            .unwrap();
            c = s.load(&c.row.id).unwrap();
            assert_eq!(c.has_older, i >= 50);
        }
        assert!(c.has_older);
        assert_eq!(
            ConversationSnapshot::from_json(&c.snapshot_json)
                .unwrap()
                .turns()
                .len(),
            100
        );
        let recent = s.history(&c.row.id, None, 100).unwrap();
        let older = s.history(&c.row.id, Some(recent[0].sequence), 100).unwrap();
        assert_eq!(older.len(), 30);
        let first = recent[0].sequence;
        let json = c.snapshot_json.clone();
        s.save(&c.row.id, c.revision, &json).unwrap();
        assert_eq!(s.history(&c.row.id, None, 100).unwrap()[0].sequence, first);
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    #[ignore = "SQLite chat window load, save and draft benchmark with up to 100,000 messages"]
    fn chat_window_benchmark() {
        use std::time::Instant;
        let (mut s, paths) = store();
        for (count, width, body, escaped_tail, suffix) in [
            (2, 32, None, 0, ""),
            (100, 32, None, 0, ""),
            (100, 8192, None, 0, ""),
            (100, 8192, None, 1, "\n"),
            (100, 8192, None, 11, "\n"),
            (100, 8192, None, 12, "\n"),
            (100, 8192, None, 100, "\n"),
            (100, 8192, None, 100, "\r\n"),
            // Tabs still leave entire messages in the Serde envelope.
            // Eleven fit the one-eighth rule, a twelfth triggers fallback.
            (100, 8192, None, 11, "\t"),
            (100, 8192, None, 12, "\t"),
            (100, 8190, Some("中".repeat(2730)), 0, ""),
            (2048, 32, None, 0, ""),
            (10_000, 32, None, 0, ""),
            (100_000, 32, None, 0, ""),
        ] {
            let id = create(&mut s).row.id;
            // Include the real indexes and triggers, but time only the
            // steady-state window reads and saves after one warm-up.
            s.db.execute(
                "WITH RECURSIVE n(i) AS (
                     VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?2
                 )
                 INSERT INTO messages(conversation_id,role,body)
                 SELECT ?1,CASE i%2 WHEN 1 THEN 'user' ELSE 'assistant' END,
                        CASE WHEN i > ?2 - ?5 THEN substr(printf('%0*d',?3,i),1,?3-length(?6)) || ?6
                             ELSE coalesce(?4,printf('%0*d',?3,i)) END FROM n ORDER BY i",
                params![id.0, count, width, body, escaped_tail, suffix],
            )
            .unwrap();
            let initial = s.load(&id).unwrap();
            assert_eq!(initial.has_older, count > 100);
            let snapshot = ConversationSnapshot::from_json(&initial.snapshot_json).unwrap();
            assert_eq!(snapshot.turns().len(), count.min(100) as usize);
            for (offset, turn) in snapshot.turns().iter().rev().enumerate() {
                let index = count as usize - offset;
                let mut expected = body.clone().unwrap_or_else(|| format!("{index:0width$}"));
                if offset < escaped_tail {
                    expected.truncate(width - suffix.len());
                    expected.push_str(suffix);
                }
                assert_eq!(turn.text, expected);
            }
            let mut loads = Vec::new();
            let mut saves = Vec::new();
            for round in 0..=15 {
                let start = Instant::now();
                let current = s.load(&id).unwrap();
                let load = start.elapsed();
                let start = Instant::now();
                let reply = s
                    .save(&id, current.revision, &current.snapshot_json)
                    .unwrap();
                let save = start.elapsed();
                let WorkspaceReply::Chat { chat } = reply else {
                    panic!("expected the saved chat");
                };
                assert_eq!(chat.snapshot_json, initial.snapshot_json);
                assert_eq!(chat.has_older, initial.has_older);
                assert_eq!(chat.revision, current.revision + 1);
                if round != 0 {
                    loads.push(load);
                    saves.push(save);
                }
            }
            loads.sort_unstable();
            saves.sort_unstable();
            let mut drafts = Vec::new();
            for round in 0..=15 {
                let text = if round % 2 == 0 {
                    "新草稿"
                } else {
                    "new draft"
                };
                let start = Instant::now();
                let reply = s.set_draft(&id, round, text).unwrap();
                let draft = start.elapsed();
                let WorkspaceReply::Chat { chat } = reply else {
                    panic!("expected the updated draft");
                };
                let edited = ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
                assert_eq!(edited.active_chat().unwrap().draft(), text);
                assert_eq!(edited.turns(), snapshot.turns());
                assert_eq!(chat.draft_revision, round + 1);
                if round != 0 {
                    drafts.push(draft);
                }
            }
            drafts.sort_unstable();
            println!(
                "messages={count} bytes_each={width} escaped_tail={escaped_tail} suffix={suffix:?} load={:?} save={:?} draft={:?}",
                loads[7], saves[7], drafts[7]
            );
        }
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn chat_text_preserves_sqlite_type_and_utf8_errors_at_chunk_boundaries() {
        use rusqlite::types::ValueRef;
        for len in [511, 512, 513, 1024, 8192] {
            let mut bytes = "中".repeat(len / 3).into_bytes();
            bytes.resize(len, b'x');
            for i in [0, 63, 64, len - 1] {
                let saved = bytes[i];
                for byte in [saved, 0xff, 0xf0] {
                    bytes[i] = byte;
                    for value in [ValueRef::Text(&bytes), ValueRef::Blob(&bytes)] {
                        assert_eq!(chat_text(value).map_err(err), value.as_str().map_err(err));
                    }
                }
                bytes[i] = saved;
            }
        }
    }

    #[test]
    fn submission_validates_unpaired_large_text_before_recording_a_nonce() {
        let (mut s, paths) = store();
        let initial = create(&mut s);
        let id = &initial.row.id;
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body)
             VALUES(?1,'user',CAST(?2 || x'f09f' AS TEXT))",
            params![id.0, "中".repeat(341)],
        )
        .unwrap();
        let error = s.history(id, None, 100).unwrap_err();
        assert_eq!(
            s.command(WorkspaceCommand::BeginSubmission {
                id: id.clone(),
                expected_revision: initial.revision,
                draft_revision: initial.draft_revision,
                text: "question".into(),
            })
            .unwrap_err(),
            error
        );
        let unchanged: bool = s.db.query_row(
            "SELECT active_nonce IS NULL AND epoch=?2 AND revision=?3 FROM conversations WHERE id=?1",
            params![id.0, initial.epoch, initial.revision],
            |row| row.get(0),
        ).unwrap();
        assert!(unchanged);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn history_and_chat_skip_orphans_without_stopping_at_an_unpaired_large_answer() {
        let (mut s, paths) = store();
        let id = create(&mut s).row.id;
        let huge = "x".repeat(1024 * 1024);
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body) VALUES
             (?1,'user','old'),(?1,'assistant',?2),
             (?1,'user','a'),(?1,'assistant','答'),(?1,'assistant',?2),
             (?1,'user','b'),(?1,'assistant','two'),(?1,'user','pending')",
            params![id.0, huge],
        )
        .unwrap();
        let page = s.history(&id, None, 100).unwrap();
        let text: Vec<_> = page.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(text, ["a", "答", "b", "two"]);
        let loaded = s.load(&id).unwrap();
        assert!(loaded.has_older);
        let snapshot = ConversationSnapshot::from_json(&loaded.snapshot_json).unwrap();
        assert_eq!(
            snapshot
                .turns()
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            text
        );
        // The older page still takes its first complete pair unconditionally.
        let older = s.history(&id, Some(page[0].sequence), 100).unwrap();
        assert_eq!(older.len(), 2);
        assert_eq!(older[1].text, huge);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn malformed_unpaired_history_still_aborts_draft_readback() {
        let (mut s, paths) = store();
        let chat = create(&mut s);
        let id = &chat.row.id;
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body) VALUES(?1,'user',CAST(x'ff' AS TEXT))",
            [&id.0],
        )
        .unwrap();
        let error = s.history(id, None, 100).unwrap_err();
        assert_eq!(s.load(id).unwrap_err(), error);
        assert_eq!(
            s.set_draft(id, chat.draft_revision, "edited").unwrap_err(),
            error
        );
        s.db.execute("DELETE FROM messages WHERE conversation_id=?1", [&id.0])
            .unwrap();
        let restored = s.load(id).unwrap();
        assert_eq!(restored.draft_revision, chat.draft_revision);
        assert_eq!(restored.revision, chat.revision);
        assert_eq!(restored.snapshot_json, chat.snapshot_json);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn older_messages_follow_the_byte_limited_window_and_import_marker() {
        let (mut s, paths) = store();
        let id = create(&mut s).row.id;
        let other = create(&mut s).row.id;
        // Two pairs fill exactly one MiB. The next pair moves the oldest
        // exchange to history even though the window has fewer than 100 rows.
        let body = "x".repeat(256 * 1024);
        for pair in 0..3 {
            s.db.execute(
                "INSERT INTO messages(conversation_id,role,body)
                 VALUES(?1,'user',?2),(?1,'assistant',?2)",
                params![id.0, body],
            )
            .unwrap();
            let loaded = s.load(&id).unwrap();
            assert_eq!(loaded.has_older, pair == 2);
            let snapshot = ConversationSnapshot::from_json(&loaded.snapshot_json).unwrap();
            assert_eq!(snapshot.turns().len(), (pair + 1).min(2) * 2);
            assert!(!snapshot.active_chat().unwrap().history_truncated());
        }
        assert!(!s.load(&other).unwrap().has_older);
        s.db.execute(
            "UPDATE conversations SET history_truncated=1 WHERE id=?1",
            [&other.0],
        )
        .unwrap();
        assert!(s.load(&other).unwrap().has_older);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn a_failed_chat_reply_rolls_back_drafts_history_and_search_for_retry() {
        let (mut s, paths) = store();
        let initial = create(&mut s);
        let id = &initial.row.id;
        s.advance_search_index().unwrap();
        // Neither write itself fails. The new template is unreadable only
        // when the host reloads the result to send back to the client.
        s.db.execute_batch(
            "CREATE TEMP TRIGGER invalidate_reply AFTER UPDATE OF draft ON conversations BEGIN
                 UPDATE conversations SET template='{' WHERE id=new.id;
             END;",
        )
        .unwrap();
        let edit = || WorkspaceCommand::SetDraft {
            id: id.clone(),
            expected_revision: initial.draft_revision,
            text: "unsent".into(),
        };
        assert!(s.command(edit()).is_err());
        assert!(s.db.is_autocommit());
        let current = s.load(id).unwrap();
        assert_eq!(current.revision, initial.revision);
        assert_eq!(current.draft_revision, initial.draft_revision);
        assert_eq!(current.snapshot_json, initial.snapshot_json);

        let numeric = ConversationSnapshot::from_json(&initial.snapshot_json)
            .unwrap()
            .active_chat_id();
        let chat = ChatSnapshot::from_completed_history(
            numeric,
            "Saved",
            false,
            &[
                Turn {
                    role: Role::User,
                    text: "question".into(),
                },
                Turn {
                    role: Role::Assistant,
                    text: "answer".into(),
                },
            ],
            None,
            "",
        );
        let json = ConversationSnapshot::from_chats(numeric, vec![chat])
            .unwrap()
            .to_json()
            .unwrap();
        let counts = |s: &Store| -> (usize, usize, usize) {
            s.db.query_row(
                "SELECT (SELECT count(*) FROM messages),
                        (SELECT count(*) FROM workspace_text WHERE message_sequence IS NOT NULL),
                        (SELECT count(*) FROM workspace_index_pending)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        assert!(s.save(id, initial.revision, &json).is_err());
        assert!(s.db.is_autocommit());
        assert_eq!(counts(&s), (0, 0, 0));
        assert_eq!(s.load(id).unwrap().snapshot_json, initial.snapshot_json);

        s.db.execute_batch("DROP TRIGGER invalidate_reply").unwrap();
        s.save(id, initial.revision, &json).unwrap();
        assert_eq!(counts(&s), (2, 2, 1));
        s.command(edit()).unwrap();
        assert!(s.command(edit()).is_err());
        let current = s.load(id).unwrap();
        assert_eq!(current.revision, initial.revision + 2);
        assert_eq!(current.draft_revision, initial.draft_revision + 1);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn save_and_submission_reject_an_unreadable_existing_template_before_mutation() {
        let (mut s, paths) = store();
        let initial = create(&mut s);
        let id = &initial.row.id;
        s.db.execute("UPDATE conversations SET template='{' WHERE id=?1", [&id.0])
            .unwrap();
        let error = s.load(id).unwrap_err();
        assert_eq!(
            s.save(id, initial.revision, &initial.snapshot_json)
                .unwrap_err(),
            error
        );
        assert_eq!(
            s.command(WorkspaceCommand::BeginSubmission {
                id: id.clone(),
                expected_revision: initial.revision,
                draft_revision: initial.draft_revision,
                text: "question".into(),
            })
            .unwrap_err(),
            error
        );
        let unchanged: bool =
            s.db.query_row(
                "SELECT template='{' AND active_nonce IS NULL AND revision=?2
                    AND draft_revision=?3 AND epoch=?4 FROM conversations WHERE id=?1",
                params![
                    id.0,
                    initial.revision,
                    initial.draft_revision,
                    initial.epoch
                ],
                |row| row.get(0),
            )
            .unwrap();
        assert!(unchanged);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn restored_templates_require_exact_sqlite_text_and_never_replace_live_data() {
        let (mut s, paths) = store();
        let initial = create(&mut s);
        let id = &initial.row.id;
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body)
             VALUES(?1,'user','question'),(?1,'assistant','answer')",
            [&id.0],
        )
        .unwrap();
        let current = ConversationSnapshot::from_json(&s.load(id).unwrap().snapshot_json).unwrap();
        let context = crate::ai::BlockContext {
            cmd: "pwd".into(),
            output: "alpha".into(),
            cwd: None,
            exit_code: 0,
            truncated: false,
        };
        let chat = ChatSnapshot::from_completed_history(
            current.active_chat_id(),
            "title",
            false,
            current.turns(),
            Some(&context),
            "old",
        );
        let template = ConversationSnapshot::chat_json(chat).unwrap();
        let put = |json: &str| {
            s.db.execute(
                "UPDATE conversations SET template=?1 WHERE id=?2",
                params![json, id.0],
            )
            .unwrap();
        };
        let padded = |len: usize| template.clone() + &" ".repeat(len - template.len());
        put(&padded(8191));
        s.load(id).unwrap();
        assert!(s.template_cache.borrow().json.is_empty());
        let cached = padded(8192);
        put(&cached);
        s.load(id).unwrap();
        assert_eq!(s.template_cache.borrow().json, cached);

        s.db.execute(
            "UPDATE messages SET body='latest' WHERE conversation_id=?1 AND role='assistant'",
            [&id.0],
        )
        .unwrap();
        let WorkspaceReply::Chat { chat } = s.set_draft(id, 0, "new").unwrap() else {
            panic!("expected draft reply");
        };
        let actual = ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
        assert_eq!(actual.block_context(), Some(&context));
        assert_eq!(actual.turns()[1].text, "latest");
        assert_eq!(actual.active_chat().unwrap().draft(), "new");

        let replacement = cached.replace("alpha", "bravo");
        put(&replacement);
        let actual = ConversationSnapshot::from_json(&s.load(id).unwrap().snapshot_json).unwrap();
        assert_eq!(actual.block_context().unwrap().output, "bravo");
        s.db.execute(
            "UPDATE conversations SET template=CAST(template AS BLOB) WHERE id=?1",
            [&id.0],
        )
        .unwrap();
        assert!(s.load(id).is_err());
        let mut malformed = replacement.as_bytes().to_vec();
        *malformed.last_mut().unwrap() = 0xff;
        s.db.execute(
            "UPDATE conversations SET template=CAST(?1 AS TEXT) WHERE id=?2",
            params![malformed, id.0],
        )
        .unwrap();
        let expected = rusqlite::types::ValueRef::Text(&malformed)
            .as_str()
            .unwrap_err();
        assert_eq!(s.load(id).unwrap_err(), expected.to_string());
        let invalid = format!("{}!", &replacement[..replacement.len() - 1]);
        put(&invalid);
        let error = ConversationSnapshot::from_json(&invalid)
            .unwrap_err()
            .to_string();
        assert_eq!(s.set_draft(id, 1, "bad").unwrap_err(), error);
        put(&replacement);
        assert_eq!(s.load(id).unwrap().draft_revision, 1);
        put(&padded(1024 * 1024));
        s.load(id).unwrap();
        assert_eq!(s.template_cache.borrow().json.len(), 1024 * 1024);
        put(&padded(1024 * 1024 + 1));
        s.load(id).unwrap();
        assert_eq!(s.template_cache.borrow().json.len(), 1024 * 1024);

        assert!(s.template_cache.borrow().context.is_some());
        s.command(WorkspaceCommand::Delete { id: id.clone() })
            .unwrap();
        assert!(s.load(id).is_err());
        assert_eq!(s.template_cache.borrow().json.capacity(), 0);
        assert!(s.template_cache.borrow().context.is_none());
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn save_restores_context_from_the_exact_template_read_back() {
        let (mut s, paths) = store();
        let id = create(&mut s).row.id;
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body)
             VALUES(?1,'user','question'),(?1,'assistant','answer')",
            [&id.0],
        )
        .unwrap();
        let initial = s.load(&id).unwrap();
        let snapshot = ConversationSnapshot::from_json(&initial.snapshot_json).unwrap();
        let numeric = snapshot.active_chat_id();
        let context = crate::ai::BlockContext {
            cmd: "pwd".into(),
            output: "alpha".into(),
            cwd: None,
            exit_code: 0,
            truncated: false,
        };
        let chat = ChatSnapshot::from_completed_history(
            numeric,
            &initial.row.title,
            false,
            snapshot.turns(),
            Some(&context),
            "",
        );
        let json = ConversationSnapshot::from_chats(numeric, vec![chat])
            .unwrap()
            .to_json()
            .unwrap();
        let WorkspaceReply::Chat { chat } = s.save(&id, initial.revision, &json).unwrap() else {
            panic!("expected the saved chat");
        };
        assert_eq!(chat.snapshot_json, json);

        // Even if the length and conversation ID match, a trigger can change
        // the stored context between the write and the reply.
        s.db.execute_batch(
            "CREATE TEMP TRIGGER rewrite_context AFTER UPDATE OF template ON conversations
             WHEN instr(new.template, 'alpha') > 0 BEGIN
                 UPDATE conversations SET template=replace(new.template,'alpha','bravo')
                 WHERE id=new.id;
             END;",
        )
        .unwrap();
        let WorkspaceReply::Chat { chat } = s.save(&id, chat.revision, &json).unwrap() else {
            panic!("expected the saved chat");
        };
        assert_eq!(chat.snapshot_json, json.replace("alpha", "bravo"));
        assert_eq!(s.load(&id).unwrap().snapshot_json, chat.snapshot_json);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn rejected_draft_for_a_cli_or_mismatched_row_never_advances_its_revision() {
        let (mut s, paths) = store();
        let initial = create(&mut s);
        let id = &initial.row.id;
        let mut cli = initial.row.clone();
        cli.kind = ConversationKind::Cli;
        let other = create(&mut s).row;
        for row in [cli, other] {
            s.db.execute(
                "UPDATE conversations SET row_json=?1 WHERE id=?2",
                params![serde_json::to_string(&row).unwrap(), id.0],
            )
            .unwrap();
            assert!(s
                .command(WorkspaceCommand::SetDraft {
                    id: id.clone(),
                    expected_revision: initial.draft_revision,
                    text: "wrong chat".into(),
                })
                .is_err());
            let saved: (String, u64, u64) =
                s.db.query_row(
                    "SELECT draft, revision, draft_revision FROM conversations WHERE id=?1",
                    [&id.0],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                saved,
                (String::new(), initial.revision, initial.draft_revision)
            );
        }
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn save_checks_the_original_window_when_snapshot_validation_omits_a_pair() {
        let (mut s, paths) = store();
        let id = create(&mut s).row.id;
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body)
             VALUES(?1,'user','first'),(?1,'assistant','answer'),(?1,'user','pending')",
            [&id.0],
        )
        .unwrap();
        // The unmatched user row is outside the visible pair count.
        let partial = s.load(&id).unwrap();
        assert!(partial.has_older);
        s.db.execute(
            "INSERT INTO messages(conversation_id,role,body) VALUES(?1,'assistant','   ')",
            [&id.0],
        )
        .unwrap();
        let loaded = s.load(&id).unwrap();
        let snapshot = ConversationSnapshot::from_json(&loaded.snapshot_json).unwrap();
        assert_eq!(snapshot.turns().len(), 2);
        assert!(snapshot.active_chat().unwrap().history_truncated());
        let error = s
            .save(&id, loaded.revision, &loaded.snapshot_json)
            .unwrap_err();
        assert!(error.contains("History conflict"), "{error}");
        assert_eq!(s.load(&id).unwrap().revision, loaded.revision);
        assert_eq!(s.history(&id, None, 100).unwrap().len(), 4);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn wrong_receipt_draft_and_wrong_conversation_snapshot_are_rejected() {
        let (mut s, p) = store();
        let c = create(&mut s);
        let mut r = receipt(&mut s, &c);
        r.draft_revision += 1;
        assert!(s
            .command(WorkspaceCommand::CompleteSubmission {
                receipt: r.clone(),
                text: "bad".into()
            })
            .is_err());
        assert!(s
            .command(WorkspaceCommand::CancelSubmission {
                receipt: r,
                restore_draft: true
            })
            .is_err());
        let second = create(&mut s);
        assert!(s
            .save(&second.row.id, second.revision, &c.snapshot_json)
            .is_err());
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    fn reopening_indexes_only_active_requests_and_keeps_live_owners() {
        let (mut s, paths) = store();
        s.db.execute_batch("DROP INDEX conversations_active")
            .unwrap();
        let idle = create(&mut s);
        let live = create(&mut s);
        let active = receipt(&mut s, &live);
        let expired = create(&mut s);
        let stale = receipt(&mut s, &expired);
        s.db.execute(
            "UPDATE conversations SET owner_start='expired' WHERE id=?1",
            [&expired.row.id.0],
        )
        .unwrap();
        drop(s);

        let mut s = Store::open(&paths).unwrap();
        let indexed = |s: &Store| {
            s.db.query_row(
                "SELECT count(*) FROM conversations INDEXED BY conversations_active
             WHERE active_nonce IS NOT NULL",
                [],
                |row| row.get::<_, usize>(0),
            )
            .unwrap()
        };
        assert_eq!(indexed(&s), 1);
        assert_eq!(s.submission_text(&active).unwrap(), "question");
        assert!(s.submission_text(&stale).is_err());
        assert_eq!(s.load(&idle.row.id).unwrap().revision, idle.revision);
        s.command(WorkspaceCommand::CancelSubmission {
            receipt: active,
            restore_draft: true,
        })
        .unwrap();
        assert_eq!(indexed(&s), 0);
        let _next = receipt(&mut s, &idle);
        assert_eq!(indexed(&s), 1);
        drop(s);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn abandoned_owner_revokes_epoch_without_overwriting_newer_draft() {
        let (mut s, p) = store();
        let c = create(&mut s);
        let r = receipt(&mut s, &c);
        s.command(WorkspaceCommand::SetDraft {
            id: c.row.id.clone(),
            expected_revision: 0,
            text: "newer".into(),
        })
        .unwrap();
        s.db.execute(
            "UPDATE conversations SET owner_start='stale-process-identity' WHERE id=?1",
            [&c.row.id.0],
        )
        .unwrap();
        s.reap_abandoned_requests().unwrap();
        let c = s.load(&c.row.id).unwrap();
        assert!(c.epoch > r.epoch);
        assert_eq!(
            ConversationSnapshot::from_json(&c.snapshot_json)
                .unwrap()
                .active_chat()
                .unwrap()
                .draft(),
            "newer"
        );
        assert!(s
            .command(WorkspaceCommand::CompleteSubmission {
                receipt: r,
                text: "late".into()
            })
            .is_err());
        assert!(matches!(
            s.command(WorkspaceCommand::BeginSubmission {
                id: c.row.id.clone(),
                expected_revision: c.revision,
                draft_revision: c.draft_revision,
                text: "next".into()
            }),
            Ok(WorkspaceReply::Submission { .. })
        ));
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    fn global_chat_restore_does_not_reimport_under_a_new_window_path() {
        let (mut s, p) = store();
        let c = create(&mut s);
        s.import("anvil/old-window", &c.snapshot_json).unwrap();
        s.import("anvil/new-window", &c.snapshot_json).unwrap();
        assert_eq!(s.rows().unwrap().len(), 1);
        s.command(WorkspaceCommand::SetReadPosition {
            id: c.row.id.clone(),
            view: "chat".into(),
            position: 123.5,
        })
        .unwrap();
        assert_eq!(
            s.load(&c.row.id).unwrap().read_position.unwrap().position,
            123.5
        );
        assert!(Store::open(&p).is_err());
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    fn history_page_of_one_returns_a_complete_pair_and_honest_end_cursor() {
        let (mut s, p) = store();
        let c = create(&mut s);
        let r = receipt(&mut s, &c);
        s.command(WorkspaceCommand::CompleteSubmission {
            receipt: r,
            text: "answer".into(),
        })
        .unwrap();
        match s
            .command(WorkspaceCommand::History {
                id: c.row.id,
                before: None,
                limit: 1,
            })
            .unwrap()
        {
            WorkspaceReply::Messages {
                messages,
                next_before,
            } => {
                assert_eq!(messages.len(), 2);
                assert_eq!(next_before, None);
            }
            _ => panic!(),
        }
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }

    #[test]
    fn block_seeded_request_never_consumes_an_unrelated_composer_draft() {
        let (mut s, p) = store();
        let c = create(&mut s);
        s.command(WorkspaceCommand::SetDraft {
            id: c.row.id.clone(),
            expected_revision: 0,
            text: "unsent composer".into(),
        })
        .unwrap();
        let c = s.load(&c.row.id).unwrap();
        let r = receipt(&mut s, &c);
        s.command(WorkspaceCommand::CompleteSubmission {
            receipt: r,
            text: "block explanation".into(),
        })
        .unwrap();
        let c = s.load(&c.row.id).unwrap();
        assert_eq!(
            ConversationSnapshot::from_json(&c.snapshot_json)
                .unwrap()
                .active_chat()
                .unwrap()
                .draft(),
            "unsent composer"
        );
        let r = receipt(&mut s, &c);
        s.command(WorkspaceCommand::CancelSubmission {
            receipt: r,
            restore_draft: true,
        })
        .unwrap();
        let c = s.load(&c.row.id).unwrap();
        assert_eq!(
            ConversationSnapshot::from_json(&c.snapshot_json)
                .unwrap()
                .active_chat()
                .unwrap()
                .draft(),
            "unsent composer"
        );
        let _ = receipt(&mut s, &c);
        s.db.execute(
            "UPDATE conversations SET owner_start='dead' WHERE id=?1",
            [&c.row.id.0],
        )
        .unwrap();
        s.reap_abandoned_requests().unwrap();
        let c = s.load(&c.row.id).unwrap();
        assert_eq!(
            ConversationSnapshot::from_json(&c.snapshot_json)
                .unwrap()
                .active_chat()
                .unwrap()
                .draft(),
            "unsent composer"
        );
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
    #[test]
    fn cli_organization_is_source_qualified_and_survives_reindex() {
        let (mut s, p) = store();
        let mut a = api_row(
            source_id(
                "Codex",
                "host",
                std::path::Path::new("/profile-a"),
                "same-id",
            )
            .unwrap(),
            "Provider title",
        );
        a.kind = ConversationKind::Cli;
        a.provider = "Codex".into();
        let mut b = a.clone();
        b.id = source_id(
            "Codex",
            "host",
            std::path::Path::new("/profile-b"),
            "same-id",
        )
        .unwrap();
        s.command(WorkspaceCommand::IndexSessions {
            sessions: vec![a.clone(), b.clone()],
        })
        .unwrap();
        s.command(WorkspaceCommand::Rename {
            id: a.id.clone(),
            title: "Local alias".into(),
        })
        .unwrap();
        s.command(WorkspaceCommand::Pin {
            id: a.id.clone(),
            pinned: true,
        })
        .unwrap();
        s.command(WorkspaceCommand::Tags {
            id: a.id.clone(),
            tags: vec!["Review".into()],
        })
        .unwrap();
        s.command(WorkspaceCommand::IndexSessions {
            sessions: vec![a.clone(), b.clone()],
        })
        .unwrap();
        let changed = s.row(&a.id).unwrap().unwrap();
        let other = s.row(&b.id).unwrap().unwrap();
        assert_eq!(changed.title, "Local alias");
        assert!(changed.pinned);
        assert_eq!(changed.tags, ["Review"]);
        assert_eq!(other.title, "Provider title");
        assert!(!other.pinned);
        assert!(other.tags.is_empty());

        s.advance_search_index().unwrap();
        let writes = s.db.total_changes();
        s.command(WorkspaceCommand::IndexSessions {
            sessions: vec![a.clone(), b.clone()],
        })
        .unwrap();
        assert_eq!(s.db.total_changes(), writes);

        a.preview = "Changed provider evidence".into();
        s.command(WorkspaceCommand::IndexSessions {
            sessions: vec![a.clone(), b],
        })
        .unwrap();
        let updated = s.row(&a.id).unwrap().unwrap();
        assert_eq!(updated.preview, a.preview);
        assert_eq!(updated.title, "Local alias");
        assert!(updated.pinned);
        assert_eq!(updated.tags, ["Review"]);
        assert_eq!(
            s.db.query_row(
                "SELECT conversation_id FROM workspace_index_pending",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            a.id.0
        );
        drop(s);
        std::fs::remove_dir_all(p.state).unwrap();
    }
}
