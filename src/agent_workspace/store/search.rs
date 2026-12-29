//! Bounded incremental indexing. The index is evidence, never execution state.
use super::*;
use crate::agent_workspace::query::RowText;
use crate::agent_workspace::search::*;
use crate::agent_workspace::WorkspaceQuery;
use rusqlite::{Transaction, TransactionBehavior};

const BACKFILL_BATCH: usize = 64;
const SEARCH_SCAN_LIMIT: usize = 4096;
// Across conversations each free phrase needs two SQLite membership sets.
// Bound temporary sets even for 64 terms. Rust checks every term afterward.
const FREE_PHRASE_LIMIT: usize = 4;

// SQLite's trigram tokenizer uses an older Unicode case table than Rust.
// Narrow only on runs where folding agrees. In particular, a trailing 'i'
// may match part of an expanding İ. Check the *whole* term in Rust later.
fn fts_phrase(term: &str) -> Option<String> {
    let fragment = term
        .split(|ch: char| {
            // Uncased scripts are stable, as are basic Latin, Greek and
            // Cyrillic letters. The combining dot may be the second part of İ.
            let basic = matches!(
                ch,
                '\0'..='\u{017f}' | '\u{0386}'..='\u{03ce}' | '\u{0400}'..='\u{045f}'
            );
            // A quoted term may contain CR. The current row preserves it,
            // but bounded_text strips it from the metadata index.
            matches!(ch, '\r' | '\u{307}') || (!basic && ch.is_lowercase())
        })
        .map(|part| part.strip_suffix('i').unwrap_or(part))
        .filter(|part| part.chars().nth(2).is_some())
        .max_by_key(|part| part.len())?;
    Some(format!("\"{}\"", fragment.replace('"', "\"\"")))
}

// Positive body terms must occur in this document. Free terms may each
// occur in the document or its metadata, including across different fields.
fn candidate_sql(query: &WorkspaceQuery, scoped: bool) -> (String, Vec<String>) {
    let mut bindings = Vec::new();
    let mut body: Vec<_> = query.body_terms().filter_map(fts_phrase).collect();
    body.sort_unstable();
    body.dedup();
    let mut plain: Vec<_> = query
        .plain_terms()
        .into_iter()
        .filter_map(fts_phrase)
        .filter(|phrase| !body.contains(phrase))
        .collect();
    let mut sql = String::from(
        "SELECT d.document_id,d.event_id,d.revision,d.source,d.message_sequence,
                d.body,d.truncated",
    );
    if !scoped {
        sql.push_str(",c.row_json,d.conversation_id");
    }
    sql.push_str(" FROM ");
    if body.is_empty() {
        sql.push_str("workspace_text d");
    } else {
        // Keep FTS as the outer loop. Otherwise SQLite can probe FTS once
        // per document and sort the entire conversation before LIMIT.
        sql.push_str(
            "workspace_text_fts CROSS JOIN workspace_text d ON d.document_id=workspace_text_fts.rowid",
        );
    }
    // A scoped scan already has the projected row. Do not copy its JSON
    // through SQLite once per candidate.
    if !scoped {
        sql.push_str(" JOIN conversations c ON c.id=d.conversation_id");
    }
    let order = if body.is_empty() {
        sql.push_str(" WHERE d.document_id<?1");
        " ORDER BY d.document_id DESC LIMIT ?3"
    } else {
        bindings.push(body.join(" AND "));
        sql.push_str(" WHERE workspace_text_fts MATCH ?4");
        if scoped {
            // Use workspace_text_conversation to skip unrelated prefixes
            // and tails. Interleaved rows still require the exact ID check.
            sql.push_str(
                " AND workspace_text_fts.rowid BETWEEN
                    (SELECT min(document_id) FROM workspace_text WHERE conversation_id=?2)
                    AND (SELECT max(document_id) FROM workspace_text
                         WHERE conversation_id=?2 AND document_id<?1)",
            );
        } else {
            sql.push_str(" AND workspace_text_fts.rowid<?1");
        }
        " ORDER BY workspace_text_fts.rowid DESC LIMIT ?3"
    };

    if scoped {
        sql.push_str(" AND d.conversation_id=?2");
    }
    if !plain.is_empty() {
        // Prefer longer fragments as a selectivity heuristic. Never push
        // the page cursor into the metadata lookup: a newer metadata record
        // still applies to older messages. Pending rows need a residual scan.
        plain.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        plain.dedup();
        sql.push_str(
            " AND (d.conversation_id IN (SELECT conversation_id FROM workspace_index_pending) OR (",
        );
        for (index, phrase) in plain.into_iter().take(FREE_PHRASE_LIMIT).enumerate() {
            if index > 0 {
                sql.push_str(" AND ");
            }
            let slot = 4 + bindings.len();
            bindings.push(phrase);
            sql.push_str(&format!(
                "(d.document_id IN (SELECT rowid FROM workspace_text_fts
                    WHERE rowid<?1 AND workspace_text_fts MATCH ?{slot})
                 OR d.conversation_id IN (SELECT m.conversation_id FROM workspace_text_fts
                    JOIN workspace_text m ON m.document_id=workspace_text_fts.rowid
                    WHERE workspace_text_fts MATCH ?{slot} AND m.event_id='metadata'))"
            ));
        }
        sql.push_str("))");
    }
    sql.push_str(order);
    (sql, bindings)
}

