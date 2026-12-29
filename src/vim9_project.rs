//! Bounded, asynchronous project discovery for the native Vim9 quick picker.
//! No recursive filesystem or process I/O runs on a frontend's render thread.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::picker_query::PickerQuery;
use crossbeam_channel::{bounded, SendTimeoutError, Sender};
use parking_lot::Mutex;

const MAX_FILES: usize = 20_000;
const MAX_PATH_BYTES: usize = 16 * 1024;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 4096;
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vim9ProjectFile {
    pub path: PathBuf,
    /// Project-relative display/matching text; never shell-escaped or executed.
    pub relative: String,
}

#[derive(Clone, Debug, Default)]
pub struct Vim9ProjectSnapshot {
    pub scanning: bool,
    /// Immutable and cheap to clone. Frontends can use `Arc::ptr_eq` to detect
    /// a new index and only rerank when the query or this Arc has changed.
    pub files: Arc<Vec<Vim9ProjectFile>>,
    pub truncated: bool,
    pub error: Option<String>,
}

impl Vim9ProjectFile {
    fn filename(&self) -> &OsStr {
        // Use the path, since a public snapshot can supply different display
        // text. Indexed Unix paths end in a normal component. Let Path handle
        // trailing separators, dot components and other platforms' rules.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let path = self.path.as_os_str().as_bytes();
            let start = memchr::memrchr(b'/', path).map_or(0, |i| i + 1);
            let name = &path[start..];
            if !matches!(name, b"" | b"." | b"..") {
                return OsStr::from_bytes(name);
            }
        }
        self.path.file_name().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum FilenameBonus {
    None,
    Subsequence,
    Exact,
}

// Prepare the query once for all basenames in a snapshot.
fn filename_bonus(query: &str) -> impl Fn(&OsStr) -> FilenameBonus + '_ {
    let last_non_ascii = query.bytes().enumerate().rfind(|(_, b)| !b.is_ascii());
    move |name| {
        // ASCII case folding preserves UTF-8 length. At equal lengths the
        // only possible subsequence is the entire name.
        if name.len() <= query.len() {
            return if name.eq_ignore_ascii_case(OsStr::new(query)) {
                FilenameBonus::Exact
            } else {
                FilenameBonus::None
            };
        }
        let matched = if let Some((i, byte)) = last_non_ascii {
            // A non-ASCII byte must match exactly. Leave room for the query
            // bytes before and after it, even for variable-width characters.
            let possible = &name.as_encoded_bytes()[i..=i + (name.len() - query.len())];
            memchr::memchr(byte, possible).is_some()
                && name.to_str().is_some_and(|text| {
                    let mut chars = text.chars();
                    query
                        .chars()
                        .all(|needle| chars.any(|ch| ch.eq_ignore_ascii_case(&needle)))
                })
        } else {
            // Reject misses before decoding. An invalid filename must not
            // receive a bonus even if all query bytes were present.
            let mut bytes = name.as_encoded_bytes();
            // Extension queries often match the suffix directly. Otherwise
            // spend the surplus bytes as we skip to each matching letter.
            let mut spare = bytes.len() - query.len();
            let suffix = bytes[spare..].eq_ignore_ascii_case(query.as_bytes());
            (suffix
                || query.bytes().all(|needle| {
                    if bytes[0] == needle {
                        bytes = &bytes[1..];
                        return true;
                    }
                    let Some(skip) =
                        crate::picker_query::find_ascii_ignore_case(&bytes[..=spare], needle)
                    else {
                        return false;
                    };
                    spare -= skip;
                    bytes = &bytes[skip + 1..];
                    true
                }))
                && (name.as_encoded_bytes().is_ascii() || name.to_str().is_some())
        };
        if matched {
            FilenameBonus::Subsequence
        } else {
            FilenameBonus::None
        }
    }
}

