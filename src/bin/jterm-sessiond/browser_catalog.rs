//! Bounded metadata projection. Execution and catalog ownership remain in Workspace.
use jterm_core::agent_workspace::{
    ConversationKind, WorkspaceClient, WorkspaceCommand, WorkspaceEvent, WorkspaceReply,
    WorkspaceRow,
};
use serde::Serialize;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_ROWS: usize = 50;
const JS_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Serialize)]
pub(super) struct Catalog {
    schema: &'static str,
    rows: Vec<Row>,
    has_more: bool,
}

#[derive(Debug, Serialize)]
struct Row {
    title: String,
    kind: &'static str,
    provider: String,
    state: &'static str,
    updated_at_ms: u64,
}

fn text(value: &str, bytes: usize) -> String {
    jterm_core::review_input::safe_inline_display(&jterm_core::redact::redact_secrets(value), bytes)
}

fn project(rows: Vec<WorkspaceRow>, next_before: Option<u64>) -> Catalog {
    let has_more = next_before.is_some() || rows.len() > MAX_ROWS;
    Catalog {
        schema: "jterm-workspace-browser/v1",
        rows: rows
            .into_iter()
            .take(MAX_ROWS)
            .map(|row| Row {
                title: text(&row.title, 256),
                kind: match row.kind {
                    ConversationKind::Api => "api",
                    ConversationKind::Cli => "cli",
                    ConversationKind::Task => "task",
                },
                provider: text(&row.provider, 64),
                state: row.runtime.label(),
                updated_at_ms: row.updated_at_ms.min(JS_SAFE_INTEGER),
            })
            .collect(),
        has_more,
    }
}

pub(super) fn read(state: &Path) -> Result<Catalog, &'static str> {
    read_with_timeout(state, TIMEOUT)
}

fn read_with_timeout(state: &Path, timeout: Duration) -> Result<Catalog, &'static str> {
    if !state.is_absolute() {
        return Err("Workspace state directory must be absolute");
    }
    let client = WorkspaceClient::for_existing_state_dir(state);
    let request = client
        .send(WorkspaceCommand::CatalogPage {
            before: None,
            limit: MAX_ROWS,
        })
        .map_err(|_| "Workspace browser catalog is unavailable")?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for WorkspaceEvent::Reply { request_id, result } in client.poll() {
            if request_id != request {
                continue;
            }
            return match result {
                Ok(WorkspaceReply::CatalogPage {
                    rows, next_before, ..
                }) => Ok(project(rows, next_before)),
                Ok(_) => Err("Workspace returned an unexpected browser catalog reply"),
                Err(_) => Err("Workspace browser catalog is unavailable"),
            };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("Workspace browser catalog timed out")
}

pub(super) fn write(catalog: &Catalog, mut output: impl Write) -> io::Result<()> {
    serde_json::to_writer(&mut output, catalog)?;
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jterm_core::agent_workspace::{ConversationId, RuntimeState, WorkspaceFacts};

    fn row() -> WorkspaceRow {
        WorkspaceRow {
            id: ConversationId("private-host-and-task-id".into()),
            kind: ConversationKind::Task,
            title: "Reviewed task".into(),
            provider: String::new(),
            cwd: "/private/working-directory".into(),
            preview: "PRIVATE_PREVIEW_TOKEN".into(),
            updated_at_ms: u64::MAX,
            archived: false,
            pinned: false,
            tags: vec!["PRIVATE_TAG".into()],
            runtime: RuntimeState::Running,
            facts: WorkspaceFacts::default(),
        }
    }

    #[test]
    fn projection_contains_only_bounded_display_fields() {
        let mut original = row();
        original.title = "界".repeat(200);
        original.provider = "🦀".repeat(100);
        let catalog = project(vec![original], Some(42));
        let mut output = Vec::new();
        write(&catalog, &mut output).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 3);
        assert_eq!(value["schema"], "jterm-workspace-browser/v1");
        assert_eq!(value["has_more"], true);
        let projected = value["rows"][0].as_object().unwrap();
        assert_eq!(projected.len(), 5);
        for key in ["title", "kind", "provider", "state"] {
            let limit = if key == "title" {
                256
            } else if key == "kind" {
                16
            } else {
                64
            };
            assert!(projected[key].as_str().unwrap().len() <= limit);
        }
        assert_eq!(projected["updated_at_ms"], JS_SAFE_INTEGER);
        assert_eq!(projected["kind"], "task");
        let serialized = String::from_utf8(output).unwrap();
        for private in [
            "private-host",
            "/private",
            "PRIVATE_PREVIEW_TOKEN",
            "PRIVATE_TAG",
        ] {
            assert!(!serialized.contains(private));
        }
    }

    #[test]
    fn projection_caps_rows_and_marks_truncated_pages() {
        let catalog = project(vec![row(); MAX_ROWS + 1], None);
        assert_eq!(catalog.rows.len(), MAX_ROWS);
        assert!(catalog.has_more);
        let catalog = project(vec![row()], None);
        assert!(!catalog.has_more);
        assert!(catalog.rows[0].provider.is_empty());
    }

    #[test]
    fn labels_redact_credentials_and_render_controls_as_text() {
        let mut original = row();
        original.title = "API_TOKEN=synthetic-browser-private-credential".into();
        original.provider = "provider\n\u{202e}suffix".into();
        let catalog = project(vec![original], None);
        assert!(!catalog.rows[0]
            .title
            .contains("synthetic-browser-private-credential"));
        assert!(!catalog.rows[0].provider.contains(['\n', '\u{202e}']));
    }
}
