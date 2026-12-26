//! Bounded, separately captured output from a supervised piped process.

use crate::supervised::SupervisedChild;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const POLL_DELAY: Duration = Duration::from_millis(10);
const READ_SIZE: usize = 8 * 1024;
const READS_PER_TICK: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutcome {
    Running,
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
    Stopped {
        code: Option<i32>,
        signal: Option<i32>,
    },
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub revision: u64,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
    pub outcome: JobOutcome,
}

struct JobState {
    snapshot: Mutex<JobSnapshot>,
    // Taking the sender records cancellation. Shutting it down wakes poll
    // even if another process inherited a duplicate between fork and exec.
    stop: Mutex<Option<UnixStream>>,
    output_limit: usize,
}

impl JobState {
    fn new(output_limit: usize, stop: UnixStream) -> Self {
        Self {
            snapshot: Mutex::new(JobSnapshot {
                revision: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
                truncated: false,
                outcome: JobOutcome::Running,
            }),
            stop: Mutex::new(Some(stop)),
            output_limit,
        }
    }
}

/// Owns one non-interactive process group and its bounded output. Dropping the
/// handle stops and joins the worker, including on application shutdown.
pub struct JobHandle {
    state: Arc<JobState>,
    worker: Option<JoinHandle<()>>,
}

impl JobHandle {
    pub fn start(mut command: Command, input: Vec<u8>, output_limit: usize) -> io::Result<Self> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = SupervisedChild::spawn(&mut command)?;
        let stdin = child
            .take_stdin()
            .ok_or_else(|| io::Error::other("missing stdin"))?;
        let stdout = child
            .take_stdout()
            .ok_or_else(|| io::Error::other("missing stdout"))?;
        let stderr = child
            .take_stderr()
            .ok_or_else(|| io::Error::other("missing stderr"))?;
        nonblocking(&stdin)?;
        nonblocking(&stdout)?;
        nonblocking(&stderr)?;
        let (cancel, stop) = UnixStream::pair()?;
        let cancel = crate::pty_reader::move_above_stdio(cancel.into())?;
        let stop = crate::pty_reader::move_above_stdio(stop.into())?.into();
        let state = Arc::new(JobState::new(output_limit, stop));
        let shared = state.clone();
        let worker = thread::Builder::new()
            .name("jterm-pipe-job".into())
            .spawn(move || {
                let outcome = run_job(&mut child, stdin, stdout, stderr, cancel, &input, &shared)
                    .unwrap_or_else(|error| JobOutcome::Failed(error.to_string()));
                // Complete cleanup before publishing the terminal receipt, also
                // on read/probe failure. Later runs can now safely use the slot.
                drop(child);
                shared.stop.lock().unwrap().take();
                let mut snapshot = shared.snapshot.lock().unwrap();
                snapshot.outcome = outcome;
                snapshot.revision += 1;
            })?;
        Ok(Self {
            state,
            worker: Some(worker),
        })
    }

    pub fn snapshot(&self) -> JobSnapshot {
        self.state.snapshot.lock().unwrap().clone()
    }

    pub fn snapshot_if_newer(&self, revision: u64) -> Option<JobSnapshot> {
        let snapshot = self.state.snapshot.lock().unwrap();
        (snapshot.revision > revision).then(|| snapshot.clone())
    }

    pub fn is_running(&self) -> bool {
        self.state.snapshot.lock().unwrap().outcome == JobOutcome::Running
    }

    pub fn stop(&self) {
        if let Some(sender) = self.state.stop.lock().unwrap().take() {
            // Closing our own descriptor alone need not deliver EOF. The
            // peer may already be gone if the worker has just finished.
            let _ = sender.shutdown(Shutdown::Write);
        }
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    let fd = fd.as_fd().as_raw_fd();
    // SAFETY: the borrowed descriptor remains live, and these requests only
    // read or update its file status flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// The pipes are nonblocking. Readiness schedules another bounded round of
// both streams, input and child observation; it never consumes child status.
fn wait_for_activity(
    stdin: Option<BorrowedFd<'_>>,
    stdout: Option<BorrowedFd<'_>>,
    stderr: Option<BorrowedFd<'_>>,
    cancel: BorrowedFd<'_>,
    exit: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let interest = |fd: Option<BorrowedFd<'_>>, events| libc::pollfd {
        fd: fd.map_or(-1, |fd| fd.as_raw_fd()),
        events,
        revents: 0,
    };
    let mut fds = [
        interest(stdin, libc::POLLOUT),
        interest(stdout, libc::POLLIN),
        interest(stderr, libc::POLLIN),
        interest(Some(cancel), libc::POLLIN),
        interest(exit, libc::POLLIN),
    ];
    // Without an exit descriptor a descendant retaining a pipe must not
    // delay the root status check beyond the existing probe interval.
    let timeout = if exit.is_some() {
        -1
    } else {
        POLL_DELAY.as_millis() as i32
    };
    // SAFETY: all enabled descriptors are borrowed through this call.
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

fn run_job(
    child: &mut SupervisedChild,
    stdin: ChildStdin,
    mut stdout: ChildStdout,
    mut stderr: ChildStderr,
    cancel: OwnedFd,
    mut input: &[u8],
    state: &JobState,
) -> io::Result<JobOutcome> {
    // This is an owned pipe. Dropping it after the final write gives the
    // interpreter a real EOF with ordinary non-interactive stdin semantics.
    let mut stdin = (!input.is_empty()).then_some(stdin);
    let exit = child.root_exit_notification();
    let mut stdout_eof = false;
    let mut stderr_eof = false;
    loop {
        drain(&mut stdout, &mut stdout_eof, false, state)?;
        drain(&mut stderr, &mut stderr_eof, true, state)?;
        let exited = child.root_has_exited()?;
        if exited || state.stop.lock().unwrap().is_none() {
            let status = child.reap_after_group_kill()?;
            // The root has been reaped. Drain buffered output through the
            // first pending read or until the shared budget is exceeded.
            // An escaped writer that kept a pipe open cannot keep us here.
            loop {
                let more_stdout = drain(&mut stdout, &mut stdout_eof, false, state)?;
                let more_stderr = drain(&mut stderr, &mut stderr_eof, true, state)?;
                if (!more_stdout && !more_stderr) || state.snapshot.lock().unwrap().truncated {
                    break;
                }
            }
            return Ok(outcome(status, !exited));
        }
        if let Some(pipe) = &mut stdin {
            match pipe.write(input) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    input = &input[count..];
                    if input.is_empty() {
                        stdin.take();
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                    stdin.take();
                }
                Err(error) if is_pending(&error) => {}
                Err(error) => return Err(error),
            }
        }
        wait_for_activity(
            stdin.as_ref().map(AsFd::as_fd),
            (!stdout_eof).then(|| stdout.as_fd()),
            (!stderr_eof).then(|| stderr.as_fd()),
            cancel.as_fd(),
            exit.as_ref().map(AsFd::as_fd),
        )?;
    }
}