// Repeated basenames can belong to entirely different display paths.
// Reuse the classification only within this query, independently of
// path scoring. ASCII queries already have a cheap byte-only filter.
fn project_filename_bonuses<'a>(query: &'a str) -> impl FnMut(&'a OsStr) -> FilenameBonus + 'a {
    const SLOTS: usize = 16;
    let classify = filename_bonus(query);
    let unicode = !query.is_ascii();
    let mut recent: [Option<(&OsStr, FilenameBonus)>; SLOTS] = [None; SLOTS];
    let mut misses = 0;
    move |name| {
        // Avoid probing on mostly distinct names, very long components
        // and names that only need a length or equality check.
        if !unicode || misses >= 2 * SLOTS || name.len() <= query.len() || name.len() > 128 {
            return classify(name);
        }
        // Mix the two middle bytes and the last. The name is longer than
        // a non-ASCII query, so it has at least three bytes. Compare the
        // entire native name, including bytes that are invalid UTF-8.
        let bytes = name.as_encoded_bytes();
        let len = bytes.len();
        let slot = (len
            + usize::from(bytes[len / 2 - 1])
            + usize::from(bytes[len / 2])
            + usize::from(bytes[len - 1]))
            % SLOTS;
        if let Some((key, bonus)) = recent[slot] {
            if key == name {
                misses = 0;
                return bonus;
            }
        }
        misses += 1;
        let bonus = classify(name);
        recent[slot] = Some((name, bonus));
        bonus
    }
}

impl Vim9ProjectSnapshot {
    /// Case-insensitive fuzzy ranking with a filename bonus and deterministic
    /// ties. Both input and output are bounded; this never touches the disk.
    pub fn matches(&self, query: &str, limit: usize) -> Vec<Vim9ProjectFile> {
        let limit = limit.min(256);
        if limit == 0 {
            return Vec::new();
        }
        let query = query.trim();
        if query.chars().nth(256).is_some() {
            return Vec::new();
        }
        if query.is_empty() {
            return self.files.iter().take(limit).cloned().collect();
        }
        let scorer = PickerQuery::ignore_case(query);
        let mut ceiling = scorer.project_ceilings();
        let mut project_score = scorer.project_scores();
        let mut bonus_for = project_filename_bonuses(query);
        // A single path component cannot match a directory separator.
        let path_only = query.contains(std::path::MAIN_SEPARATOR);
        type Hit<'a> = (&'a Vim9ProjectFile, FilenameBonus, i64);
        let compare = |a: &Hit<'_>, b: &Hit<'_>| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.relative.len().cmp(&b.0.relative.len()))
                .then_with(|| a.0.relative.cmp(&b.0.relative))
        };
        // Grow only on hits. Each full batch keeps the best `limit` entries,
        // so later hits must beat the last retained entry to reach the picker.
        let mut ranked = Vec::new();
        let mut cutoff: Option<Hit<'_>> = None;
        for file in self.files.iter() {
            // If even the maximum path score loses (including both tie
            // breakers), this file needs a strictly better filename bonus.
            // The path and display text may differ, so any survivor still
            // needs a complete path match.
            let minimum = if let Some(worst) = cutoff {
                let needs_better_bonus = ceiling(&file.relative, worst.2)
                    .is_some_and(|score| compare(&(file, worst.1, score), &worst).is_ge());
                match (worst.1, needs_better_bonus) {
                    (bonus, false) => bonus,
                    (FilenameBonus::None, true) if path_only => continue,
                    (FilenameBonus::None, true) => FilenameBonus::Subsequence,
                    (FilenameBonus::Subsequence, true) => FilenameBonus::Exact,
                    (FilenameBonus::Exact, true) => continue,
                }
            } else {
                FilenameBonus::None
            };
            let mut bonus = || bonus_for(file.filename());
            let checked = match minimum {
                FilenameBonus::Exact => {
                    if !file.filename().eq_ignore_ascii_case(OsStr::new(query)) {
                        continue;
                    }
                    Some(FilenameBonus::Exact)
                }
                FilenameBonus::Subsequence => {
                    let category = bonus();
                    if category == FilenameBonus::None {
                        continue;
                    }
                    Some(category)
                }
                FilenameBonus::None if path_only => Some(FilenameBonus::None),
                FilenameBonus::None => None,
            };
            let Some(score) = project_score(&file.relative, cutoff.is_some()) else {
                continue;
            };
            let hit = (file, checked.unwrap_or_else(bonus), score);
            if cutoff
                .as_ref()
                .is_some_and(|worst| compare(&hit, worst).is_ge())
            {
                continue;
            }
            ranked.push(hit);
            if ranked.len() == 2 * limit {
                let (_, worst, _) = ranked.select_nth_unstable_by(limit - 1, compare);
                cutoff = Some(*worst);
                ranked.truncate(limit);
            }
        }
        ranked.sort_unstable_by(compare);
        ranked
            .into_iter()
            .take(limit)
            .map(|entry| entry.0.clone())
            .collect()
    }
}

struct IndexInner {
    state: Arc<Mutex<Vim9ProjectSnapshot>>,
    stop: Arc<AtomicBool>,
}