pub(super) fn migrate(db: &Connection, old_version: i64) -> Result<(), String> {
    db.execute_batch("BEGIN;
        CREATE TABLE IF NOT EXISTS workspace_text (
            document_id INTEGER PRIMARY KEY AUTOINCREMENT,
            conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            event_id TEXT NOT NULL, revision TEXT NOT NULL, source TEXT NOT NULL,
            message_sequence INTEGER, body TEXT NOT NULL, truncated INTEGER NOT NULL DEFAULT 0,
            UNIQUE(conversation_id,event_id));
        CREATE INDEX IF NOT EXISTS workspace_text_conversation ON workspace_text(conversation_id,document_id);
        CREATE UNIQUE INDEX IF NOT EXISTS workspace_text_message ON workspace_text(message_sequence) WHERE message_sequence IS NOT NULL;
        -- The constant key stores only the row ID for each external document.
        -- Keep this predicate identical to the one in search_coverage.
        CREATE INDEX IF NOT EXISTS workspace_text_external ON workspace_text(1)
            WHERE source IN ('\"ProviderHistory\"','\"ImportedHistory\"');
        CREATE VIRTUAL TABLE IF NOT EXISTS workspace_text_fts USING fts5(body,content='workspace_text',content_rowid='document_id',tokenize='trigram');
        CREATE TRIGGER IF NOT EXISTS workspace_text_insert AFTER INSERT ON workspace_text BEGIN
            INSERT INTO workspace_text_fts(rowid,body) VALUES(new.document_id,new.body); END;
        CREATE TRIGGER IF NOT EXISTS workspace_text_delete AFTER DELETE ON workspace_text BEGIN
            INSERT INTO workspace_text_fts(workspace_text_fts,rowid,body) VALUES('delete',old.document_id,old.body); END;
        CREATE TRIGGER IF NOT EXISTS workspace_text_update AFTER UPDATE OF body ON workspace_text BEGIN
            INSERT INTO workspace_text_fts(workspace_text_fts,rowid,body) VALUES('delete',old.document_id,old.body);
            INSERT INTO workspace_text_fts(rowid,body) VALUES(new.document_id,new.body); END;
        CREATE TABLE IF NOT EXISTS workspace_index_pending (
            conversation_id TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS workspace_message_pending (
            sequence INTEGER PRIMARY KEY REFERENCES messages(sequence) ON DELETE CASCADE);
        CREATE TRIGGER IF NOT EXISTS workspace_message_new AFTER INSERT ON messages BEGIN
            INSERT OR IGNORE INTO workspace_message_pending VALUES(new.sequence); END;
        DROP TRIGGER IF EXISTS workspace_index_new;
        DROP TRIGGER IF EXISTS workspace_index_changed;
        CREATE TRIGGER workspace_index_new AFTER INSERT ON conversations BEGIN
            INSERT INTO workspace_index_pending SELECT new.id WHERE NOT EXISTS(SELECT 1 FROM workspace_index_pending WHERE conversation_id=new.id); END;
        CREATE TRIGGER workspace_index_changed AFTER UPDATE OF row_json ON conversations
            WHEN json_extract(old.row_json,'$.title') IS NOT json_extract(new.row_json,'$.title')
              OR json_extract(old.row_json,'$.preview') IS NOT json_extract(new.row_json,'$.preview')
              OR json_extract(old.row_json,'$.cwd') IS NOT json_extract(new.row_json,'$.cwd')
              OR json_extract(old.row_json,'$.provider') IS NOT json_extract(new.row_json,'$.provider')
              OR json_extract(old.row_json,'$.facts.branch') IS NOT json_extract(new.row_json,'$.facts.branch')
              OR json_extract(old.row_json,'$.tags') IS NOT json_extract(new.row_json,'$.tags') BEGIN
            INSERT INTO workspace_index_pending SELECT new.id WHERE NOT EXISTS(SELECT 1 FROM workspace_index_pending WHERE conversation_id=new.id); END;
        CREATE TRIGGER IF NOT EXISTS workspace_message_delete AFTER DELETE ON messages BEGIN
            DELETE FROM workspace_text WHERE message_sequence=old.sequence; END;
        UPDATE schema_version SET version=5 WHERE version<5; COMMIT;").map_err(err)?;
    if old_version < 5 {
        db.execute(
            "INSERT OR IGNORE INTO workspace_index_pending SELECT id FROM conversations",
            [],
        )
        .map_err(err)?;
        db.execute(
            "INSERT OR IGNORE INTO workspace_message_pending SELECT sequence FROM messages",
            [],
        )
        .map_err(err)?;
    }
    // The durable queue is keyed by conversation ID for search membership
    // and compatibility with older hosts. Keep only its numeric sort keys
    // on this writer connection. Reconstruct from pending rows on reopen.
    // CROSS JOIN prevents a catalog scan when there is nothing pending.
    db.execute_batch(
        "CREATE TEMP TABLE workspace_metadata_order (numeric_id INTEGER PRIMARY KEY);
         INSERT INTO workspace_metadata_order
             SELECT c.numeric_id FROM workspace_index_pending p
             CROSS JOIN conversations c ON c.id=p.conversation_id;
         CREATE TEMP TRIGGER queue_metadata AFTER INSERT ON main.workspace_index_pending BEGIN
             INSERT INTO workspace_metadata_order
                 SELECT numeric_id FROM conversations WHERE id=new.conversation_id;
         END;
         CREATE TEMP TRIGGER dequeue_metadata AFTER DELETE ON main.workspace_index_pending BEGIN
             DELETE FROM workspace_metadata_order
                 WHERE numeric_id=(SELECT numeric_id FROM conversations WHERE id=old.conversation_id);
         END;
         -- During a cascading delete the parent is already gone.
         CREATE TEMP TRIGGER forget_metadata AFTER DELETE ON main.conversations BEGIN
             DELETE FROM workspace_metadata_order WHERE numeric_id=old.numeric_id;
         END;",
    )
    .map_err(err)?;
    Ok(())
}

/// Stable content revision, only an equality marker; never a permission token.
fn revision(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "text-sha256:{}",
        crate::digest_hex::encode(&Sha256::digest(text.as_bytes()))
    )
}

fn bounded_text(text: &str) -> (String, bool) {
    let mut safe = crate::redact::redact_secrets(text);
    safe.retain(|ch| {
        if ch.is_control() {
            matches!(ch, '\n' | '\t')
        } else {
            !crate::review_input::is_visual_spoofing_character(ch)
        }
    });
    let mut end = safe.len().min(WORKSPACE_TEXT_BYTES);
    while !safe.is_char_boundary(end) {
        end -= 1;
    }
    let clipped = end < safe.len();
    safe.truncate(end);
    if safe.capacity() > WORKSPACE_TEXT_BYTES {
        safe.shrink_to_fit();
    }
    (safe, clipped)
}

fn put_document(db: &Connection, document: &WorkspaceTextDocument) -> Result<(), String> {
    check_text(&document.event_id, 512, "search event identity")?;
    check_text(&document.revision, 256, "search revision")?;
    if document.event_id.is_empty() || document.revision.is_empty() {
        return Err("Search records require stable event and revision identities".into());
    }
    // Keep the final scrub even for generated revisions: filtering controls
    // in the first pass can join previously separated parts of a secret.
    let (body, clipped) = bounded_text(&document.text);
    let source = serde_json::to_string(&document.source).map_err(err)?;
    let sequence = document.message_sequence.map(to_i64).transpose()?;
    let truncated = clipped || document.truncated;
    let unchanged_body = {
        let mut statement = db
            .prepare_cached(
                "SELECT document_id,revision,body,source,message_sequence,truncated
                 FROM workspace_text WHERE conversation_id=?1 AND event_id=?2",
            )
            .map_err(err)?;
        let mut rows = statement
            .query(params![document.conversation.0, document.event_id])
            .map_err(err)?;
        if let Some(row) = rows.next().map_err(err)? {
            // Compare borrowed columns before releasing the read statement.
            let text = |i: usize| row.get_ref(i).map_err(err)?.as_str().map_err(err);
            let same_body = text(2)? == body;
            let previous_sequence = row.get::<_, Option<i64>>(4).map_err(err)?;
            let previous_truncated = row.get::<_, bool>(5).map_err(err)?;
            let same_source = text(3)? == source && previous_sequence == sequence;
            if text(1)? == document.revision {
                if !same_body || !same_source || previous_truncated != truncated {
                    return Err("An indexed revision is immutable. Provide a new source revision when its evidence changes.".into());
                }
                return Ok(());
            }
            same_body.then_some((row.get::<_, i64>(0).map_err(err)?, same_source))
        } else {
            None
        }
    };

    // SQLite fires UPDATE OF body even when its value is unchanged. Omit
    // that column to preserve FTS postings, and omit unchanged provenance
    // to leave the message and external coverage indexes untouched too.
    match unchanged_body {
        Some((id, true)) => db
            .prepare_cached("UPDATE workspace_text SET revision=?2,truncated=?3 WHERE document_id=?1")
            .map_err(err)?
            .execute(params![id, document.revision, truncated]),
        Some((id, false)) => db
            .prepare_cached(
                "UPDATE workspace_text SET revision=?2,truncated=?3,source=?4,message_sequence=?5
                 WHERE document_id=?1",
            )
            .map_err(err)?
            .execute(params![id, document.revision, truncated, source, sequence]),
        None => db
            .prepare_cached(
                "INSERT INTO workspace_text(conversation_id,event_id,revision,source,message_sequence,body,truncated)
                 VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(conversation_id,event_id) DO UPDATE SET
                 revision=excluded.revision,source=excluded.source,message_sequence=excluded.message_sequence,
                 body=excluded.body,truncated=excluded.truncated
                 WHERE workspace_text.revision<>excluded.revision",
            )
            .map_err(err)?
            .execute(params![document.conversation.0, document.event_id, document.revision,
                source, sequence, body, truncated]),
    }
    .map_err(err)?;
    Ok(())
}

pub(super) fn index_api_message(
    db: &Connection,
    id: &ConversationId,
    sequence: i64,
    body: &str,
) -> Result<(), String> {
    put_document(
        db,
        &WorkspaceTextDocument {
            conversation: id.clone(),
            event_id: format!("message:{sequence}"),
            revision: format!("message-v1:{sequence}"),
            source: SearchSource::ApiMessage,
            message_sequence: Some(u64::try_from(sequence).map_err(err)?),
            text: body.to_owned(),
            truncated: false,
        },
    )?;
    db.prepare_cached("DELETE FROM workspace_message_pending WHERE sequence=?1")
        .map_err(err)?
        .execute([sequence])
        .map_err(err)?;
    Ok(())
}

impl Store {
    pub(super) fn index_native_text(
        &self,
        snapshot: &crate::agent_workspace::NativeSnapshot,
    ) -> Result<(), String> {
        let write = |event_id: String, source, text: String, truncated| {
            let (text, clipped) = bounded_text(&text);
            put_document(
                &self.db,
                &WorkspaceTextDocument {
                    conversation: snapshot.id.clone(),
                    event_id,
                    revision: format!("{}:{}", revision(&text), u8::from(truncated || clipped)),
                    source,
                    message_sequence: None,
                    text,
                    truncated: truncated || clipped,
                },
            )
        };
        if let Some(brief) = &snapshot.task.brief {
            write(
                "task:goal".into(),
                SearchSource::NativeTurn,
                brief.goal.clone(),
                false,
            )?;
        }
        if let Some(view) = &snapshot.view {
            for turn in view.persisted_history.iter() {
                write(
                    format!("provider:{}", turn.provider_turn_id),
                    SearchSource::ProviderHistory,
                    format!("User\n{}\n\nAssistant\n{}", turn.user_text, turn.agent_text),
                    false,
                )?;
            }
            for turn in view.turn_history.iter() {
                write(
                    format!("turn:{}", turn.local_turn_id),
                    SearchSource::NativeTurn,
                    format!(
                        "User\n{}\n\nAssistant\n{}",
                        turn.follow_up_feedback
                            .as_deref()
                            .unwrap_or("(Initial task goal is stored separately)"),
                        turn.agent_text
                    ),
                    turn.agent_text_truncated || turn.dropped_updates > 0,
                )?;
            }
            // Streaming deltas remain in the live view; only a settled turn
            // changes durable search evidence and its revision.
            if !snapshot.live && !snapshot.preparing {
                if let Some(turn_id) = view.displayed_turn_id {
                    write(
                        format!("turn:{turn_id}"),
                        SearchSource::NativeTurn,
                        format!(
                            "User\n{}\n\nAssistant\n{}",
                            view.displayed_follow_up_feedback
                                .as_deref()
                                .unwrap_or("(Initial task goal is stored separately)"),
                            view.agent_text
                        ),
                        view.agent_text_truncated || view.dropped_updates > 0,
                    )?;
                }
            }
        }
        if let Some(validation) = &snapshot.validation {
            if !validation.preparing
                && snapshot.task.validation.status
                    != crate::agent_task::TaskValidationStatus::Running
            {
                write(
                    format!("validation:{}", validation.run_id),
                    SearchSource::Validation,
                    format!(
                        "Attempt: {}\nStatus: {:?}\nCommand: {}\nExit: {:?}\n\n{}",
                        snapshot.task.validation.attempt,
                        snapshot.task.validation.status,
                        snapshot.task.validation_command().unwrap_or("(none)"),
                        snapshot.task.validation.exit_code,
                        validation.output
                    ),
                    validation.output_truncated,
                )?;
            }
        }
        Ok(())
    }

    pub(in crate::agent_workspace) fn advance_search_index(&self) -> Result<(), String> {
        // The host is the sole writer. Skip the write transaction when
        // neither queue has work for this search or background poll.
        let pending: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM workspace_metadata_order)
                     OR EXISTS(SELECT 1 FROM workspace_message_pending)",
            )
            .map_err(err)?
            .query_row([], |r| r.get(0))
            .map_err(err)?;
        if !pending {
            return Ok(());
        }
        // SQLite can leave a failed COMMIT open. The transaction guard
        // restores both queues on drop without masking the original error.
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(err)?;
        self.backfill_search()?;
        tx.commit().map_err(err)
    }

    fn backfill_search(&self) -> Result<(), String> {
        // Walk only pending keys, in the same newest-first order used
        // to assign document IDs even when new work arrives mid-backfill.
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT c.id,c.row_json FROM workspace_metadata_order p
                 CROSS JOIN conversations c ON c.numeric_id=p.numeric_id
                 ORDER BY p.numeric_id DESC LIMIT ?1",
            )
            .map_err(err)?;
        let mut pending = stmt.query([BACKFILL_BATCH]).map_err(err)?;
        let mut indexed = Vec::new();
        while let Some(record) = pending.next().map_err(err)? {
            let row = Self::stored_row(record)?;
            indexed.push(row.id.0.clone());
            let text = format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}",
                row.title,
                row.id.0,
                row.provider,
                row.cwd,
                row.facts.branch.as_deref().unwrap_or(""),
                row.tags.join(" "),
                row.preview
            );
            let (text, truncated) = bounded_text(&text);
            put_document(
                &self.db,
                &WorkspaceTextDocument {
                    conversation: row.id,
                    event_id: "metadata".into(),
                    revision: format!("{}:{}", revision(&text), u8::from(truncated)),
                    source: SearchSource::Metadata,
                    message_sequence: None,
                    text,
                    truncated,
                },
            )?;
        }
        // Deleting a queue entry changes the temporary index scanned above.
        // Wait for the cursor to finish before retiring any keys.
        for id in indexed {
            self.db
                .prepare_cached("DELETE FROM workspace_index_pending WHERE conversation_id=?1")
                .map_err(err)?
                .execute([id])
                .map_err(err)?;
        }
        let messages: Vec<(i64, String, String)> = self
            .db
            .prepare_cached(
                "SELECT p.sequence,m.conversation_id,m.body FROM workspace_message_pending p
                 CROSS JOIN messages m ON m.sequence=p.sequence
                 ORDER BY p.sequence LIMIT ?1",
            )
            .map_err(err)?
            .query_map([BACKFILL_BATCH], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        for (sequence, id, text) in messages {
            index_api_message(&self.db, &ConversationId(id), sequence, &text)?;
        }
        Ok(())
    }

    pub(in crate::agent_workspace) fn catalog_page(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> Result<WorkspaceReply, String> {
        let limit = limit.clamp(1, 256);
        let cursor = before.map(to_i64).transpose()?.unwrap_or(i64::MAX);
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT c.id,c.row_json,c.active_nonce,j.nonce,j.snapshot,c.numeric_id
                 FROM conversations c LEFT JOIN api_jobs j ON j.id=c.id
                 WHERE c.numeric_id<?1 ORDER BY c.numeric_id DESC LIMIT ?2",
            )
            .map_err(err)?;
        let mut records = stmt.query(params![cursor, limit as i64 + 1]).map_err(err)?;
        let mut rows = Vec::with_capacity(limit);
        let mut next_before = None;
        while let Some(record) = records.next().map_err(err)? {
            rows.push(Self::catalog_row(record)?);
            if rows.len() == limit {
                let last = record.get::<_, i64>("numeric_id").map_err(err)?;
                if records.next().map_err(err)?.is_some() {
                    next_before = Some(last as u64);
                }
                break;
            }
        }
        let total: i64 = self
            .db
            .query_row("SELECT count(*) FROM conversations", [], |r| r.get(0))
            .map_err(err)?;
        Ok(WorkspaceReply::CatalogPage {
            rows,
            next_before,
            total: total as usize,
        })
    }

    fn stored_row(record: &rusqlite::Row<'_>) -> Result<WorkspaceRow, String> {
        // All catalog projections select the stored ID and row JSON first.
        let id = record.get_ref(0).map_err(err)?.as_str().map_err(err)?;
        let json = record.get_ref(1).map_err(err)?.as_str().map_err(err)?;
        Self::decode_row(id, json)
    }

    pub(super) fn decode_row(id: &str, json: &str) -> Result<WorkspaceRow, String> {
        let row: WorkspaceRow = serde_json::from_str(json).map_err(err)?;
        if row.id.0 != id {
            return Err("Catalog row belongs to another workspace conversation".into());
        }
        Ok(row)
    }

    pub(super) fn catalog_row(record: &rusqlite::Row<'_>) -> Result<WorkspaceRow, String> {
        let mut row = Self::stored_row(record)?;
        if row.kind == ConversationKind::Api {
            Self::apply_api_state(&mut row, record)?;
        }
        Ok(row)
    }

    fn apply_api_state(row: &mut WorkspaceRow, record: &rusqlite::Row<'_>) -> Result<(), String> {
        let column = |name: &str| {
            record
                .get_ref(name)
                .map_err(err)?
                .as_str_or_null()
                .map_err(err)
        };
        let active = column("active_nonce")?;
        if let Some(json) = column("snapshot")? {
            let snapshot = serde_json::from_str(json).map_err(err)?;
            row.apply_api_snapshot(&snapshot)?;
            let hosted_nonce = column("nonce")?.ok_or("Missing API job nonce")?;
            // An unacknowledged legacy writer is not the settled host job.
            if active.is_some_and(|nonce| nonce != hosted_nonce || !snapshot.state.is_live())
                || (active.is_none() && snapshot.state.is_live())
            {
                row.runtime = RuntimeState::Conflict;
            }
        } else {
            row.facts.capabilities = crate::agent_workspace::WorkspaceCapabilities::api();
            row.runtime = if active.is_some() {
                RuntimeState::Running
            } else {
                RuntimeState::Idle
            };
        }
        Ok(())
    }

    // Search hydrates once per run of matching documents. Joining the snapshot
    // to every candidate would repeatedly copy a potentially large result.
    fn hydrate_row(&self, row: &mut WorkspaceRow) -> Result<(), String> {
        if row.kind != ConversationKind::Api {
            return Ok(());
        }
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT c.active_nonce,j.nonce,j.snapshot
                 FROM conversations c LEFT JOIN api_jobs j ON j.id=c.id WHERE c.id=?1",
            )
            .map_err(err)?;
        let mut records = stmt.query([&row.id.0]).map_err(err)?;
        let record = records
            .next()
            .map_err(err)?
            .ok_or("Missing API conversation")?;
        Self::apply_api_state(row, record)
    }

    pub(super) fn search(
        &self,
        request: &WorkspaceSearchRequest,
    ) -> Result<WorkspaceSearchPage, String> {
        self.search_with(request, |_| {})
    }

    pub(in crate::agent_workspace) fn search_with(
        &self,
        request: &WorkspaceSearchRequest,
        mut project: impl FnMut(&mut WorkspaceRow),
    ) -> Result<WorkspaceSearchPage, String> {
        let query = WorkspaceQuery::parse(&request.query)?;
        self.advance_search_index()?;
        let limit = request.limit.clamp(1, WORKSPACE_SEARCH_LIMIT);
        let cursor = request.before.map(to_i64).transpose()?.unwrap_or(i64::MAX);
        let mut hydrate = |mut row: WorkspaceRow| -> Result<_, String> {
            self.hydrate_row(&mut row)?;
            project(&mut row);
            let text = RowText::new(&row);
            Ok((row, text))
        };
        let include_archived = request.include_archived || query.includes_archived();
        let empty_page = || {
            Ok(WorkspaceSearchPage {
                coverage: self.search_coverage()?,
                ..Default::default()
            })
        };
        let scope = if let Some(id) = &request.conversation {
            let Some(row) = self.row(id)? else {
                return empty_page();
            };
            let (row, text) = hydrate(row)?;
            if row.archived && !include_archived {
                return empty_page();
            }
            let Some(residual) = query.for_conversation(&row, &text) else {
                return empty_page();
            };
            Some((row, text, residual))
        } else {
            None
        };
        let filter = scope.as_ref().map_or(&query, |(_, _, residual)| residual);
        let (sql, fts) = candidate_sql(filter, scope.is_some());
        let mut statement = self.db.prepare_cached(&sql).map_err(err)?;
        statement.raw_bind_parameter(1, cursor).map_err(err)?;
        if let Some(id) = &request.conversation {
            statement.raw_bind_parameter(2, &id.0).map_err(err)?;
        }
        statement
            .raw_bind_parameter(3, SEARCH_SCAN_LIMIT as i64 + 1)
            .map_err(err)?;
        for (index, phrase) in fts.into_iter().enumerate() {
            statement
                .raw_bind_parameter(4 + index, phrase)
                .map_err(err)?;
        }
        let mut values = statement.raw_query();
        let mut hits = Vec::new();
        let mut last_scanned = None;
        let mut next_before = None;
        let mut scanned = 0;
        let mut cached: Option<(WorkspaceRow, RowText)> = None;
        while let Some(value) = values.next().map_err(err)? {
            if scanned >= SEARCH_SCAN_LIMIT || hits.len() >= limit {
                next_before = last_scanned;
                break;
            }
            let document_id: i64 = value.get(0).map_err(err)?;
            last_scanned = Some(document_id as u64);
            scanned += 1;
            let column = |index: usize| value.get_ref(index).map_err(err)?.as_str().map_err(err);
            let (row, text) = if let Some((row, text, _)) = &scope {
                (row, text)
            } else {
                let id = column(8)?;
                let (row, text) = match &cached {
                    Some((row, text)) if row.id.0 == id => (row, text),
                    _ => {
                        let row = Self::decode_row(id, column(7)?)?;
                        let (row, text) = cached.insert(hydrate(row)?);
                        (&*row, &*text)
                    }
                };
                if row.archived && !include_archived {
                    continue;
                }
                (row, text)
            };
            let body = DocumentText::new(column(5)?);
            if !filter.matches_text(row, text, Some(&body)) {
                continue;
            }
            let sequence: Option<i64> = value.get(4).map_err(err)?;
            hits.push(WorkspaceSearchHit {
                row: row.clone(),
                anchor: WorkspaceSearchAnchor {
                    event_id: value.get(1).map_err(err)?,
                    revision: value.get(2).map_err(err)?,
                    message_sequence: sequence.map(|n| n as u64),
                },
                source: serde_json::from_str(column(3)?).map_err(err)?,
                snippet: body.snippet(&query),
                truncated: value.get(6).map_err(err)?,
            });
        }
        Ok(WorkspaceSearchPage {
            hits,
            next_before,
            coverage: self.search_coverage()?,
        })
    }

    fn search_coverage(&self) -> Result<SearchCoverage, String> {
        let count = |sql| {
            self.db
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .map(|n| n as usize)
                .map_err(err)
        };
        Ok(SearchCoverage {
            conversations: count("SELECT count(*) FROM conversations")?,
            indexed_documents: count("SELECT count(*) FROM workspace_text")?,
            pending_conversations: count("SELECT count(*) FROM workspace_index_pending")?,
            pending_messages: count("SELECT count(*) FROM workspace_message_pending")?,
            external_documents: count(
                r#"SELECT count(*) FROM workspace_text WHERE source IN ('"ProviderHistory"','"ImportedHistory"')"#,
            )?,
            provider_history_complete: false,
        })
    }

    pub(super) fn read_search_document(
        &self,
        conversation: &ConversationId,
        event_id: &str,
        revision: &str,
    ) -> Result<WorkspaceTextDocument, String> {
        check_text(event_id, 512, "search event identity")?;
        check_text(revision, 256, "search revision")?;
        let record: Option<(String, Option<i64>, String, bool)> = self.db.query_row(
            "SELECT source,message_sequence,body,truncated FROM workspace_text WHERE conversation_id=?1 AND event_id=?2 AND revision=?3",
            params![conversation.0, event_id, revision], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().map_err(err)?;
        let (source, sequence, text, truncated) = record.ok_or("This indexed revision changed or was deleted. Refresh search to inspect the current evidence.")?;
        Ok(WorkspaceTextDocument {
            conversation: conversation.clone(),
            event_id: event_id.into(),
            revision: revision.into(),
            source: serde_json::from_str(&source).map_err(err)?,
            message_sequence: sequence.map(|n| n as u64),
            text,
            truncated,
        })
    }

    pub(super) fn index_external_text(
        &self,
        documents: Vec<WorkspaceTextDocument>,
    ) -> Result<(), String> {
        if documents.len() > WORKSPACE_TEXT_BATCH {
            return Err("Search import exceeds its 32-record batch limit".into());
        }
        for document in &documents {
            if !matches!(
                document.source,
                SearchSource::ImportedHistory | SearchSource::ProviderHistory
            ) || !document.event_id.starts_with("external:")
                || document.message_sequence.is_some()
                || document.text.len() > WORKSPACE_TEXT_BYTES
                || self.row(&document.conversation)?.is_none()
            {
                return Err("History imports need an existing conversation, an external: event identity, bounded text and read-only provenance".into());
            }
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(err)?;
        for document in &documents {
            put_document(&tx, document)?;
        }
        tx.commit().map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Store, Paths) {
        let paths =
            Paths::at(std::env::temp_dir().join(format!("jterm-search-{}", uuid::Uuid::new_v4())))
                .unwrap();
        (Store::open(&paths).unwrap(), paths)
    }
    fn chat(store: &mut Store, title: &str) -> ConversationId {
        let WorkspaceReply::Chat { chat } = store
            .command(WorkspaceCommand::CreateChat {
                title: title.into(),
            })
            .unwrap()
        else {
            panic!("chat")
        };
        chat.row.id
    }
    fn document(
        id: &ConversationId,
        event: &str,
        revision: &str,
        text: &str,
    ) -> WorkspaceTextDocument {
        WorkspaceTextDocument {
            conversation: id.clone(),
            event_id: format!("external:{event}"),
            revision: revision.into(),
            source: SearchSource::ImportedHistory,
            message_sequence: None,
            text: text.into(),
            truncated: false,
        }
    }
    #[test]
    fn unicode_search_revision_and_delete_are_exact_and_read_only() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "索引项目");
        store
            .index_external_text(vec![
                document(&id, "first", "1", "支持中文搜索和 café 结果"),
                document(&id, "second", "1", "Another unrelated document"),
            ])
            .unwrap();
        let page = store
            .search(&WorkspaceSearchRequest {
                query: "中文".into(),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.hits.len(), 1);
        let anchor = &page.hits[0].anchor;
        assert!(store
            .read_search_document(&id, &anchor.event_id, &anchor.revision)
            .unwrap()
            .text
            .contains("中文"));
        assert!(store
            .index_external_text(vec![document(
                &id,
                "first",
                "1",
                "changed under the same revision"
            )])
            .is_err());
        assert!(store
            .read_search_document(&id, &anchor.event_id, &anchor.revision)
            .unwrap()
            .text
            .contains("中文"));
        store
            .index_external_text(vec![document(&id, "first", "2", "replacement evidence")])
            .unwrap();
        assert!(store
            .read_search_document(&id, &anchor.event_id, &anchor.revision)
            .is_err());
        assert!(store
            .search(&WorkspaceSearchRequest {
                query: "中文".into(),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .hits
            .is_empty());
        store
            .command(WorkspaceCommand::Delete { id: id.clone() })
            .unwrap();
        assert!(store
            .search(&WorkspaceSearchRequest {
                query: "replacement".into(),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .hits
            .is_empty());
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn version_changes_preserve_postings_and_rollback_with_the_batch() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "project");
        let mut record = document(&id, "a", "1", "ne\redle");
        store.index_external_text(vec![record.clone()]).unwrap();
        let sql = "SELECT rowid FROM workspace_text_fts WHERE workspace_text_fts MATCH 'needle'";
        let row_id = || store.db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let original = row_id();
        // Compare the stored body after scrubbing. Metadata-only revisions
        // should touch one document and none of the FTS shadow tables.
        record.text = "needle".into();
        record.truncated = true;
        for (revision, source) in [
            ("2", SearchSource::ImportedHistory),
            ("3", SearchSource::ProviderHistory),
        ] {
            record.revision = revision.into();
            record.source = source;
            let before = store.db.total_changes();
            store.index_external_text(vec![record.clone()]).unwrap();
            assert_eq!(store.db.total_changes() - before, 1);
            assert_eq!(row_id(), original);
            let stored = store
                .read_search_document(&id, "external:a", revision)
                .unwrap();
            assert_eq!(stored.source, source);
            assert_eq!(stored.text, "needle");
            assert!(stored.truncated);
        }
        assert!(store.read_search_document(&id, "external:a", "1").is_err());

        let mut next = record.clone();
        next.revision = "4".into();
        let mut conflicting = next.clone();
        conflicting.truncated = false;
        assert!(store
            .index_external_text(vec![next.clone(), conflicting])
            .is_err());
        assert!(
            store
                .read_search_document(&id, "external:a", "3")
                .unwrap()
                .truncated
        );

        next.text = "replacement".into();
        store.index_external_text(vec![next]).unwrap();
        store.db.execute_batch(
            "INSERT INTO workspace_text_fts(workspace_text_fts,rank) VALUES('integrity-check',1)",
        ).unwrap();
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn bounded_search_text_keeps_line_breaks_and_clips_on_utf8_boundaries() {
        let input = "中\t文\n\r\u{202e}\x1b☕";
        assert_eq!(bounded_text(input), ("中\t文\n☕".into(), false));
        let prefix = "a".repeat(WORKSPACE_TEXT_BYTES - 1);
        assert_eq!(bounded_text(&format!("{prefix}界")), (prefix, true));
    }

    #[test]
    fn backfill_keeps_newest_first_order_across_the_batch_boundary() {
        let (mut store, paths) = fixture();
        let ids: Vec<_> = (0..BACKFILL_BATCH + 2)
            .map(|n| chat(&mut store, &format!("Project {n}")).0)
            .collect();
        store.advance_search_index().unwrap();
        assert_eq!(store.search_coverage().unwrap().pending_conversations, 2);
        store.advance_search_index().unwrap();
        assert_eq!(store.search_coverage().unwrap().pending_conversations, 0);
        let indexed = store
            .db
            .prepare("SELECT conversation_id FROM workspace_text ORDER BY document_id")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(indexed.iter().eq(ids.iter().rev()));
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn legacy_pending_ids_rebuild_in_numeric_order_and_admit_new_work_between_batches() {
        let (mut store, paths) = fixture();
        let ids: Vec<_> = (0..=BACKFILL_BATCH)
            .map(|n| chat(&mut store, &format!("Legacy {n}")).0)
            .collect();
        drop(store);

        // An older writer knows only the string-keyed queue. Its insertion
        // order can be unrelated to the catalog's stable numeric IDs.
        let legacy = Connection::open(paths.state.join("workspace.sqlite3")).unwrap();
        legacy
            .execute_batch(
                "DELETE FROM workspace_index_pending;
             INSERT INTO workspace_index_pending
                 SELECT id FROM conversations ORDER BY numeric_id DESC;",
            )
            .unwrap();
        drop(legacy);

        let mut store = Store::open(&paths).unwrap();
        store.advance_search_index().unwrap();
        assert_eq!(store.search_coverage().unwrap().pending_conversations, 1);
        let newest = chat(&mut store, "New arrival");
        store.advance_search_index().unwrap();
        let indexed = store
            .db
            .prepare("SELECT conversation_id FROM workspace_text ORDER BY document_id")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut expected: Vec<_> = ids.into_iter().rev().collect();
        expected.insert(BACKFILL_BATCH, newest.0);
        assert_eq!(indexed, expected);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn pending_order_tracks_edits_cascades_and_atomic_message_rollback() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "Original title");
        store.advance_search_index().unwrap();
        let pending_keys = || {
            store
                .db
                .query_row(
                    "SELECT count(*) FROM temp.workspace_metadata_order",
                    [],
                    |r| r.get::<_, usize>(0),
                )
                .unwrap()
        };
        assert_eq!(pending_keys(), 0);
        for title in ["First edit", "Second edit"] {
            store
                .mutate_row(&id, |row| row.title = title.into())
                .unwrap();
        }
        let mut doomed = store.row(&id).unwrap().unwrap();
        doomed.id = ConversationId("jterm:api:doomed".into());
        store.upsert_runtime_row(&doomed).unwrap();
        assert_eq!(pending_keys(), 2);
        store
            .db
            .execute("DELETE FROM conversations WHERE id=?1", [&doomed.id.0])
            .unwrap();
        assert_eq!(pending_keys(), 1);

        store
            .db
            .execute(
                "INSERT INTO messages(conversation_id,role,body)
                          VALUES(?1,'user','first'),(?1,'assistant','second')",
                [&id.0],
            )
            .unwrap();
        store
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER fail_message BEFORE INSERT ON workspace_text
             WHEN new.message_sequence IS NOT NULL BEGIN SELECT RAISE(ABORT,'fail'); END;",
            )
            .unwrap();
        let before = store.search_coverage().unwrap();
        assert!(store.advance_search_index().is_err());
        assert_eq!(store.search_coverage().unwrap(), before);
        assert_eq!(pending_keys(), 1);
        store.db.execute_batch("DROP TRIGGER fail_message").unwrap();
        store.advance_search_index().unwrap();
        assert_eq!(pending_keys(), 0);
        let bodies = store
            .db
            .prepare("SELECT body FROM workspace_text ORDER BY document_id")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(bodies[0].contains("Second edit"));
        assert_eq!(&bodies[1..], &["first", "second"]);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn failed_commit_restores_durable_and_temporary_queues_for_retry() {
        let (mut store, paths) = fixture();
        let older = chat(&mut store, "First");
        let newer = chat(&mut store, "Second");
        let expected = [newer.0.clone(), older.0.clone()];
        let ids = |sql: &str| {
            store
                .db
                .prepare(sql)
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let durable = "SELECT p.conversation_id FROM workspace_index_pending p
                       JOIN conversations c ON c.id=p.conversation_id ORDER BY c.numeric_id DESC";
        let temporary = "SELECT c.id FROM temp.workspace_metadata_order p
                         JOIN conversations c ON c.numeric_id=p.numeric_id ORDER BY p.numeric_id DESC";
        let indexed = "SELECT conversation_id FROM workspace_text ORDER BY document_id";
        store
            .db
            .execute_batch(
                "CREATE TEMP TABLE allowed (id INTEGER PRIMARY KEY);
             CREATE TEMP TABLE deferred_check (
                 id INTEGER REFERENCES allowed(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TEMP TRIGGER fail_index_commit AFTER INSERT ON main.workspace_text BEGIN
                 INSERT INTO deferred_check VALUES(1);
             END;",
            )
            .unwrap();
        // Only COMMIT checks this constraint, after the batch has been dequeued.
        let error = store.advance_search_index().unwrap_err();
        assert!(error.contains("FOREIGN KEY constraint failed"), "{error}");
        assert!(store.db.is_autocommit());
        assert_eq!(ids(durable), expected);
        assert_eq!(ids(temporary), expected);
        assert!(ids(indexed).is_empty());
        let record = document(&older, "pending", "1", "external");
        let error = store.index_external_text(vec![record.clone()]).unwrap_err();
        assert!(error.contains("FOREIGN KEY constraint failed"), "{error}");
        assert!(store.db.is_autocommit());
        assert!(ids(indexed).is_empty());

        store
            .db
            .execute_batch("DROP TRIGGER fail_index_commit")
            .unwrap();
        store.advance_search_index().unwrap();
        assert!(ids(durable).is_empty());
        assert!(ids(temporary).is_empty());
        assert_eq!(ids(indexed), expected);
        store.index_external_text(vec![record]).unwrap();
        assert_eq!(store.search_coverage().unwrap().external_documents, 1);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn idle_search_needs_no_write_lock_and_message_only_work_is_not_skipped() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "Archive");
        store.advance_search_index().unwrap();
        let request = WorkspaceSearchRequest {
            query: "body:needle".into(),
            limit: 10,
            ..Default::default()
        };
        store.db.execute_batch("PRAGMA query_only=ON").unwrap();
        assert!(store.search(&request).unwrap().hits.is_empty());
        store.db.execute_batch("PRAGMA query_only=OFF").unwrap();
        store
            .db
            .execute(
                "INSERT INTO messages(conversation_id,role,body)
                          VALUES(?1,'user','needle')",
                [&id.0],
            )
            .unwrap();
        let before = store.search_coverage().unwrap();
        assert_eq!(before.pending_conversations, 0);
        assert_eq!(before.pending_messages, 1);
        let page = store.search(&request).unwrap();
        assert_eq!(page.coverage.pending_messages, 0);
        assert_eq!(page.hits.len(), 1);
        assert_eq!(page.hits[0].row.id, id);
        assert_eq!(page.hits[0].source, SearchSource::ApiMessage);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn reopening_backfills_external_coverage_and_tracks_source_changes() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "project");
        let mut record = document(&id, "a", "1", "needle");
        store.index_external_text(vec![record.clone()]).unwrap();
        store.advance_search_index().unwrap();
        // Simulate an existing workspace on the same schema version.
        store
            .db
            .execute_batch("DROP INDEX workspace_text_external")
            .unwrap();
        drop(store);

        let mut store = Store::open(&paths).unwrap();
        let indexed: bool = store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='workspace_text_external' AND type='index')",
            [], |r| r.get(0),
        ).unwrap();
        assert!(indexed);
        let coverage = store.search_coverage().unwrap();
        assert_eq!(coverage.indexed_documents, 2);
        assert_eq!(coverage.external_documents, 1);
        for (revision, source, count) in [
            ("2", SearchSource::NativeTurn, 0),
            ("3", SearchSource::ProviderHistory, 1),
        ] {
            record.revision = revision.into();
            record.source = source;
            put_document(&store.db, &record).unwrap();
            assert_eq!(store.search_coverage().unwrap().external_documents, count);
        }
        store.command(WorkspaceCommand::Delete { id }).unwrap();
        assert_eq!(store.search_coverage().unwrap().external_documents, 0);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn fts_keeps_metadata_matches_and_cursor_excludes_new_rows() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "orchard project");
        store
            .index_external_text(vec![
                document(&id, "a", "1", "first needle"),
                document(&id, "b", "1", "second needle"),
            ])
            .unwrap();
        let page = store
            .search(&WorkspaceSearchRequest {
                query: "orchard needle".into(),
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.hits.len(), 1);
        assert!(page.next_before.is_some());
        store
            .index_external_text(vec![document(&id, "c", "1", "new needle")])
            .unwrap();
        let next = store
            .search(&WorkspaceSearchRequest {
                query: "orchard needle".into(),
                before: page.next_before,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(next.hits.len(), 1);
        assert_ne!(next.hits[0].anchor.event_id, page.hits[0].anchor.event_id);
        assert_ne!(next.hits[0].anchor.event_id, "external:c");
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }
    #[test]
    fn body_and_free_phrases_narrow_before_the_scan_limit() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "orchard compiler graphics workspace");
        let text = format!(
            "{} needle phrase and a \"quoted\" note",
            "prefix ".repeat(80)
        );
        let other = chat(&mut store, "orchard two");
        store
            .index_external_text(vec![
                document(&id, "old", "1", &text),
                document(&id, "new", "1", &text),
                document(&other, "other", "1", &text),
            ])
            .unwrap();
        // An entire scan page matches just one of the required phrases.
        store
            .db
            .execute(
                r#"WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
               INSERT INTO workspace_text(conversation_id,event_id,revision,source,body)
               SELECT ?2,'external:'||i,'1','"ImportedHistory"','needle phrase' FROM n"#,
                params![SEARCH_SCAN_LIMIT as i64, id.0],
            )
            .unwrap();
        for query in [
            r#"orchard body:"needle phrase" content:"a \"quoted\" note" -body:other"#,
            r#"orchard "needle phrase" "a \"quoted\" note" -body:other"#,
            r#"orchard body:"needle phrase" "a \"quoted\" note" -body:other"#,
            // Four longer terms match metadata. The shorter fifth term
            // must still narrow the scoped scan before the page limit.
            "orchard compiler graphics workspace quoted",
        ] {
            let mut request = WorkspaceSearchRequest {
                query: query.into(),
                conversation: Some(id.clone()),
                limit: 1,
                ..Default::default()
            };
            let page = store.search(&request).unwrap();
            assert_eq!(page.hits.len(), 1, "{query}");
            assert_eq!(page.hits[0].anchor.event_id, "external:new");
            assert!(page.hits[0].snippet.contains("needle phrase"));
            assert!(page.next_before.is_some());
            request.before = page.next_before;
            let next = store.search(&request).unwrap();
            assert_eq!(next.hits.len(), 1);
            assert_eq!(next.hits[0].anchor.event_id, "external:old");
            assert!(next.next_before.is_none());
        }
        for query in [
            "title:missing body:needle",
            "-orchard",
            "kind:cli",
            "is:live",
        ] {
            let page = store
                .search(&WorkspaceSearchRequest {
                    conversation: Some(id.clone()),
                    query: query.into(),
                    ..Default::default()
                })
                .unwrap();
            assert!(page.hits.is_empty());
            // No later document can change this metadata decision.
            assert_eq!(page.next_before, None, "{query}");
            assert_eq!(page.coverage.conversations, 2);
        }
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn scoped_snippets_keep_the_original_free_and_body_priorities() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "orchard");
        let text = format!("orchard {} plum {} pear", "a".repeat(400), "b".repeat(400));
        store
            .index_external_text(vec![document(&id, "fruit", "1", &text)])
            .unwrap();
        for (query, expected) in [
            ("orchard plum", "orchard"),
            ("orchard plum body:pear", "pear"),
        ] {
            let page = store
                .search(&WorkspaceSearchRequest {
                    query: query.into(),
                    conversation: Some(id.clone()),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(page.hits.len(), 1);
            assert!(page.hits[0].snippet.contains(expected));
        }
        drop(store);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn search_rejects_documents_attributed_to_another_stored_identity() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "original");
        let other = chat(&mut store, "other");
        store.advance_search_index().unwrap();
        // Corrupt only the embedded identity so metadata backfill is idle.
        store
            .db
            .execute(
                "UPDATE conversations SET row_json=json_set(row_json,'$.id',?2) WHERE id=?1",
                params![id.0, other.0],
            )
            .unwrap();
        for conversation in [None, Some(id)] {
            let result = store.search(&WorkspaceSearchRequest {
                query: "body:original".into(),
                conversation,
                ..Default::default()
            });
            assert!(result
                .unwrap_err()
                .contains("another workspace conversation"));
        }
        drop(store);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    #[ignore = "SQLite scoped document search over one full scan page"]
    fn scoped_search_benchmark() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "orchard graphics compiler");
        store.advance_search_index().unwrap();
        store.db.execute(
            r#"WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?1)
               INSERT INTO workspace_text(conversation_id,event_id,revision,source,body)
               SELECT ?2,'external:'||i,'1','"ImportedHistory"',printf('build log for package %08d',i)
               FROM n"#,
            params![SEARCH_SCAN_LIMIT, id.0],
        ).unwrap();
        for (query, expected) in [
            ("orchard graphics compiler kind:api zz", 0),
            ("title:missing body:build", 0),
            ("-orchard", 0),
            ("body:zz", 0),
            ("body:package", 100),
            ("body:missing", 0),
        ] {
            let request = WorkspaceSearchRequest {
                conversation: Some(id.clone()),
                limit: 100,
                query: query.into(),
                ..Default::default()
            };
            let mut times = Vec::new();
            for round in 0..=21 {
                let start = std::time::Instant::now();
                let page = store.search(&request).unwrap();
                let elapsed = start.elapsed();
                assert_eq!(page.hits.len(), expected);
                if round > 0 {
                    times.push(elapsed.as_nanos());
                }
            }
            times.sort_unstable();
            println!("{query}: median {} ns", times[times.len() / 2]);
        }
        drop(store);
        std::fs::remove_dir_all(paths.state).unwrap();
    }

    #[test]
    fn scoped_search_reuses_one_live_projection_and_reports_empty_coverage() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "stored title");
        let other = chat(&mut store, "live title");
        store
            .index_external_text(vec![
                document(&id, "a", "1", "needle"),
                document(&other, "b", "1", "needle"),
                document(&id, "c", "1", "needle"),
            ])
            .unwrap();
        let mut request = WorkspaceSearchRequest {
            query: "live needle".into(),
            conversation: Some(id.clone()),
            limit: 10,
            ..Default::default()
        };
        let mut projections = 0;
        let page = store
            .search_with(&request, |row| {
                projections += 1;
                row.title = "live title".into();
            })
            .unwrap();
        assert_eq!(projections, 1);
        assert_eq!(page.hits.len(), 2);
        assert!(page
            .hits
            .iter()
            .all(|hit| hit.row.id == id && hit.row.title == "live title"));
        assert!(page.next_before.is_none());
        let refreshed = store.search(&request).unwrap();
        assert!(refreshed.hits.is_empty());
        assert_eq!(refreshed.coverage, page.coverage);
        request.conversation = Some(ConversationId("unknown".into()));
        let missing = store
            .search_with(&request, |_| panic!("unknown scope"))
            .unwrap();
        assert!(missing.hits.is_empty() && missing.next_before.is_none());
        assert_eq!(missing.coverage, page.coverage);

        store
            .command(WorkspaceCommand::Archive {
                id: id.clone(),
                archived: true,
            })
            .unwrap();
        request.query = "stored needle".into();
        request.conversation = Some(id);
        assert!(store.search(&request).unwrap().hits.is_empty());
        request.include_archived = true;
        assert_eq!(store.search(&request).unwrap().hits.len(), 2);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn free_phrases_can_swap_between_metadata_and_body_on_later_pages() {
        let (mut store, paths) = fixture();
        let first = chat(&mut store, "中文项目");
        let second = chat(&mut store, "Needle phrase");
        let both = chat(&mut store, "中文项目 needle phrase");
        store
            .index_external_text(vec![
                document(&first, "a", "1", "the needle phrase"),
                document(&second, "b", "1", "来自中文项目"),
                document(&both, "c", "1", "unrelated"),
                document(&first, "d", "1", "中文项目 only"),
            ])
            .unwrap();
        // The metadata rows are indexed after the documents and remain
        // relevant even when their own document IDs have passed the cursor.
        let mut request = WorkspaceSearchRequest {
            query: r#"中文项目 "needle phrase" -unwanted"#.into(),
            limit: 1,
            ..Default::default()
        };
        for expected in ["metadata", "external:c", "external:b", "external:a"] {
            let page = store.search(&request).unwrap();
            assert_eq!(page.hits.len(), 1);
            assert_eq!(page.hits[0].anchor.event_id, expected);
            assert_eq!(page.next_before.is_some(), expected != "external:a");
            request.before = page.next_before;
        }
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn quoted_metadata_with_a_carriage_return_survives_fts_narrowing() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "orchard\rwest");
        store
            .index_external_text(vec![document(&id, "a", "1", "needle")])
            .unwrap();
        for query in ["\"orchard\rwest\" needle", "\"d\rw\" needle"] {
            let page = store
                .search(&WorkspaceSearchRequest {
                    query: query.into(),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(page.hits.len(), 1, "{query:?}");
            assert_eq!(page.hits[0].anchor.event_id, "external:a");
        }
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn bounded_fts_plan_preserves_all_residual_constraints() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "project");
        let terms: Vec<_> = (0..64).map(|i| format!("word{i:02}")).collect();
        let query = terms.join(" ");
        let parsed = WorkspaceQuery::parse(&query).unwrap();
        let (_, bindings) = candidate_sql(&parsed, false);
        assert_eq!(bindings.len(), FREE_PHRASE_LIMIT);
        let duplicate = WorkspaceQuery::parse("word word body:word body:phrase").unwrap();
        assert_eq!(candidate_sql(&duplicate, false).1.len(), 1);
        store
            .index_external_text(vec![
                document(&id, "full", "1", &query),
                document(&id, "partial", "1", &terms[..63].join(" ")),
            ])
            .unwrap();
        let page = store
            .search(&WorkspaceSearchRequest {
                query,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.hits.len(), 1);
        assert_eq!(page.hits[0].anchor.event_id, "external:full");
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn residuals_keep_unicode_matches_and_refresh_projection_each_page() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "project");
        store
            .index_external_text(vec![
                document(&id, "a", "1", "skİ 中文 x\u{37f}z"),
                document(&id, "b", "1", "skİ 中文 x\u{37f}z"),
                document(&id, "c", "1", "skİ 中文 x\u{37f}z exclude"),
            ])
            .unwrap();
        let mut projections = 0;
        for query in [
            "body:ski -exclude",
            "body:skİ -body:exclude",
            "content:中文 -exclude",
            // SQLite does not recognize the newer uppercase Greek yot.
            "body:x\u{3f3}z -exclude",
        ] {
            let expected = format!("project {}", projections + 1);
            let page = store
                .search_with(
                    &WorkspaceSearchRequest {
                        query: query.into(),
                        limit: 10,
                        ..Default::default()
                    },
                    |row| {
                        projections += 1;
                        row.title = format!("project {projections}");
                    },
                )
                .unwrap();
            assert_eq!(page.hits.len(), 2, "{query}");
            assert!(page.hits.iter().all(|hit| hit.row.title == expected));
        }
        assert_eq!(projections, 4);
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn unindexed_metadata_does_not_hide_already_indexed_documents() {
        let (mut store, paths) = fixture();
        let id = chat(&mut store, "orchard");
        store
            .index_external_text(vec![document(&id, "old", "1", "other words")])
            .unwrap();
        for n in 0..2 * BACKFILL_BATCH {
            chat(&mut store, &format!("Recent {n}"));
        }
        for (conversation, pending) in [(None, BACKFILL_BATCH + 1), (Some(id), 1)] {
            let page = store
                .search(&WorkspaceSearchRequest {
                    query: "orchard other words".into(),
                    conversation,
                    limit: 10,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(page.coverage.pending_conversations, pending);
            assert_eq!(page.hits.len(), 1);
            assert_eq!(page.hits[0].anchor.event_id, "external:old");
        }
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn catalog_and_search_agree_on_api_admission_and_snapshot_identity() {
        use crate::agent_workspace::{ApiSnapshot, ApiState};
        let (mut store, paths) = fixture();
        let cases = [
            (None, Some(ApiState::Completed), RuntimeState::Idle),
            (Some("job"), Some(ApiState::Running), RuntimeState::Running),
            (None, Some(ApiState::Running), RuntimeState::Conflict),
            (
                Some("other"),
                Some(ApiState::Running),
                RuntimeState::Conflict,
            ),
            (
                Some("job"),
                Some(ApiState::Completed),
                RuntimeState::Conflict,
            ),
            (Some("legacy"), None, RuntimeState::Running),
            (None, None, RuntimeState::Idle),
        ];
        let ids: Vec<_> = (0..cases.len())
            .map(|n| chat(&mut store, &format!("Catalogfixture {n}")))
            .collect();
        for (id, (active, state, _)) in ids.iter().zip(cases) {
            store
                .db
                .execute(
                    "UPDATE conversations SET active_nonce=?1 WHERE id=?2",
                    params![active, id.0],
                )
                .unwrap();
            if let Some(state) = state {
                let snapshot = ApiSnapshot {
                    id: id.clone(),
                    epoch: 1,
                    sequence: 42,
                    state,
                    user_text: String::new(),
                    submitted_draft_revision: 0,
                    preview: String::new(),
                    result: None,
                    error: None,
                };
                store
                    .db
                    .execute(
                        "INSERT INTO api_jobs(id,epoch,nonce,draft_revision,snapshot)
                         VALUES(?1,1,'job',0,?2)",
                        params![id.0, serde_json::to_string(&snapshot).unwrap()],
                    )
                    .unwrap();
            }
        }
        let refreshed = store.rows().unwrap();
        let WorkspaceReply::CatalogPage { rows, .. } = store.catalog_page(None, 256).unwrap()
        else {
            panic!("page")
        };
        let hits = store
            .search(&WorkspaceSearchRequest {
                query: "catalogfixture".into(),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .hits;
        assert_eq!(rows.len(), cases.len());
        assert_eq!(hits.len(), cases.len());
        for ((id, (_, state, runtime)), row) in ids.iter().zip(cases).zip(rows.iter().rev()) {
            assert_eq!(&row.id, id);
            assert_eq!(row.runtime, runtime);
            assert_eq!(row.facts.api_state, state);
            assert_eq!(row.facts.source_sequence, state.map(|_| 42));
            assert!(refreshed.contains(row));
            assert!(hits.iter().any(|hit| &hit.row == row));
        }

        // A foreign snapshot must fail only when that conversation is returned.
        store
            .db
            .execute(
                "UPDATE api_jobs SET snapshot=json_set(snapshot,'$.id',?1) WHERE id=?2",
                params![ids[1].0, ids[0].0],
            )
            .unwrap();
        let WorkspaceReply::CatalogPage { next_before, .. } =
            store.catalog_page(None, cases.len() - 1).unwrap()
        else {
            panic!("page")
        };
        assert!(next_before.is_some());
        assert!(store.catalog_page(next_before, 1).is_err());
        assert!(store.rows().is_err());
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }

    #[test]
    fn pagination_has_no_legacy_catalog_cap_and_forged_sources_fail() {
        let (mut store, paths) = fixture();
        let ids: Vec<_> = (0..3)
            .map(|n| chat(&mut store, &format!("Chat {n}")))
            .collect();
        let WorkspaceReply::CatalogPage {
            rows,
            next_before,
            total,
        } = store.catalog_page(None, 2).unwrap()
        else {
            panic!("page")
        };
        assert_eq!(total, 3);
        assert_eq!(rows.len(), 2);
        let WorkspaceReply::CatalogPage {
            rows: older,
            next_before,
            ..
        } = store.catalog_page(next_before, 2).unwrap()
        else {
            panic!("page")
        };
        assert_eq!(older.len(), 1);
        assert!(next_before.is_none());
        assert_eq!(older[0].id, ids[0]);
        let mut forged = document(&ids[0], "bad", "1", "not actual validation");
        forged.source = SearchSource::Validation;
        assert!(store.index_external_text(vec![forged]).is_err());
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }
    #[test]
    fn ten_thousand_conversations_page_without_gaps_and_cold_index_reports_coverage() {
        let (store, paths) = fixture();
        store.db.execute_batch("BEGIN IMMEDIATE").unwrap();
        for n in 0..10_000 {
            let mut row = super::super::api_row(
                ConversationId(format!("jterm:api:scale-{n}")),
                &format!("Scale fixture {n}"),
            );
            if n == 0 {
                row.title = "Oldest unique evidence".into();
                row.pinned = true;
            }
            store.upsert_runtime_row(&row).unwrap();
        }
        store.db.execute_batch("COMMIT").unwrap();
        let refreshed = store.rows().unwrap();
        assert_eq!(refreshed.len(), MAX_ROWS);
        assert_eq!(refreshed[0].id.0, "jterm:api:scale-0");
        assert!(refreshed
            .iter()
            .any(|row| row.id.0 == "jterm:api:scale-9999"));
        assert!(!refreshed.iter().any(|row| row.id.0 == "jterm:api:scale-1"));
        // Move the only pin across the refresh boundary. Numeric pages must
        // keep the same order independently of the new pin.
        store
            .mutate_row(&refreshed[0].id, |row| row.pinned = false)
            .unwrap();
        let promoted = ConversationId("jterm:api:scale-1".into());
        store
            .mutate_row(&promoted, |row| row.pinned = true)
            .unwrap();
        let updated = store.rows().unwrap();
        assert_eq!(updated[0].id, promoted);
        assert!(!updated.iter().any(|row| row.id == refreshed[0].id));

        let mut before = None;
        let mut identities = std::collections::HashSet::new();
        loop {
            let WorkspaceReply::CatalogPage {
                rows,
                next_before,
                total,
            } = store.catalog_page(before, 256).unwrap()
            else {
                panic!("page")
            };
            assert_eq!(total, 10_000);
            for row in rows {
                assert_eq!(
                    row.id.0,
                    format!("jterm:api:scale-{}", 9999 - identities.len())
                );
                assert!(identities.insert(row.id));
            }
            before = next_before;
            if before.is_none() {
                break;
            }
        }
        assert_eq!(identities.len(), 10_000);
        let request = WorkspaceSearchRequest {
            query: "\"Oldest unique evidence\"".into(),
            limit: 10,
            ..Default::default()
        };
        let cold = store.search(&request).unwrap();
        assert!(cold.coverage.pending_conversations > 0);
        let mut page = cold;
        for _ in 0..160 {
            if page.coverage.pending_conversations == 0 {
                break;
            }
            page = store.search(&request).unwrap();
        }
        assert_eq!(page.coverage.pending_conversations, 0);
        assert_eq!(page.hits.len(), 1);
        assert_eq!(page.hits[0].row.id.0, "jterm:api:scale-0");
        drop(store);
        let _ = std::fs::remove_dir_all(paths.state);
    }
}

#[cfg(test)]
mod digest_compatibility_tests {
    #[test]
    fn text_revision_preserves_prefix_and_digest() {
        assert_eq!(
            super::revision("abc"),
            "text-sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_ne!(super::revision("abc"), super::revision("abc\n"));
    }
}