fn is_pending(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn drain(pipe: &mut impl Read, eof: &mut bool, stderr: bool, state: &JobState) -> io::Result<bool> {
    if *eof {
        return Ok(false);
    }
    let mut buffer = [0; READ_SIZE];
    for _ in 0..READS_PER_TICK {
        let bytes = match pipe.read(&mut buffer) {
            Ok(0) => {
                *eof = true;
                return Ok(false);
            }
            Ok(count) => &buffer[..count],
            // In the post-reap drain there may be no later tick. An
            // interrupted read says nothing about whether bytes remain.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut snapshot = state.snapshot.lock().unwrap();
        let remaining = state.output_limit - snapshot.stdout.len() - snapshot.stderr.len();
        let retained = bytes.len().min(remaining);
        if retained > 0 {
            let stream = if stderr {
                &mut snapshot.stderr
            } else {
                &mut snapshot.stdout
            };
            stream.extend_from_slice(&bytes[..retained]);
        }
        if retained > 0 || (!snapshot.truncated && retained < bytes.len()) {
            snapshot.revision += 1;
        }
        snapshot.truncated |= retained < bytes.len();
    }
    Ok(true)
}

fn outcome(status: ExitStatus, stopped: bool) -> JobOutcome {
    let (code, signal) = (status.code(), status.signal());
    if stopped {
        JobOutcome::Stopped { code, signal }
    } else {
        JobOutcome::Exited { code, signal }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn wait_for(job: &JobHandle, predicate: impl Fn(&JobSnapshot) -> bool) -> JobSnapshot {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = job.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < until, "last receipt: {snapshot:?}");
            thread::sleep(POLL_DELAY);
        }
    }

    #[test]
    fn an_interrupted_exit_read_does_not_end_the_drain() {
        struct InterruptedOnce(bool);
        impl Read for InterruptedOnce {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if std::mem::take(&mut self.0) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(0)
            }
        }

        let (_cancel, stop) = UnixStream::pair().unwrap();
        let state = JobState::new(32, stop);
        let mut pipe = InterruptedOnce(true).chain(&b"last bytes"[..]);
        let mut eof = false;
        assert!(!drain(&mut pipe, &mut eof, false, &state).unwrap());
        assert_eq!(state.snapshot.lock().unwrap().stdout, b"last bytes");
        assert!(eof);
    }

    #[test]
    fn stop_wakes_the_reader_with_an_inherited_sender_still_open() {
        let (mut cancel, stop) = UnixStream::pair().unwrap();
        // DUP shares the socket exactly as fork does, without timing a child.
        let inherited = stop.try_clone().unwrap();
        let job = JobHandle {
            state: Arc::new(JobState::new(0, stop)),
            worker: None,
        };
        cancel.set_nonblocking(true).unwrap();
        job.stop();
        job.stop();
        assert_eq!(cancel.read(&mut [0; 1]).unwrap(), 0);
        drop(inherited);
    }

    #[test]
    fn full_pipes_do_not_deadlock_input_or_delay_eof() {
        let input: Vec<_> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
        let mut command = Command::new("/bin/sh");
        // Fill stderr before consuming any input. Waiting on stdin alone
        // would deadlock. The final marker also depends on receiving EOF.
        command.args([
            "-c",
            "head -c 131072 /dev/zero >&2; cat; printf done >&2; exit 23",
        ]);
        let job = JobHandle::start(command, input.clone(), input.len() + 131072 + 4).unwrap();
        let result = wait_for(&job, |snapshot| snapshot.outcome != JobOutcome::Running);
        assert_eq!(result.stdout, input);
        assert_eq!(result.stderr.len(), 131072 + 4);
        assert!(result.stderr[..131072].iter().all(|&byte| byte == 0));
        assert_eq!(&result.stderr[131072..], b"done");
        assert!(!result.truncated);
        assert_eq!(
            result.outcome,
            JobOutcome::Exited {
                code: Some(23),
                signal: None
            }
        );
    }

    #[test]
    fn root_exit_wakes_reader_even_when_descendants_hold_both_pipes() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 15 & printf ready; sleep 0.05; exit 27"]);
        let job = JobHandle::start(command, Vec::new(), 64).unwrap();
        let result = wait_for(&job, |snapshot| snapshot.outcome != JobOutcome::Running);
        assert_eq!(result.stdout, b"ready");
        assert_eq!(
            result.outcome,
            JobOutcome::Exited {
                code: Some(27),
                signal: None
            }
        );
        assert!(job.state.stop.lock().unwrap().is_none());
    }

    #[test]
    fn separates_streams_preserves_exit_and_closes_stdin() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "read -r line; printf '%s' \"$line\"; cat >/dev/null; printf 'err' >&2; exit 17",
        ]);
        let job = JobHandle::start(command, b"out\n".to_vec(), 1024).unwrap();
        let result = wait_for(&job, |snapshot| snapshot.outcome != JobOutcome::Running);
        assert_eq!(result.stdout, b"out");
        assert_eq!(result.stderr, b"err");
        assert_eq!(
            result.outcome,
            JobOutcome::Exited {
                code: Some(17),
                signal: None
            }
        );
        assert!(job.snapshot_if_newer(result.revision).is_none());
    }

    #[test]
    fn stop_preserves_partial_output_and_cancels_group() {
        let output_dir =
            std::env::temp_dir().join(format!("jterm-pipe-job-{}", std::process::id()));
        std::fs::create_dir(&output_dir).unwrap();
        let mut command = Command::new("/bin/sh");
        command.current_dir(&output_dir).args([
            "-c",
            "(sleep 1; touch escaped) & printf ready; printf warning >&2; wait",
        ]);
        let job = JobHandle::start(command, Vec::new(), 1024).unwrap();
        wait_for(&job, |snapshot| {
            snapshot.stdout == b"ready" && snapshot.stderr == b"warning"
        });
        job.stop();
        let result = wait_for(&job, |snapshot| snapshot.outcome != JobOutcome::Running);
        let child_claimed_later_write = output_dir.join("escaped");
        thread::sleep(Duration::from_millis(1100));
        let escaped = child_claimed_later_write.exists();
        std::fs::remove_dir_all(output_dir).unwrap();
        assert!(!escaped);
        assert_eq!(result.stdout, b"ready");
        assert_eq!(result.stderr, b"warning");
        assert_eq!(
            result.outcome,
            JobOutcome::Stopped {
                code: None,
                signal: Some(libc::SIGKILL)
            }
        );
    }

    #[test]
    fn output_budget_does_not_block_a_flood_or_root_reap() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "head -c 131072 /dev/zero; head -c 131072 /dev/zero >&2",
        ]);
        let job = JobHandle::start(command, Vec::new(), 513).unwrap();
        let result = wait_for(&job, |snapshot| snapshot.outcome != JobOutcome::Running);
        assert_eq!(result.stdout.len() + result.stderr.len(), 513);
        assert!(result.truncated);
        assert_eq!(
            result.outcome,
            JobOutcome::Exited {
                code: Some(0),
                signal: None
            }
        );
    }
}
