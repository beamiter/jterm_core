//! Lightweight, privacy-conscious command history.
//!
//! Full block snapshots are optional because they contain terminal output.
//! This JSONL index stores only the command, cwd, exit status, and completion
//! time so History, the command palette, and opt-in AI context work out of the
//! box without persisting command output.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const COMPACT_EVERY: u64 = 128;
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum size of one complete physical JSONL record, including its trailing
/// newline. Writers, readers, and compaction must all measure the same bytes.
const MAX_RECORD_BYTES: usize = 1024 * 1024;
/// Commands are later inserted into an interactive prompt for review, so the
/// persistence contract must match that boundary exactly.
const MAX_COMMAND_BYTES: usize = crate::review_input::MAX_REVIEW_INPUT_BYTES;
/// A cwd is display/context metadata, not a bulk payload. This is generous
/// compared with platform path limits while bounding JSON and UI allocation.
const MAX_CWD_BYTES: usize = 16 * 1024;
// Validated strings have no controls. serde_json writes UTF-8 verbatim
// except for quotes and backslashes, which take two bytes each. Reserve
// space for all keys, punctuation, widest integers and the final newline.
// This proves queue admission does not need to serialize the record first.
const RECORD_OVERHEAD: usize = 128;
const _: () =
    assert!(2 * (MAX_COMMAND_BYTES + MAX_CWD_BYTES) + RECORD_OVERHEAD <= MAX_RECORD_BYTES);
const MAX_HISTORY_PATH_BYTES: usize = 16 * 1024;
/// Interactive history consumers only need a recent working set. Keep their
/// synchronous read bounded even when the on-disk history has reached its
/// 32 MiB compaction threshold.
const READ_RECENT_TAIL_BYTES: u64 = 4 * 1024 * 1024;
const READ_RECENT_INITIAL_BYTES: usize = 16 * 1024;
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(5);
const TEMP_FILE_ATTEMPTS: usize = 128;
// A burst of small completions can outpace even one slow filesystem sync.
// Admit more of those, while capping the reserved payload and channel slots
// together below the previous 256 maximum-sized payloads.
const WRITER_QUEUE_CAPACITY: usize = 1024;
const WRITER_QUEUE_BYTES: usize = 256
    * (MAX_HISTORY_PATH_BYTES + MAX_COMMAND_BYTES + MAX_CWD_BYTES)
    - WRITER_QUEUE_CAPACITY * (size_of::<WriterMessage>() + size_of::<usize>());
static WRITER_RESERVED_BYTES: AtomicUsize = AtomicUsize::new(0);
// Keep lock holds bounded during a burst. Large valid records still run alone.
const WRITER_BATCH_RECORDS: usize = 64;
const WRITER_BATCH_BYTES: usize = 256 * 1024;
static APPEND_COUNT: AtomicU64 = AtomicU64::new(0);
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);
static HISTORY_WRITER: OnceLock<Result<mpsc::SyncSender<WriterMessage>, String>> = OnceLock::new();

fn validate_history_path(path: &Path) -> io::Result<()> {
    if path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "command-history path has no file name",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        if bytes.len() > MAX_HISTORY_PATH_BYTES
            || bytes.iter().any(|byte| matches!(*byte, 0..=0x1f | 0x7f))
            || path
                .to_str()
                .is_some_and(crate::review_input::contains_visual_spoofing)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "command-history path is too long or contains unsafe display bytes",
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let text = path.to_string_lossy();
        if text.len() > MAX_HISTORY_PATH_BYTES
            || text.chars().any(char::is_control)
            || crate::review_input::contains_visual_spoofing(&text)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "command-history path is too long or contains unsafe display text",
            ));
        }
    }
    Ok(())
}

fn next_temp_id() -> u64 {
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    #[cfg(target_os = "linux")]
    {
        let mut random = [0_u8; std::mem::size_of::<u64>()];
        // SAFETY: random is a writable buffer of exactly the supplied length;
        // nonblocking entropy failure falls through to the collision-safe
        // monotonic fallback below.
        let read = unsafe {
            libc::getrandom(
                random.as_mut_ptr().cast(),
                random.len(),
                libc::GRND_NONBLOCK,
            )
        };
        if read == random.len() as isize {
            return u64::from_ne_bytes(random) ^ sequence;
        }
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    timestamp ^ sequence.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(std::process::id())
}

fn sibling_path(path: &Path, suffix: &str) -> io::Result<PathBuf> {
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("command history path has no file name: {}", path.display()),
        )
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut sibling_name = file_name.to_os_string();
    sibling_name.push(suffix);
    Ok(parent.join(sibling_name))
}

fn lock_path_for(path: &Path) -> io::Result<PathBuf> {
    sibling_path(path, ".lock")
}

fn history_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(unix)]
fn harden_open_options(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;

    options
        .mode(0o600)
        // O_NONBLOCK is inert for regular files, but prevents a substituted
        // fifo or device from hanging a UI thread before fstat can reject it.
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
}

#[cfg(not(unix))]
fn harden_open_options(_options: &mut OpenOptions) {}

fn validate_history_file(file: &File, description: &str) -> io::Result<fs::Metadata> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{description} is not a regular file"),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        // A second hard link would let an attacker make our append or chmod
        // affect a file reached under another name. History is private state,
        // so there is no legitimate reason for it to be multiply linked.
        if metadata.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{description} must have exactly one hard link"),
            ));
        }

        // SAFETY: geteuid has no preconditions and only reads process state.
        let effective_uid = unsafe { libc::geteuid() };
        if metadata.uid() != effective_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{description} is not owned by the current user"),
            ));
        }
        if metadata.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{description} is writable by another user or group"),
            ));
        }
    }

    Ok(metadata)
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    harden_open_options(&mut options);
    let file = options.open(path)?;
    let _metadata = validate_history_file(&file, "command-history lock")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // fchmod updates inode metadata even when the mode is unchanged.
        // Avoid dirtying the persistent sidecar on every command.
        if _metadata.permissions().mode() & 0o7777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

#[cfg(unix)]
fn open_history_directory(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let parent = history_parent(path);
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        );
    }
    let directory = options.open(parent)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "command-history parent {} is not a directory",
                parent.display()
            ),
        ));
    }
    let mode = metadata.permissions().mode();
    // A sticky bit protects an entry from unrelated directory users, but not
    // from the directory owner. Trust only our own namespace or a root-owned
    // shared namespace such as `/tmp`.
    // SAFETY: geteuid has no preconditions and only reads process state.
    let effective_uid = unsafe { libc::geteuid() };
    if metadata.uid() != effective_uid && metadata.uid() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "command-history parent {} is not owned by the current user or root",
                parent.display()
            ),
        ));
    }
    if mode & 0o022 != 0 && mode & libc::S_ISVTX == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "command-history parent {} is group/world writable without the sticky bit",
                parent.display()
            ),
        ));
    }
    Ok(directory)
}

fn open_history_for_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).append(true);
    harden_open_options(&mut options);
    let file = options.open(path)?;
    let _metadata = validate_history_file(&file, "command-history file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Keep the existing privacy boundary without forcing a metadata
        // change (and its durability work) for an already-private file.
        if _metadata.permissions().mode() & 0o7777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

fn open_history_for_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    harden_open_options(&mut options);
    let file = options.open(path)?;
    validate_history_file(&file, "command-history file")?;
    Ok(file)
}

/// Validate the configured command-history path before the first read or
/// write of a session.
///
/// The immediate parent must be a directory owned by this user and not
/// writable by group or other — stricter than the append path's own check,
/// which also admits a root-owned sticky shared namespace, because a
/// configured history location is application state, not a spool. A missing
/// parent is created private (0700) for a writer and left alone for a
/// reader. Existing history and lock entries are descriptor-checked without
/// following links or blocking on FIFOs; a writer tightens a lax mode to
/// 0600 while a reader rejects it.
pub fn prepare_path(path: &Path, for_write: bool) -> io::Result<()> {
    validate_history_path(path)?;
    let parent = history_parent(path);
    match fs::symlink_metadata(parent) {
        Ok(_) => drop(open_owned_history_parent(parent)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound && for_write => {
            create_private_history_parent(parent)?;
            drop(open_owned_history_parent(parent)?);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    prepare_optional_entry(path, for_write)?;
    prepare_optional_entry(&lock_path_for(path)?, for_write)
}

#[cfg(unix)]
fn open_owned_history_parent(parent: &Path) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let mut options = OpenOptions::new();
    options.read(true);
    options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let directory = options.open(parent)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "command-history parent {} is not a directory",
                parent.display()
            ),
        ));
    }
    // SAFETY: geteuid has no preconditions and only reads process state.
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "command-history parent {} is not owned by the current user",
                parent.display()
            ),
        ));
    }
    if metadata.permissions().mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "command-history parent {} must not be group- or world-writable",
                parent.display()
            ),
        ));
    }
    Ok(directory)
}

#[cfg(not(unix))]
fn open_owned_history_parent(parent: &Path) -> io::Result<File> {
    if fs::metadata(parent)?.is_dir() {
        fs::File::open(parent)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "command-history parent {} is not a directory",
                parent.display()
            ),
        ))
    }
}

fn create_private_history_parent(parent: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let mut options = OpenOptions::new();
        options.read(true);
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let directory = options.open(parent)?;
        let metadata = directory.metadata()?;
        // SAFETY: geteuid has no preconditions and only reads process state.
        if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "command-history parent {} is not a private directory we own",
                    parent.display()
                ),
            ));
        }
        use std::os::unix::fs::PermissionsExt;
        directory.set_permissions(fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(parent)
    }
}

