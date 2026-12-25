//! Read-only discovery of provider-owned CLI history, independent of native tasks.
//!
//! Status is the **last recorded transcript state**, never process liveness.
//! Files are sampled at their head and tail within hard byte and entry ceilings;
//! discovery belongs on a worker, not the GUI thread.

mod desktop_launch;
#[cfg(unix)]
pub(crate) use desktop_launch::codex_command;
mod library;
mod preflight;
pub use library::{
    validate_session_batch_tag, validate_session_details, SessionBatchAction, SessionLibraryEntry,
    SessionLibraryFacts, SessionLibrarySnapshot, SessionLibraryStore, SessionOrganization,
    SESSION_ALIAS_MAX_BYTES, SESSION_BATCH_LIMIT, SESSION_TAG_LIMIT, SESSION_TAG_MAX_BYTES,
};
pub use preflight::{SessionPreflight, SessionPreflightState};
mod search;
pub use search::{
    SessionArchiveFilter, SessionLibraryFilter, SessionProjectSummary, SessionQuery,
    SessionSearchIndex, SessionSort, SESSION_QUERY_MAX_BYTES,
};

use serde_json::Value;
use std::collections::HashSet;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_ENTRIES: usize = 32_768;
const MAX_SESSIONS: usize = 2_048;
const MAX_SCAN_BYTES: usize = 128 * 1024 * 1024;
const HEAD_BYTES: usize = 64 * 1024;
const TAIL_BYTES: usize = 64 * 1024;
const MAX_HEAD_BYTES: usize = 1024 * 1024;
const MAX_WARNINGS: usize = 16;

/// How long a [`SessionCatalog::resume_conflict`] warning must have been
/// shown before a second Resume counts as "Resume anyway". Hosts ignore an
/// earlier repeat, so a double-click or a quick double Enter can never confirm
/// a warning nobody had time to read.
pub const SESSION_RESUME_ANYWAY_DELAY: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SessionProvider {
    Codex,
    Claude,
}
impl SessionProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
        }
    }
    pub fn display_name(self) -> &'static str {
        self.label()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SessionStatus {
    Working,
    Waiting,
    Idle,
    Unknown,
    Archived,
}
impl SessionStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "Last recorded: working",
            Self::Waiting => "Last recorded: needs input",
            Self::Idle => "Ready to resume",
            Self::Unknown => "State unknown",
            Self::Archived => "Archived",
        }
    }
    pub fn display_name(self) -> &'static str {
        self.label()
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentSession {
    pub provider: SessionProvider,
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub updated_at_ms: u64,
    pub status: SessionStatus,
    pub preview: String,
    pub branch: Option<String>,
    pub source: PathBuf,
    pub archived: bool,
}
impl AgentSession {
    /// All whitespace-separated terms must match some visible metadata field.
    pub fn matches_query(&self, query: &str) -> bool {
        let haystack = format!(
            "{} {} {} {} {} {} {}",
            self.provider.label(),
            self.id,
            self.title,
            self.cwd.to_string_lossy(),
            self.status.label(),
            self.preview,
            self.branch.as_deref().unwrap_or("")
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|term| haystack.contains(&term.to_lowercase()))
    }
    /// Revalidate at activation time. No shell is involved in the launch plan.
    pub fn resume_launch(&self) -> Result<SessionLaunch, String> {
        if !valid_id(&self.id) {
            return Err("The provider session ID is invalid; refresh the catalog.".into());
        }
        if !self.cwd.is_absolute() || !self.cwd.is_dir() {
            return Err(format!(
                "The original project directory is unavailable: {}",
                safe_text(&self.cwd.to_string_lossy(), 512)
            ));
        }
        let Some(cwd) = self.cwd.to_str() else {
            return Err("The project path is not valid UTF-8.".into());
        };
        if crate::review_input::validate(cwd).is_err() {
            return Err(
                "The project path contains unsupported control or formatting characters.".into(),
            );
        }
        if !self.source.is_file() {
            return Err("The session history no longer exists; refresh the catalog.".into());
        }
        if self.archived {
            return Err("This session is archived. Unarchive it in Codex before resuming.".into());
        }
        let (program, flag, variable) = match self.provider {
            SessionProvider::Codex => ("codex", "resume", "CODEX_HOME"),
            SessionProvider::Claude => ("claude", "--resume", "CLAUDE_CONFIG_DIR"),
        };
        let mut launch = SessionLaunch {
            program: program.into(),
            args: vec![flag.into(), self.id.clone()],
            cwd: self.cwd.clone(),
        };
        if let Some(source_home) = self.provider_home() {
            // Native profiles persist a descriptor-bound cwd in Codex's
            // transcript. Rebind it to the validated durable worktree when
            // explicitly handing that same thread to the terminal.
            let native_codex = self.provider == SessionProvider::Codex
                && source_home.join("jterm-native-profile.json").is_file();
            let inherited = provider_home(self.provider);
            let inherited = inherited
                .as_ref()
                .and_then(|p| fs::canonicalize(p).ok())
                .or(inherited);
            if inherited.as_ref() != Some(&source_home) {
                let Some(home) = source_home.to_str() else {
                    return Err("The provider history path is not valid UTF-8.".into());
                };
                if crate::review_input::validate(home).is_err() {
                    return Err("The provider history path contains unsupported formatting.".into());
                }
                launch.args = vec![
                    format!("{variable}={home}"),
                    program.into(),
                    flag.into(),
                    self.id.clone(),
                ];
                launch.program = "env".into();
            }
            if native_codex {
                launch.args.extend(["--cd".into(), cwd.into()]);
            }
        }
        Ok(launch)
    }
    /// The original provider home is derived from the indexed source path, so
    /// a restored session does not accidentally use another account's store.
    pub fn provider_home(&self) -> Option<PathBuf> {
        let boundary = match self.provider {
            SessionProvider::Codex => ["sessions", "archived_sessions"].as_slice(),
            SessionProvider::Claude => ["projects"].as_slice(),
        };
        let directory = self.source.ancestors().skip(1).find(|path| {
            path.file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|name| boundary.contains(&name))
        })?;
        fs::canonicalize(directory.parent()?).ok()
    }
}
#[derive(Clone, Debug)]
pub struct SessionLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}
impl SessionLaunch {
    pub fn display_command(&self) -> String {
        let args = std::iter::once(self.program.clone())
            .chain(self.args.iter().cloned())
            .collect::<Vec<_>>();
        crate::process::shell_quote_argv(&args).unwrap_or_else(|| "Invalid resume command".into())
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionCatalog {
    pub sessions: Vec<AgentSession>,
    pub warnings: Vec<String>,
    pub live_processes: Vec<LiveSessionProcess>,
}
impl SessionCatalog {
    pub fn live_pids(&self, session: &AgentSession) -> Vec<u32> {
        self.live_processes
            .iter()
            .filter(|p| p.provider == session.provider && p.id == session.id)
            .map(|p| p.pid)
            .collect()
    }
    /// Explain why resuming would start a second CLI on the same provider
    /// history: this scan positively observed a process holding the
    /// conversation. A host that owns the matching tab should switch to it;
    /// otherwise it should require a separate, explicit confirmation. The
    /// evidence can be stale by one scan, so this is a warning, not a lock.
    pub fn resume_conflict(&self, session: &AgentSession) -> Option<String> {
        let mut pids = self.live_pids(session);
        if pids.is_empty() {
            return None;
        }
        pids.sort_unstable();
        pids.dedup();
        const SHOWN: usize = 3;
        let mut list = pids
            .iter()
            .take(SHOWN)
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        if pids.len() > SHOWN {
            list.push_str(&format!(" and {} more", pids.len() - SHOWN));
        }
        Some(format!(
            "{} is already running this conversation (PID{} {list}). Resuming starts a second CLI that writes to the same history.",
            session.provider.label(),
            if pids.len() == 1 { "" } else { "s" },
        ))
    }
    pub fn discover() -> Self {
        let Some(home) = dirs::home_dir() else {
            return Self {
                sessions: vec![],
                warnings: vec!["Cannot locate your home directory.".into()],
                ..Self::default()
            };
        };
        let mut codex = vec![home.join(".codex")];
        let mut claude = vec![home.join(".claude")];
        if let Some(root) = provider_home(SessionProvider::Codex) {
            if !codex.contains(&root) {
                codex.push(root);
            }
        }
        if let Some(root) = provider_home(SessionProvider::Claude) {
            if !claude.contains(&root) {
                claude.push(root);
            }
        }
        let native_profiles = crate::agent_task::native::persisted_codex_profiles();
        for (profile, ..) in &native_profiles {
            if !codex.contains(profile) {
                codex.push(profile.clone());
            }
        }
        let mut catalog = Self::discover_roots(&codex, &claude);
        for session in &mut catalog.sessions {
            if session.provider != SessionProvider::Codex {
                continue;
            }
            if let Some((_, _, cwd, title)) = native_profiles.iter().find(|(home, id, ..)| {
                id == &session.id && session.provider_home().as_ref() == Some(home)
            }) {
                session.cwd = cwd.clone();
                if !title.trim().is_empty() {
                    session.title = safe_text(title, 256);
                }
            }
        }
        if crate::agent_workspace::filter_deleted_cli_sessions(&mut catalog.sessions).is_err() {
            catalog.warn("Workspace session deletions could not be read. Refresh to try again.");
        }
        catalog
    }
    pub fn discover_with_roots(codex_home: &Path, claude_home: &Path) -> Self {
        Self::discover_roots(&[codex_home.to_path_buf()], &[claude_home.to_path_buf()])
    }
    fn discover_roots(codex_homes: &[PathBuf], claude_homes: &[PathBuf]) -> Self {
        let mut catalog = Self::default();
        let mut candidates = Vec::new();
        let mut entries = 0;
        let mut roots = Vec::new();
        for home in codex_homes {
            roots.push((home.join("sessions"), SessionProvider::Codex, false, 5));
            roots.push((
                home.join("archived_sessions"),
                SessionProvider::Codex,
                true,
                5,
            ));
        }
        for home in claude_homes {
            roots.push((home.join("projects"), SessionProvider::Claude, false, 1));
        }
        for (root, provider, archived, depth) in &roots {
            collect(
                root,
                *provider,
                *archived,
                *depth,
                &mut entries,
                &mut candidates,
                &mut catalog,
            );
        }
        keep_newest(&mut candidates, &mut catalog);
        candidates.sort_unstable_by(Candidate::newest_first);
        let mut bytes_left = MAX_SCAN_BYTES;
        let mut identities = SessionPositions::new();
        for candidate in &candidates {
            if bytes_left < HEAD_BYTES + TAIL_BYTES {
                catalog
                    .warn("History scan reached its 128 MiB budget; older sessions were omitted.");
                break;
            }
            match parse_cached(candidate, &mut bytes_left) {
                Ok((Some(session), sampled)) => {
                    if sampled {
                        catalog.warn("Some compressed sessions exceed the decompression budget; their last state is unknown.");
                    }
                    let home = session
                        .provider_home()
                        .unwrap_or_else(|| session.source.clone());
                    let positions = identities.entry((session.provider, home)).or_default();
                    if let Some(&index) = positions.get(&session.id) {
                        // Prefer ordinary history over archived copies, then newer evidence.
                        let prior = &catalog.sessions[index];
                        if (prior.archived && !session.archived)
                            || (prior.archived == session.archived
                                && session.updated_at_ms > prior.updated_at_ms)
                        {
                            catalog.sessions[index] = session;
                        }
                    } else {
                        positions.insert(session.id.clone(), catalog.sessions.len());
                        catalog.sessions.push(session);
                    }
                }
                Ok((None, _)) => {}
                Err(_) => catalog.warn(
                    "Some session files could not be read; refresh after checking file access.",
                ),
            }
        }
        let scanned_roots = roots
            .iter()
            .map(|(root, ..)| root.as_path())
            .collect::<Vec<_>>();
        prune_session_cache(&scanned_roots, &candidates);
        apply_session_titles(&mut catalog, codex_homes, identities);
        catalog.live_processes = discover_live_processes(&catalog.sessions);
        catalog.sessions.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        catalog
    }
    fn warn(&mut self, message: &str) {
        if self.warnings.len() < MAX_WARNINGS && !self.warnings.iter().any(|w| w == message) {
            self.warnings.push(message.into());
        }
    }
}

/// One bounded background scan at a time; call `poll` from the host event loop.
#[derive(Default)]
pub struct SessionScanner {
    pending: Option<Receiver<SessionCatalog>>,
    finished_at: Option<Instant>,
}
impl SessionScanner {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_scanning(&self) -> bool {
        self.pending.is_some()
    }
    pub fn refresh(&mut self) -> bool {
        self.start(SessionCatalog::discover)
    }
    /// Periodic refresh measured from the end of the previous scan. A scan
    /// slower than `interval` therefore never starts back-to-back rescans,
    /// and nothing starts while one is still running. Returns whether a scan
    /// started; hosts usually reload their library in the same step.
    pub fn refresh_if_idle_for(&mut self, interval: Duration) -> bool {
        self.start_if_idle_for(interval, SessionCatalog::discover)
    }
    fn start_if_idle_for(&mut self, interval: Duration, scan: fn() -> SessionCatalog) -> bool {
        if self.pending.is_some()
            || self
                .finished_at
                .is_some_and(|finished| finished.elapsed() < interval)
        {
            return false;
        }
        self.start(scan)
    }
    fn start(&mut self, scan: fn() -> SessionCatalog) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        match std::thread::Builder::new()
            .name("agent-session-index".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(scan).unwrap_or_else(|_| SessionCatalog {
                    sessions: vec![],
                    warnings: vec!["Session discovery failed; try refreshing.".into()],
                    ..SessionCatalog::default()
                });
                let _ = sender.send(result);
            }) {
            Ok(_) => {
                self.pending = Some(receiver);
                true
            }
            Err(_) => {
                let (tx, rx) = mpsc::sync_channel(1);
                let _ = tx.send(SessionCatalog {
                    sessions: vec![],
                    warnings: vec!["Could not start session discovery worker.".into()],
                    ..SessionCatalog::default()
                });
                self.pending = Some(rx);
                true
            }
        }
    }
    pub fn poll(&mut self) -> Option<SessionCatalog> {
        let result = self.pending.as_ref()?.try_recv();
        match result {
            Ok(catalog) => {
                self.pending = None;
                self.finished_at = Some(Instant::now());
                Some(catalog)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.finished_at = Some(Instant::now());
                Some(SessionCatalog {
                    sessions: vec![],
                    warnings: vec!["Session discovery worker stopped; try refreshing.".into()],
                    ..SessionCatalog::default()
                })
            }
        }
    }
}
struct Candidate {
    path: PathBuf,
    provider: SessionProvider,
    archived: bool,
    modified: u64,
    stamp: (u128, u64),
}
impl Candidate {
    fn newest_first(&self, other: &Self) -> std::cmp::Ordering {
        other
            .modified
            .cmp(&self.modified)
            .then_with(|| self.path.cmp(&other.path))
    }
}

