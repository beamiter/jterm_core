//! Bounded stdout for one-shot decoders. Use one absolute deadline for
//! draining a pipe and waiting for the child, including after early EOF.
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    io::Errno,
    process::{pidfd_open, Pid, PidfdFlags},
};
use std::{
    io::{self, Read},
    os::fd::AsFd,
    process::{Child, Command, ExitStatus},
    thread,
    time::{Duration, Instant},
};

fn ready(fd: impl AsFd, deadline: Instant) -> io::Result<()> {
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let timeout = Timespec::try_from(remaining).map_err(|_| io::ErrorKind::InvalidInput)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => break,
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

struct Output<R> {
    pipe: R,
    deadline: Instant,
}

impl<R: Read + AsFd> Read for Output<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // This is the pipe's only reader. HUP can arrive with buffered
        // bytes, so always read before treating it as EOF.
        ready(&self.pipe, self.deadline)?;
        self.pipe.read(buf)
    }
}

fn wait(child: &mut Child, deadline: Instant) -> io::Result<ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    if let Ok(fd) = pidfd_open(Pid::from_child(child), PidfdFlags::empty()) {
        ready(fd, deadline)?;
        return child.wait();
    }
    // Older kernels and restricted hosts can lack pidfd support. Only
    // poll the exit status here, after the last byte has been drained.
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

pub(super) fn run<T>(
    cmd: &mut Command,
    read: impl FnOnce(&mut dyn Read) -> Option<T>,
) -> Option<T> {
    // A failed device must never consume the fallback decoder's time.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut child = cmd.spawn().ok()?;
    let result = child
        .stdout
        .take()
        .and_then(|pipe| read(&mut Output { pipe, deadline }));
    if let Some(data) = result {
        if let Ok(status) = wait(&mut child, deadline) {
            return status.success().then_some(data);
        }
    }
    // Closing the read end alone need not stop a producer. Reap even on
    // early rejection, overflow, interrupted I/O or a missed deadline.
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, process::Stdio};

    #[test]
    fn buffered_output_survives_hangup_and_an_open_pipe_times_out() {
        let (pipe, mut writer) = io::pipe().unwrap();
        writer.write_all(b"last frame").unwrap();
        drop(writer);
        let mut output = Output {
            pipe,
            deadline: Instant::now() + Duration::from_secs(2),
        };
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"last frame");

        let (pipe, _held_open) = io::pipe().unwrap();
        let mut output = Output {
            pipe,
            deadline: Instant::now() + Duration::from_millis(5),
        };
        assert_eq!(output.read(&mut []).unwrap(), 0);
        assert_eq!(
            output.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn output_is_accepted_only_on_reader_and_process_success() {
        fn command(arg: &str) -> Command {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.arg(arg).stdout(Stdio::piped()).stderr(Stdio::null());
            cmd
        }
        let drain = |pipe: &mut dyn Read| {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).ok()?;
            Some(bytes)
        };
        assert!(!run(&mut command("--help"), drain).unwrap().is_empty());
        assert!(run(&mut command("--invalid-test-option"), drain).is_none());
        assert!(run(&mut command("--help"), |_| None::<()>).is_none());
    }
}