fn prepare_optional_entry(path: &Path, for_write: bool) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true).write(for_write);
    harden_open_options(&mut options);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular history file", path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        // SAFETY: geteuid has no preconditions and only reads process state.
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} must be owned by the current user and have exactly one hard link",
                    path.display()
                ),
            ));
        }
        let mode = metadata.permissions().mode();
        if mode & 0o022 != 0 {
            if for_write {
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{} must not be group- or world-writable", path.display()),
                ));
            }
        } else if for_write && mode & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    // SAFETY: `file` owns a live descriptor for this call. flock retains no
    // pointer and the descriptor remains owned by HistoryFileLock on success.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error
        .raw_os_error()
        .is_some_and(|code| code == libc::EAGAIN || code == libc::EWOULDBLOCK)
    {
        Ok(false)
    } else {
        Err(error)
    }
}

#[cfg(not(unix))]
fn try_lock_exclusive(_file: &File) -> io::Result<bool> {
    Ok(true)
}

#[cfg(unix)]
fn unlock(file: &File) {
    // SAFETY: the descriptor remains live until HistoryFileLock is dropped.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) } != 0 {
        log::warn!(
            "failed to release command-history lock: {}",
            io::Error::last_os_error()
        );
    }
}

#[cfg(not(unix))]
fn unlock(_file: &File) {}

struct HistoryFileLock {
    #[cfg(unix)]
    directory: File,
    sidecar: Option<File>,
}

impl HistoryFileLock {
    fn acquire(history_path: &Path, timeout: Duration) -> io::Result<Self> {
        let path = lock_path_for(history_path)?;
        let started = Instant::now();
        let wait = |file: &File| -> io::Result<()> {
            loop {
                match try_lock_exclusive(file)? {
                    true => return Ok(()),
                    false if started.elapsed() < timeout => thread::sleep(LOCK_POLL_INTERVAL),
                    false => {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            format!(
                                "timed out waiting for command-history lock {}",
                                path.display()
                            ),
                        ));
                    }
                }
            }
        };

        // The directory lock stabilizes the sidecar pathname from before it is
        // opened until after its flock is acquired. Without it, a cooperating
        // process could rename the persistent sidecar while it was locked and
        // then acquire a fresh inode under the original name.
        #[cfg(unix)]
        let directory = {
            let directory = open_history_directory(history_path)?;
            wait(&directory)?;
            directory
        };
        // The lock file is deliberately persistent. flock state lives on the
        // open descriptor, so a stale empty sidecar after a crash is harmless.
        let file = match open_lock_file(&path) {
            Ok(file) => file,
            Err(error) => {
                #[cfg(unix)]
                unlock(&directory);
                return Err(error);
            }
        };
        if let Err(error) = wait(&file) {
            #[cfg(unix)]
            unlock(&directory);
            return Err(error);
        }
        Ok(Self {
            #[cfg(unix)]
            directory,
            sidecar: Some(file),
        })
    }

    // Keep the original directory descriptor available for the durability
    // barrier even when another process has started its next append.
    fn release(&mut self) {
        if let Some(sidecar) = self.sidecar.take() {
            unlock(&sidecar);
            #[cfg(unix)]
            unlock(&self.directory);
        }
    }

    fn sync_directory(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.directory.sync_all()
        }
        #[cfg(not(unix))]
        {
            Ok(())
        }
    }
}

impl Drop for HistoryFileLock {
    fn drop(&mut self) {
        self.release();
    }
}

fn create_unique_temp_file(target: &Path) -> io::Result<(File, PathBuf)> {
    let file_name = target.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "command history path has no file name: {}",
                target.display()
            ),
        )
    })?;
    let parent = history_parent(target);

    for _ in 0..TEMP_FILE_ATTEMPTS {
        let id = next_temp_id();
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".tmp-{}-{id}", std::process::id()));
        let temp_path = parent.join(temp_name);

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        match options.open(&temp_path) {
            Ok(file) => return Ok((file, temp_path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "could not allocate a unique command-history temp file beside {}",
            target.display()
        ),
    ))
}

#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> io::Result<()> {
    let parent = history_parent(path);
    File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CommandHistoryRecord {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time_ms: Option<u64>,
}

fn validate_record_fields(command: &str, cwd: Option<&str>) -> io::Result<()> {
    crate::review_input::validate(command).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("command is unsafe for review-only history: {error}"),
        )
    })?;
    debug_assert!(command.len() <= MAX_COMMAND_BYTES);

    if let Some(cwd) = cwd {
        if cwd.len() > MAX_CWD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("command-history cwd exceeds {MAX_CWD_BYTES} bytes"),
            ));
        }
        if crate::review_input::validate_characters(cwd).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "command-history cwd contains a control or invisible formatting character",
            ));
        }
    }
    Ok(())
}

/// Shared admission for the synchronous and background paths. Validate
/// borrowed input before allocating the strings that cross the thread boundary.
fn prepare_record(
    path: &Path,
    command: &str,
    cwd: Option<&str>,
    exit_code: i32,
    end_time_ms: Option<u64>,
) -> io::Result<Option<CommandHistoryRecord>> {
    if command.trim().is_empty() {
        return Ok(None);
    }
    validate_history_path(path)?;
    validate_record_fields(command, cwd)?;
    Ok(Some(CommandHistoryRecord {
        command: command.to_owned(),
        cwd: cwd.map(str::to_owned),
        exit_code,
        end_time_ms,
    }))
}

fn encode_prepared_record(record: &CommandHistoryRecord) -> io::Result<Vec<u8>> {
    let mut encoded = Vec::with_capacity(
        record.command.len() + record.cwd.as_ref().map_or(0, String::len) + RECORD_OVERHEAD,
    );
    serde_json::to_writer(&mut encoded, record).map_err(io::Error::other)?;
    if encoded
        .len()
        .checked_add(1)
        .is_none_or(|physical_len| physical_len > MAX_RECORD_BYTES)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "command history record exceeds 1 MiB",
        ));
    }
    encoded.push(b'\n');
    Ok(encoded)
}

fn queue_full() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "command-history writer queue is full",
    )
}

/// The permit travels with the message. A failed send, worker failure or
/// discarded receiver releases its charge just like a successful write.
struct PendingBytes {
    used: &'static AtomicUsize,
    bytes: usize,
}

impl PendingBytes {
    fn reserve(used: &'static AtomicUsize, bytes: usize) -> io::Result<Self> {
        // Keep the retry and memory ordering of fetch_update without using
        // the replacement try_update API, which requires Rust 1.95.
        let mut current = used.load(Ordering::Relaxed);
        loop {
            let total = current
                .checked_add(bytes)
                .filter(|total| *total <= WRITER_QUEUE_BYTES)
                .ok_or_else(queue_full)?;
            match used.compare_exchange_weak(current, total, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return Ok(Self { used, bytes }),
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for PendingBytes {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct AppendRequest {
    path: PathBuf,
    max_entries: usize,
    record: CommandHistoryRecord,
    _reservation: PendingBytes,
}

impl AppendRequest {
    fn new(path: &Path, max_entries: usize, record: CommandHistoryRecord) -> io::Result<Self> {
        let bytes = path.as_os_str().len()
            + record.command.len()
            + record.cwd.as_ref().map_or(0, String::len);
        let reservation = PendingBytes::reserve(&WRITER_RESERVED_BYTES, bytes)?;
        Ok(Self {
            path: path.to_path_buf(),
            max_entries,
            record,
            _reservation: reservation,
        })
    }
}

enum WriterMessage {
    Append(AppendRequest),
    Flush(mpsc::SyncSender<io::Result<()>>),
}

/// The same bound used for queue admission, without pre-encoding another
/// record while the current one is still being written.
fn encoded_size_bound(record: &CommandHistoryRecord) -> usize {
    RECORD_OVERHEAD + 2 * (record.command.len() + record.cwd.as_ref().map_or(0, String::len))
}

/// Take adjacent writes already in the queue, never waiting to fill a batch.
/// Pull lazily: an open, lock, write or compaction failure must not discard
/// unattempted records. Preserve one lookahead message at a barrier and process
/// it before receiving anything else, including when all senders have left.
fn queued_followups<'a>(
    request: &'a AppendRequest,
    receiver: &'a mpsc::Receiver<WriterMessage>,
    pending: &'a mut Option<WriterMessage>,
) -> impl Iterator<Item = AppendRequest> + 'a {
    let mut remaining = WRITER_BATCH_BYTES.saturating_sub(encoded_size_bound(&request.record));
    std::iter::from_fn(move || {
        if pending.is_some() || remaining == 0 {
            return None;
        }
        match receiver.try_recv().ok()? {
            WriterMessage::Append(other)
                if other.path.as_os_str() == request.path.as_os_str()
                    && other.max_entries == request.max_entries
                    && encoded_size_bound(&other.record) <= remaining =>
            {
                remaining -= encoded_size_bound(&other.record);
                Some(other)
            }
            boundary => {
                *pending = Some(boundary);
                None
            }
        }
    })
    .take(WRITER_BATCH_RECORDS - 1)
}

fn run_history_writer(receiver: mpsc::Receiver<WriterMessage>) {
    let mut pending_error: Option<(io::ErrorKind, String)> = None;
    let mut pending = None;
    while let Some(message) = pending.take().or_else(|| receiver.recv().ok()) {
        match message {
            WriterMessage::Append(request) => {
                let more = queued_followups(&request, &receiver, &mut pending);
                if let Err(error) =
                    append_prepared(&request.path, request.max_entries, &request.record, more)
                {
                    log::warn!("command history: {error}");
                    // Preserve the first failure in this flush generation: it
                    // is normally the most useful root cause, while retaining
                    // only bounded metadata no matter how many writes fail.
                    pending_error.get_or_insert_with(|| (error.kind(), error.to_string()));
                }
            }
            WriterMessage::Flush(acknowledge) => {
                // Only a delivered acknowledgement starts a new generation.
                // A timed-out receiver may have gone away while we were writing.
                let result = pending_error.as_ref().map_or(Ok(()), |(kind, message)| {
                    Err(io::Error::new(*kind, message.clone()))
                });
                if acknowledge.send(result).is_ok() {
                    pending_error = None;
                }
            }
        }
    }
}

fn history_writer() -> io::Result<&'static mpsc::SyncSender<WriterMessage>> {
    let result = HISTORY_WRITER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel(WRITER_QUEUE_CAPACITY);
        thread::Builder::new()
            .name("jterm-command-history".to_string())
            .spawn(move || run_history_writer(receiver))
            .map(|_| sender)
            .map_err(|error| error.to_string())
    });
    result
        .as_ref()
        .map_err(|error| io::Error::other(error.clone()))
}