// Once MAX_SESSIONS files outrank a candidate, later directories cannot
// bring it back into the result. Partition batches so we retain at most
// twice that many paths and only sort the final selection.
fn keep_newest(files: &mut Vec<Candidate>, catalog: &mut SessionCatalog) {
    if files.len() > MAX_SESSIONS {
        catalog.warn("History is large: showing the 2,048 most recently modified session files.");
        files.select_nth_unstable_by(MAX_SESSIONS, Candidate::newest_first);
        files.truncate(MAX_SESSIONS);
    }
}

fn collect(
    root: &Path,
    provider: SessionProvider,
    archived: bool,
    depth: usize,
    entries: &mut usize,
    files: &mut Vec<Candidate>,
    catalog: &mut SessionCatalog,
) {
    let mut queue = VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((dir, level)) = queue.pop_front() {
        let reader = match fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                catalog.warn("Some session directories could not be read.");
                continue;
            }
        };
        for entry in reader {
            if *entries >= MAX_ENTRIES {
                catalog.warn("History scan reached its 32,768-entry limit; narrow your provider history directory.");
                return;
            }
            *entries += 1;
            let Ok(entry) = entry else { continue };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            // Never follow links out of a provider's history tree.
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() && level < depth {
                queue.push_back((path, level + 1));
                continue;
            }
            // Only projects/<project>/<uuid>.jsonl is a Claude conversation.
            if !kind.is_file() || (provider == SessionProvider::Claude && level != 1) {
                continue;
            }
            let compressed = path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.ends_with(".jsonl.zst"));
            if !compressed && path.extension().is_none_or(|v| v != "jsonl") {
                continue;
            }
            if provider == SessionProvider::Claude
                && path
                    .file_stem()
                    .and_then(|v| v.to_str())
                    .is_none_or(|v| !valid_id(v))
            {
                continue;
            }
            let metadata = entry.metadata().ok();
            let modified_time = metadata
                .as_ref()
                .and_then(|m| m.modified().ok())
                .unwrap_or(UNIX_EPOCH);
            let modified = epoch_ms(modified_time);
            let stamp = (
                modified_time
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                metadata.map(|m| m.len()).unwrap_or(0),
            );
            files.push(Candidate {
                path,
                provider,
                archived,
                modified,
                stamp,
            });
            if files.len() == MAX_SESSIONS * 2 {
                keep_newest(files, catalog);
            }
        }
    }
}
// The cache contains only bounded display metadata, never full transcripts.
#[derive(Clone)]
struct CachedSession {
    stamp: (u128, u64),
    session: Option<AgentSession>,
    sampled: bool,
}
static SESSION_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSession>>> = OnceLock::new();
fn parse_cached(
    candidate: &Candidate,
    bytes_left: &mut usize,
) -> std::io::Result<(Option<AgentSession>, bool)> {
    let cache = SESSION_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(entries) = cache.lock() {
        if let Some(entry) = entries
            .get(&candidate.path)
            .filter(|e| e.stamp == candidate.stamp)
        {
            return Ok((entry.session.clone(), entry.sampled));
        }
    }
    let (session, sampled) = parse_file(candidate, bytes_left)?;
    // The aggregate scan budget may have shortened this file's normal
    // sampling window. Retry it on refresh, even if its stamp is unchanged.
    if *bytes_left == 0 {
        return Ok((session, sampled));
    }
    if let Ok(mut entries) = cache.lock() {
        if entries.len() >= 4096 {
            entries.clear();
        }
        entries.insert(
            candidate.path.clone(),
            CachedSession {
                stamp: candidate.stamp,
                session: session.clone(),
                sampled,
            },
        );
    }
    Ok((session, sampled))
}

