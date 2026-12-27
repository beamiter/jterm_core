//! Cancellable ends of the controller's Unix pipes. The child retains normal
//! blocking stdin and stdout, including the original newline framing.

use super::{MAX_EVENT_BYTES, TICK};
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fs::{fcntl_getfl, fcntl_setfl, OFlags},
    io::Errno,
};
use std::{
    io::{self, PipeReader, PipeWriter, Read},
    os::fd::AsFd,
    process::{ChildStdin, ChildStdout},
};

fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

pub(super) fn configure(
    input: &ChildStdin,
    output: ChildStdout,
) -> io::Result<(impl Read, PipeWriter)> {
    nonblocking(input)?;
    event_pipe(output)
}

/// Return to the controller to check child exit and cancellation after at
/// most one tick. A pipe error also wakes poll and is reported by write.
pub(super) fn wait_writable(input: &ChildStdin) -> io::Result<()> {
    let timeout = Timespec::try_from(TICK).unwrap();
    let mut fd = [PollFd::new(input, PollFlags::OUT)];
    match poll(&mut fd, Some(&timeout)) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

struct EventPipe<R> {
    output: R,
    stop: PipeReader,
    remaining: Option<u64>,
}

fn event_pipe<R: AsFd + Read>(output: R) -> io::Result<(EventPipe<R>, PipeWriter)> {
    nonblocking(&output)?;
    let (stop, signal) = io::pipe()?;
    Ok((
        EventPipe {
            output,
            stop,
            remaining: None,
        },
        signal,
    ))
}

impl<R: AsFd + Read> Read for EventPipe<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.remaining.is_none() {
                let mut fds = [
                    PollFd::new(&self.output, PollFlags::IN),
                    PollFd::new(&self.stop, PollFlags::IN),
                ];
                match poll(&mut fds, None) {
                    Ok(_) => {}
                    Err(Errno::INTR) => continue,
                    Err(error) => return Err(error.into()),
                }
                if !fds[1].revents().is_empty() {
                    // The helper has exited. Drain its pending bytes, even
                    // across many reads, without waiting for a descendant
                    // that inherited the write end to close it or go quiet.
                    self.remaining = Some(self.exit_tail_bytes());
                }
            }
            let limit = self
                .remaining
                .map_or(buf.len(), |n| n.min(buf.len() as u64) as usize);
            if limit == 0 {
                return Ok(0);
            }
            match self.output.read(&mut buf[..limit]) {
                Ok(n) => {
                    if let Some(remaining) = &mut self.remaining {
                        *remaining -= n as u64;
                    }
                    return Ok(n);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if self.remaining.is_some() {
                        return Ok(0);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl<R: AsFd> EventPipe<R> {
    fn exit_tail_bytes(&self) -> u64 {
        #[cfg(not(any(target_os = "espidf", target_os = "horizon", target_os = "vita")))]
        if let Ok(available) = rustix::io::ioctl_fionread(&self.output) {
            return available;
        }
        // If this platform cannot report pipe occupancy, drain until
        // WouldBlock with a finite allowance for an unrelated active writer.
        16 * MAX_EVENT_BYTES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn stop_drains_already_written_tail_before_eof_across_small_reads() {
        let (output, mut inherited) = io::pipe().unwrap();
        let (mut reader, signal) = event_pipe(output).unwrap();
        inherited.write_all(b"first\nfinal\n").unwrap();
        drop(signal);
        let mut first = [0; 3];
        reader.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"fir");
        #[cfg(target_os = "linux")]
        inherited.write_all(b"later\n").unwrap();
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, b"st\nfinal\n");
    }
}