/// Queue a history write without waiting on filesystem locks or compaction in
/// GTK's main thread. Both the entry count and retained bytes are bounded.
/// A full queue reports `WouldBlock` immediately so the caller can surface it.
pub fn enqueue(
    path: &Path,
    max_entries: usize,
    command: &str,
    cwd: Option<&str>,
    exit_code: i32,
    end_time_ms: Option<u64>,
) -> io::Result<()> {
    let Some(record) = prepare_record(path, command, cwd, exit_code, end_time_ms)? else {
        return Ok(());
    };
    let request = AppendRequest::new(path, max_entries, record)?;
    history_writer()?
        .try_send(WriterMessage::Append(request))
        .map_err(|error| match error {
            mpsc::TrySendError::Full(_) => queue_full(),
            mpsc::TrySendError::Disconnected(_) => {
                io::Error::new(io::ErrorKind::BrokenPipe, "command-history writer stopped")
            }
        })
}

/// Wait until every history write accepted before this call has completed.
pub fn flush_pending(timeout: Duration) -> io::Result<()> {
    let Some(result) = HISTORY_WRITER.get() else {
        return Ok(());
    };
    let sender = result
        .as_ref()
        .map_err(|error| io::Error::other(error.clone()))?;
    let (acknowledge, received) = mpsc::sync_channel(0);
    let started = Instant::now();
    let mut message = WriterMessage::Flush(acknowledge);

    loop {
        match sender.try_send(message) {
            Ok(()) => break,
            Err(mpsc::TrySendError::Full(returned)) if started.elapsed() < timeout => {
                message = returned;
                thread::sleep(LOCK_POLL_INTERVAL);
            }
            Err(mpsc::TrySendError::Full(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out queueing command-history flush",
                ));
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "command-history writer stopped",
                ));
            }
        }
    }

    let remaining = timeout.saturating_sub(started.elapsed());
    received
        .recv_timeout(remaining)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out flushing command history",
            ),
            mpsc::RecvTimeoutError::Disconnected => {
                io::Error::new(io::ErrorKind::BrokenPipe, "command-history writer stopped")
            }
        })?
}

pub fn append(
    path: &Path,
    max_entries: usize,
    command: &str,
    cwd: Option<&str>,
    exit_code: i32,
    end_time_ms: Option<u64>,
) -> io::Result<()> {
    let Some(record) = prepare_record(path, command, cwd, exit_code, end_time_ms)? else {
        return Ok(());
    };
    append_prepared(path, max_entries, &record, std::iter::empty())
}

fn append_prepared(
    path: &Path,
    max_entries: usize,
    record: &CommandHistoryRecord,
    mut followups: impl Iterator<Item = AppendRequest>,
) -> io::Result<()> {
    // Keep one physical JSONL record in one write_all call. The flock below is
    // the cross-process consistency boundary; combining the newline also keeps
    // readers safe if a future caller writes without sharing this process.
    let mut encoded = encode_prepared_record(record)?;

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(parent)?;
    }

    let mut lock = HistoryFileLock::acquire(path, LOCK_TIMEOUT)?;
    let mut file = open_history_for_append(path)?;
    // A crash or failed write can leave the last JSONL record unterminated.
    // Do not concatenate the new record onto that fragment: even a successful
    // append would then be unreadable. Inspect the same locked descriptor and
    // preserve the fragment, separating it from the new record in one write.
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0_u8; 1];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            encoded.insert(0, b'\n');
        }
    }
    let written = (|| -> io::Result<bool> {
        loop {
            file.write_all(&encoded)?;
            let append_number = APPEND_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if append_number.is_multiple_of(COMPACT_EVERY)
                || file.metadata()?.len() > MAX_FILE_BYTES as u64
            {
                // Compact at the same record as individual append calls.
                // The next queued write must reopen the replaced file.
                return Ok(true);
            }
            let Some(next) = followups.next() else {
                return Ok(false);
            };
            encoded = encode_prepared_record(&next.record)?;
        }
    })();
    if !matches!(written, Ok(true)) {
        // No writes remain on this descriptor. Let other writers proceed
        // during slow syncs. A concurrent compactor sees all complete records
        // and syncs its replacement before renaming.
        lock.release();
    }
    // Even on a later write error, attempt to persist the successful prefix.
    // Report the original error first. No flush acknowledgement can overtake
    // either the file or directory sync.
    let synced = file.sync_data().and_then(|_| lock.sync_directory());
    drop(file);
    let compact = written?;
    synced?;
    if compact {
        compact_locked(path, max_entries.max(1))?;
    }
    Ok(())
}

// Mirror CommandHistoryRecord on the read path. serde_json lends unescaped
// text directly from the line and owns only strings that need unescaping.
// The newtype lets serde borrow a Cow nested inside Option.
#[derive(Deserialize)]
struct HistoryText<'a>(#[serde(borrow)] Cow<'a, str>);

#[derive(Deserialize)]
struct DecodedRecord<'a> {
    #[serde(borrow)]
    command: Cow<'a, str>,
    #[serde(default, borrow)]
    cwd: Option<HistoryText<'a>>,
    exit_code: i32,
    #[serde(default)]
    end_time_ms: Option<u64>,
}

/// Both the palette and compaction accept only complete physical JSONL lines.
/// Decode after framing so a damaged UTF-8 sequence cannot abort the scan.
fn decode_record(
    line: &[u8],
    already_seen: impl FnOnce(&str) -> bool,
) -> Option<DecodedRecord<'_>> {
    if line.len() > MAX_RECORD_BYTES || !line.ends_with(b"\n") {
        return None;
    }
    let record: DecodedRecord<'_> = serde_json::from_str(std::str::from_utf8(line).ok()?).ok()?;
    // An older duplicate cannot replace a newer, already validated record.
    // Compaction retains duplicates and always validates each line.
    if already_seen(&record.command) {
        return None;
    }
    validate_record_fields(
        &record.command,
        record.cwd.as_ref().map(|cwd| cwd.0.as_ref()),
    )
    .ok()?;
    Some(record)
}

/// Visit candidate JSONL records from newest to oldest. A false return
/// stops before fetching older chunks. Interactive reads limit the scan to
/// the tail, while compaction may look farther to recover past corruption.
fn scan_history_backwards(
    input: &mut (impl Read + Seek),
    file_len: u64,
    byte_limit: u64,
    mut visit: impl FnMut(&[u8]) -> bool,
) -> io::Result<()> {
    // Include one byte before the window solely as a possible separator.
    // Only the actual beginning of the file can start a line without one.
    let lower_bound = file_len.saturating_sub(byte_limit.saturating_add(1));
    let mut offset = file_len;
    let mut chunk_bytes = READ_RECENT_INITIAL_BYTES;
    let mut buffer = Vec::new();
    while offset > lower_bound {
        // Count the unfinished line against the chunk size. Grow when
        // it leaves less than half a chunk for new bytes, or after four
        // chunks' worth of scanning to limit seeks on long histories.
        // Carry never exceeds MAX_RECORD_BYTES, even on a corrupt file.
        let carry = buffer.len();
        let scanned = file_len - offset;
        if carry > chunk_bytes / 2
            || (chunk_bytes < MAX_RECORD_BYTES && scanned >= 4 * chunk_bytes as u64)
        {
            chunk_bytes *= 2;
        }
        let count = (offset - lower_bound).min((chunk_bytes - carry) as u64) as usize;
        offset -= count as u64;
        input.seek(SeekFrom::Start(offset))?;

        buffer.resize(count + carry, 0);
        buffer.copy_within(..carry, count);
        input.read_exact(&mut buffer[..count])?;

        let mut end = buffer.len();
        for start in memchr::memrchr_iter(b'\n', &buffer[..count])
            .map(|index| index + 1)
            .chain((offset == 0 && file_len <= byte_limit).then_some(0))
        {
            let line = &buffer[start..end];
            end = start;
            if !line.is_empty() && !visit(line) {
                return Ok(());
            }
        }
        buffer.truncate(end);
        // Discard an incomplete final write or an oversized suffix. Earlier
        // fragments without a trailing newline will also fail framing.
        if buffer.len() > MAX_RECORD_BYTES || !buffer.ends_with(b"\n") {
            buffer.clear();
        }
    }
    Ok(())
}

/// The writer emits the command first. During a run of duplicates, reading
/// just this field can save decoding the rest of each line. Keep speculative
/// parsing bounded even for damaged strings. A miss always uses decode_record.
fn leading_command(line: &[u8]) -> Option<HistoryText<'_>> {
    let tail = line.strip_prefix(br#"{"command":"#)?;
    let mut decoder = serde_json::Deserializer::from_slice(&tail[..tail.len().min(4096)]);
    HistoryText::deserialize(&mut decoder).ok()
}

fn read_recent_from<R: Read + Seek>(
    input: &mut R,
    file_len: u64,
    max_entries: usize,
) -> io::Result<Vec<CommandHistoryRecord>> {
    if max_entries == 0 || file_len == 0 {
        return Ok(Vec::new());
    }

    // For short menus, compare directly against the output slots. For larger
    // requests let the index own each command until the scan ends, avoiding
    // a second copy of every command or a clone for every duplicate.
    let small = max_entries <= 16;
    let mut seen = HashMap::<Box<str>, usize>::new();
    let mut records = Vec::<CommandHistoryRecord>::with_capacity(max_entries.min(256));
    let mut repeated = false;

    scan_history_backwards(input, file_len, READ_RECENT_TAIL_BYTES, |line| {
        let known = |command: &str| {
            if small {
                records.iter().any(|entry| entry.command == command)
            } else {
                seen.contains_key(command)
            }
        };
        // A prefix can only discard an older duplicate. Every command added
        // to the result still needs a complete, validated record.
        if repeated && leading_command(line).is_some_and(|command| known(&command.0)) {
            return true;
        }
        let Some(record) = decode_record(line, |command| {
            repeated = known(command);
            repeated
        }) else {
            return true;
        };
        let command = if small {
            record.command.into_owned()
        } else {
            seen.insert(record.command.into(), records.len());
            String::new()
        };
        records.push(CommandHistoryRecord {
            command,
            cwd: record.cwd.map(|cwd| cwd.0.into_owned()),
            exit_code: record.exit_code,
            end_time_ms: record.end_time_ms,
        });
        records.len() < max_entries
    })?;
    // The slots preserve newest-first order regardless of hash iteration.
    for (command, index) in seen {
        records[index].command = command.into_string();
    }
    Ok(records)
}