/// Forget cached metadata for files under the scanned history roots that this
/// scan no longer selected (deleted, renamed or pushed past the newest-file
/// ceiling). Entries for other roots, such as another provider home scanned by
/// a different window, are untouched. This keeps the cache bounded by the
/// candidate ceiling instead of periodically discarding every entry.
fn prune_session_cache(roots: &[&Path], kept: &[Candidate]) {
    let Some(cache) = SESSION_CACHE.get() else {
        return;
    };
    let kept = kept
        .iter()
        .map(|candidate| candidate.path.as_path())
        .collect::<HashSet<_>>();
    if let Ok(mut entries) = cache.lock() {
        entries.retain(|path, _| {
            kept.contains(path.as_path()) || !roots.iter().any(|root| path.starts_with(root))
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveSessionProcess {
    pub provider: SessionProvider,
    pub id: String,
    pub pid: u32,
}
fn process_cli(args: &[&str]) -> Option<(SessionProvider, usize)> {
    // Node launchers may precede the actual CLI script. Only recognize a
    // basename exactly equal to the provider executable, never prompt text.
    let first = Path::new(*args.first()?).file_name()?.to_str()?;
    let cli = if matches!(first, "node" | "nodejs") {
        1
    } else {
        0
    };
    args.get(cli)?;
    let name = Path::new(args[cli]).file_name()?.to_str()?;
    let provider = match name {
        "codex" | "codex.js" => SessionProvider::Codex,
        "claude" => SessionProvider::Claude,
        "cli.js" if args[cli].contains("@anthropic-ai/claude-code/") => SessionProvider::Claude,
        _ => return None,
    };
    Some((provider, cli))
}
fn process_identity(args: &[&str]) -> Option<(SessionProvider, String)> {
    let (provider, cli) = process_cli(args)?;
    let all_flags = &args[cli + 1..];
    let flags = &all_flags[..all_flags
        .iter()
        .position(|v| *v == "--")
        .unwrap_or(all_flags.len())];
    let id = match provider {
        SessionProvider::Codex => {
            if flags.first() != Some(&"resume") {
                return None;
            }
            *flags.get(1)?
        }
        SessionProvider::Claude => {
            let index = flags
                .iter()
                .position(|v| matches!(*v, "--resume" | "-r" | "--session-id"))?;
            *flags.get(index + 1)?
        }
    };
    valid_id(id).then(|| (provider, id.to_owned()))
}
#[cfg(target_os = "linux")]
fn discover_live_processes(sessions: &[AgentSession]) -> Vec<LiveSessionProcess> {
    discover_live_processes_from(Path::new("/proc"), sessions, unsafe { libc::geteuid() })
}
#[cfg(target_os = "linux")]
fn discover_live_processes_from(
    proc_root: &Path,
    sessions: &[AgentSession],
    uid: u32,
) -> Vec<LiveSessionProcess> {
    use std::os::unix::fs::MetadataExt;
    let Ok(reader) = fs::read_dir(proc_root) else {
        return vec![];
    };
    let mut processes = Vec::new();
    // Explicit resume arguments never need a descriptor lookup. Resolve
    // history paths only for providers that actually need correlation.
    let index_sources = |provider| {
        sessions
            .iter()
            .filter(|session| session.provider == provider)
            .filter_map(|session| {
                fs::canonicalize(&session.source)
                    .ok()
                    .map(|path| (path, session.id.as_str()))
            })
            .collect::<HashMap<_, _>>()
    };
    let mut sources = HashMap::new();
    let mut raw = Vec::new();
    let mut fd_budget = 4096usize;
    for entry in reader.take(32_768).flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|v| v.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.uid() != uid {
            continue;
        }
        let Ok(file) = File::open(entry.path().join("cmdline")) else {
            continue;
        };
        raw.clear();
        if file.take(16 * 1024 + 1).read_to_end(&mut raw).is_err() || raw.len() > 16 * 1024 {
            continue;
        }
        let Some(args) = raw
            .split(|b| *b == 0)
            .filter(|v| !v.is_empty())
            .map(|v| std::str::from_utf8(v).ok())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if let Some((provider, id)) = process_identity(&args) {
            processes.push(LiveSessionProcess { provider, id, pid });
        } else if let Some((provider, _)) = process_cli(&args) {
            if let Ok(descriptors) = fs::read_dir(entry.path().join("fd")) {
                for descriptor in descriptors.take(256).flatten() {
                    if fd_budget == 0 {
                        break;
                    }
                    fd_budget -= 1;
                    let Ok(target) = fs::read_link(descriptor.path()) else {
                        continue;
                    };
                    if !target.is_absolute() {
                        continue;
                    }
                    let paths = sources
                        .entry(provider)
                        .or_insert_with(|| index_sources(provider));
                    if let Some(&id) = paths.get(&target) {
                        if !processes
                            .iter()
                            .any(|p| p.provider == provider && p.id == id && p.pid == pid)
                        {
                            processes.push(LiveSessionProcess {
                                provider,
                                id: id.to_owned(),
                                pid,
                            });
                        }
                    }
                }
            }
        }
        if processes.len() >= 2048 {
            break;
        }
    }
    processes.sort_by_key(|p| p.pid);
    processes
}
#[cfg(not(target_os = "linux"))]
fn discover_live_processes(_sessions: &[AgentSession]) -> Vec<LiveSessionProcess> {
    vec![]
}

// The deduplication pass has already resolved each source's provider
// home. Positions stay valid until the catalog is sorted.
type SessionPositions = HashMap<(SessionProvider, PathBuf), HashMap<String, usize>>;

fn apply_session_titles(
    catalog: &mut SessionCatalog,
    homes: &[PathBuf],
    mut identities: SessionPositions,
) {
    const INDEX_BYTES: u64 = 2 * 1024 * 1024;
    for home in homes {
        let Ok(mut file) = File::open(home.join("session_index.jsonl")) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        let offset = metadata.len().saturating_sub(INDEX_BYTES);
        if offset > 0 {
            catalog.warn(
                "Large Codex title index was sampled; some older custom names may be unavailable.",
            );
        }
        let Ok(canonical) = fs::canonicalize(home) else {
            continue;
        };
        // Reuse the per-store positions as the set of titles still needed.
        let Some(pending) = identities.get_mut(&(SessionProvider::Codex, canonical)) else {
            continue;
        };
        if pending.is_empty() || file.seek(SeekFrom::Start(offset)).is_err() {
            continue;
        }
        let mut bytes = Vec::with_capacity(metadata.len().min(INDEX_BYTES) as usize);
        if file.take(INDEX_BYTES).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let first = if offset > 0 {
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map(|i| i + 1)
                .unwrap_or(bytes.len())
        } else {
            0
        };
        // Last valid physical entry wins. Invalid or empty names leave
        // the row pending so an older valid name can still be used.
        for line in bytes[first..].rsplit(|b| *b == b'\n') {
            if line.is_empty() || crate::bounded_json::validate_no_duplicate_members(line).is_err()
            {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let (Some(id), Some(title)) = (
                record.get("id").and_then(Value::as_str),
                record.get("thread_name").and_then(Value::as_str),
            ) else {
                continue;
            };
            let Some(&index) = pending.get(id) else {
                continue;
            };
            let title = safe_text(title, 256);
            if valid_id(id) && !title.is_empty() {
                catalog.sessions[index].title = title;
                pending.remove(id);
                if pending.is_empty() {
                    break;
                }
            }
        }
    }
}
fn provider_home(provider: SessionProvider) -> Option<PathBuf> {
    let (variable, default) = match provider {
        SessionProvider::Codex => ("CODEX_HOME", ".codex"),
        SessionProvider::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
    };
    std::env::var_os(variable)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(default)))
}
fn epoch_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok()
        && id.len() == 36
        && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}
const PREVIEW_BYTES: usize = 2048;

fn safe_text(text: &str, limit: usize) -> String {
    let mut output = String::with_capacity(text.len().min(limit));
    append_safe_text(&mut output, text, limit);
    output
}

// Append a complete text block, deferring its separator until the first
// printable scalar fits. Charge the sanitized bytes before collapsing
// whitespace, matching the existing clipping boundary for a single block.
fn append_safe_text(output: &mut String, text: &str, limit: usize) {
    let mut separator = !output.is_empty();
    let mut remaining = limit.saturating_sub(output.len() + usize::from(separator));
    let mut last_space = false;
    for ch in text.chars() {
        if ch.len_utf8() > remaining {
            break;
        }
        let ch = if ch.is_control() || crate::review_input::is_visual_spoofing_character(ch) {
            if last_space {
                continue;
            }
            ' '
        } else {
            ch
        };
        remaining -= ch.len_utf8();
        last_space = ch == ' ';
        if ch.is_whitespace() {
            separator = !output.is_empty();
        } else {
            if separator {
                output.push(' ');
                separator = false;
            }
            output.push(ch);
        }
    }
}

fn content_text(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        return safe_text(s, PREVIEW_BYTES);
    }
    let mut output = String::new();
    if let Some(items) = value.as_array() {
        for item in items.iter().take(64) {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "text" | "input_text" | "output_text") {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    append_safe_text(&mut output, text, PREVIEW_BYTES);
                }
            }
            if output.len() >= PREVIEW_BYTES {
                break;
            }
        }
    }
    output
}