impl Drop for IndexInner {
    fn drop(&mut self) {
        // The worker owns and reaps its helper. Never join it on a UI thread.
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Clone)]
pub struct Vim9ProjectIndex(Arc<IndexInner>);

impl std::fmt::Debug for Vim9ProjectIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.0.state.lock();
        f.debug_struct("Vim9ProjectIndex")
            .field("scanning", &state.scanning)
            .field("files", &state.files.len())
            .field("truncated", &state.truncated)
            .finish()
    }
}

impl Vim9ProjectIndex {
    /// Start one scan. Replacing the handle refreshes the index and cancels
    /// the old scan when its last frontend handle is dropped. Errors are
    /// published in the snapshot instead of blocking creation of a workbench.
    pub fn start(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_owned();
        let state = Arc::new(Mutex::new(Vim9ProjectSnapshot {
            scanning: true,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_stop = stop.clone();
        if let Err(error) = thread::Builder::new()
            .name("vim9-project-index".into())
            .spawn(move || {
                let result = scan(&root, &worker_stop, MAX_FILES, SCAN_TIMEOUT);
                if !worker_stop.load(Ordering::Acquire) {
                    *worker_state.lock() = result;
                }
            })
        {
            let mut snapshot = state.lock();
            snapshot.scanning = false;
            snapshot.error = Some(format!("Could not start project index: {error}"));
        }
        Self(Arc::new(IndexInner { state, stop }))
    }

    pub fn snapshot(&self) -> Vim9ProjectSnapshot {
        self.0.state.lock().clone()
    }
}

enum PipeEvent {
    Data { stderr: bool, bytes: Vec<u8> },
    Closed,
    Failed(io::Error),
}

fn send_event(sender: &Sender<PipeEvent>, mut event: PipeEvent, stop: &AtomicBool) -> bool {
    while !stop.load(Ordering::Acquire) {
        match sender.send_timeout(event, POLL) {
            Ok(()) => return true,
            Err(SendTimeoutError::Timeout(pending)) => event = pending,
            Err(SendTimeoutError::Disconnected(_)) => break,
        }
    }
    false
}

fn read_pipe(
    mut pipe: impl Read + Send + 'static,
    stderr: bool,
    sender: Sender<PipeEvent>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("vim9-index-pipe".into())
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            while !stop.load(Ordering::Acquire) {
                let event = match pipe.read(&mut buffer) {
                    Ok(0) => {
                        send_event(&sender, PipeEvent::Closed, &stop);
                        break;
                    }
                    Ok(count) => PipeEvent::Data {
                        stderr,
                        bytes: buffer[..count].to_vec(),
                    },
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        send_event(&sender, PipeEvent::Failed(error), &stop);
                        break;
                    }
                };
                if !send_event(&sender, event, &stop) {
                    break;
                }
            }
        })
        .map(|_| ())
}

fn scan(
    root: &Path,
    stop: &Arc<AtomicBool>,
    limit: usize,
    timeout: Duration,
) -> Vim9ProjectSnapshot {
    let mut result = Vim9ProjectSnapshot::default();
    let mut files = Vec::new();
    if let Err(error) = collect_files(
        root,
        stop,
        limit,
        timeout,
        &mut files,
        &mut result.truncated,
    ) {
        result.error = Some(format!("Project file index: {error}"));
    }
    files.sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
    files.dedup_by(|a, b| a.relative == b.relative);
    result.files = Arc::new(files);
    result
}