/// Recent history plus whether the bounded tail window skipped older bytes.
pub struct RecentHistory {
    pub records: Vec<CommandHistoryRecord>,
    /// True when older bytes existed outside the synchronous 4 MiB tail
    /// window. Consumers must not describe a short result as the complete
    /// history then.
    pub tail_truncated: bool,
}

/// Read newest-first from a bounded tail window, deduplicating commands while
/// retaining newest metadata and reporting whether older bytes were skipped.
/// Corrupt, oversized, incomplete, and unsafe review-only records are ignored.
pub fn read_recent_with_status(path: &Path, max_entries: usize) -> io::Result<RecentHistory> {
    validate_history_path(path)?;
    let mut input = open_history_for_read(path)?;
    let file_len = input.metadata()?.len();
    let records = read_recent_from(&mut input, file_len, max_entries)?;
    Ok(RecentHistory {
        records,
        tail_truncated: file_len > READ_RECENT_TAIL_BYTES,
    })
}

/// Read newest-first from a bounded tail window, deduplicating commands while
/// retaining newest metadata. Corrupt, oversized, incomplete, and unsafe
/// review-only records are ignored.
pub fn read_recent(path: &Path, max_entries: usize) -> io::Result<Vec<CommandHistoryRecord>> {
    read_recent_with_status(path, max_entries).map(|recent| recent.records)
}

#[cfg(test)]
fn compact(path: &Path, max_entries: usize) -> io::Result<()> {
    validate_history_path(path)?;
    let _lock = HistoryFileLock::acquire(path, LOCK_TIMEOUT)?;
    compact_locked(path, max_entries.max(1))
}

/// Compact while the caller owns the history sidecar lock. Keeping append,
/// scan, temp write, and rename in one critical section prevents a second
/// anvil process from appending to an inode that is about to be replaced.
fn compact_locked(path: &Path, max_entries: usize) -> io::Result<()> {
    compact_locked_with_budget(path, max_entries, MAX_FILE_BYTES)
}

/// Keep the newest suffix of valid records, including duplicates. Stop
/// when the next valid record cannot fit: the old forward eviction policy
/// would also have discarded everything before it. Store the original
/// bytes in a single buffer without a separate allocation per record.
fn compacted_tail(
    input: &mut (impl Read + Seek),
    file_len: u64,
    max_entries: usize,
    max_file_bytes: usize,
) -> io::Result<Vec<u8>> {
    let max_file_bytes = max_file_bytes.min(usize::try_from(file_len).unwrap_or(usize::MAX));
    let mut recent = Vec::new();
    let mut count = 0;
    if max_entries == 0 || max_file_bytes == 0 {
        return Ok(recent);
    }
    scan_history_backwards(input, file_len, file_len, |line| {
        if decode_record(line, |_| false).is_none() {
            return true;
        }
        if line.len() > max_file_bytes - recent.len() {
            return false;
        }
        // Cap geometric growth at the smaller of the file and the budget.
        let needed = recent.len() + line.len();
        if needed > recent.capacity() {
            let capacity = (recent.capacity() * 2).max(needed).min(max_file_bytes);
            recent.reserve_exact(capacity - recent.len());
        }
        recent.extend_from_slice(line);
        count += 1;
        count < max_entries && recent.len() < max_file_bytes
    })?;
    Ok(recent)
}