fn parse_file(
    candidate: &Candidate,
    bytes_left: &mut usize,
) -> std::io::Result<(Option<AgentSession>, bool)> {
    let mut file = File::open(&candidate.path)?;
    let len = file.metadata()?.len();
    let compressed = candidate.path.extension().is_some_and(|v| v == "zst");
    let (mut head, mut tail, span, sampled) = if compressed {
        // Bound compressed input, expanded bytes and the zstd window.
        let input_limit = (*bytes_left).min(8 * 1024 * 1024);
        let mut decoder = zstd::stream::read::Decoder::new(file.take(input_limit as u64))?;
        decoder.window_log_max(23)?;
        let mut head = Vec::new();
        let mut tail = VecDeque::<u8>::new();
        let mut read = 0usize;
        let mut complete = false;
        let mut failure = None;
        let mut first_line_seen = false;
        let mut chunk = [0u8; 8192];
        let hard_limit = (*bytes_left).min(2 * 1024 * 1024);
        while read < hard_limit {
            let in_head = read < HEAD_BYTES || (!first_line_seen && read < MAX_HEAD_BYTES);
            // Large compressed transcripts cannot seek to their tail. Sample
            // just the header and keep their last state unknown.
            if !in_head && len > 64 * 1024 {
                break;
            }
            let boundary = if read < HEAD_BYTES {
                HEAD_BYTES
            } else if in_head {
                MAX_HEAD_BYTES
            } else {
                hard_limit
            };
            let allowance = chunk.len().min(hard_limit.min(boundary) - read);
            match decoder.read(&mut chunk[..allowance]) {
                Ok(0) => {
                    // A budget cut between complete zstd frames also looks
                    // like EOF. It cannot establish the last session state.
                    complete = len <= input_limit as u64;
                    break;
                }
                Ok(n) => {
                    if in_head {
                        first_line_seen |= memchr::memchr(b'\n', &chunk[..n]).is_some();
                        head.extend_from_slice(&chunk[..n]);
                    } else {
                        // Keep one byte before the tail to distinguish an
                        // aligned first record from an incomplete fragment.
                        if tail.is_empty() {
                            tail.reserve_exact(TAIL_BYTES + 1);
                        }
                        let discard = (tail.len() + n).saturating_sub(TAIL_BYTES + 1);
                        tail.drain(..discard);
                        tail.extend(&chunk[..n]);
                    }
                    read += n;
                }
                Err(error) => {
                    if head.is_empty() {
                        failure = Some(error);
                    }
                    break;
                }
            }
        }
        // Count physical input, including buffered read-ahead, even for
        // empty, skippable or corrupt frames that produce no output.
        let input_bytes = input_limit - decoder.get_ref().get_ref().limit() as usize;
        *bytes_left -= read.max(input_bytes);
        if let Some(error) = failure {
            return Err(error);
        }
        (head, Vec::from(tail), read as u64, !complete)
    } else {
        // Reserve space for the tail even when the first metadata line is
        // large and this is the last file that fits in the catalog budget.
        let head_limit = bytes_left
            .saturating_sub(TAIL_BYTES)
            .clamp(HEAD_BYTES, MAX_HEAD_BYTES)
            .min(*bytes_left)
            .min(usize::try_from(len).unwrap_or(usize::MAX));
        let mut head = Vec::new();
        while head.len() < head_limit {
            let old = head.len();
            head.resize((old + HEAD_BYTES).min(head_limit), 0);
            file.read_exact(&mut head[old..])?;
            *bytes_left -= head.len() - old;
            if memchr::memchr(b'\n', &head[old..]).is_some() {
                break;
            }
        }
        // Include the preceding byte if the remaining budget allows it.
        let tail_len = len
            .saturating_sub(head.len() as u64)
            .min((TAIL_BYTES + 1).min(*bytes_left) as u64);
        let mut tail = vec![0; tail_len as usize];
        if tail_len != 0 {
            file.seek(SeekFrom::Start(len - tail_len))?;
            file.read_exact(&mut tail)?;
            *bytes_left -= tail.len();
        }
        (head, tail, len, false)
    };
    if (head.len() + tail.len()) as u64 == span {
        // Contiguous samples may split a JSON object or a UTF-8 code point.
        // Reassemble bytes before validating either part of the record.
        head.reserve_exact(tail.len());
        head.append(&mut tail);
    } else {
        // Skip through the first LF, which may be the lookbehind byte.
        // The final head record can be complete even if its LF was omitted.
        // Validate it separately so no fragments are joined across the gap.
        let first = memchr::memchr(b'\n', &tail).map_or(tail.len(), |i| i + 1);
        tail.drain(..first);
    }
    let mut state = Parsed::default();
    for bytes in [&head[..], &tail[..]] {
        for line in bytes.split(|b| *b == b'\n') {
            if line.is_empty() || line.len() > MAX_HEAD_BYTES {
                continue;
            }
            if crate::bounded_json::validate_no_duplicate_members(line).is_err() {
                continue;
            }
            let Ok(value) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            state.observe(&value, candidate.provider);
        }
    }
    let id = state.id.or_else(|| {
        candidate
            .path
            .file_stem()
            .and_then(|v| v.to_str())
            .filter(|v| valid_id(v))
            .map(str::to_owned)
    });
    let (Some(id), Some(cwd)) = (id, state.cwd) else {
        return Ok((None, sampled));
    };
    if !valid_id(&id)
        || !cwd.is_absolute()
        || cwd
            .to_str()
            .is_none_or(|s| crate::review_input::validate(s).is_err())
    {
        return Ok((None, sampled));
    }
    let title = state
        .title
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{} session {}", candidate.provider.label(), &id[..8]));
    Ok((
        Some(AgentSession {
            provider: candidate.provider,
            id,
            title,
            cwd,
            updated_at_ms: candidate.modified,
            status: if candidate.archived {
                SessionStatus::Archived
            } else if sampled {
                SessionStatus::Unknown
            } else {
                state.status.unwrap_or(SessionStatus::Unknown)
            },
            preview: state.preview,
            branch: state.branch,
            source: candidate.path.clone(),
            archived: candidate.archived,
        }),
        sampled,
    ))
}
#[derive(Default)]
struct Parsed {
    id: Option<String>,
    cwd: Option<PathBuf>,
    title: Option<String>,
    preview: String,
    branch: Option<String>,
    status: Option<SessionStatus>,
}
impl Parsed {
    fn observe(&mut self, value: &Value, provider: SessionProvider) {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        if provider == SessionProvider::Codex {
            let payload = &value["payload"];
            match kind {
                "session_meta" => {
                    self.id = payload
                        .get("id")
                        .or_else(|| payload.get("session_id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    self.cwd = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .map(PathBuf::from);
                    self.branch = payload
                        .pointer("/git/branch")
                        .and_then(Value::as_str)
                        .map(|s| safe_text(s, 256));
                }
                "turn_context" => {
                    if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
                        self.cwd = Some(cwd.into());
                    }
                }
                "event_msg" => match payload.get("type").and_then(Value::as_str).unwrap_or("") {
                    "user_message" => {
                        if let Some(text) = payload.get("message").and_then(Value::as_str) {
                            self.user_text(safe_text(text, PREVIEW_BYTES));
                        }
                        self.status = Some(SessionStatus::Working);
                    }
                    "agent_message" => {
                        if let Some(text) = payload.get("message").and_then(Value::as_str) {
                            self.preview = safe_text(text, PREVIEW_BYTES);
                        }
                    }
                    "task_started" | "turn_started" => self.status = Some(SessionStatus::Working),
                    "task_complete" | "task_completed" | "turn_complete" | "turn_completed" => {
                        self.status = Some(SessionStatus::Idle)
                    }
                    "turn_aborted" | "error" => self.status = Some(SessionStatus::Unknown),
                    "approval_request" | "request_user_input" => {
                        self.status = Some(SessionStatus::Waiting)
                    }
                    _ => {}
                },
                "response_item"
                    if payload.get("type").and_then(Value::as_str) == Some("message") =>
                {
                    match payload.get("role").and_then(Value::as_str) {
                        Some("user") => self.user_text(content_text(&payload["content"])),
                        Some("assistant") => {
                            let text = content_text(&payload["content"]);
                            if !text.is_empty() {
                                self.preview = text;
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        } else {
            if value.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return;
            }
            if let Some(id) = value.get("sessionId").and_then(Value::as_str) {
                if valid_id(id) {
                    self.id = Some(id.into());
                }
            }
            if let Some(cwd) = value.get("cwd").and_then(Value::as_str) {
                self.cwd = Some(cwd.into());
            }
            if let Some(branch) = value
                .get("gitBranch")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                self.branch = Some(safe_text(branch, 256));
            }
            match kind {
                "custom-title" => {
                    if let Some(title) = value.get("customTitle").and_then(Value::as_str) {
                        self.title = Some(safe_text(title, 256));
                    }
                }
                "summary" => {
                    if let Some(title) = value.get("summary").and_then(Value::as_str) {
                        if self.title.is_none() {
                            self.title = Some(safe_text(title, 256));
                        }
                    }
                }
                "user" => {
                    if value.get("isMeta").and_then(Value::as_bool) != Some(true) {
                        let text = content_text(&value["message"]["content"]);
                        self.user_text(text);
                        self.status = Some(SessionStatus::Working);
                    }
                }
                "assistant" => {
                    let text = content_text(&value["message"]["content"]);
                    if !text.is_empty() {
                        self.preview = text;
                    }
                    self.status = Some(
                        match value
                            .pointer("/message/stop_reason")
                            .and_then(Value::as_str)
                        {
                            Some("end_turn" | "stop_sequence") => SessionStatus::Idle,
                            Some("tool_use") => SessionStatus::Working,
                            _ => SessionStatus::Unknown,
                        },
                    );
                }
                _ => {}
            }
        }
    }
    fn user_text(&mut self, text: String) {
        if text.is_empty()
            || text.starts_with("<environment_context>")
            || text.starts_with("# AGENTS.md")
            || text.starts_with("<system-reminder>")
        {
            return;
        }
        if self.title.is_none() {
            self.title = Some(safe_text(&text, 256));
        }
        self.preview = text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("agent-sessions-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn write(&self, relative: &str, records: &[Value]) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                &path,
                records.iter().map(|v| format!("{v}\n")).collect::<String>(),
            )
            .unwrap();
            path
        }
        fn transcript(&self, records: &str, compressed: bool) -> Candidate {
            let path = self.0.join(if compressed {
                "session.jsonl.zst"
            } else {
                "session.jsonl"
            });
            if compressed {
                fs::write(
                    &path,
                    zstd::stream::encode_all(records.as_bytes(), 1).unwrap(),
                )
                .unwrap();
            } else {
                fs::write(&path, records).unwrap();
            }
            Candidate {
                path,
                provider: SessionProvider::Codex,
                archived: false,
                modified: 0,
                stamp: (0, 0),
            }
        }
        fn catalog(&self) -> SessionCatalog {
            SessionCatalog::discover_with_roots(&self.0.join("codex"), &self.0.join("claude"))
        }
        fn meta(&self, id: &str) -> Value {
            json!({"type":"session_meta","payload":{"id":id,"cwd":self.0,"git":{"branch":"feature/agents"}}})
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    const ID: &str = "11111111-1111-4111-8111-111111111111";
    #[test]
    fn normalized_previews_keep_the_original_utf8_clipping_boundary() {
        // A run of regular spaces consumes its bytes before normalization.
        assert_eq!(safe_text("  a  界", 7), "a");
        assert_eq!(safe_text("  a  界", 8), "a 界");
        // Adjacent controls contribute one replacement, and a multibyte
        // formatting character must fit before it can be replaced.
        assert_eq!(safe_text("a\t\r\nb", 3), "a b");
        assert_eq!(safe_text("a\u{202e}b", 3), "a");
        assert_eq!(safe_text("a\u{202e}b", 4), "a b");
        assert_eq!(safe_text("\u{3000}a\u{3000}b\u{3000}", 16), "a b");
    }

    #[test]
    fn multipart_previews_only_separate_visible_text_that_fits() {
        let parts = json!([
            {"type":"text","text":" 甲 "},
            {"type":"text","text":"\t\n"},
            {"type":"tool_use","text":"ignored"},
            {"type":"output_text","text":" 乙  \n丙"},
            {"type":"input_text","text":""}
        ]);
        assert_eq!(content_text(&parts), "甲 乙 丙");
        let first = "x".repeat(PREVIEW_BYTES - 3);
        let parts = json!([
            {"type":"text","text":first},
            {"type":"input_text","text":"界"}
        ]);
        assert_eq!(content_text(&parts), first);
        let mut parsed = Parsed::default();
        parsed.observe(
            &json!({"type":"user","message":{"content":[
                {"type":"text", "text":" <environment_context> "},
                {"type":"text", "text":"ignored"}
            ]}}),
            SessionProvider::Claude,
        );
        assert!(parsed.title.is_none() && parsed.preview.is_empty());
    }

    #[test]
    fn codex_transcript_search_and_exact_resume_identity() {
        let f = Fixture::new();
        f.write("codex/sessions/2026/10/23/rollout.jsonl",&[
            f.meta(ID),json!({"type":"event_msg","payload":{"type":"user_message","message":"Fix the session picker"}}),
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"Picker implemented"}}),
            json!({"type":"event_msg","payload":{"type":"task_complete"}})]);
        let catalog = f.catalog();
        assert_eq!(catalog.sessions.len(), 1);
        let session = &catalog.sessions[0];
        assert_eq!(session.title, "Fix the session picker");
        assert_eq!(session.preview, "Picker implemented");
        assert_eq!(session.status, SessionStatus::Idle);
        assert!(session.matches_query("CODEX picker feature/agents"));
        assert!(!session.matches_query("claude"));
        let launch = session.resume_launch().unwrap();
        assert_eq!(launch.program, "env");
        assert_eq!(&launch.args[1..], ["codex", "resume", ID]);
        assert_eq!(
            launch.args[0],
            format!("CODEX_HOME={}", f.0.join("codex").display())
        );
        assert_eq!(launch.cwd, f.0);
    }
    #[test]
    fn claude_custom_title_and_stop_reason() {
        let f = Fixture::new();
        f.write(&format!("claude/projects/project/{ID}.jsonl"),&[
            json!({"type":"user","sessionId":ID,"cwd":f.0,"gitBranch":"main","message":{"content":"Debug deployment"}}),
            json!({"type":"custom-title","sessionId":ID,"customTitle":"Deployment investigation"}),
            json!({"type":"assistant","sessionId":ID,"message":{"content":[{"type":"text","text":"Root cause found"}],"stop_reason":"end_turn"}})]);
        let catalog = f.catalog();
        let session = &catalog.sessions[0];
        assert_eq!(session.title, "Deployment investigation");
        assert_eq!(session.status, SessionStatus::Idle);
        assert_eq!(session.branch.as_deref(), Some("main"));
        assert_eq!(
            &session.resume_launch().unwrap().args[1..],
            ["claude", "--resume", ID]
        );
    }
    #[test]
    fn head_and_tail_preserve_metadata_and_latest_status() {
        let f = Fixture::new();
        let path = f.write("codex/sessions/large.jsonl", &[f.meta(ID)]);
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        for _ in 0..5000 {
            writeln!(
                file,
                "{{\"type\":\"ignored\",\"padding\":\"{}\"}}",
                "x".repeat(100)
            )
            .unwrap();
        }
        writeln!(
            file,
            "{}",
            json!({"type":"event_msg","payload":{"type":"task_complete"}})
        )
        .unwrap();
        drop(file);
        assert_eq!(f.catalog().sessions[0].status, SessionStatus::Idle);
    }
    #[test]
    fn contiguous_samples_preserve_a_utf8_message_split_at_the_head_boundary() {
        for compressed in [false, true] {
            let f = Fixture::new();
            let mut records = format!("{}\n", f.meta(ID));
            let message =
                json!({"type":"event_msg","payload":{"type":"user_message","message":"界面任务"}})
                    .to_string();
            // Place the first byte of 界 at the very end of the head. The
            // tail overlaps the same row in a compressed rolling window.
            let padding = HEAD_BYTES - 1 - records.len() - message.find('界').unwrap();
            records.push_str(&" ".repeat(padding));
            records.push_str(&message);
            records.push_str(&format!("\n{}\n", json!({"padding":"x".repeat(1024)})));
            let candidate = f.transcript(&records, compressed);
            let mut budget = MAX_SCAN_BYTES;
            let (session, sampled) = parse_file(&candidate, &mut budget).unwrap();
            assert!(!sampled);
            assert_eq!(MAX_SCAN_BYTES - budget, records.len());
            let session = session.unwrap();
            assert_eq!(session.title, "界面任务", "compressed = {compressed}");
            assert_eq!(session.preview, "界面任务");
            assert_eq!(session.status, SessionStatus::Working);
        }
    }

    #[test]
    fn disjoint_samples_skip_the_split_record_and_keep_the_last_complete_event() {
        let f = Fixture::new();
        let records = format!(
            "{}\n{}\n{}\n",
            f.meta(ID),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"x".repeat(4 * HEAD_BYTES)}}),
            json!({"type":"event_msg","payload":{"type":"task_complete"}})
        );
        for compressed in [false, true] {
            let candidate = f.transcript(&records, compressed);
            let mut budget = MAX_SCAN_BYTES;
            let (session, sampled) = parse_file(&candidate, &mut budget).unwrap();
            assert!(!sampled);
            let session = session.unwrap();
            assert!(session.preview.is_empty());
            assert_eq!(session.status, SessionStatus::Idle);
            let charged = if compressed {
                records.len()
            } else {
                HEAD_BYTES + TAIL_BYTES + 1
            };
            assert_eq!(MAX_SCAN_BYTES - budget, charged);
        }
    }

    #[test]
    fn complete_head_and_aligned_tail_records_survive_a_gap() {
        let f = Fixture::new();
        let mut records = format!("{}\n", f.meta(ID));
        let user = json!({"type":"event_msg","payload":{"type":"user_message","message":"边界"}})
            .to_string();
        records.push_str(&" ".repeat(HEAD_BYTES - records.len() - user.len()));
        records.push_str(&user);
        assert_eq!(records.len(), HEAD_BYTES);
        records.push_str("\n{}\n");
        let done = format!(
            "{}\n",
            json!({"type":"event_msg","payload":{"type":"task_complete"}})
        );
        records.push_str(&done);
        records.push_str(&" ".repeat(TAIL_BYTES - done.len()));
        for compressed in [false, true] {
            let candidate = f.transcript(&records, compressed);
            if !compressed {
                // Without a lookbehind byte the first tail line is ambiguous.
                let mut tight = HEAD_BYTES + TAIL_BYTES;
                let partial = parse_cached(&candidate, &mut tight).unwrap().0.unwrap();
                assert_eq!(partial.status, SessionStatus::Working);
                assert_eq!(tight, 0);
            }
            let mut budget = MAX_SCAN_BYTES;
            let (session, sampled) = parse_cached(&candidate, &mut budget).unwrap();
            assert!(!sampled);
            let session = session.unwrap();
            assert_eq!(session.title, "边界");
            assert_eq!(session.status, SessionStatus::Idle);
        }
    }

    #[test]
    fn compressed_input_is_charged_even_without_decoded_bytes() {
        let f = Fixture::new();
        let candidate = f.transcript("", true);
        let empty = fs::read(&candidate.path).unwrap();
        let mut budget = MAX_SCAN_BYTES;
        assert!(parse_file(&candidate, &mut budget).unwrap().0.is_none());
        assert_eq!(MAX_SCAN_BYTES - budget, empty.len());

        let bad = b"invalid zstd";
        fs::write(&candidate.path, bad).unwrap();
        let mut budget = MAX_SCAN_BYTES;
        assert!(parse_file(&candidate, &mut budget).is_err());
        assert_eq!(MAX_SCAN_BYTES - budget, bad.len());

        // A skippable frame can be much larger than its zero-byte output.
        let mut frame = 0x184d2a50_u32.to_le_bytes().to_vec();
        frame.extend_from_slice(&4096_u32.to_le_bytes());
        frame.resize(4104, 0);
        fs::write(&candidate.path, frame).unwrap();
        let mut budget = 1024;
        let _ = parse_file(&candidate, &mut budget);
        assert_eq!(budget, 0);
    }

    #[test]
    fn a_tight_scan_budget_does_not_cache_incomplete_metadata() {
        for compressed in [false, true] {
            let f = Fixture::new();
            let mut metadata = f.meta(ID);
            metadata["payload"]["base_instructions"] = json!("x".repeat(3 * HEAD_BYTES));
            let records = format!(
                "{metadata}\n{}\n",
                json!({"type":"event_msg","payload":{"type":"task_complete"}})
            );
            let candidate = f.transcript(&records, compressed);
            let mut budget = HEAD_BYTES + TAIL_BYTES;
            assert!(parse_cached(&candidate, &mut budget).unwrap().0.is_none());
            assert_eq!(budget, 0);
            let mut refreshed = MAX_SCAN_BYTES;
            let (session, sampled) = parse_cached(&candidate, &mut refreshed).unwrap();
            assert_eq!(session.unwrap().status, SessionStatus::Idle);
            assert!(!sampled);
            assert_eq!(MAX_SCAN_BYTES - refreshed, records.len());
        }
    }

    #[test]
    fn compressed_transcript_preserves_latest_state() {
        let f = Fixture::new();
        let records = format!(
            "{}\n{}\n{}\n",
            f.meta(ID),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Compressed history"}}),
            json!({"type":"event_msg","payload":{"type":"task_complete"}})
        );
        let path = f.0.join("codex/sessions/rollout.jsonl.zst");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            zstd::stream::encode_all(records.as_bytes(), 1).unwrap(),
        )
        .unwrap();
        let catalog = f.catalog();
        assert_eq!(catalog.sessions.len(), 1);
        assert_eq!(catalog.sessions[0].title, "Compressed history");
        assert_eq!(catalog.sessions[0].status, SessionStatus::Idle);
    }
    #[test]
    fn archived_is_visible_but_never_silently_resumed() {
        let f = Fixture::new();
        f.write("codex/archived_sessions/old.jsonl", &[f.meta(ID)]);
        let catalog = f.catalog();
        assert_eq!(catalog.sessions[0].status, SessionStatus::Archived);
        assert!(catalog.sessions[0]
            .resume_launch()
            .unwrap_err()
            .contains("Unarchive"));
    }
    #[test]
    fn active_copy_wins_over_archived_identity() {
        let f = Fixture::new();
        f.write("codex/sessions/current.jsonl", &[f.meta(ID)]);
        f.write("codex/archived_sessions/old.jsonl", &[f.meta(ID)]);
        let catalog = f.catalog();
        assert_eq!(catalog.sessions.len(), 1);
        assert!(!catalog.sessions[0].archived);
    }
    #[test]
    fn malformed_duplicate_keys_and_foreign_identity_are_ignored() {
        let f = Fixture::new();
        let path = f.write("codex/sessions/bad.jsonl", &[]);
        fs::write(path,format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{ID}\",\"id\":\"bad\",\"cwd\":\"/tmp\"}}}}\n")).unwrap();
        assert!(f.catalog().sessions.is_empty());
        f.write("codex/sessions/invalid.jsonl", &[f.meta("--last")]);
        assert!(f.catalog().sessions.is_empty());
    }
    #[test]
    fn missing_project_or_source_refuses_launch() {
        let f = Fixture::new();
        let path = f.write("codex/sessions/current.jsonl", &[f.meta(ID)]);
        let mut session = f.catalog().sessions.remove(0);
        session.cwd = f.0.join("missing");
        assert!(session.resume_launch().is_err());
        session.cwd = f.0.clone();
        fs::remove_file(path).unwrap();
        assert!(session.resume_launch().is_err());
    }
    #[cfg(unix)]
    #[test]
    fn symlinked_history_is_not_followed() {
        let f = Fixture::new();
        let source = f.write("elsewhere/current.jsonl", &[f.meta(ID)]);
        fs::create_dir_all(f.0.join("codex/sessions")).unwrap();
        std::os::unix::fs::symlink(source, f.0.join("codex/sessions/link.jsonl")).unwrap();
        assert!(f.catalog().sessions.is_empty());
    }
    #[test]
    fn display_fields_cannot_carry_terminal_controls() {
        let f = Fixture::new();
        f.write("codex/sessions/current.jsonl",&[f.meta(ID),json!({"type":"event_msg","payload":{"type":"user_message","message":"hello\u{1b}]52;c;secret\u{7}\u{202e}world"}})]);
        let catalog = f.catalog();
        assert!(!catalog.sessions[0].title.chars().any(char::is_control));
        assert!(!crate::review_input::contains_visual_spoofing(
            &catalog.sessions[0].title
        ));
    }
    #[test]
    fn stale_working_is_explicitly_transcript_evidence() {
        let f = Fixture::new();
        f.write(
            "codex/sessions/current.jsonl",
            &[
                f.meta(ID),
                json!({"type":"event_msg","payload":{"type":"task_started"}}),
            ],
        );
        let catalog = f.catalog();
        assert_eq!(catalog.sessions[0].status, SessionStatus::Working);
        assert!(catalog.sessions[0]
            .status
            .label()
            .starts_with("Last recorded:"));
    }
    #[test]
    fn partial_selection_preserves_newest_files_and_breaks_ties_by_path() {
        let mut candidates = Vec::new();
        let mut catalog = SessionCatalog::default();
        let mut expected = Vec::new();
        for i in (0..(MAX_SESSIONS * 5 + 7)).rev() {
            let path = PathBuf::from(format!("file-{i}.jsonl"));
            let modified = (i % 17) as u64;
            expected.push((std::cmp::Reverse(modified), path.clone()));
            candidates.push(Candidate {
                path,
                provider: SessionProvider::Codex,
                archived: false,
                modified,
                stamp: (0, 0),
            });
            if candidates.len() == MAX_SESSIONS * 2 {
                keep_newest(&mut candidates, &mut catalog);
                assert_eq!(candidates.len(), MAX_SESSIONS);
            }
        }
        keep_newest(&mut candidates, &mut catalog);
        candidates.sort_unstable_by(Candidate::newest_first);
        expected.sort();
        expected.truncate(MAX_SESSIONS);
        assert_eq!(
            candidates
                .into_iter()
                .map(|c| (std::cmp::Reverse(c.modified), c.path))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(catalog.warnings.len(), 1);
    }
    #[test]
    fn claude_discovery_only_accepts_direct_project_histories() {
        let f = Fixture::new();
        for (directory, id) in [
            ("", "22222222-2222-4222-8222-222222222222"),
            ("project/subagents/", "33333333-3333-4333-8333-333333333333"),
            ("project/", ID),
        ] {
            f.write(
                &format!("claude/projects/{directory}{id}.jsonl"),
                &[json!({"type":"user", "sessionId":id, "cwd":f.0, "message":{"content":"Task"}})],
            );
        }
        let catalog = f.catalog();
        assert_eq!(catalog.sessions.len(), 1);
        assert_eq!(catalog.sessions[0].id, ID);
    }
    #[test]
    fn claude_sidechains_and_nested_agent_logs_are_excluded() {
        let f = Fixture::new();
        let record = json!({"type":"user","sessionId":ID,"cwd":f.0,"isSidechain":true,"message":{"content":"Internal agent task"}});
        f.write(
            &format!("claude/projects/project/{ID}.jsonl"),
            std::slice::from_ref(&record),
        );
        f.write(
            &format!("claude/projects/project/{ID}/subagents/{ID}.jsonl"),
            &[record],
        );
        assert!(f.catalog().sessions.is_empty());
    }
    #[test]
    fn launch_display_quotes_every_argument() {
        let launch = SessionLaunch {
            program: "codex".into(),
            args: vec!["resume".into(), ID.into()],
            cwd: PathBuf::from("/tmp"),
        };
        assert_eq!(launch.display_command(), format!("'codex' 'resume' '{ID}'"));
    }
    #[test]
    fn periodic_refresh_waits_for_the_previous_scan_to_finish() {
        let mut scanner = SessionScanner::new();
        let interval = Duration::from_millis(80);
        assert!(scanner.start_if_idle_for(interval, SessionCatalog::default));
        assert!(
            !scanner.start_if_idle_for(Duration::ZERO, SessionCatalog::default),
            "a running scan is never restarted"
        );
        let start = Instant::now();
        while scanner.poll().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !scanner.start_if_idle_for(interval, SessionCatalog::default),
            "the interval is measured from completion"
        );
        std::thread::sleep(interval);
        assert!(scanner.start_if_idle_for(interval, SessionCatalog::default));
    }
    #[test]
    fn discovery_prunes_cache_entries_only_for_files_that_left_its_roots() {
        let f = Fixture::new();
        let other = Fixture::new();
        let kept = f.write("codex/sessions/kept.jsonl", &[f.meta(ID)]);
        let removed = f.write(
            "codex/sessions/removed.jsonl",
            &[f.meta("33333333-3333-4333-8333-333333333333")],
        );
        let foreign = other.write("codex/sessions/foreign.jsonl", &[other.meta(ID)]);
        assert_eq!(f.catalog().sessions.len(), 2);
        assert_eq!(other.catalog().sessions.len(), 1);
        let cached = |path: &Path| {
            SESSION_CACHE
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .contains_key(path)
        };
        assert!(cached(&kept) && cached(&removed) && cached(&foreign));
        fs::remove_file(&removed).unwrap();
        assert_eq!(f.catalog().sessions.len(), 1);
        assert!(cached(&kept), "unchanged files keep their parsed metadata");
        assert!(!cached(&removed), "a deleted file is forgotten");
        assert!(cached(&foreign), "another root's entries are untouched");
    }
    #[test]
    fn resume_conflict_reports_only_positive_process_evidence_for_that_identity() {
        let session = AgentSession {
            provider: SessionProvider::Codex,
            id: ID.into(),
            title: "Renderer".into(),
            cwd: "/tmp".into(),
            updated_at_ms: 1,
            status: SessionStatus::Idle,
            preview: String::new(),
            branch: None,
            source: "/tmp/source.jsonl".into(),
            archived: false,
        };
        let process = |provider, id: &str, pid| LiveSessionProcess {
            provider,
            id: id.into(),
            pid,
        };
        let mut catalog = SessionCatalog {
            sessions: vec![session.clone()],
            ..SessionCatalog::default()
        };
        assert_eq!(catalog.resume_conflict(&session), None);
        catalog.live_processes = vec![
            process(SessionProvider::Claude, ID, 7),
            process(
                SessionProvider::Codex,
                "22222222-2222-4222-8222-222222222222",
                8,
            ),
        ];
        assert_eq!(
            catalog.resume_conflict(&session),
            None,
            "another provider or conversation is not a conflict"
        );
        catalog
            .live_processes
            .push(process(SessionProvider::Codex, ID, 4242));
        let warning = catalog.resume_conflict(&session).unwrap();
        assert!(warning.starts_with("Codex is already running this conversation (PID 4242)."));
        for pid in [11, 4242, 12, 13, 14] {
            catalog
                .live_processes
                .push(process(SessionProvider::Codex, ID, pid));
        }
        let warning = catalog.resume_conflict(&session).unwrap();
        assert!(
            warning.contains("(PIDs 11, 12, 13 and 2 more)"),
            "{warning}"
        );
    }
    #[test]
    fn scanner_starts_at_most_one_worker() {
        let mut scanner = SessionScanner::new();
        assert!(!scanner.is_scanning());
        assert!(scanner.poll().is_none());
        assert!(scanner.start(SessionCatalog::default));
        assert!(!scanner.start(SessionCatalog::default));
        assert!(scanner.is_scanning());
    }
    #[test]
    fn metadata_larger_than_the_regular_head_window_is_discovered() {
        let f = Fixture::new();
        let mut metadata = f.meta(ID);
        metadata["payload"]["base_instructions"] = json!("x".repeat(200_000));
        f.write(
            "codex/sessions/long-metadata.jsonl",
            &[
                metadata,
                json!({"type":"event_msg","payload":{"type":"task_complete"}}),
            ],
        );
        let catalog = f.catalog();
        assert_eq!(catalog.sessions.len(), 1);
        assert_eq!(catalog.sessions[0].status, SessionStatus::Idle);
    }
    #[test]
    fn cache_reuses_unchanged_metadata_and_invalidates_a_changed_file() {
        let f = Fixture::new();
        let path = f.write("codex/sessions/cached.jsonl", &[f.meta(ID)]);
        let candidate = Candidate {
            path: path.clone(),
            provider: SessionProvider::Codex,
            archived: false,
            modified: 0,
            stamp: (0, fs::metadata(&path).unwrap().len()),
        };
        let mut budget = MAX_SCAN_BYTES;
        let first = parse_cached(&candidate, &mut budget).unwrap();
        assert!(budget < MAX_SCAN_BYTES);
        let mut budget = MAX_SCAN_BYTES;
        let second = parse_cached(&candidate, &mut budget).unwrap();
        assert_eq!(budget, MAX_SCAN_BYTES);
        assert_eq!(first.0.unwrap().id, second.0.unwrap().id);
        f.write(
            "codex/sessions/cached.jsonl",
            &[
                f.meta(ID),
                json!({"type":"event_msg","payload":{"type":"task_complete"}}),
            ],
        );
        let updated = Candidate {
            stamp: (0, fs::metadata(&path).unwrap().len()),
            ..candidate
        };
        let session = parse_cached(&updated, &mut budget).unwrap().0.unwrap();
        assert_eq!(session.status, SessionStatus::Idle);
        assert!(budget < MAX_SCAN_BYTES);
    }
    #[test]
    fn live_identity_requires_exact_cli_argv_and_uuid() {
        assert_eq!(
            process_identity(&["/usr/bin/codex", "resume", ID]),
            Some((SessionProvider::Codex, ID.into()))
        );
        assert_eq!(
            process_identity(&["node", "/pkg/bin/codex.js", "resume", ID]),
            Some((SessionProvider::Codex, ID.into()))
        );
        assert_eq!(
            process_identity(&["claude", "--resume", ID]),
            Some((SessionProvider::Claude, ID.into()))
        );
        assert_eq!(
            process_identity(&["claude", "--session-id", ID]),
            Some((SessionProvider::Claude, ID.into()))
        );
        assert_eq!(
            process_identity(&["node", "/pkg/@anthropic-ai/claude-code/cli.js", "-r", ID]),
            Some((SessionProvider::Claude, ID.into()))
        );
        assert!(process_identity(&["bash", "-c", "codex", "resume", ID]).is_none());
        assert!(process_identity(&["claude", "--resume", "--last"]).is_none());
        assert!(process_identity(&["claude", "--", "--resume", ID]).is_none());
        assert!(process_identity(&["node", "/other/cli.js", "--resume", ID]).is_none());
    }
    #[test]
    fn compressed_budget_never_turns_a_prefix_into_live_state() {
        let f = Fixture::new();
        let mut records = format!("{}\n", f.meta(ID));
        let mut seed = 7u32;
        for _ in 0..5000 {
            let padding = (0..100)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    char::from(b'a' + (seed % 26) as u8)
                })
                .collect::<String>();
            records.push_str(&format!(
                "{}\n",
                json!({"type":"ignored","padding":padding})
            ));
        }
        records.push_str(&format!(
            "{}\n",
            json!({"type":"event_msg","payload":{"type":"task_complete"}})
        ));
        let path = f.0.join("codex/sessions/large.jsonl.zst");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let compressed = zstd::stream::encode_all(records.as_bytes(), 1).unwrap();
        assert!(compressed.len() > 64 * 1024);
        fs::write(path, compressed).unwrap();
        let catalog = f.catalog();
        assert_eq!(catalog.sessions.len(), 1);
        assert_eq!(catalog.sessions[0].status, SessionStatus::Unknown);
        assert!(!catalog.warnings.is_empty());
    }
    #[test]
    fn identical_ids_in_distinct_provider_homes_remain_distinct() {
        let f = Fixture::new();
        f.write("codex/sessions/one.jsonl", &[f.meta(ID)]);
        f.write("alternate/sessions/two.jsonl", &[f.meta(ID)]);
        let catalog = SessionCatalog::discover_roots(
            &[f.0.join("codex"), f.0.join("alternate")],
            &[f.0.join("claude")],
        );
        assert_eq!(catalog.sessions.len(), 2);
        assert_ne!(
            catalog.sessions[0].provider_home(),
            catalog.sessions[1].provider_home()
        );
        let identities: std::collections::HashSet<_> = catalog
            .sessions
            .iter()
            .map(|session| {
                crate::agent_workspace::WorkspaceRow::from_agent(session)
                    .unwrap()
                    .id
            })
            .collect();
        assert_eq!(identities.len(), 2);
    }

    #[test]
    fn native_codex_terminal_handoff_rebinds_original_project_directory() {
        let f = Fixture::new();
        f.write("codex/sessions/native.jsonl", &[f.meta(ID)]);
        std::fs::write(f.0.join("codex/jterm-native-profile.json"), b"{}").unwrap();
        let session = f.catalog().sessions.remove(0);
        let launch = session.resume_launch().unwrap();
        assert_eq!(
            &launch.args[launch.args.len() - 2..],
            ["--cd", session.cwd.to_str().unwrap()],
        );
    }

    #[test]
    fn multiple_provider_homes_are_scanned_together() {
        let f = Fixture::new();
        f.write("codex/sessions/one.jsonl", &[f.meta(ID)]);
        let other = "22222222-2222-4222-8222-222222222222";
        f.write("alternate/sessions/two.jsonl", &[f.meta(other)]);
        let catalog = SessionCatalog::discover_roots(
            &[f.0.join("codex"), f.0.join("alternate")],
            &[f.0.join("claude")],
        );
        assert_eq!(catalog.sessions.len(), 2);
        let session = catalog.sessions.iter().find(|s| s.id == other).unwrap();
        let launch = session.resume_launch().unwrap();
        assert_eq!(launch.program, "env");
        assert_eq!(
            launch.args[0],
            format!("CODEX_HOME={}", f.0.join("alternate").display())
        );
    }
    #[test]
    fn codex_title_index_uses_latest_exact_identity_and_store() {
        let f = Fixture::new();
        f.write("codex/sessions/current.jsonl", &[f.meta(ID)]);
        f.write(
            "codex/session_index.jsonl",
            &[
                json!({"id":ID,"thread_name":"Old name"}),
                json!({"id":"--last","thread_name":"Invalid identity"}),
                json!({"id":ID,"thread_name":"Renamed conversation"}),
            ],
        );
        assert_eq!(f.catalog().sessions[0].title, "Renamed conversation");
        f.write(
            "other/session_index.jsonl",
            &[json!({"id":ID,"thread_name":"Wrong provider store"})],
        );
        let catalog = SessionCatalog::discover_roots(
            &[f.0.join("codex"), f.0.join("other")],
            &[f.0.join("claude")],
        );
        assert_eq!(catalog.sessions[0].title, "Renamed conversation");
    }
    #[test]
    fn title_lookup_keeps_stores_separate_and_skips_invalid_later_names() {
        let f = Fixture::new();
        for home in ["codex", "other"] {
            f.write(&format!("{home}/sessions/current.jsonl"), &[f.meta(ID)]);
        }
        f.write("codex/archived_sessions/old.jsonl", &[f.meta(ID)]);
        let index = f.write("codex/session_index.jsonl", &[]);
        fs::write(
            index,
            format!(
                "{{\"id\":\"{ID}\",\"thread_name\":\"Old\"}}\n\
             {{\"id\":\"{ID}\",\"thread_name\":\"  Latest  \\t title \"}}\n\
             {{\"id\":\"{ID}\",\"thread_name\":\" \\t \"}}\n\
             {{\"id\":\"{ID}\",\"thread_name\":\"bad\",\"nested\":{{\"x\":0,\"x\":1}}}}\n\
             {{\"id\":\"{ID}\",\"thread_name\":false}}\n\
             broken"
            ),
        )
        .unwrap();
        f.write(
            "other/session_index.jsonl",
            &[json!({"id":ID,"thread_name":"Other title"})],
        );
        let catalog = SessionCatalog::discover_roots(&[f.0.join("codex"), f.0.join("other")], &[]);
        assert_eq!(catalog.sessions.len(), 2);
        for session in catalog.sessions {
            assert!(!session.archived);
            let expected = if session.source.starts_with(f.0.join("codex")) {
                "Latest title"
            } else {
                "Other title"
            };
            assert_eq!(session.title, expected);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn explicit_resume_does_not_require_indexed_files_and_short_cmdlines_do_not_reuse_flags() {
        let f = Fixture::new();
        let proc_root = f.0.join("proc");
        for (pid, args) in [
            ("101", format!("codex\0resume\0{ID}\0")),
            ("102", "codex\0".to_owned()),
            ("103", format!("claude\0--resume\0{ID}\0")),
            (
                "104",
                format!("codex\0resume\0{ID}\0{}", "x".repeat(16 * 1024)),
            ),
        ] {
            let dir = proc_root.join(pid);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("cmdline"), args).unwrap();
        }
        let entries = discover_live_processes_from(&proc_root, &[], unsafe { libc::geteuid() });
        assert_eq!(
            entries
                .iter()
                .map(|p| (p.pid, p.provider, p.id.as_str()))
                .collect::<Vec<_>>(),
            [
                (101, SessionProvider::Codex, ID),
                (103, SessionProvider::Claude, ID)
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_descriptor_correlates_new_cli_without_uuid_and_respects_provider() {
        let f = Fixture::new();
        let source = f.write("codex/sessions/current.jsonl", &[f.meta(ID)]);
        let session = f.catalog().sessions.remove(0);
        let proc_root = f.0.join("proc");
        let process = proc_root.join("100");
        fs::create_dir_all(process.join("fd")).unwrap();
        fs::write(process.join("cmdline"), b"codex\0--model\0example\0").unwrap();
        std::os::unix::fs::symlink(fs::canonicalize(source).unwrap(), process.join("fd/3"))
            .unwrap();
        let uid = unsafe { libc::geteuid() };
        let live = discover_live_processes_from(&proc_root, std::slice::from_ref(&session), uid);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].id, ID);
        assert_eq!(live[0].pid, 100);
        fs::write(process.join("cmdline"), b"claude\0").unwrap();
        assert!(discover_live_processes_from(&proc_root, &[session], uid).is_empty());
    }
}