fn collect_files(
    root: &Path,
    stop: &Arc<AtomicBool>,
    limit: usize,
    timeout: Duration,
    files: &mut Vec<Vim9ProjectFile>,
    truncated: &mut bool,
) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let root = if root.is_absolute() {
        root.to_owned()
    } else {
        std::env::current_dir()?.join(root)
    };
    // Quick Open is an explicit editor action, like Vim's own project search.
    // Support the user's installed rg, resolving its absolute executable before
    // changing directory and ignoring empty/relative PATH entries. A checkout
    // containing an rg file must never take over this action by virtue of cwd.
    let mut command = if crate::host::is_flatpak() {
        crate::host::helper_command_with_cwd("rg", &root)?
    } else {
        let program = crate::host::find_executable_in_path("rg").ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "ripgrep (rg) is required on PATH")
        })?;
        crate::host::command_with_cwd(program, &root)
    };
    command
        .args([
            "--no-config",
            "--files",
            "--hidden",
            "--null",
            "--no-require-git",
            "--glob",
            "!.git",
            "--",
            ".",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = crate::supervised::SupervisedChild::spawn(&mut command)?;
    let (sender, receiver) = bounded(16);
    read_pipe(
        child
            .take_stdout()
            .ok_or_else(|| io::Error::other("missing rg stdout"))?,
        false,
        sender.clone(),
        stop.clone(),
    )?;
    read_pipe(
        child
            .take_stderr()
            .ok_or_else(|| io::Error::other("missing rg stderr"))?,
        true,
        sender,
        stop.clone(),
    )?;
    let deadline = Instant::now() + timeout;
    let mut pending = Vec::new();
    let mut errors = Vec::new();
    let mut closed = 0;
    let mut bytes_retained = 0usize;
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(()); // SupervisedChild drops/reaps on this worker.
        }
        if Instant::now() >= deadline {
            *truncated = true;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "scan exceeded 15 seconds; showing partial results",
            ));
        }
        match receiver.recv_timeout(POLL) {
            Ok(PipeEvent::Data {
                stderr: true,
                bytes,
            }) => {
                let remaining = MAX_ERROR_BYTES.saturating_sub(errors.len());
                errors.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
            }
            Ok(PipeEvent::Data {
                stderr: false,
                bytes,
            }) => {
                for byte in bytes {
                    if byte != 0 {
                        if pending.len() >= MAX_PATH_BYTES {
                            *truncated = true;
                            return Err(io::Error::other(
                                "a filename exceeded the index path limit",
                            ));
                        }
                        pending.push(byte);
                        continue;
                    }
                    if let Some(file) = indexed_file(&root, &pending) {
                        let bytes = file.relative.len() + file.path.as_os_str().len();
                        if files.len() >= limit
                            || bytes_retained.saturating_add(bytes) > MAX_INDEX_BYTES
                        {
                            *truncated = true;
                            return Ok(());
                        }
                        bytes_retained += bytes;
                        files.push(file);
                    }
                    pending.clear();
                }
            }
            Ok(PipeEvent::Closed) => closed += 1,
            Ok(PipeEvent::Failed(error)) => return Err(error),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                closed = 2;
                // A helper can close both streams before exiting. Keep its
                // bounded lifetime without busy-polling a disconnected queue.
                thread::sleep(POLL);
            }
        }
        if closed == 2 && child.root_has_exited()? {
            let status = child.reap_after_group_kill()?;
            // rg --files exits 1 for a project with no included files.
            if status.success() || status.code() == Some(1) {
                return Ok(());
            }
            return Err(io::Error::other(format!(
                "rg failed ({status}): {}",
                String::from_utf8_lossy(&errors).trim()
            )));
        }
    }
}