fn compact_locked_with_budget(
    path: &Path,
    max_entries: usize,
    max_file_bytes: usize,
) -> io::Result<()> {
    let mut input = open_history_for_read(path)?;
    let file_len = input.metadata()?.len();
    let recent = compacted_tail(&mut input, file_len, max_entries, max_file_bytes)?;
    // The append and its directory entry are already synced under this
    // lock. If every byte validated and fit, rewriting would change nothing.
    if recent.len() as u64 == file_len {
        return Ok(());
    }

    let (output, temp_path) = create_unique_temp_file(path)?;
    let result = (|| {
        {
            let mut writer = BufWriter::new(output);
            // Restore physical file order without re-encoding JSON or CRLF.
            for record in recent.split_inclusive(|&byte| byte == b'\n').rev() {
                writer.write_all(record)?;
            }
            writer.flush()?;
            writer.get_ref().sync_all()?;
        }
        fs::rename(&temp_path, path)?;
        sync_parent_directory(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::process::{Command, Stdio};

    const CHILD_PATH_ENV: &str = "ANVIL_HISTORY_TEST_CHILD_PATH";
    const CHILD_PREFIX_ENV: &str = "ANVIL_HISTORY_TEST_CHILD_PREFIX";
    const CHILD_COUNT_ENV: &str = "ANVIL_HISTORY_TEST_CHILD_COUNT";
    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(0);

    fn temp_path(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "jterm-command-history-{name}-{}-{}",
            std::process::id(),
            NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        directory.join("history.jsonl")
    }

    fn cleanup(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    fn write_test_history(path: &Path, contents: impl AsRef<[u8]>) {
        fs::write(path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn history_paths_are_bounded_before_entering_the_writer_queue() {
        assert!(validate_history_path(Path::new("history.jsonl")).is_ok());
        assert!(validate_history_path(Path::new("bad\nname.jsonl")).is_err());
        assert!(validate_history_path(Path::new("bad\u{202e}name.jsonl")).is_err());
        let oversized = PathBuf::from("x".repeat(MAX_HISTORY_PATH_BYTES + 1));
        assert!(validate_history_path(&oversized).is_err());
    }

    struct CountingCursor {
        inner: Cursor<Vec<u8>>,
        bytes_read: usize,
    }

    impl std::io::Read for CountingCursor {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read = self.inner.read(buffer)?;
            self.bytes_read += read;
            Ok(read)
        }
    }

    impl std::io::Seek for CountingCursor {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.inner.seek(position)
        }
    }

    #[test]
    fn append_separates_a_crash_tail_and_preserves_the_next_command() {
        let path = temp_path("append-crash-tail");
        let mut original = encode_prepared_record(&CommandHistoryRecord {
            command: "before crash".into(),
            cwd: None,
            exit_code: 0,
            end_time_ms: Some(1),
        })
        .unwrap();
        original.extend_from_slice(b"{\"command\":\"partially written");
        write_test_history(&path, &original);

        append(&path, 100, "after crash", None, 0, Some(2)).unwrap();

        let records = read_recent(&path, 10).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["after crash", "before crash"]
        );
        assert!(
            fs::read(&path).unwrap().starts_with(&original),
            "recovery must preserve the original crash evidence"
        );
        cleanup(&path);
    }

    #[test]
    fn append_preserves_a_complete_record_missing_only_its_newline() {
        let path = temp_path("append-missing-newline");
        let mut original = encode_prepared_record(&CommandHistoryRecord {
            command: "complete before crash".into(),
            cwd: Some("/tmp/project".into()),
            exit_code: 7,
            end_time_ms: Some(1),
        })
        .unwrap();
        assert_eq!(original.pop(), Some(b'\n'));
        write_test_history(&path, &original);

        append(&path, 100, "next command", None, 0, Some(2)).unwrap();

        let records = read_recent(&path, 10).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["next command", "complete before crash"]
        );
        assert_eq!(records[1].exit_code, 7);
        assert_eq!(records[1].cwd.as_deref(), Some("/tmp/project"));
        assert!(fs::read(&path).unwrap().starts_with(&original));
        cleanup(&path);
    }

    #[test]
    fn append_writes_palette_compatible_jsonl() {
        let path = temp_path("append");
        append(&path, 100, "cargo test", Some("/tmp/project"), 0, Some(42)).unwrap();
        let records = read_recent(&path, 10).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].command, "cargo test");
        assert_eq!(records[0].cwd.as_deref(), Some("/tmp/project"));
        assert_eq!(records[0].exit_code, 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        cleanup(&path);
    }

    #[test]
    fn worst_case_escaping_fits_the_queue_admission_bound_and_round_trips() {
        let path = temp_path("max-record");
        let command = "\"".repeat(MAX_COMMAND_BYTES);
        let cwd = "\\".repeat(MAX_CWD_BYTES);
        let record = prepare_record(&path, &command, Some(&cwd), i32::MIN, Some(u64::MAX))
            .unwrap()
            .unwrap();
        let encoded = encode_prepared_record(&record).unwrap();
        assert!(encoded.len() <= 2 * (MAX_COMMAND_BYTES + MAX_CWD_BYTES) + RECORD_OVERHEAD);
        assert_eq!(encoded.last(), Some(&b'\n'));
        let mut input = Cursor::new(&encoded);
        assert_eq!(
            read_recent_from(&mut input, encoded.len() as u64, 1).unwrap(),
            vec![record]
        );

        enqueue(&path, 10, &command, Some(&cwd), i32::MIN, Some(u64::MAX)).unwrap();
        flush_pending(Duration::from_secs(5)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), encoded);
        cleanup(&path);
    }

    #[test]
    fn both_write_paths_reject_unsafe_or_oversized_fields_before_io() {
        let path = temp_path("admission");
        let long_command = "x".repeat(MAX_COMMAND_BYTES + 1);
        let long_cwd = "x".repeat(MAX_CWD_BYTES + 1);
        for write in [append, enqueue] {
            for (command, cwd) in [
                (long_command.as_str(), None),
                ("ok", Some(long_cwd.as_str())),
                ("echo\nunsafe", None),
                ("ok", Some("bad\u{202e}path")),
            ] {
                let error = write(&path, 10, command, cwd, 0, None).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            }
            write(&path, 10, "   ", None, 0, None).unwrap();
        }
        assert!(!path.exists());
        assert!(!lock_path_for(&path).unwrap().exists());
        cleanup(&path);
    }

    #[test]
    fn read_recent_deduplicates_and_skips_corruption() {
        let path = temp_path("read");
        write_test_history(
            &path,
            "{\"command\":\"one\",\"exit_code\":1}\nnot-json\n{\"command\":\"two\",\"exit_code\":0}\n{\"command\":\"one\",\"exit_code\":0}\n",
        );
        let records = read_recent(&path, 2).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        assert_eq!(records[0].exit_code, 0);
        cleanup(&path);
    }

    #[test]
    fn decoding_borrows_plain_text_and_unescapes_json_when_needed() {
        let plain = "{\"command\":\"echo 界\",\"cwd\":\"/项目\",\"exit_code\":1}\n";
        let record = decode_record(plain.as_bytes(), |_| false).unwrap();
        assert!(matches!(record.command, Cow::Borrowed("echo 界")));
        assert!(matches!(
            record.cwd,
            Some(HistoryText(Cow::Borrowed("/项目")))
        ));

        let escaped = br#"{"command":"echo \u754c","cwd":"\/\u9879\u76ee","exit_code":2}
"#;
        let record = decode_record(escaped, |_| false).unwrap();
        assert_eq!(record.command, "echo 界");
        assert_eq!(record.cwd.unwrap().0, "/项目");
    }

    #[test]
    fn compaction_keeps_valid_duplicates_verbatim_while_reads_keep_newest_metadata() {
        let path = temp_path("duplicate-encoding");
        let original = "{\"command\":\"echo 界\",\"cwd\":null,\"exit_code\":1}\r\n";
        let newer = r#"{"command":"echo \u754c","cwd":"\/new","exit_code":2,"end_time_ms":7,"extra":true}
"#;
        let invalid = r#"{"command":"echo \u754c","cwd":"bad\npath","exit_code":3}
{"command":"echo \u754c","exit_code":4,"exit_code":5}
{"command":"echo \u754c","cwd":false,"exit_code":6}
"#;
        write_test_history(&path, [original, newer, invalid].concat());
        let expected: CommandHistoryRecord = serde_json::from_str(newer).unwrap();
        assert_eq!(read_recent(&path, 10).unwrap(), vec![expected]);
        compact(&path, 10).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            [original, newer].concat()
        );
        cleanup(&path);
    }

    #[test]
    fn recent_dedup_keeps_exact_text_and_newest_valid_metadata_across_reads() {
        let mut contents = Vec::new();
        let command = "echo 界";
        writeln!(contents, r#"{{"command":"{command}","exit_code":1}}"#).unwrap();
        let mut expected = Vec::new();
        for index in 0..512 {
            let record = CommandHistoryRecord {
                command: format!("run {index}"),
                cwd: Some(format!("/project/{index}")),
                exit_code: index,
                end_time_ms: Some(index as u64),
            };
            contents.extend(encode_prepared_record(&record).unwrap());
            expected.push(record);
        }
        assert!(contents.len() > READ_RECENT_INITIAL_BYTES);
        contents.extend_from_slice(
            br#"{"command":"echo \u754c","cwd":"/new","exit_code":7,"end_time_ms":900}
{"command":"echo \u754c","cwd":"bad\npath","exit_code":8}
"#,
        );
        expected.push(CommandHistoryRecord {
            command: command.into(),
            cwd: Some("/new".into()),
            exit_code: 7,
            end_time_ms: Some(900),
        });
        expected.reverse();

        for limit in [1, 12, 400, usize::MAX] {
            let result =
                read_recent_from(&mut Cursor::new(&contents), contents.len() as u64, limit)
                    .unwrap();
            assert_eq!(result, expected[..limit.min(expected.len())]);
        }
    }

    #[test]
    fn recent_reads_keep_the_newest_valid_record_across_json_spellings() {
        // The newest two records switch the scan into duplicate-heavy input.
        // A command prefix alone is never sufficient to admit an older line.
        let contents = br#"{"command":"same","cwd":"/old","exit_code":1}
{"command":"quoted \"arg\"","cwd":"/old","exit_code":2}
{"cwd":"/valid","command":"other","exit_code":3}
{"command":"other","cwd":"/broken","exit_code":"bad"}
{"command":"bad","command":"another","exit_code":4}
{"command":"quoted \u0022arg\u0022","cwd":"","exit_code":5}
{"command":"same","cwd":"/new","exit_code":6}
{"command":"same","cwd":"broken\npath","exit_code":7}
{"command":"recent","exit_code":8}
{"command":"recent","exit_code":9}
"#;
        for limit in [1, 2, 4, 5, 16, 17, 2000, usize::MAX] {
            let records =
                read_recent_from(&mut Cursor::new(contents), contents.len() as u64, limit).unwrap();
            let actual: Vec<_> = records
                .iter()
                .map(|r| (r.command.as_str(), r.cwd.as_deref(), r.exit_code))
                .collect();
            let expected = [
                ("recent", None, 9),
                ("same", Some("/new"), 6),
                ("quoted \"arg\"", Some(""), 5),
                ("other", Some("/valid"), 3),
            ];
            assert_eq!(actual, expected[..limit.min(expected.len())]);
        }
    }

    #[test]
    fn duplicate_scan_falls_back_to_full_record_for_long_escaped_commands() {
        let long = format!("{}\"中文", "x".repeat(4094));
        let mut contents = Vec::new();
        for (command, code) in [(&long[..], 1), (&long, 2), ("next", 3), ("next", 4)] {
            serde_json::to_writer(
                &mut contents,
                &CommandHistoryRecord {
                    command: command.to_owned(),
                    cwd: None,
                    exit_code: code,
                    end_time_ms: None,
                },
            )
            .unwrap();
            contents.push(b'\n');
        }
        for limit in [16, 17] {
            let records =
                read_recent_from(&mut Cursor::new(&contents), contents.len() as u64, limit)
                    .unwrap();
            assert_eq!(records.len(), 2);
            assert_eq!(records[1].command, long);
            assert_eq!(records[1].exit_code, 2);
        }
    }

    #[test]
    fn short_recent_queries_stop_after_one_small_read() {
        let mut contents = vec![b'x'; READ_RECENT_TAIL_BYTES as usize];
        contents.extend_from_slice(
            b"\n{\"command\":\"new\",\"exit_code\":0}\n{\"command\":\"new\",\"exit_code\":1}\n",
        );
        let file_len = contents.len() as u64;
        let mut input = CountingCursor {
            inner: Cursor::new(contents),
            bytes_read: 0,
        };
        let records = read_recent_from(&mut input, file_len, 1).unwrap();
        assert_eq!(records[0].exit_code, 1);
        assert!(
            input.bytes_read <= READ_RECENT_INITIAL_BYTES,
            "read {} bytes",
            input.bytes_read
        );
    }

    #[test]
    fn recent_records_cross_read_boundaries_without_losing_utf8_or_metadata() {
        let mut contents = b"{\"command\":\"old\",\"exit_code\":1}\n".to_vec();
        let command = format!(
            "{}界{}",
            "a".repeat(4 * READ_RECENT_INITIAL_BYTES),
            "b".repeat(READ_RECENT_INITIAL_BYTES - b"xx\",\"exit_code\":2}\n".len())
        );
        contents.extend_from_slice(
            format!("{{\"command\":\"{command}\",\"exit_code\":2}}\n").as_bytes(),
        );
        // The first read starts inside the three-byte character.
        assert_eq!(
            contents[contents.len() - READ_RECENT_INITIAL_BYTES],
            "界".as_bytes()[1]
        );
        let len = contents.len() as u64;
        let records = read_recent_from(&mut Cursor::new(contents), len, 10).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].command, command);
        assert_eq!(records[0].exit_code, 2);
        assert_eq!(records[1].command, "old");
    }

    #[test]
    fn recent_tail_only_accepts_a_line_at_the_limit_after_a_separator() {
        for &separator in b"x\n" {
            let mut contents = vec![separator];
            contents.extend_from_slice(b"{\"command\":\"first\",\"exit_code\":0}\n");
            contents.resize(READ_RECENT_TAIL_BYTES as usize + 1, b'x');
            let len = contents.len() as u64;
            let records = read_recent_from(&mut Cursor::new(contents), len, 1).unwrap();
            assert_eq!(records.len(), usize::from(separator == b'\n'));
        }
    }

    #[test]
    fn read_recent_reads_only_the_bounded_tail() {
        let mut contents = vec![b'x'; READ_RECENT_TAIL_BYTES as usize + 64 * 1024];
        contents.extend_from_slice(
            b"\n{\"command\":\"older\",\"exit_code\":0}\n{\"command\":\"newer\",\"exit_code\":0}\n",
        );
        let file_len = contents.len() as u64;
        let mut input = CountingCursor {
            inner: Cursor::new(contents),
            bytes_read: 0,
        };

        let records = read_recent_from(&mut input, file_len, 10).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["newer", "older"]
        );
        assert!(
            input.bytes_read <= READ_RECENT_TAIL_BYTES as usize + 1,
            "read {} bytes for a {}-byte tail budget",
            input.bytes_read,
            READ_RECENT_TAIL_BYTES
        );
    }

    #[test]
    fn read_recent_with_status_reports_a_skipped_older_prefix() {
        let path = temp_path("read-status");
        write_test_history(
            &path,
            "{\"command\":\"one\",\"exit_code\":0}\n{\"command\":\"two\",\"exit_code\":1}\n",
        );
        let recent = read_recent_with_status(&path, 10).unwrap();
        assert_eq!(recent.records.len(), 2);
        assert!(!recent.tail_truncated);
        cleanup(&path);

        let path = temp_path("read-status-big");
        let mut contents = vec![b'x'; READ_RECENT_TAIL_BYTES as usize + 64 * 1024];
        contents.extend_from_slice(b"\n{\"command\":\"newer\",\"exit_code\":0}\n");
        write_test_history(&path, &contents);
        let recent = read_recent_with_status(&path, 10).unwrap();
        assert_eq!(
            recent
                .records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["newer"]
        );
        assert!(
            recent.tail_truncated,
            "a file larger than the tail window must report skipped older bytes"
        );
        cleanup(&path);

        // Boundary: a file exactly the tail-window size is read in full, so
        // nothing was skipped and the flag stays clear.
        let path = temp_path("read-status-boundary");
        let suffix = b"\n{\"command\":\"newer\",\"exit_code\":0}\n";
        let mut contents = vec![b'x'; READ_RECENT_TAIL_BYTES as usize - suffix.len()];
        contents.extend_from_slice(suffix);
        write_test_history(&path, &contents);
        let recent = read_recent_with_status(&path, 10).unwrap();
        assert_eq!(recent.records.len(), 1);
        assert!(
            !recent.tail_truncated,
            "a file exactly at the tail-window size skips nothing"
        );
        cleanup(&path);
    }

    #[test]
    fn read_recent_skips_oversized_invalid_and_incomplete_tail_records() {
        let path = temp_path("tail-corruption");
        let mut contents = b"{\"command\":\"older\",\"exit_code\":0}\n".to_vec();
        let oversized = CommandHistoryRecord {
            command: "x".repeat(MAX_RECORD_BYTES),
            cwd: None,
            exit_code: 0,
            end_time_ms: None,
        };
        contents.extend_from_slice(&serde_json::to_vec(&oversized).unwrap());
        contents.push(b'\n');
        contents.extend_from_slice(b"\xff\n");
        contents.extend_from_slice(b"{\"command\":\"newer\",\"exit_code\":0}\n");
        contents.extend_from_slice(b"{\"command\":\"still-being-written\"");
        write_test_history(&path, contents);

        let records = read_recent(&path, 10).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["newer", "older"]
        );
        cleanup(&path);
    }

    #[test]
    fn unsafe_command_or_cwd_text_never_reaches_the_palette() {
        let path = temp_path("control");
        let error = append(&path, 100, "echo one\necho two", Some("/tmp"), 0, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let error = append(
            &path,
            100,
            "safe",
            Some("/tmp/looks-safe\u{202e}txt"),
            0,
            None,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        write_test_history(
            &path,
            "{\"command\":\"safe\",\"cwd\":\"/tmp\",\"exit_code\":0}\n{\"command\":\"unsafe cwd\",\"cwd\":\"/tmp/looks-safe\\u202etxt\",\"exit_code\":0}\n{\"command\":\"echo one\\necho two\",\"exit_code\":0}\n{\"command\":\"nul\\u0000byte\",\"exit_code\":0}\n",
        );
        let records = read_recent(&path, 10).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["safe"]
        );
        cleanup(&path);
    }

    #[test]
    fn compaction_stops_as_soon_as_either_retention_limit_is_full() {
        let record = b"{\"command\":\"last\",\"exit_code\":1}\r\n";
        for (entries, budget) in [(2, MAX_FILE_BYTES), (usize::MAX, 2 * record.len())] {
            let mut data = vec![b'x'; READ_RECENT_TAIL_BYTES as usize];
            data.push(b'\n');
            data.extend_from_slice(record);
            data.extend_from_slice(b"bad\xff\n");
            data.extend_from_slice(record);
            data.extend_from_slice(b"incomplete");
            let len = data.len() as u64;
            let mut input = CountingCursor {
                inner: Cursor::new(data),
                bytes_read: 0,
            };
            let tail = compacted_tail(&mut input, len, entries, budget).unwrap();
            assert_eq!(tail, record.repeat(2));
            assert_eq!(input.bytes_read, READ_RECENT_INITIAL_BYTES);
            assert!(tail.capacity() <= budget);
        }
    }

    #[test]
    fn compaction_can_recover_older_records_outside_the_interactive_tail() {
        let path = temp_path("compact-large-gap");
        let mut first = b"{\"command\":\"first\",\"exit_code\":0}".to_vec();
        first.resize(MAX_RECORD_BYTES - 1, b' ');
        first.push(b'\n');
        let last = b"{\"command\":\"last\",\"exit_code\":0}\n";
        let mut contents = first.clone();
        // A single oversized physical line ends in a valid-looking object.
        // Its suffix must never be treated as a record on its own.
        contents.extend(std::iter::repeat_n(
            b' ',
            READ_RECENT_TAIL_BYTES as usize + 7,
        ));
        contents.extend_from_slice(b"{\"command\":\"not-a-record\",\"exit_code\":0}\n");
        contents.extend_from_slice(last);
        write_test_history(&path, contents);
        assert_eq!(read_recent(&path, 2).unwrap().len(), 1);
        compact(&path, 2).unwrap();
        first.extend_from_slice(last);
        assert_eq!(fs::read(&path).unwrap(), first);
        cleanup(&path);
    }

    #[test]
    fn compaction_does_not_backfill_older_lines_past_a_valid_over_budget_record() {
        let path = temp_path("compact-contiguous");
        let old = b"{\"command\":\"old\",\"exit_code\":1}\n";
        let large = b"{\"command\":\"longer command\",\"exit_code\":2}\n";
        let last = b"{\"command\":\"new\",\"exit_code\":3}\n";
        write_test_history(&path, [old.as_slice(), large, last].concat());
        compact_locked_with_budget(&path, 3, old.len() + last.len()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), last);
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn compaction_preserves_the_inode_when_every_record_fits() {
        use std::os::unix::fs::MetadataExt;
        let path = temp_path("compact-unchanged");
        let lines = b"{\"command\":\"same\",\"exit_code\":1}\r\n".repeat(2);
        write_test_history(&path, &lines);
        let original = File::open(&path).unwrap();
        compact(&path, 2).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().ino(),
            original.metadata().unwrap().ino()
        );
        assert_eq!(fs::read(&path).unwrap(), lines);
        cleanup(&path);
    }

    #[test]
    fn compaction_recovers_after_invalid_utf8_and_split_oversized_lines() {
        let path = temp_path("compact-invalid-utf8");
        let first = b"{\"command\":\"first\",\"exit_code\":0}\r\n";
        let last = b"{\"command\":\"last\",\"exit_code\":1}\n";
        let mut contents = first.to_vec();
        contents.extend_from_slice(b"\xff\n");
        contents.extend(std::iter::repeat_n(b'x', MAX_RECORD_BYTES));
        contents.extend_from_slice("界".as_bytes());
        contents.extend_from_slice(first);
        contents.extend_from_slice(last);
        write_test_history(&path, contents);
        compact(&path, 10).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            [first.as_slice(), last.as_slice()].concat()
        );
        cleanup(&path);
    }

    #[test]
    fn compact_keeps_only_recent_valid_records() {
        let path = temp_path("compact");
        write_test_history(
            &path,
            "{\"command\":\"one\",\"exit_code\":0}\nnot-json\n{\"command\":\"missing-status\"}\n{\"command\":\"echo one\\necho two\",\"exit_code\":0}\n{\"command\":\"two\",\"exit_code\":0}\n{\"command\":\"three\",\"exit_code\":0}\n",
        );
        compact(&path, 2).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("one"));
        assert!(!text.contains("not-json"));
        assert!(!text.contains("missing-status"));
        assert!(!text.contains("echo one"));
        assert!(text.contains("two"));
        assert!(text.contains("three"));
        cleanup(&path);
    }

    #[test]
    fn compact_keeps_newest_records_in_original_order_within_byte_budget() {
        let path = temp_path("compact-byte-budget");
        let records: Vec<Vec<u8>> = (0..8)
            .map(|index| {
                encode_prepared_record(&CommandHistoryRecord {
                    command: format!("record-{index}-{}", "x".repeat(index * 17 + 31)),
                    cwd: None,
                    exit_code: index as i32,
                    end_time_ms: None,
                })
                .unwrap()
            })
            .collect();
        let original: Vec<u8> = records.iter().flatten().copied().collect();
        write_test_history(&path, &original);

        let expected: Vec<u8> = records[5..].iter().flatten().copied().collect();
        let budget = expected.len();
        assert!(original.len() > budget);

        compact_locked_with_budget(&path, 100, budget).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), budget as u64);
        assert_eq!(fs::read(&path).unwrap(), expected);

        // Once compacted, an unchanged valid file is a fixed point: another
        // compaction neither evicts a newer record nor grows back over budget.
        let once = fs::read(&path).unwrap();
        compact_locked_with_budget(&path, 100, budget).unwrap();
        assert_eq!(fs::read(&path).unwrap(), once);
        cleanup(&path);
    }

    #[test]
    fn compact_streams_past_oversized_unterminated_record() {
        let path = temp_path("compact-oversized-unterminated");
        let oversized = vec![b'x'; MAX_RECORD_BYTES * 3 + 17];
        write_test_history(&path, oversized);

        compact(&path, 10).unwrap();

        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn lock_file_is_private_and_contention_times_out() {
        use std::os::unix::fs::PermissionsExt;

        let path = temp_path("lock");
        let lock_path = lock_path_for(&path).unwrap();
        fs::write(&lock_path, b"").unwrap();
        fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o644)).unwrap();

        let held = HistoryFileLock::acquire(&path, LOCK_TIMEOUT).unwrap();
        assert_eq!(
            fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let error = HistoryFileLock::acquire(&path, Duration::from_millis(30))
            .err()
            .expect("contended lock must time out");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(error.to_string().contains("command-history lock"));

        drop(held);
        append(&path, 100, "after unlock", None, 0, None).unwrap();
        assert_eq!(read_recent(&path, 10).unwrap()[0].command, "after unlock");
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn a_completed_append_can_sync_after_another_writer_compacts() {
        let path = temp_path("compact-before-sync");
        write_test_history(&path, b"bad\xff\n");
        let mut first = HistoryFileLock::acquire(&path, LOCK_TIMEOUT).unwrap();
        let mut file = open_history_for_append(&path).unwrap();
        file.write_all(b"{\"command\":\"first\",\"exit_code\":0}\n")
            .unwrap();
        first.release();

        // The replacement reads the complete append even though its writer
        // has not yet synced the old inode. Later writes use the new inode.
        compact(&path, 10).unwrap();
        append(&path, 10, "second", None, 0, None).unwrap();
        file.sync_data().unwrap();
        first.sync_directory().unwrap();
        drop(first);
        drop(file);
        let records = read_recent(&path, 10).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].command, "second");
        assert_eq!(records[1].command, "first");
        assert!(!fs::read(&path).unwrap().contains(&0xff));
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn directory_lock_prevents_sidecar_replacement_bypass() {
        let path = temp_path("lock-entry-replacement");
        let lock_path = lock_path_for(&path).unwrap();
        let retired_path = sibling_path(&path, ".retired-lock").unwrap();
        let held = HistoryFileLock::acquire(&path, LOCK_TIMEOUT).unwrap();
        fs::rename(&lock_path, &retired_path).unwrap();

        let error = HistoryFileLock::acquire(&path, Duration::from_millis(30))
            .err()
            .expect("renaming the visible sidecar must not bypass its directory lock");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

        drop(held);
        let reacquired = HistoryFileLock::acquire(&path, Duration::from_millis(30))
            .expect("history locking remains usable after the original guard exits");
        drop(reacquired);
        fs::remove_file(retired_path).unwrap();
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn history_parent_is_created_private_and_rejects_nonsticky_shared_writes() {
        use std::os::unix::fs::PermissionsExt;

        let id = APPEND_COUNT.fetch_add(1, Ordering::Relaxed);
        let private_parent = std::env::temp_dir().join(format!(
            "jterm-command-history-private-parent-{}-{id}",
            std::process::id()
        ));
        let private_path = private_parent.join("history.jsonl");
        append(&private_path, 100, "private", None, 0, None).unwrap();
        assert_eq!(
            fs::metadata(&private_parent).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::remove_dir_all(&private_parent).unwrap();

        let id = APPEND_COUNT.fetch_add(1, Ordering::Relaxed);
        let shared_parent = std::env::temp_dir().join(format!(
            "jterm-command-history-shared-parent-{}-{id}",
            std::process::id()
        ));
        fs::create_dir(&shared_parent).unwrap();
        fs::set_permissions(&shared_parent, fs::Permissions::from_mode(0o777)).unwrap();
        let shared_path = shared_parent.join("history.jsonl");
        assert!(append(&shared_path, 100, "blocked", None, 0, None).is_err());
        assert!(!shared_path.exists());
        fs::remove_dir_all(shared_parent).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lock_symlink_never_chmods_or_locks_its_target() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let path = temp_path("lock-symlink");
        let lock_path = lock_path_for(&path).unwrap();
        let victim = temp_path("lock-symlink-victim");
        fs::write(&victim, b"do not touch").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&victim, &lock_path).unwrap();

        assert!(append(&path, 100, "blocked", None, 0, None).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
        assert_eq!(
            fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
            0o644
        );

        cleanup(&path);
        cleanup(&victim);
    }

    #[cfg(unix)]
    #[test]
    fn history_symlink_never_appends_to_or_chmods_its_target() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let path = temp_path("history-symlink");
        let victim = temp_path("history-symlink-victim");
        fs::write(&victim, b"do not touch").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&victim, &path).unwrap();

        assert!(append(&path, 100, "blocked", None, 0, None).is_err());
        assert!(read_recent(&path, 10).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
        assert_eq!(
            fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
            0o644
        );

        cleanup(&path);
        cleanup(&victim);
    }

    #[cfg(unix)]
    #[test]
    fn history_hard_link_is_rejected_before_append() {
        let path = temp_path("history-hard-link");
        let victim = temp_path("history-hard-link-victim");
        fs::write(&victim, b"do not touch").unwrap();
        fs::hard_link(&victim, &path).unwrap();

        assert!(append(&path, 100, "blocked", None, 0, None).is_err());
        assert!(read_recent(&path, 10).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");

        cleanup(&path);
        cleanup(&victim);
    }

    #[cfg(unix)]
    #[test]
    fn history_writable_by_other_users_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let path = temp_path("shared-write");
        fs::write(&path, b"{\"command\":\"do not trust\",\"exit_code\":0}\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o622)).unwrap();

        assert!(read_recent(&path, 10).is_err());
        assert!(append(&path, 100, "blocked", None, 0, None).is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"command\":\"do not trust\",\"exit_code\":0}\n"
        );
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_history_is_rejected_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let path = temp_path("history-fifo");
        let path_bytes = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: path_bytes is NUL-terminated and points to valid storage for
        // the duration of the call; the mode has no invalid bit pattern.
        assert_eq!(unsafe { libc::mkfifo(path_bytes.as_ptr(), 0o600) }, 0);

        let started = Instant::now();
        assert!(read_recent(&path, 10).is_err());
        assert!(append(&path, 100, "blocked", None, 0, None).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "fifo rejection unexpectedly blocked for {:?}",
            started.elapsed()
        );

        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn history_descriptors_close_across_exec() {
        use std::os::fd::AsRawFd;

        let path = temp_path("cloexec");
        write_test_history(&path, b"{\"command\":\"safe\",\"exit_code\":0}\n");
        let history = open_history_for_read(&path).unwrap();
        let directory = open_history_directory(&path).unwrap();
        let lock = open_lock_file(&lock_path_for(&path).unwrap()).unwrap();

        for file in [&history, &directory, &lock] {
            // SAFETY: file owns a live descriptor and F_GETFD does not mutate
            // memory through pointers.
            let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0);
            assert_ne!(flags & libc::FD_CLOEXEC, 0);
        }

        cleanup(&path);
    }

    fn queued_request(path: &Path, max_entries: usize, command: &str) -> AppendRequest {
        let record = prepare_record(path, command, None, 0, None)
            .unwrap()
            .unwrap();
        AppendRequest::new(path, max_entries, record).unwrap()
    }

    #[test]
    fn writer_queue_releases_reserved_bytes_on_full_disconnect_and_drop() {
        static USED: AtomicUsize = AtomicUsize::new(0);
        let reserve = |bytes| PendingBytes::reserve(&USED, bytes);
        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .try_send(reserve(WRITER_QUEUE_BYTES - 1).unwrap())
            .unwrap();
        assert_eq!(reserve(2).err().unwrap().kind(), io::ErrorKind::WouldBlock);
        assert!(matches!(
            sender.try_send(reserve(1).unwrap()),
            Err(mpsc::TrySendError::Full(_))
        ));
        assert_eq!(USED.load(Ordering::Relaxed), WRITER_QUEUE_BYTES - 1);
        drop(receiver);
        assert_eq!(USED.load(Ordering::Relaxed), 0);
        assert!(matches!(
            sender.try_send(reserve(WRITER_QUEUE_BYTES).unwrap()),
            Err(mpsc::TrySendError::Disconnected(_))
        ));
        assert_eq!(USED.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn concurrent_writer_reservations_never_exceed_the_byte_limit() {
        use std::sync::Barrier;
        static USED: AtomicUsize = AtomicUsize::new(0);
        let threads = 16;
        let chunk = WRITER_QUEUE_BYTES / 4;
        let start = Barrier::new(threads + 1);
        // The returned permits remain alive in the join results, so every
        // producer competes for the same four slots without an early drop.
        let results = std::thread::scope(|scope| {
            let handles = (0..threads)
                .map(|_| {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        PendingBytes::reserve(&USED, chunk)
                    })
                })
                .collect::<Vec<_>>();
            start.wait();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 4);
        assert!(results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|error| error.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(USED.load(Ordering::Relaxed), WRITER_QUEUE_BYTES);
        assert_eq!(
            PendingBytes::reserve(&USED, 1).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            PendingBytes::reserve(&USED, usize::MAX)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        drop(PendingBytes::reserve(&USED, 0).unwrap());
        assert_eq!(USED.load(Ordering::Relaxed), WRITER_QUEUE_BYTES);
        drop(results);
        assert_eq!(USED.load(Ordering::Relaxed), 0);
        drop(PendingBytes::reserve(&USED, WRITER_QUEUE_BYTES).unwrap());
        assert_eq!(USED.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn writer_batches_stop_at_raw_path_retention_and_flush_boundaries() {
        let path = temp_path("batch-boundary");
        let first = queued_request(&path, 100, "first");
        let (ack, _received) = mpsc::sync_channel(0);
        // Path comparison normalizes a trailing separator. Sending that
        // spelling to the first descriptor would hide an actual open error.
        for boundary in [
            WriterMessage::Append(queued_request(&path.join(""), 100, "separator")),
            WriterMessage::Append(queued_request(&path, 99, "retention")),
            WriterMessage::Flush(ack),
        ] {
            let (sender, receiver) = mpsc::sync_channel(3);
            sender
                .send(WriterMessage::Append(queued_request(&path, 100, "second")))
                .unwrap();
            sender.send(boundary).unwrap();
            sender
                .send(WriterMessage::Append(queued_request(&path, 100, "later")))
                .unwrap();
            let mut pending = None;
            let records: Vec<_> = queued_followups(&first, &receiver, &mut pending).collect();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].record.command, "second");
            assert!(pending.is_some());
            assert!(
                matches!(receiver.try_recv(), Ok(WriterMessage::Append(request)) if request.record.command == "later")
            );
        }
    }

    #[test]
    fn writer_batches_bound_lock_work_and_never_wait_for_another_record() {
        let path = temp_path("batch-limits");
        let first = queued_request(&path, 100, "first");
        let (sender, receiver) = mpsc::sync_channel(WRITER_BATCH_RECORDS);
        let mut pending = None;
        assert_eq!(queued_followups(&first, &receiver, &mut pending).count(), 0);
        for _ in 0..WRITER_BATCH_RECORDS {
            sender
                .send(WriterMessage::Append(queued_request(&path, 100, "next")))
                .unwrap();
        }
        assert_eq!(
            queued_followups(&first, &receiver, &mut pending).count(),
            WRITER_BATCH_RECORDS - 1
        );
        assert!(pending.is_none());
        let large = queued_request(&path, 100, &"\\".repeat(MAX_COMMAND_BYTES));
        assert!(encoded_size_bound(&large.record) >= WRITER_BATCH_BYTES);
        assert_eq!(queued_followups(&large, &receiver, &mut pending).count(), 0);
        assert!(pending.is_none());
        sender.send(WriterMessage::Append(large)).unwrap();
        assert_eq!(queued_followups(&first, &receiver, &mut pending).count(), 1);
        assert!(
            matches!(pending, Some(WriterMessage::Append(request)) if request.record.command.len() == MAX_COMMAND_BYTES)
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_open_does_not_consume_followups_or_overtake_a_flush() {
        use std::os::unix::fs::symlink;

        let path = temp_path("batch-open-failure");
        let victim = temp_path("batch-open-victim");
        fs::write(&victim, b"unchanged").unwrap();
        symlink(&victim, &path).unwrap();
        let first = queued_request(&path, 100, "blocked");
        let (sender, receiver) = mpsc::sync_channel(2);
        sender
            .send(WriterMessage::Append(queued_request(
                &path,
                100,
                "after repair",
            )))
            .unwrap();
        let (ack, received) = mpsc::sync_channel(1);
        sender.send(WriterMessage::Flush(ack)).unwrap();
        drop(sender);
        let mut pending = None;
        let more = queued_followups(&first, &receiver, &mut pending);
        assert!(append_prepared(&path, 100, &first.record, more).is_err());
        assert!(pending.is_none());
        assert!(received.try_recv().is_err());
        fs::remove_file(&path).unwrap();
        run_history_writer(receiver);
        received.try_recv().unwrap().unwrap();
        assert_eq!(read_recent(&path, 10).unwrap()[0].command, "after repair");
        assert_eq!(fs::read(&victim).unwrap(), b"unchanged");
        cleanup(&path);
        cleanup(&victim);
    }

    #[test]
    fn writer_drains_queued_history_in_order_across_compaction_and_shutdown() {
        let path = temp_path("batch-ordered");
        let other = temp_path("batch-other");
        // Queue three compaction intervals before running the worker to
        // simulate a stalled filesystem without relying on timing or sleeps.
        let count = 3 * COMPACT_EVERY as usize;
        let (sender, receiver) = mpsc::sync_channel(WRITER_QUEUE_CAPACITY);
        for index in 0..count {
            let request = queued_request(&path, count, &format!("record-{index}"));
            sender.try_send(WriterMessage::Append(request)).unwrap();
        }
        let (ack, received) = mpsc::sync_channel(1);
        sender.try_send(WriterMessage::Flush(ack)).unwrap();
        sender
            .try_send(WriterMessage::Append(queued_request(&other, 100, "other")))
            .unwrap();
        drop(sender);
        run_history_writer(receiver);
        received.try_recv().unwrap().unwrap();
        let records = read_recent(&path, count).unwrap();
        assert_eq!(records.len(), count);
        for (index, record) in records.iter().rev().enumerate() {
            assert_eq!(record.command, format!("record-{index}"));
        }
        assert_eq!(read_recent(&other, 10).unwrap()[0].command, "other");
        cleanup(&path);
        cleanup(&other);
    }

    #[test]
    fn queued_appends_are_persisted_by_flush() {
        let path = temp_path("queued");
        enqueue(&path, 100, "first", Some("/tmp"), 0, Some(1)).unwrap();
        enqueue(&path, 100, "second", Some("/tmp"), 1, Some(2)).unwrap();
        flush_pending(Duration::from_secs(2)).unwrap();

        let records = read_recent(&path, 10).unwrap();
        assert_eq!(
            records
                .iter()
                .map(|record| record.command.as_str())
                .collect::<Vec<_>>(),
            vec!["second", "first"]
        );
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn writer_flush_reports_and_then_clears_the_generation_error() {
        use std::os::unix::fs::symlink;

        let path = temp_path("writer-error");
        let victim = temp_path("writer-error-victim");
        fs::write(&victim, b"keep me").unwrap();
        symlink(&victim, &path).unwrap();

        let (sender, receiver) = mpsc::sync_channel(4);
        let worker = thread::spawn(move || run_history_writer(receiver));
        sender
            .send(WriterMessage::Append(queued_request(&path, 100, "blocked")))
            .unwrap();

        let flush = |sender: &mpsc::SyncSender<WriterMessage>| {
            let (acknowledge, received) = mpsc::sync_channel(0);
            sender.send(WriterMessage::Flush(acknowledge)).unwrap();
            received.recv_timeout(Duration::from_secs(1)).unwrap()
        };
        // A caller whose deadline elapsed before delivery never received
        // the error. The next live caller still needs that failure.
        let (expired, abandoned) = mpsc::sync_channel(0);
        drop(abandoned);
        sender.send(WriterMessage::Flush(expired)).unwrap();
        assert!(flush(&sender).is_err());
        assert!(flush(&sender).is_ok(), "the next generation starts clean");
        assert_eq!(fs::read(&victim).unwrap(), b"keep me");

        drop(sender);
        worker.join().unwrap();
        cleanup(&path);
        cleanup(&victim);
    }

    #[test]
    fn concurrent_append_child_process() {
        let Some(path) = std::env::var_os(CHILD_PATH_ENV) else {
            return;
        };
        let prefix = std::env::var(CHILD_PREFIX_ENV).unwrap();
        let count = std::env::var(CHILD_COUNT_ENV)
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let path = PathBuf::from(path);
        for index in 0..count {
            append(
                &path,
                10_000,
                &format!("{prefix}-{index}"),
                Some("/tmp"),
                0,
                Some(index as u64),
            )
            .unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_processes_keep_every_record_valid_through_compaction() {
        const WORKERS: usize = 2;
        // Each child crosses COMPACT_EVERY independently.
        const RECORDS_PER_WORKER: usize = COMPACT_EVERY as usize + 12;

        let path = temp_path("multiprocess");
        // Force the first compaction to replace the file even when every
        // valid append fits. The JSON check below also verifies its removal.
        write_test_history(&path, b"bad\xff\n");
        let executable = std::env::current_exe().unwrap();
        let test_name = "command_history::tests::concurrent_append_child_process";
        let mut children = Vec::new();
        for worker in 0..WORKERS {
            children.push(
                Command::new(&executable)
                    .args(["--exact", test_name, "--nocapture", "--test-threads=1"])
                    .env(CHILD_PATH_ENV, &path)
                    .env(CHILD_PREFIX_ENV, format!("worker-{worker}"))
                    .env(CHILD_COUNT_ENV, RECORDS_PER_WORKER.to_string())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
        }
        for child in children {
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "history writer child failed:\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }

        let contents = fs::read(&path).unwrap();
        assert!(contents.ends_with(b"\n"));
        let mut commands = std::collections::HashSet::new();
        for line in contents.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let record: CommandHistoryRecord = serde_json::from_slice(line).unwrap();
            assert!(commands.insert(record.command));
        }
        assert_eq!(commands.len(), WORKERS * RECORDS_PER_WORKER);
        cleanup(&path);
    }

    fn temp_root(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "jterm-command-history-{name}-{}-{}",
            std::process::id(),
            NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        directory
    }

    #[cfg(unix)]
    #[test]
    fn preflight_creates_a_private_parent_and_tightens_entries() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_root("preflight-create");
        let parent = root.join("state");
        let path = parent.join("history.jsonl");

        prepare_path(&path, true).unwrap();
        assert_eq!(
            fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let lock = lock_path_for(&path).unwrap();
        fs::write(&path, b"history\n").unwrap();
        fs::write(&lock, b"").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o666)).unwrap();

        assert!(prepare_path(&path, false).is_err());

        prepare_path(&path, true).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn preflight_rejects_links_and_fifos_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = temp_root("preflight-unsafe");
        let victim = root.join("victim.jsonl");
        fs::write(&victim, b"victim\n").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();

        let symlink_path = root.join("symlink.jsonl");
        symlink(&victim, &symlink_path).unwrap();
        assert!(prepare_path(&symlink_path, false).is_err());
        assert!(prepare_path(&symlink_path, true).is_err());

        let hard_link_path = root.join("hard-link.jsonl");
        fs::hard_link(&victim, &hard_link_path).unwrap();
        assert!(prepare_path(&hard_link_path, false).is_err());
        assert!(prepare_path(&hard_link_path, true).is_err());

        let fifo_path = root.join("fifo.jsonl");
        let encoded = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
        // SAFETY: encoded is a live NUL-terminated pathname for this call.
        assert_eq!(unsafe { libc::mkfifo(encoded.as_ptr(), 0o600) }, 0);
        let started = Instant::now();
        assert!(prepare_path(&fifo_path, false).is_err());
        assert!(prepare_path(&fifo_path, true).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));

        let safe_history = root.join("safe.jsonl");
        let unsafe_lock = lock_path_for(&safe_history).unwrap();
        symlink(&victim, &unsafe_lock).unwrap();
        assert!(prepare_path(&safe_history, true).is_err());
        assert!(!safe_history.exists());
        assert_eq!(fs::read(&victim).unwrap(), b"victim\n");
        cleanup(&safe_history);
    }

    #[cfg(unix)]
    #[test]
    fn preflight_rejects_a_writable_parent_without_chmodding_it() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_root("preflight-writable-parent");
        let parent = root.join("shared");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        let path = parent.join("history.jsonl");

        assert!(prepare_path(&path, false).is_err());
        assert!(prepare_path(&path, true).is_err());
        assert!(!path.exists());
        assert_eq!(
            fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o777
        );
        cleanup(&path);
    }
}
