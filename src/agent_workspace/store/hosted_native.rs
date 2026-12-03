use super::*;
use crate::agent_workspace::native::{NativeCatalogEntry, NativeSnapshot};
use crate::agent_workspace::NativeRepairReceipt;
use std::io::Write;
use std::os::unix::fs::FileExt;

fn monotonic_ns() -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // The clock has no credentials or task contents. It uses the same
    // kernel clock domain as the desktop presentation measurements.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        return None;
    }
    u64::try_from(time.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(time.tv_nsec).ok()?)
}

impl Store {
    pub(in crate::agent_workspace) fn native_draft_count(&self) -> Result<usize, String> {
        self.db
            .query_row(
                "SELECT count(*) FROM native_jobs WHERE json_extract(snapshot,'$.saved_draft') = 1
                 OR (json_extract(snapshot,'$.task.eva_handoff') IS NOT NULL
                     AND json_extract(snapshot,'$.task.status') = 'created'
                     AND json_extract(snapshot,'$.ownership_locked') = 0)",
                [],
                |row| row.get(0),
            )
            .map_err(err)
    }

    pub(in crate::agent_workspace) fn save_native(
        &self,
        snapshot: &NativeSnapshot,
    ) -> Result<(), String> {
        self.persist_native(snapshot, false, None)
    }
    pub(in crate::agent_workspace) fn save_new_native_draft(
        &self,
        snapshot: &NativeSnapshot,
    ) -> Result<(), String> {
        self.persist_native(snapshot, self.trace_native_draft_commit, None)
    }
    pub(in crate::agent_workspace) fn save_native_repair(
        &self,
        snapshot: &NativeSnapshot,
        receipt: &NativeRepairReceipt,
    ) -> Result<(), String> {
        if receipt.evidence.target != snapshot.id {
            return Err("Repair receipt refers to another task".into());
        }
        if snapshot.ownership_locked != receipt.is_pending()
            || snapshot.interrupted != receipt.is_pending()
        {
            return Err("The repair receipt and task protection state disagree.".into());
        }
        self.persist_native(snapshot, false, Some(receipt))
    }
    fn persist_native(
        &self,
        snapshot: &NativeSnapshot,
        observe_commit: bool,
        repair: Option<&NativeRepairReceipt>,
    ) -> Result<(), String> {
        let projection = crate::agent_workspace::native::safe_snapshot_projection(snapshot);
        let snapshot = &projection;
        let json = serde_json::to_string(snapshot).map_err(err)?;
        if json.len() > 4 * 1024 * 1024 {
            return Err("Native snapshot exceeds its durable view budget".into());
        }
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(err)?;
        let result = (|| {
            self.upsert_runtime_row(&snapshot.row())?;
            // Task lifecycle archive/restore is a host reducer transition, not
            // an independent catalog decoration. Preserve its pins and title.
            if let Some(mut row) = self.row(&snapshot.id)? {
                row.archived = snapshot.task.status == crate::agent_task::TaskStatus::Archived;
                self.db
                    .execute(
                        "UPDATE conversations SET row_json=?1 WHERE id=?2",
                        params![serde_json::to_string(&row).map_err(err)?, snapshot.id.0],
                    )
                    .map_err(err)?;
            }
            self.db.execute("INSERT INTO native_jobs(id,task_id,incarnation,sequence,snapshot) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET incarnation=excluded.incarnation,sequence=excluded.sequence,snapshot=excluded.snapshot",params![snapshot.id.0,snapshot.task.id.to_string(),snapshot.incarnation,to_i64(snapshot.sequence)?,json]).map_err(err)?;
            if let Some(receipt) = repair {
                let json = serde_json::to_string(receipt).map_err(err)?;
                if !receipt.is_pending() {
                    let mut admitted = receipt.clone();
                    admitted.applied = false;
                    admitted.resolved_unapplied = false;
                    admitted.resolution_digest = None;
                    let previous = serde_json::to_string(&admitted).map_err(err)?;
                    let outcome = match (receipt.applied, receipt.resolved_unapplied) {
                        (true, false) => 1,
                        (false, true) if receipt.resolution_digest.is_some() => 2,
                        _ => return Err("Invalid repair receipt outcome".into()),
                    };
                    let changed = self
                        .db
                        .execute(
                            "UPDATE native_repair_operations SET applied=?3,receipt=?4
                         WHERE conversation_id=?1 AND operation=?2 AND applied=0 AND receipt=?5",
                            params![snapshot.id.0, receipt.operation, outcome, json, previous],
                        )
                        .map_err(err)?;
                    if changed != 1 {
                        return Err("The admitted repair receipt changed".into());
                    }
                    self.db
                        .execute(
                            "UPDATE schema_version SET version=6 WHERE version=7
                         AND NOT EXISTS (SELECT 1 FROM native_repair_operations WHERE applied=0)",
                            [],
                        )
                        .map_err(err)?;
                } else {
                    if receipt.resolution_digest.is_some()
                        || self.has_pending_native_repair(&snapshot.id)?
                    {
                        return Err(
                            "The task already has a pending repair or the receipt is inconsistent."
                                .into(),
                        );
                    }
                    self.db.execute(
                        "INSERT INTO native_repair_operations(conversation_id,operation,applied,receipt)
                         VALUES(?1,?2,0,?3)",
                        params![snapshot.id.0, receipt.operation, json],
                    ).map_err(err)?;
                    // Older hosts must not clear the ownership lock of a
                    // pending repair whose receipt they cannot interpret.
                    self.db
                        .execute("UPDATE schema_version SET version=7 WHERE version=6", [])
                        .map_err(err)?;
                }
            }
            if !snapshot.live && !snapshot.preparing && !snapshot.handoff_pending {
                self.index_native_text(snapshot)?;
            }
            Ok(())
        })();
        if result.is_ok() {
            let before = if observe_commit { monotonic_ns() } else { None };
            if let Err(error) = self.db.execute_batch("COMMIT") {
                let _ = self.db.execute_batch("ROLLBACK");
                return Err(err(error));
            }
            let commit = before.and_then(|before| Some((before, monotonic_ns()?)));
            // Clients still verify the revision and facts through the
            // authenticated Workspace socket.
            if let Some(hint) = &self.native_catalog_hint {
                let _ = hint.write_at(&[0], 0);
            }
            if let Some((before_ns, after_ns)) = commit {
                let event = serde_json::json!({
                    "clock": "CLOCK_MONOTONIC", "task_id": snapshot.task.id,
                    "incarnation": snapshot.incarnation, "sequence": snapshot.sequence,
                    "before_ns": before_ns, "after_ns": after_ns,
                });
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "JTERM_WORKSPACE_NATIVE_COMMIT {event}"
                );
            }
        } else {
            let _ = self.db.execute_batch("ROLLBACK");
        }
        result
    }
    pub(in crate::agent_workspace) fn native_repair_receipt(
        &self,
        id: &ConversationId,
        operation: &str,
    ) -> Result<Option<NativeRepairReceipt>, String> {
        let json: Option<String> = self.db.query_row(
            "SELECT receipt FROM native_repair_operations WHERE conversation_id=?1 AND operation=?2",
            params![id.0, operation],
            |row| row.get(0),
        ).optional().map_err(err)?;
        json.map(|json| serde_json::from_str(&json).map_err(err))
            .transpose()
    }

    pub(in crate::agent_workspace) fn has_pending_native_repair(
        &self,
        id: &ConversationId,
    ) -> Result<bool, String> {
        Ok(self.pending_native_repair_operation(id)?.is_some())
    }

    pub(in crate::agent_workspace) fn pending_native_repair_operation(
        &self,
        id: &ConversationId,
    ) -> Result<Option<String>, String> {
        self.db
            .query_row(
                "SELECT operation FROM native_repair_operations
                 WHERE conversation_id=?1 AND applied=0",
                [&id.0],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)
    }

    pub(in crate::agent_workspace) fn reserve_native_operation(
        &self,
        id: &ConversationId,
        incarnation: &str,
        operation: &str,
    ) -> Result<bool, String> {
        self.db.execute("INSERT OR IGNORE INTO native_operations(conversation_id,incarnation,operation) VALUES(?1,?2,?3)",params![id.0,incarnation,operation]).map(|count|count==1).map_err(err)
    }
    pub(in crate::agent_workspace) fn has_native_operation(
        &self,
        id: &ConversationId,
        operation: &str,
    ) -> Result<bool, String> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_operations
                           WHERE conversation_id=?1 AND operation=?2)",
                params![id.0, operation],
                |row| row.get(0),
            )
            .map_err(err)
    }
    pub(in crate::agent_workspace) fn native_snapshot(
        &self,
        id: &ConversationId,
    ) -> Result<Option<NativeSnapshot>, String> {
        let json: Option<String> = self
            .db
            .query_row(
                "SELECT snapshot FROM native_jobs WHERE id=?1",
                [&id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        json.map(|json| serde_json::from_str(&json).map_err(err))
            .transpose()
    }

    pub(in crate::agent_workspace) fn native_snapshot_by_task(
        &self,
        task_id: crate::agent_task::TaskId,
    ) -> Result<Option<NativeSnapshot>, String> {
        let id: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM native_jobs WHERE task_id=?1",
                [task_id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        match id {
            Some(id) => self.native_snapshot(&ConversationId(id)),
            None => Ok(None),
        }
    }
    pub(in crate::agent_workspace) fn native_snapshot_by_eva_operation(
        &self,
        operation: &str,
    ) -> Result<Option<NativeSnapshot>, String> {
        let snapshot: Option<String> = self.db.query_row(
            "SELECT snapshot FROM native_jobs WHERE json_extract(snapshot,'$.task.eva_handoff.operation_id') = ?1",
            [operation], |row| row.get(0),
        ).optional().map_err(err)?;
        snapshot
            .map(|json| serde_json::from_str(&json).map_err(err))
            .transpose()
    }

    pub(in crate::agent_workspace) fn native_catalog(
        &self,
        after: Option<&ConversationId>,
        limit: usize,
    ) -> Result<WorkspaceReply, String> {
        let limit = limit.clamp(1, 128);
        let mut statement = self.db.prepare("SELECT id,task_id,incarnation,sequence FROM native_jobs WHERE id>?1 ORDER BY id LIMIT ?2").map_err(err)?;
        let rows = statement
            .query_map(
                params![
                    after.map(|id| id.0.as_str()).unwrap_or(""),
                    limit as i64 + 1
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .map_err(err)?;
        let mut entries = Vec::new();
        for row in rows {
            let (id, task_id, incarnation, sequence) = row.map_err(err)?;
            entries.push(NativeCatalogEntry {
                id: ConversationId(id),
                task_id: serde_json::from_value(serde_json::Value::String(task_id)).map_err(err)?,
                incarnation,
                sequence: u64::try_from(sequence).map_err(err)?,
            });
        }
        let next_after = if entries.len() > limit {
            entries.truncate(limit);
            entries.last().map(|entry| entry.id.clone())
        } else {
            None
        };
        Ok(WorkspaceReply::NativeCatalog {
            entries,
            next_after,
        })
    }
    pub(super) fn recover_native_jobs(&self) -> Result<(), String> {
        let mut statement = self.db.prepare("SELECT id FROM native_jobs").map_err(err)?;
        let ids: Vec<String> = statement
            .query_map([], |r| r.get(0))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        drop(statement);
        for id in ids {
            let Some(mut snapshot) = self.native_snapshot(&ConversationId(id))? else {
                continue;
            };
            snapshot.incarnation = uuid::Uuid::new_v4().to_string();
            snapshot.sequence = snapshot.sequence.saturating_add(1);
            snapshot.events.clear();
            if let Some(view) = &mut snapshot.view {
                view.pending_approvals.clear();
                view.history_loading = false;
            }
            if snapshot.live
                || snapshot.preparing
                || snapshot.handoff_pending
                || snapshot.ownership_locked
            {
                snapshot.sequence = snapshot.sequence.saturating_add(1);
                snapshot.live = false;
                snapshot.preparing = false;
                snapshot.handoff_pending = false;
                snapshot.terminal = None;
                if let Some(validation) = &mut snapshot.validation {
                    validation.preparing = false;
                    validation.terminal = None;
                    if snapshot.task.validation.status
                        == crate::agent_task::TaskValidationStatus::Running
                    {
                        snapshot.task.validation.status =
                            crate::agent_task::TaskValidationStatus::Inconclusive;
                        snapshot.task.validation.exit_code = None;
                        snapshot.task.validation.status_detail = Some(
                            "Host restarted before validation completion; no command was repeated"
                                .into(),
                        );
                    }
                }
                snapshot.interrupted = true;
                snapshot.can_prompt = false;
                snapshot.can_resume = false;
                snapshot.can_continue_in_terminal = false;
                snapshot.events.clear();
                snapshot.task.status = crate::agent_task::TaskStatus::Failed;
                snapshot.task.status_detail=Some("Host restarted; the previous native outcome is unknown. No operation was repeated.".into());
                if let Some(view) = &mut snapshot.view {
                    view.phase = crate::agent_task::CodexAppServerPhase::Failed;
                    view.pending_approvals.clear();
                    view.history_loading = false;
                    view.last_error = snapshot.task.status_detail.clone();
                }
            }
            self.save_native(&snapshot)?;
        }
        Ok(())
    }
}
