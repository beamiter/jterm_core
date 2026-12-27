//! Cancellable Unix master I/O and non-consuming child exit observation.

use crate::child_lifecycle::{observe_child_exit, ChildExitOutcome};
use crate::exit_status::ExitTail;
use std::cell::Cell;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadOutcome {
    Data(usize),
    WouldBlock,
    Eof,
    Hangup,
}

type FirstOutputCallbacks = Vec<Box<dyn FnOnce()>>;

/// A one-shot notification from the live PTY reader. Rendered diagnostics,
/// history replay and empty reads do not count as child output.
pub struct FirstPtyOutput(Cell<Option<FirstOutputCallbacks>>);

impl Default for FirstPtyOutput {
    fn default() -> Self {
        Self(Cell::new(Some(Vec::new())))
    }
}

impl FirstPtyOutput {
    pub fn connect(&self, callback: impl FnOnce() + 'static) {
        if let Some(mut callbacks) = self.0.take() {
            callbacks.push(Box::new(callback));
            self.0.set(Some(callbacks));
        } else {
            callback();
        }
    }

    pub fn observe(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            if let Some(callbacks) = self.0.take() {
                for callback in callbacks {
                    callback();
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn first_pty_output_ignores_empty_reads_and_settles_once() {
    use std::rc::Rc;

    let signal = FirstPtyOutput::default();
    let calls = Rc::new(Cell::new(0));
    let early = calls.clone();
    signal.connect(move || early.set(early.get() + 1));
    signal.observe(b"");
    assert_eq!(calls.get(), 0);
    signal.observe(b"banner");
    signal.observe(b"shell output");
    assert_eq!(calls.get(), 1);
    let late = calls.clone();
    signal.connect(move || late.set(late.get() + 1));
    assert_eq!(calls.get(), 2);
}

/// Read a nonblocking master without mistaking a temporarily closed slave
/// for the exit of the process that owns it.
pub fn read_master(fd: BorrowedFd<'_>, buffer: &mut [u8]) -> io::Result<ReadOutcome> {
    loop {
        // SAFETY: the descriptor and writable slice live through the syscall.
        let count = unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if count > 0 {
            return Ok(ReadOutcome::Data(count as usize));
        }
        if count == 0 {
            return Ok(ReadOutcome::Eof);
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Ok(ReadOutcome::WouldBlock),
            _ if error.raw_os_error() == Some(libc::EIO) => return Ok(ReadOutcome::Hangup),
            _ => return Err(error),
        }
    }
}

/// Closing the owned write end wakes the reader. CLOEXEC prevents subsequently
/// launched shells from keeping someone else's cancellation pipe alive.
pub fn shutdown_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: fds exposes storage for two descriptors.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let result = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful pipe creation transferred both descriptors.
    let pipe = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    for fd in [&pipe.0, &pipe.1] {
        // SAFETY: each descriptor is still owned by pipe.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(pipe)
}

pub(crate) fn move_above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    if fd.as_raw_fd() > libc::STDERR_FILENO {
        return Ok(fd);
    }
    // SAFETY: `fd` pins the source, and fcntl returns a new CLOEXEC descriptor.
    let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

pub(crate) fn cloexec_pipe_above_stdio() -> io::Result<(OwnedFd, OwnedFd)> {
    let (reader, writer) = shutdown_pipe()?;
    Ok((move_above_stdio(reader)?, move_above_stdio(writer)?))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReaderPoll {
    Shutdown,
    Data,
    Timeout,
}

const READY: i16 = libc::POLLIN | libc::POLLHUP | libc::POLLERR;

pub(crate) fn poll_reader(fd: RawFd, shutdown: RawFd, timeout: i32) -> io::Result<ReaderPoll> {
    let fds = poll_with(
        [fd, shutdown],
        libc::POLLIN,
        timeout,
        Instant::now,
        |fds, timeout| poll_kernel(fds, timeout),
    )?;
    Ok(fds.map_or(ReaderPoll::Timeout, |fds| reader_ready(&fds)))
}

/// Share the reader's EINTR deadline so the actor's writer rechecks
/// cancellation and its stall timeout even under repeated signals.
#[cfg(feature = "session-actor")]
pub(crate) fn poll_writable(fd: BorrowedFd<'_>, timeout: i32) -> io::Result<i16> {
    let fds = poll_with(
        [fd.as_raw_fd()],
        libc::POLLOUT,
        timeout,
        Instant::now,
        |fds, timeout| poll_kernel(fds, timeout),
    )?;
    Ok(fds.map_or(0, |fds| fds[0].revents))
}

fn poll_kernel(fds: &mut [libc::pollfd], timeout: i32) -> io::Result<i32> {
    // SAFETY: poll receives a live slice of initialized records.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
    if ready < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ready)
    }
}

fn poll_reader_and_child(
    fd: RawFd,
    shutdown: RawFd,
    exit_notification: Option<BorrowedFd<'_>>,
    timeout: i32,
) -> io::Result<(ReaderPoll, bool)> {
    let Some(exit_notification) = exit_notification else {
        return poll_reader(fd, shutdown, timeout).map(|reader| (reader, false));
    };
    let fds = poll_with(
        [fd, shutdown, exit_notification.as_raw_fd()],
        libc::POLLIN,
        timeout,
        Instant::now,
        |fds, timeout| poll_kernel(fds, timeout),
    )?;
    Ok(fds.map_or((ReaderPoll::Timeout, false), |fds| {
        let reader = reader_ready(&fds);
        let child_ready =
            reader != ReaderPoll::Shutdown && fds[2].revents & (READY | libc::POLLNVAL) != 0;
        (reader, child_ready)
    }))
}

// A nonzero remainder must still block for at least one poll tick.
fn poll_ms(wait: Duration) -> i32 {
    wait.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
}

fn poll_with<const N: usize>(
    descriptors: [RawFd; N],
    events: i16,
    timeout: i32,
    mut now: impl FnMut() -> Instant,
    mut poll: impl FnMut(&mut [libc::pollfd; N], i32) -> io::Result<i32>,
) -> io::Result<Option<[libc::pollfd; N]>> {
    let budget = (timeout >= 0).then(|| (now(), Duration::from_millis(timeout as u64)));
    let mut remaining = timeout;
    let mut fds = descriptors.map(|fd| libc::pollfd {
        fd,
        events,
        revents: 0,
    });
    loop {
        match poll(&mut fds, remaining) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(fds)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                if let Some((start, budget)) = budget {
                    let elapsed = now().duration_since(start);
                    if elapsed >= budget {
                        return Ok(None);
                    }
                    remaining = poll_ms(budget - elapsed);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

fn reader_ready(fds: &[libc::pollfd]) -> ReaderPoll {
    if fds[1].revents & (READY | libc::POLLNVAL) != 0 || fds[0].revents & libc::POLLNVAL != 0 {
        return ReaderPoll::Shutdown;
    }
    if fds[0].revents & READY != 0 {
        ReaderPoll::Data
    } else {
        ReaderPoll::Timeout
    }
}

#[derive(Debug)]
pub enum PtyReadEvent {
    Output {
        bytes: Vec<u8>,
        read_at: Instant,
    },
    Exit {
        outcome: ChildExitOutcome,
        tail: ExitTail,
    },
    Error(io::Error),
}

/// A reader may remain idle until shutdown. Allocate its reusable scratch
/// area only when the first normal read or exit drain needs it.
pub(crate) struct ReadScratch {
    bytes: Vec<u8>,
    size: usize,
}

impl ReadScratch {
    pub(crate) fn new(batch_bytes: usize) -> Self {
        Self {
            bytes: Vec::new(),
            size: batch_bytes.clamp(1, 64 * 1024),
        }
    }

    pub(crate) fn get(&mut self) -> &mut [u8] {
        if self.bytes.is_empty() {
            self.bytes = vec![0; self.size];
        }
        &mut self.bytes
    }
}

const BATCH_CAP: usize = 1024 * 1024;
pub(crate) const EXIT_TAIL_BYTES: usize = 1024 * 1024;
const PROBE_INTERVAL: Duration = Duration::from_millis(200);

/// Drain the PTY bytes already readable after the leader has exited. Read in
/// 32 KiB chunks for existing application-owned PTYs, including blocking masters.
/// None means cancellation or consumer loss. The caller still owns child reaping.
pub fn drain_ready_exit_tail(
    master: BorrowedFd<'_>,
    mut emit: impl FnMut(Vec<u8>) -> bool,
    cancelled: impl FnMut() -> bool,
) -> Option<ExitTail> {
    let mut buffer = [0; 32 * 1024];
    drain_exit_tail(
        &mut buffer,
        |buffer| match poll_reader(master.as_raw_fd(), -1, 0)? {
            ReaderPoll::Data => read_master(master, buffer),
            ReaderPoll::Timeout => Ok(ReadOutcome::WouldBlock),
            ReaderPoll::Shutdown => Err(io::Error::other("PTY master is unavailable")),
        },
        |bytes, _| emit(bytes.to_vec()),
        cancelled,
    )
}

pub(crate) fn drain_exit_tail<E: std::fmt::Display>(
    buffer: &mut [u8],
    mut read: impl FnMut(&mut [u8]) -> Result<ReadOutcome, E>,
    mut emit: impl FnMut(&[u8], Instant) -> bool,
    mut cancelled: impl FnMut() -> bool,
) -> Option<ExitTail> {
    let mut remaining = EXIT_TAIL_BYTES;
    while !cancelled() {
        if remaining == 0 {
            return Some(ExitTail::LimitReached);
        }
        let available = buffer.len().min(remaining);
        match read(&mut buffer[..available]) {
            Ok(ReadOutcome::Data(count)) if (1..=available).contains(&count) => {
                remaining -= count;
                if !emit(&buffer[..count], Instant::now()) {
                    return None;
                }
            }
            Ok(ReadOutcome::WouldBlock | ReadOutcome::Eof | ReadOutcome::Hangup) => {
                return Some(ExitTail::Complete);
            }
            Ok(ReadOutcome::Data(count)) => {
                log::warn!("Invalid PTY exit read length: {count} for a {available}-byte buffer");
                return Some(ExitTail::ReadFailed);
            }
            Err(error) => {
                log::warn!("Could not finish reading PTY exit output: {error}");
                return Some(ExitTail::ReadFailed);
            }
        }
    }
    None
}

fn observed_exit(child_pid: i32) -> Option<ChildExitOutcome> {
    match observe_child_exit(child_pid, true) {
        Ok(outcome) => outcome,
        Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {
            Some(ChildExitOutcome::Unavailable)
        }
        Err(error) => {
            log::warn!("could not observe PTY child exit: {error}");
            None
        }
    }
}

/// Run the ordered producer for a nonblocking master. Only the session owner
/// can reap the child. A bounded tail is published before the observed exit,
/// including when a descendant still holds the slave open. The consumer
/// returns false to cancel if delivery is no longer possible.
pub fn run(
    master: BorrowedFd<'_>,
    shutdown: BorrowedFd<'_>,
    child_pid: i32,
    send: impl FnMut(PtyReadEvent) -> bool,
) {
    run_observed(
        master,
        shutdown,
        ObservedChild {
            pid: child_pid,
            exit_notification: None,
        },
        ReadLimits::default(),
        || {},
        Vec::new,
        send,
    );
}

#[derive(Default)]
pub(crate) struct ReadLimits {
    pub hangup_timeout: Option<Duration>,
    pub batch_bytes: Option<usize>,
    pub reply_owner: Option<crate::reply_owner::SharedReplyAuthority>,
}

/// Readiness is borrowed; observing this child does not transfer reaping ownership.
pub(crate) struct ObservedChild<'a> {
    pub pid: i32,
    pub exit_notification: Option<BorrowedFd<'a>>,
}

pub(crate) struct Hangup {
    started: Instant,
    delay: Duration,
}

impl Hangup {
    pub(crate) fn next(previous: Option<Self>, had_output: bool) -> Self {
        // A reopened slave can write and close again between probes. Even
        // when one read batch ends in EIO, its bytes break the old hangup.
        if let Some(mut prior) = previous.filter(|_| !had_output) {
            prior.delay = (prior.delay * 2).min(Duration::from_millis(250));
            prior
        } else {
            Self {
                started: Instant::now(),
                delay: Duration::from_millis(50),
            }
        }
    }

    pub(crate) fn wait_ms(&self, now: Instant, limit: Option<Duration>) -> Option<i32> {
        let remaining = limit.map_or(self.delay, |limit| {
            limit.saturating_sub(now.duration_since(self.started))
        });
        (!remaining.is_zero()).then(|| poll_ms(self.delay.min(remaining)))
    }
}

pub(crate) fn run_observed(
    master: BorrowedFd<'_>,
    shutdown: BorrowedFd<'_>,
    child: ObservedChild<'_>,
    limits: ReadLimits,
    mut retire_input: impl FnMut(),
    mut take_output: impl FnMut() -> Vec<u8>,
    mut send: impl FnMut(PtyReadEvent) -> bool,
) {
    let ObservedChild {
        pid: child_pid,
        mut exit_notification,
    } = child;
    let reply_owner = limits.reply_owner;
    let batch_bytes = limits.batch_bytes.unwrap_or(BATCH_CAP).clamp(1, BATCH_CAP);
    let mut scratch = ReadScratch::new(batch_bytes);
    let mut probe_at = Instant::now();
    let mut child_ready = false;
    let mut hangup: Option<Hangup> = None;
    loop {
        if child_ready
            || hangup.is_some()
            || (exit_notification.is_none() && Instant::now() >= probe_at)
        {
            match poll_reader(-1, shutdown.as_raw_fd(), 0) {
                Ok(ReaderPoll::Shutdown) => return,
                Ok(_) => {}
                Err(error) => {
                    send(PtyReadEvent::Error(error));
                    return;
                }
            }
            if let Some(exit) = observed_exit(child_pid) {
                retire_input();
                let tail = drain_exit_tail(
                    scratch.get(),
                    |buffer| {
                        crate::reply_owner::observed_read(
                            master,
                            reply_owner.as_ref(),
                            || read_master(master, buffer),
                            |outcome| *outcome,
                        )
                    },
                    |bytes, read_at| {
                        send(PtyReadEvent::Output {
                            bytes: bytes.to_vec(),
                            read_at,
                        })
                    },
                    || {
                        matches!(
                            poll_reader(-1, shutdown.as_raw_fd(), 0),
                            Ok(ReaderPoll::Shutdown)
                        )
                    },
                );
                if let Some(tail) = tail {
                    send(PtyReadEvent::Exit {
                        outcome: exit,
                        tail,
                    });
                }
                return;
            }
            if child_ready {
                // A ready pidfd should have an exit status. Use the periodic
                // probe if waitid could not confirm it, avoiding a ready loop.
                exit_notification = None;
                child_ready = false;
            }
            probe_at = Instant::now() + PROBE_INTERVAL;
        }

        let (fd, timeout) = if let Some(retry) = &hangup {
            let Some(delay) = retry.wait_ms(Instant::now(), limits.hangup_timeout) else {
                send(PtyReadEvent::Error(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "PTY hung up while its child was still running",
                )));
                return;
            };
            // A hung-up master remains readable. Exclude it until the next
            // retry while keeping both cancellation and leader exit active.
            (-1, delay)
        } else {
            (
                master.as_raw_fd(),
                if exit_notification.is_some() {
                    -1
                } else {
                    // Output just before a fallback probe must not postpone
                    // observing the leader by another full interval.
                    poll_ms(probe_at.saturating_duration_since(Instant::now()))
                },
            )
        };
        match poll_reader_and_child(fd, shutdown.as_raw_fd(), exit_notification, timeout) {
            Ok((ReaderPoll::Shutdown, _)) => return,
            Ok((_, true)) => {
                child_ready = true;
                continue;
            }
            Ok((ReaderPoll::Timeout, false)) if hangup.is_none() => continue,
            Ok(_) => {}
            Err(error) => {
                send(PtyReadEvent::Error(error));
                return;
            }
        }

        match publish_ready(
            master,
            scratch.get(),
            batch_bytes,
            &mut take_output,
            &mut send,
            reply_owner.as_ref(),
        ) {
            Some(BatchEnd::Hangup { had_output }) => {
                hangup = Some(Hangup::next(hangup, had_output))
            }
            Some(BatchEnd::Open) => hangup = None,
            None => return,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum BatchEnd {
    Open,
    Hangup { had_output: bool },
}

/// None means the consumer disconnected or the stream failed.
fn publish_ready(
    master: BorrowedFd<'_>,
    buffer: &mut [u8],
    batch_bytes: usize,
    take_output: &mut impl FnMut() -> Vec<u8>,
    send: &mut impl FnMut(PtyReadEvent) -> bool,
    reply_owner: Option<&crate::reply_owner::SharedReplyAuthority>,
) -> Option<BatchEnd> {
    let mut bytes = Vec::new();
    let mut read_at = None;
    let mut hangup = false;
    let mut error = None;
    while bytes.len() < batch_bytes {
        let available = buffer.len().min(batch_bytes - bytes.len());
        match crate::reply_owner::observed_read(
            master,
            reply_owner,
            || read_master(master, &mut buffer[..available]),
            |outcome| *outcome,
        ) {
            Ok(ReadOutcome::Data(count)) => {
                if read_at.is_none() {
                    read_at = Some(Instant::now());
                    bytes = take_output();
                    debug_assert!(bytes.is_empty());
                }
                // A short read can leave a few bytes to fill the batch.
                // Cap the last growth instead of doubling a nearly full
                // buffer that may then stay in the recycle queue.
                if bytes.capacity() > batch_bytes / 2 && bytes.len() + count > bytes.capacity() {
                    bytes.reserve_exact(batch_bytes - bytes.len());
                }
                bytes.extend_from_slice(&buffer[..count]);
            }
            Ok(ReadOutcome::WouldBlock) => break,
            Ok(ReadOutcome::Eof | ReadOutcome::Hangup) => {
                hangup = true;
                break;
            }
            Err(cause) => {
                error = Some(cause);
                break;
            }
        }
    }
    if let Some(read_at) = read_at {
        if !send(PtyReadEvent::Output { bytes, read_at }) {
            return None;
        }
    }
    if let Some(error) = error {
        send(PtyReadEvent::Error(error));
        return None;
    }
    Some(if hangup {
        BatchEnd::Hangup {
            had_output: read_at.is_some(),
        }
    } else {
        BatchEnd::Open
    })
}

#[cfg(test)]
mod reader_poll_tests {
    use super::*;
    use std::cell::Cell;
    use std::io::Write;
    use std::os::fd::AsFd;

    #[test]
    fn read_scratch_stays_unallocated_until_needed_and_obeys_batch_limits() {
        for (budget, size) in [(1, 1), (4096, 4096), (BATCH_CAP, 65536)] {
            let mut scratch = ReadScratch::new(budget);
            assert_eq!(scratch.bytes.capacity(), 0);
            let first = scratch.get();
            assert_eq!(first.len(), size);
            let address = first.as_ptr();
            assert_eq!(scratch.get().as_ptr(), address);
        }
    }

    #[test]
    fn ready_batches_reuse_checked_out_storage_and_skip_empty_reads() {
        let (read, write) = shutdown_pipe().unwrap();
        // SAFETY: read owns the pipe descriptor throughout this test.
        let flags = unsafe { libc::fcntl(read.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let mut writer = std::fs::File::from(write);
        writer.write_all(b"abcdefgh").unwrap();
        let mut original = vec![b'X'; 64];
        let address = original.as_ptr();
        let capacity = original.capacity();
        original.clear();
        let available = std::cell::RefCell::new(Some(original));
        let checkouts = Cell::new(0);
        let mut checkout = || {
            checkouts.set(checkouts.get() + 1);
            available.borrow_mut().take().unwrap()
        };
        let started = Instant::now();
        let mut received = Vec::new();
        let mut receive = |event| {
            let PtyReadEvent::Output { mut bytes, read_at } = event else {
                panic!("unexpected event while pipe writer remains open");
            };
            assert_eq!(bytes.as_ptr(), address);
            assert_eq!(bytes.capacity(), capacity);
            assert!(read_at >= started && read_at <= Instant::now());
            received.push(bytes.clone());
            bytes.clear();
            assert!(available.borrow_mut().replace(bytes).is_none());
            true
        };
        let mut scratch = [0; 2];
        assert_eq!(
            publish_ready(
                read.as_fd(),
                &mut scratch,
                5,
                &mut checkout,
                &mut receive,
                None
            ),
            Some(BatchEnd::Open)
        );
        assert_eq!(checkouts.get(), 1);
        assert_eq!(
            publish_ready(
                read.as_fd(),
                &mut scratch,
                5,
                &mut checkout,
                &mut receive,
                None
            ),
            Some(BatchEnd::Open)
        );
        assert_eq!(checkouts.get(), 2);
        assert_eq!(
            publish_ready(
                read.as_fd(),
                &mut scratch,
                5,
                &mut checkout,
                &mut receive,
                None
            ),
            Some(BatchEnd::Open)
        );
        assert_eq!(checkouts.get(), 2, "empty reads must not acquire storage");
        assert_eq!(received, [b"abcde".to_vec(), b"fgh".to_vec()]);
    }

    #[test]
    fn short_reads_do_not_grow_output_past_the_batch_limit() {
        let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let payload: Vec<u8> = (0..=255).collect();
        writer.write_all(&payload).unwrap();
        // The fifth read needs just four more bytes. Recycled storage that
        // needs to grow partway through the batch must also respect the cap.
        for (index, initial_capacity) in [0, 80].into_iter().enumerate() {
            let mut output = None;
            assert_eq!(
                publish_ready(
                    reader.as_fd(),
                    &mut [0; 31],
                    128,
                    &mut || Vec::with_capacity(initial_capacity),
                    &mut |event| {
                        let PtyReadEvent::Output { bytes, .. } = event else {
                            panic!("expected reader output");
                        };
                        output = Some(bytes);
                        true
                    },
                    None,
                ),
                Some(BatchEnd::Open)
            );
            let bytes = output.unwrap();
            assert_eq!(bytes, payload[index * 128..][..128]);
            assert_eq!(bytes.capacity(), 128);
        }
    }

    #[test]
    fn blocking_exit_tail_drains_only_bytes_already_ready() {
        let (read, write) = shutdown_pipe().unwrap();
        let mut write = std::fs::File::from(write);
        write.write_all(b"exit tail").unwrap();
        let mut captured = Vec::new();
        let result = drain_ready_exit_tail(
            read.as_fd(),
            |chunk| {
                captured.extend(chunk);
                true
            },
            || false,
        );
        assert_eq!(result, Some(ExitTail::Complete));
        assert_eq!(captured, b"exit tail");
        drop(write);
    }

    fn interrupted() -> std::io::Result<i32> {
        Err(std::io::Error::from_raw_os_error(libc::EINTR))
    }

    #[test]
    fn hangup_backoff_obeys_the_remaining_timeout_and_resets_on_output() {
        let mut retry = Hangup::next(None, false);
        let start = retry.started;
        for delay in [50, 100, 200, 250, 250] {
            assert_eq!(retry.started, start);
            assert_eq!(retry.wait_ms(start, None), Some(delay));
            retry = Hangup::next(Some(retry), false);
        }
        let at = |ms| start + Duration::from_millis(ms);
        let limit = Some(Duration::from_millis(500));
        assert_eq!(retry.wait_ms(at(301), limit), Some(199));
        assert_eq!(
            retry.wait_ms(at(500) - Duration::from_nanos(1), limit),
            Some(1)
        );
        assert_eq!(retry.wait_ms(at(500), limit), None);
        assert_eq!(retry.wait_ms(at(501), limit), None);
        let retry = Hangup::next(Some(retry), true);
        assert_eq!(retry.wait_ms(retry.started, limit), Some(50));
        assert_eq!(retry.wait_ms(retry.started, Some(Duration::ZERO)), None);
    }

    #[test]
    fn reader_poll_100_interruptions_share_one_50ms_budget() {
        let start = Instant::now();
        let ticks = Cell::new(0);
        let mut waits = Vec::new();
        let result = poll_with(
            [-1, -1],
            libc::POLLIN,
            50,
            || start + Duration::from_micros(ticks.get() * 500),
            |_, ms| {
                waits.push(ms);
                ticks.set(ticks.get() + 1);
                assert!(ticks.get() <= 100, "EINTR reset the original budget");
                interrupted()
            },
        )
        .unwrap();
        assert!(result.is_none());
        assert_eq!(waits.len(), 100);
        assert_eq!(&waits[..4], &[50, 50, 49, 49]);
        assert_eq!(waits.last(), Some(&1));
        assert!(waits.iter().all(|&ms| ms > 0));
    }

    #[cfg(feature = "session-actor")]
    #[test]
    fn writer_poll_cannot_restart_a_deadline_after_interruptions() {
        let start = Instant::now();
        let elapsed = Cell::new(0);
        let mut waits = Vec::new();
        let result = poll_with(
            [42],
            libc::POLLOUT,
            50,
            || start + Duration::from_millis(elapsed.get()),
            |fds, ms| {
                assert_eq!(fds[0].events, libc::POLLOUT);
                waits.push(ms);
                elapsed.set(elapsed.get() + 17);
                assert!(waits.len() <= 3);
                interrupted()
            },
        )
        .unwrap();
        assert!(result.is_none());
        assert_eq!(waits, [50, 33, 16]);
    }

    #[cfg(feature = "session-actor")]
    #[test]
    fn writer_poll_reports_writability_and_backpressure() {
        use std::{io::Write, os::unix::net::UnixStream};
        let (_peer, mut writer) = UnixStream::pair().unwrap();
        writer.set_nonblocking(true).unwrap();
        assert_ne!(poll_writable(writer.as_fd(), 0).unwrap() & libc::POLLOUT, 0);
        let block = [0; 8192];
        loop {
            match writer.write(&block) {
                Ok(0) => panic!("socket stopped accepting data without WouldBlock"),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("{error}"),
            }
        }
        assert_eq!(poll_writable(writer.as_fd(), 0).unwrap(), 0);
    }

    #[test]
    fn reader_poll_zero_still_polls_once_and_does_not_spin_on_eintr() {
        let mut calls = 0;
        let result = poll_with([-1, -1], libc::POLLIN, 0, Instant::now, |_, ms| {
            calls += 1;
            assert_eq!(calls, 1);
            assert_eq!(ms, 0);
            interrupted()
        })
        .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn reader_poll_negative_waits_retry_without_reading_clock() {
        for timeout in [-1, -17, i32::MIN] {
            let mut calls = 0;
            let result = poll_with(
                [-1, -1],
                libc::POLLIN,
                timeout,
                || panic!("infinite wait must not read the clock"),
                |fds, ms| {
                    assert_eq!(ms, timeout);
                    calls += 1;
                    if calls <= 100 {
                        interrupted()
                    } else {
                        fds[1].revents = libc::POLLHUP;
                        Ok(1)
                    }
                },
            )
            .unwrap();
            assert_eq!(reader_ready(&result.unwrap()), ReaderPoll::Shutdown);
            assert_eq!(calls, 101);
        }
    }

    #[test]
    fn reader_poll_rounds_positive_remainder_up_and_preserves_ready_result() {
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let mut waits = Vec::new();
        let result = poll_with(
            [-1, -1],
            libc::POLLIN,
            50,
            || start + elapsed.get(),
            |fds, ms| {
                waits.push(ms);
                if waits.len() == 1 {
                    elapsed.set(Duration::from_micros(49_999));
                    interrupted()
                } else {
                    assert_eq!(waits.len(), 2);
                    elapsed.set(Duration::from_secs(1));
                    fds[0].revents = libc::POLLIN;
                    fds[1].revents = libc::POLLHUP;
                    Ok(2)
                }
            },
        )
        .unwrap();
        assert_eq!(waits, [50, 1]);
        assert_eq!(reader_ready(&result.unwrap()), ReaderPoll::Shutdown);
    }

    #[test]
    fn reader_poll_non_eintr_errors_are_not_timeout_or_eof() {
        let error = match poll_with([-1, -1], libc::POLLIN, 50, Instant::now, |_, _| {
            Err(std::io::Error::from_raw_os_error(libc::EINVAL))
        }) {
            Err(error) => error,
            Ok(_) => panic!("poll failure must propagate"),
        };
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    }

    fn pipe() -> (OwnedFd, OwnedFd) {
        shutdown_pipe().unwrap()
    }

    fn write_byte(fd: &OwnedFd) {
        let byte = b'x';
        // SAFETY: fd is live and the byte is valid for this write.
        assert_eq!(
            unsafe { libc::write(fd.as_raw_fd(), (&byte as *const u8).cast(), 1) },
            1
        );
    }

    #[test]
    fn reader_poll_kernel_idle_blocks_and_timeout_does_not_consume_data() {
        let (data, writer) = pipe();
        let (shutdown, _keep_open) = pipe();
        let start = Instant::now();
        assert!(matches!(
            poll_reader(data.as_raw_fd(), shutdown.as_raw_fd(), 50).unwrap(),
            ReaderPoll::Timeout
        ));
        assert!(
            start.elapsed() >= Duration::from_millis(40),
            "idle poll must block"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "idle wait exceeded budget tolerance"
        );
        write_byte(&writer);
        assert!(matches!(
            poll_reader(data.as_raw_fd(), shutdown.as_raw_fd(), 0).unwrap(),
            ReaderPoll::Data
        ));
        let mut byte = 0u8;
        assert_eq!(
            unsafe { libc::read(data.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
            1
        );
        assert_eq!(byte, b'x');
        drop(writer);
        // A concurrent PTY launch can briefly inherit the writer before exec.
        assert!(
            matches!(
                poll_reader(data.as_raw_fd(), shutdown.as_raw_fd(), 1000).unwrap(),
                ReaderPoll::Data
            ),
            "HUP remains readable EOF, not timeout/shutdown"
        );
        assert_eq!(
            unsafe { libc::read(data.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
            0
        );
    }

    #[test]
    fn reader_poll_kernel_finite_and_infinite_waits_are_cancellable() {
        for timeout in [5000, -1] {
            let (data, _writer) = pipe();
            let (shutdown, close_to_cancel) = pipe();
            let (child, _still_running) = pipe();
            std::thread::scope(|scope| {
                let cancel = scope.spawn(move || {
                    std::thread::sleep(Duration::from_millis(20));
                    drop(close_to_cancel);
                });
                let start = Instant::now();
                assert_eq!(
                    poll_reader_and_child(
                        data.as_raw_fd(),
                        shutdown.as_raw_fd(),
                        Some(child.as_fd()),
                        timeout,
                    )
                    .unwrap(),
                    (ReaderPoll::Shutdown, false)
                );
                assert!(start.elapsed() < Duration::from_secs(2));
                cancel.join().unwrap();
            });
        }
    }

    #[test]
    fn reader_poll_kernel_shutdown_wins_simultaneous_readiness() {
        let (data, writer) = pipe();
        let (shutdown, cancel) = pipe();
        let (child, signal) = pipe();
        write_byte(&writer);
        write_byte(&signal);
        write_byte(&cancel);
        assert!(matches!(
            poll_reader(data.as_raw_fd(), shutdown.as_raw_fd(), 0).unwrap(),
            ReaderPoll::Shutdown
        ));
        assert_eq!(
            poll_reader_and_child(
                data.as_raw_fd(),
                shutdown.as_raw_fd(),
                Some(child.as_fd()),
                0
            )
            .unwrap(),
            (ReaderPoll::Shutdown, false)
        );
        drop(cancel);
        assert!(matches!(
            poll_reader(data.as_raw_fd(), shutdown.as_raw_fd(), 0).unwrap(),
            ReaderPoll::Shutdown
        ));
    }

    #[cfg(all(target_os = "linux", feature = "linux-pty"))]
    #[test]
    fn pidfd_delivers_the_exit_tail_while_the_stream_is_still_open() {
        use crate::child_lifecycle::{ChildLifecycle, ReapOwner};
        use std::{process::Command, sync::mpsc};

        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 37"])
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let lifecycle = ChildLifecycle::new(pid, ReapOwner::Foreign).unwrap();
        let Some(exit_notification) = lifecycle.exit_notification() else {
            child.wait().unwrap();
            return;
        };
        let (master, keep_open) = pipe();
        let (shutdown, cancel) = pipe();
        let (send, events) = mpsc::channel();
        // The retained writer prevents EOF/HUP after the leader exits.
        // SAFETY: the test owns the pipe master and changes only its file status.
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        assert_eq!(
            poll_reader_and_child(
                master.as_raw_fd(),
                shutdown.as_raw_fd(),
                Some(exit_notification),
                1_000,
            )
            .unwrap(),
            (ReaderPoll::Timeout, true)
        );
        write_byte(&keep_open);
        let (first, second) = std::thread::scope(|scope| {
            scope.spawn(move || {
                let retired = Cell::new(false);
                run_observed(
                    master.as_fd(),
                    shutdown.as_fd(),
                    ObservedChild {
                        pid,
                        exit_notification: Some(exit_notification),
                    },
                    ReadLimits::default(),
                    || assert!(!retired.replace(true)),
                    Vec::new,
                    |event| {
                        assert!(retired.get(), "exit must retire input before the tail");
                        send.send(event).is_ok()
                    },
                );
            });
            let first = events.recv_timeout(Duration::from_secs(2));
            let second = events.recv_timeout(Duration::from_secs(2));
            drop(cancel);
            (first, second)
        });
        assert!(matches!(first.unwrap(), PtyReadEvent::Output { bytes, .. } if bytes == b"x"));
        assert!(matches!(
            second.unwrap(),
            PtyReadEvent::Exit {
                outcome: ChildExitOutcome::Exited(37),
                tail: ExitTail::Complete
            }
        ));
        assert_eq!(child.wait().unwrap().code(), Some(37));
    }

    #[test]
    fn reader_poll_kernel_invalid_fd_is_shutdown() {
        let (shutdown, _writer) = pipe();
        // F_DUPFD cannot allocate at RLIMIT_NOFILE; using the limit itself
        // is an invalid positive fd without racing descriptor reuse.
        let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) },
            0
        );
        let limit = unsafe { limit.assume_init() }.rlim_cur;
        let invalid = i32::try_from(limit).unwrap_or(i32::MAX);
        assert!(matches!(
            poll_reader(invalid, shutdown.as_raw_fd(), 0).unwrap(),
            ReaderPoll::Shutdown
        ));
    }

    fn real_pty() -> (OwnedFd, OwnedFd) {
        let (mut master, mut slave) = (-1, -1);
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                )
            },
            0
        );
        // SAFETY: successful openpty transfers ownership of these descriptors.
        let (master, slave) =
            unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        // Avoid retaining the slave across unrelated concurrent execs,
        // which would postpone the hangup this test is about to observe.
        for fd in [&master, &slave] {
            let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0);
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) },
                0
            );
        }
        (master, slave)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn output_between_slave_hangups_restarts_the_timeout() {
        use std::process::{Command, Stdio};

        let (master, slave) = real_pty();
        let (shutdown, _keep_open) = pipe();
        let mut name = [0 as libc::c_char; 128];
        // SAFETY: the owned master stays live and name is writable for its full length.
        assert_eq!(
            unsafe { libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len()) },
            0
        );
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        write_byte(&slave);
        drop(slave);

        // Keep a real child alive until the last hangup has timed out.
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut received = Vec::new();
        let mut failure = None;
        run_observed(
            master.as_fd(),
            shutdown.as_fd(),
            ObservedChild {
                pid: child.id() as i32,
                exit_notification: None,
            },
            ReadLimits {
                hangup_timeout: Some(Duration::from_millis(50)),
                ..ReadLimits::default()
            },
            || unreachable!(),
            Vec::new,
            |event| {
                match event {
                    PtyReadEvent::Output { bytes, .. } => {
                        received.extend(bytes);
                        if received.len() < 4 {
                            // Reopen, write, and close before the next probe. The
                            // reader will see data followed by EIO in one batch.
                            let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
                            // SAFETY: ptsname_r filled name with a terminated path.
                            let fd = unsafe { libc::open(name.as_ptr(), flags) };
                            assert!(fd >= 0);
                            // SAFETY: successful open transferred this descriptor.
                            write_byte(&unsafe { OwnedFd::from_raw_fd(fd) });
                        }
                    }
                    PtyReadEvent::Error(error) => failure = Some(error.kind()),
                    PtyReadEvent::Exit { .. } => unreachable!(),
                }
                true
            },
        );
        assert!(child.wait().unwrap().success());
        assert_eq!(received, b"xxxx");
        assert_eq!(failure, Some(io::ErrorKind::TimedOut));
    }

    #[test]
    fn reader_poll_kernel_real_pty_data_and_hangup_remain_data() {
        let (master, slave) = real_pty();
        let (shutdown, _keep_open) = pipe();
        write_byte(&slave);
        assert!(matches!(
            poll_reader(master.as_raw_fd(), shutdown.as_raw_fd(), 1000).unwrap(),
            ReaderPoll::Data
        ));
        let mut byte = 0u8;
        assert_eq!(
            unsafe { libc::read(master.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
            1
        );
        assert_eq!(byte, b'x');
        drop(slave);
        assert!(matches!(
            poll_reader(master.as_raw_fd(), shutdown.as_raw_fd(), 1000).unwrap(),
            ReaderPoll::Data
        ));
    }
}
