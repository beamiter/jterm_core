#![cfg(target_os = "linux")]
//! Browser CLI uses real typed IPC, but never launches a Workspace or provider.
use jterm_core::agent_workspace::{
    WorkspaceClient, WorkspaceCommand, WorkspaceEvent, WorkspaceReply,
};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BINARY: &str = env!("CARGO_BIN_EXE_jterm-sessiond");

struct Fixture {
    root: PathBuf,
    state: PathBuf,
    host: Option<Child>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("jbc-{}", uuid::Uuid::new_v4().simple()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self {
            state: root.join("state"),
            root,
            host: None,
        }
    }
    fn cli(&self) -> std::process::Output {
        Command::new(BINARY)
            .arg("--jterm-browser-catalog")
            .arg(&self.state)
            .output()
            .unwrap()
    }
    fn start(&mut self) {
        self.host = Some(
            Command::new(BINARY)
                .arg("--jterm-session-host")
                .env("JTERM_WORKSPACE_STATE_DIR", &self.state)
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(File::create(self.root.join("host.log")).unwrap())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.cli().status.success() {
            assert!(
                Instant::now() < deadline,
                "explicit fixture host did not become ready"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn fake(&self) -> UnixListener {
        for path in [
            &self.state,
            &self.state.join("run"),
            &self.state.join("run/leases"),
        ] {
            fs::DirBuilder::new().mode(0o700).create(path).unwrap();
        }
        UnixListener::bind(self.state.join("run/host.sock")).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(host) = &mut self.host {
            let _ = host.kill();
            let _ = host.wait();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn request(client: &WorkspaceClient, command: WorkspaceCommand) -> WorkspaceReply {
    let id = client.send(command).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        for WorkspaceEvent::Reply { request_id, result } in client.poll() {
            if request_id == id {
                return result.unwrap();
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn unavailable_browser_never_creates_state_or_missing_runtime_directories() {
    let fixture = Fixture::new();
    let observer = WorkspaceClient::for_existing_state_dir(&fixture.state);
    assert!(observer.is_read_only());
    assert!(observer
        .send(WorkspaceCommand::CreateChat {
            title: "must not be sent".into()
        })
        .is_err());
    assert!(!WorkspaceClient::for_state_dir(&fixture.state).is_read_only());
    let output = fixture.cli();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!fixture.state.exists());
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&fixture.state)
        .unwrap();
    let output = fixture.cli();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(fs::read_dir(&fixture.state).unwrap().count(), 0);
}

#[test]
fn real_workspace_catalog_is_paged_without_changing_the_store() {
    let mut fixture = Fixture::new();
    fixture.start();
    let client = WorkspaceClient::for_state_dir(&fixture.state);
    for number in 0..51 {
        request(
            &client,
            WorkspaceCommand::CreateChat {
                title: format!("Browser fixture {number}"),
            },
        );
    }
    let before = request(
        &client,
        WorkspaceCommand::CatalogPage {
            before: None,
            limit: 100,
        },
    );
    let output = fixture.cli();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema"], "jterm-workspace-browser/v1");
    assert_eq!(result["rows"].as_array().unwrap().len(), 50);
    assert_eq!(result["has_more"], true);
    assert_eq!(result.as_object().unwrap().len(), 3);
    for row in result["rows"].as_array().unwrap() {
        let fields = row.as_object().unwrap();
        assert_eq!(fields.len(), 5);
        assert_eq!(fields["kind"], "api");
        assert!(fields["updated_at_ms"].as_u64().unwrap() <= 9_007_199_254_740_991);
        for key in ["title", "kind", "provider", "state"] {
            assert!(fields[key].is_string());
        }
    }
    let after = request(
        &client,
        WorkspaceCommand::CatalogPage {
            before: None,
            limit: 100,
        },
    );
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(after).unwrap()
    );
}

#[test]
fn browser_sends_exactly_one_typed_catalog_page_and_rejects_other_replies() {
    let fixture = Fixture::new();
    let listener = fixture.fake();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            request,
            serde_json::json!({"Command":{"version":2,"command":{"CatalogPage":{"before":null,"limit":50}}}})
        );
        stream.write_all(b"{\"Reply\":{\"Ok\":\"Ack\"}}\n").unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err(), "browser sent another request");
    });
    let output = fixture.cli();
    worker.join().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn unresponsive_existing_host_has_a_bounded_cli_timeout() {
    let fixture = Fixture::new();
    let listener = fixture.fake();
    let worker = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut line).unwrap();
        std::thread::sleep(Duration::from_millis(2300));
        drop(reader);
    });
    let started = Instant::now();
    let output = fixture.cli();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(started.elapsed() >= Duration::from_millis(1800));
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("timed out"));
    worker.join().unwrap();
}

#[test]
fn browser_usage_requires_one_absolute_state_path() {
    for arguments in [
        vec!["--jterm-browser-catalog"],
        vec!["--jterm-browser-catalog", "relative"],
        vec!["--jterm-browser-catalog", "/unused", "extra"],
    ] {
        let output = Command::new(BINARY).args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}