fn indexed_file(root: &Path, bytes: &[u8]) -> Option<Vim9ProjectFile> {
    let relative = std::str::from_utf8(bytes).ok()?;
    if relative.is_empty() || relative.contains(['\n', '\r', '\0']) {
        return None;
    }
    let path = Path::new(relative);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let path = path
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect::<PathBuf>();
    Some(Vim9ProjectFile {
        relative: path.to_str()?.to_owned(),
        path: root.join(path),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};
    use std::fs;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("vim9-index-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fuzzy_picker_ranks_files_and_keeps_literal_unicode_paths() {
        let root = Path::new("/project");
        let snapshot = Vim9ProjectSnapshot {
            files: Arc::new(
                [
                    "main.rs",
                    "src/main.rs",
                    "src/domain/resource.rs",
                    "文档/数据 |%.rs",
                    "MAIN.rs.backup",
                ]
                .map(|name| indexed_file(root, name.as_bytes()).unwrap())
                .into(),
            ),
            ..Default::default()
        };
        let results = snapshot.matches("main.rs", 3);
        assert_eq!(results[0].relative, "main.rs");
        assert_eq!(results[1].relative, "src/main.rs");
        assert_eq!(snapshot.matches("src/mrs", 1)[0].relative, "src/main.rs");
        assert_eq!(
            snapshot.matches("数据", 1)[0].path,
            root.join("文档/数据 |%.rs")
        );
        assert!(snapshot.matches("no-such-file", 20).is_empty());
        assert!(snapshot.matches("", 0).is_empty());
        assert!(snapshot.matches(&"a".repeat(257), 20).is_empty());
        assert_eq!(snapshot.matches("", 2).len(), 2);
        assert!(Arc::ptr_eq(&snapshot.files, &snapshot.clone().files));
        assert!(indexed_file(root, b"../outside").is_none());
        assert!(indexed_file(root, b"/absolute").is_none());
        assert!(indexed_file(root, b"new\nline").is_none());
        assert_eq!(
            indexed_file(root, b"./-literal $file").unwrap().relative,
            "-literal $file"
        );
    }

    #[test]
    fn repeated_letters_cannot_make_a_tie_depend_on_discovery_order() {
        // A shared Skim matrix gave the path immediately after "a-a-a"
        // a higher score and could change the second visible result.
        for paths in [
            ["src/baaa.rs", "src/a-a-a.rs", "src/caaa.rs"],
            ["src/caaa.rs", "src/a-a-a.rs", "src/baaa.rs"],
        ] {
            let snapshot = Vim9ProjectSnapshot {
                files: Arc::new(
                    paths
                        .map(|path| indexed_file(Path::new("/project"), path.as_bytes()).unwrap())
                        .into(),
                ),
                ..Default::default()
            };
            let matches = snapshot.matches("aaa", 2);
            assert_eq!(matches[0].relative, "src/a-a-a.rs");
            assert_eq!(matches[1].relative, "src/baaa.rs");
        }
    }

    #[test]
    fn filename_bonus_agrees_with_skim_for_unicode_repetitions_and_long_names() {
        let matcher = SkimMatcherV2::default().ignore_case().element_limit(4096);
        let long = format!("{}aB.rs", "界".repeat(2048));
        for filename in [
            "",
            "aBaa.rs",
            "数据组.rs",
            "é",
            "êΩ",
            "e\u{301}",
            "👩‍💻",
            &long,
        ] {
            for query in [
                "", "Ab", "aaa", "aaaa", "Rs", "数组", "é", "É", "\u{301}", "💻", "界b",
            ] {
                assert_eq!(
                    filename_bonus(query)(OsStr::new(filename)),
                    if filename.eq_ignore_ascii_case(query) {
                        FilenameBonus::Exact
                    } else if matcher.fuzzy_match(filename, query).is_some() {
                        FilenameBonus::Subsequence
                    } else {
                        FilenameBonus::None
                    },
                    "{filename:?} / {query:?}"
                );
            }
        }
    }

    #[test]
    fn filename_bonus_keeps_both_ends_of_the_feasible_byte_range() {
        use FilenameBonus::{Exact, None, Subsequence};
        for (query, cases) in [
            (
                "aBc",
                [
                    ("ABC", Exact),
                    ("abc__", Subsequence),
                    ("__aBC", Subsequence),
                    ("a_βbC", Subsequence),
                    ("___ab", None),
                    ("ab_B", None),
                ],
            ),
            // é and © share their final byte. A byte hit still needs a
            // complete, case-sensitive check of the non-ASCII scalar.
            (
                "aéR",
                [
                    ("Aér", Exact),
                    ("aérxx", Subsequence),
                    ("xxAér", Subsequence),
                    ("a🙂ér", Subsequence),
                    ("éaRR", None),
                    ("a©r_", None),
                ],
            ),
            (
                "界.rs",
                [
                    ("界.RS", Exact),
                    ("界.Rsx", Subsequence),
                    ("x界.RS", Subsequence),
                    ("界x.RS", Subsequence),
                    ("界rr.r", None),
                    (".rs界x", None),
                ],
            ),
        ] {
            let bonus = filename_bonus(query);
            for (name, expected) in cases {
                assert_eq!(bonus(OsStr::new(name)), expected, "{query:?} in {name:?}");
            }
        }
    }

    #[test]
    fn filename_suffix_shortcut_preserves_subsequences_and_rejects_invalid_names() {
        let classify = filename_bonus("rS");
        for name in ["lib.rs", "界.RS", "tools.rS", "reports", "r-s.md"] {
            assert_eq!(
                classify(OsStr::new(name)),
                FilenameBonus::Subsequence,
                "{name}"
            );
        }
        assert_eq!(classify(OsStr::new("rs")), FilenameBonus::Exact);
        assert_eq!(classify(OsStr::new("sr")), FilenameBonus::None);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(classify(OsStr::from_bytes(b"\xff.rs")), FilenameBonus::None);
        }
    }

    #[test]
    fn ascii_filename_probes_fold_letters_but_keep_punctuation_exact() {
        for (pattern, hits, misses) in [
            (
                "a@b",
                ["a@b.txt", "长A@-B!", "x.a.@.b"],
                ["a`b.txt", "ab@x", "a@"],
            ),
            (
                ".rs",
                [".rS.txt", "汉.R-s!", "a.r.s"],
                ["_rs.txt", ".sr", "r.s"],
            ),
            (
                "[a]",
                ["[a].txt", "a[A]x", "[.a.]"],
                ["{a}.txt", "a[]", "[a"],
            ),
        ] {
            let classify = filename_bonus(pattern);
            for name in hits {
                assert_eq!(
                    classify(OsStr::new(name)),
                    FilenameBonus::Subsequence,
                    "{pattern} {name}"
                );
            }
            for name in misses {
                assert_eq!(
                    classify(OsStr::new(name)),
                    FilenameBonus::None,
                    "{pattern} {name}"
                );
            }
        }
    }

    #[test]
    fn project_filename_bonuses_verify_collisions_and_keep_scoring_after_misses() {
        // Equal lengths, middle bytes and endings, but different matches.
        let mut names = ["表A.md", "门A.md", "表A.md", "表A.md", "表a"]
            .map(String::from)
            .to_vec();
        names.extend([127, 128, 129].map(|n| format!("表{}A", "x".repeat(n - 4))));
        names.extend((0..40).map(|i| format!("表{i:02}A.md")));
        for query in ["表a", "门A", "表", "A.md"] {
            let mut bonus = project_filename_bonuses(query);
            for name in names.iter().chain(names.iter().rev()) {
                let name = OsStr::new(name);
                assert_eq!(bonus(name), filename_bonus(query)(name), "{query} {name:?}");
            }
        }
    }

    #[test]
    fn repeated_unicode_filenames_rank_by_their_own_display_paths() {
        let files = [
            ("dir/表A.md", "longer/表a"),
            ("lib/表A.md", "other/表a"),
            ("lib/门A.md", "表a"),
            ("src/表A.md", "x/表a"),
            ("test/表A.md", "no match"),
        ]
        .map(|(path, display)| Vim9ProjectFile {
            path: path.into(),
            relative: display.into(),
        });
        let snapshot = Vim9ProjectSnapshot {
            files: Arc::new(files.to_vec()),
            ..Default::default()
        };
        assert_eq!(snapshot.matches("表a", 1), [files[3].clone()]);
        assert!(snapshot.matches("门a", 1).is_empty());
    }

    #[test]
    fn filename_bonus_uses_path_components_even_when_display_text_differs() {
        for path in [
            "",
            "/",
            ".",
            "..",
            "src/.",
            "src/..",
            "./src//",
            "README.md",
            "dir/数据表.md",
            "a/文档.md/.",
            "data/.hidden",
            "dir/name..",
            "dir/a\\b",
        ] {
            let file = Vim9ProjectFile {
                path: PathBuf::from(path),
                relative: "another/display/name".into(),
            };
            assert_eq!(
                file.filename(),
                file.path.file_name().unwrap_or_default(),
                "{path}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn undecodable_basename_gets_no_bonus_but_parent_bytes_do_not_matter() {
        use std::os::unix::ffi::OsStrExt;

        let ascii = filename_bonus("md");
        for name in [b"\xffm-d".as_slice(), b"m\xffd", b"m-d\xff"] {
            assert_eq!(ascii(OsStr::from_bytes(name)), FilenameBonus::None);
        }
        assert_eq!(ascii(OsStr::new("M-é-d")), FilenameBonus::Subsequence);

        let mut cached = project_filename_bonuses("éR");
        for name in [b"_\xc3\xa9R".as_slice(), b"\xff\xc3\xa9R", b"_\xc3\xa9R"] {
            let name = OsStr::from_bytes(name);
            assert_eq!(cached(name), filename_bonus("éR")(name));
        }
        let unicode = filename_bonus("éR");
        for name in [b"\xff\xc3\xa9R".as_slice(), b"\xc3\xa9R\xff"] {
            assert_eq!(unicode(OsStr::from_bytes(name)), FilenameBonus::None);
        }

        let files = [
            (b"/tmp/m\xffd".as_slice(), "md"),
            (b"/\xff/main.md", "one/main.md"),
            (b"/\xff/MD", "two/MD"),
        ]
        .map(|(path, display)| Vim9ProjectFile {
            path: PathBuf::from(OsStr::from_bytes(path)),
            relative: display.into(),
        });
        let snapshot = Vim9ProjectSnapshot {
            files: Arc::new(files.to_vec()),
            ..Default::default()
        };
        assert_eq!(
            snapshot.matches("md", 3),
            [files[2].clone(), files[1].clone(), files[0].clone()]
        );
        assert_eq!(snapshot.matches("md", 1), [files[2].clone()]);
    }

    #[test]
    fn score_ceiling_keeps_better_categories_and_late_path_ties() {
        let pick = |files: &[(&str, &str)], query| {
            let snapshot = Vim9ProjectSnapshot {
                files: Arc::new(
                    files
                        .iter()
                        .map(|(relative, name)| Vim9ProjectFile {
                            relative: relative.to_string(),
                            path: PathBuf::from(name),
                        })
                        .collect(),
                ),
                ..Default::default()
            };
            snapshot.matches(query, 1).remove(0).relative
        };

        // With one visible slot, two hits establish a cutoff. A weaker
        // display match can still win by basename, but it must match.
        let mut files = vec![("abc/z", "z"), ("abc/y", "y")];
        files.push(("a----b---c", "abc.txt"));
        assert_eq!(pick(&files, "abc"), "a----b---c");
        files.extend([("abc/abc.txt", "abc.txt"), ("a----b----c", "ABC")]);
        files.push(("missing", "abc"));
        assert_eq!(pick(&files, "abc"), "a----b----c");

        let files = [
            ("b/abc", "abc"),
            ("z/abc", "abc"),
            ("too/long/abc", "abc"),
            ("a/abc", "abc"),
        ];
        assert_eq!(pick(&files, "abc"), "a/abc");
        assert_eq!(pick(&files, "/abc"), "a/abc");
        // Column one can beat a word head even with a longer path.
        assert_eq!(
            pick(&[files[0], files[1], ("abc/longer", "abc")], "abc"),
            "abc/longer"
        );

        // Reusing a shared prefix must preserve later ties, better
        // filenames and the starting bonus of a different prefix.
        let files = [
            ("workspace/module_z/worker", "worker"),
            ("workspace/module_y/worker", "worker"),
            ("workspace/module_x/worker", "worker"),
            ("workspace/module_a/worker", "worker"),
            ("worker/longer/module_1/worker", "worker"),
            ("workspace/module_longer/worke", "worke"),
        ];
        assert_eq!(pick(&files[..4], "worke"), files[3].0);
        assert_eq!(pick(&files[..5], "worke"), files[4].0);
        assert_eq!(pick(&files, "worke"), files[5].0);
    }

    #[test]
    fn exact_filename_cutoff_still_ranks_later_case_variants_by_path() {
        let root = Path::new("/project");
        let files = [
            "a/longer/版本.RS",
            "b/longer/版本.RS",
            "nested/版本.rs.txt",
            "版本.rs/notes",
            "版本.rs",
            "c/版本.Rs",
        ]
        .map(|path| indexed_file(root, path.as_bytes()).unwrap());
        let snapshot = Vim9ProjectSnapshot {
            files: Arc::new(files.to_vec()),
            ..Default::default()
        };
        // The first two entries fill the first batch when the cap is one.
        // The later path has the same bonus and a better match score.
        assert_eq!(snapshot.matches("版本.rs", 1), [files[4].clone()]);
        assert_eq!(
            filename_bonus("md")(OsStr::new("图像Md")),
            FilenameBonus::Subsequence
        );
        // Bytes 0xc3 and 0xa9 occur separately in this string.
        assert_eq!(filename_bonus("é")(OsStr::new("êΩ")), FilenameBonus::None);
    }

    #[test]
    fn picker_limits_trimmed_queries_by_character_count() {
        let name = "界".repeat(257);
        let snapshot = Vim9ProjectSnapshot {
            files: Arc::new(vec![
                indexed_file(Path::new("/project"), name.as_bytes()).unwrap()
            ]),
            ..Default::default()
        };
        let at_limit = format!("  {}  ", "界".repeat(256));
        assert_eq!(snapshot.matches(&at_limit, 1)[0].relative, name);
        assert!(snapshot.matches(&name, 1).is_empty());
    }

    #[test]
    fn limited_picker_results_remain_ordered_and_independent_of_index_order() {
        use std::cmp::Reverse;

        let root = Path::new("/project");
        // The best filename matches arrive after several batches of path hits.
        let mut files = (0..1024)
            .map(|index| {
                let name = match index {
                    0..900 => format!("target/{index:04}.rs"),
                    900..1000 => format!("src/{index:04}/test_target.rs"),
                    _ => format!("src/{index:04}/target.rs"),
                };
                indexed_file(root, name.as_bytes()).unwrap()
            })
            .collect::<Vec<_>>();
        files.push(indexed_file(root, b"target.rs").unwrap());
        files.push(indexed_file(root, "文档/target.rs".as_bytes()).unwrap());
        let snapshot = Vim9ProjectSnapshot {
            files: Arc::new(files.clone()),
            ..Default::default()
        };
        files.reverse();
        let reversed = Vim9ProjectSnapshot {
            files: Arc::new(files),
            ..Default::default()
        };
        // Score every path and basename with Skim independently of the
        // subsequence filter and the picker's current filename cutoff.
        for query in [
            "target.rs",
            "TgRs",
            "src/rs",
            "文档",
            "not-found",
            "srs",
            "ttr",
        ] {
            let mut scored = snapshot
                .files
                .iter()
                .filter_map(|file| {
                    let matcher = SkimMatcherV2::default().ignore_case().element_limit(4096);
                    let score = matcher.fuzzy_match(&file.relative, query)?;
                    let name = file.path.file_name().unwrap().to_str().unwrap();
                    let order = (
                        !name.eq_ignore_ascii_case(query),
                        matcher.fuzzy_match(name, query).is_none(),
                        Reverse(score),
                        file.relative.len(),
                        file.relative.as_str(),
                    );
                    Some((order, file))
                })
                .collect::<Vec<_>>();
            scored.sort_unstable_by_key(|(order, _)| *order);
            let expected: Vec<_> = scored.into_iter().map(|(_, file)| file.clone()).collect();
            for limit in [1, 2, 7, 64, 255, 256, 1024, usize::MAX] {
                let end = limit.min(256).min(expected.len());
                assert_eq!(snapshot.matches(query, limit), expected[..end], "{query}");
                assert_eq!(reversed.matches(query, limit), expected[..end], "{query}");
            }
        }
        assert_eq!(snapshot.matches("target.rs", 1)[0].relative, "target.rs");
        assert_eq!(snapshot.matches("文档", 1)[0].relative, "文档/target.rs");
    }

    #[test]
    fn actual_rg_index_obeys_ignore_rules_and_reports_limits_and_refresh() {
        let scratch = Scratch::new();
        fs::create_dir(scratch.0.join("src")).unwrap();
        fs::create_dir(scratch.0.join("build")).unwrap();
        fs::create_dir(scratch.0.join(".git")).unwrap();
        fs::write(scratch.0.join(".gitignore"), "build/\n*.tmp\n").unwrap();
        fs::write(scratch.0.join(".ignore"), "*.skip\n").unwrap();
        for path in [
            "src/main.rs",
            ".hidden",
            "文档 |%.txt",
            "build/object",
            "noise.tmp",
            "noise.skip",
            ".git/config",
        ] {
            fs::write(scratch.0.join(path), "").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&scratch.0, scratch.0.join("src/cycle")).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let snapshot = scan(&scratch.0, &stop, MAX_FILES, SCAN_TIMEOUT);
        assert_eq!(snapshot.error, None);
        let names = snapshot
            .files
            .iter()
            .map(|file| file.relative.as_str())
            .collect::<Vec<_>>();
        assert!(names.contains(&"src/main.rs"));
        assert!(names.contains(&".hidden"));
        assert!(names.contains(&"文档 |%.txt"));
        assert!(!names.iter().any(|name| name.contains("object")
            || name.contains("noise")
            || name.contains("config")
            || name.contains("cycle")));
        let limited = scan(&scratch.0, &stop, 2, SCAN_TIMEOUT);
        assert!(limited.truncated);
        assert_eq!(limited.files.len(), 2);
        assert_eq!(limited.error, None);
        fs::write(scratch.0.join("new.rs"), "").unwrap();
        let index = Vim9ProjectIndex::start(&scratch.0);
        let until = Instant::now() + Duration::from_secs(4);
        while index.snapshot().scanning {
            assert!(Instant::now() < until);
            thread::sleep(POLL);
        }
        assert_eq!(index.snapshot().matches("new.rs", 1)[0].relative, "new.rs");
        assert!(Arc::ptr_eq(
            &index.snapshot().files,
            &index.snapshot().files
        ));
    }

    #[test]
    fn index_errors_are_visible_and_last_handle_drop_cancels() {
        let scratch = Scratch::new();
        let stop = Arc::new(AtomicBool::new(false));
        let missing = scan(&scratch.0.join("missing"), &stop, MAX_FILES, SCAN_TIMEOUT);
        assert!(missing.error.is_some());
        let index = Vim9ProjectIndex::start(&scratch.0);
        let flag = index.0.stop.clone();
        let other = index.clone();
        drop(index);
        assert!(!flag.load(Ordering::Acquire));
        drop(other);
        assert!(flag.load(Ordering::Acquire));
    }
}
