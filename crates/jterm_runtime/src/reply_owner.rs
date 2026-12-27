//! Read-time input-address permits for optional native protocol replies.
//! The kernel cannot atomically freeze a child tcsetattr/foreground handoff.
//! Permits attest sampled read boundaries and are checked again immediately
//! before every nonblocking write; ambiguous handoff data never gains an owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyOwner {
    pub(crate) source: u64,
    pub(crate) epoch: u64,
}

#[cfg(unix)]
mod native {
    use super::ReplyOwner;
    use crate::{process_stat::parse_process_stat, pty_reader::ReadOutcome};
    use std::{
        collections::VecDeque,
        fs::File,
        io::Read,
        os::{
            fd::{AsRawFd, BorrowedFd},
            unix::fs::MetadataExt,
        },
    };

    const MAX_STAT: u64 = 4096;
    const MAX_MEMBERS: usize = 512;
    const MAX_THREADS: usize = 64;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Member {
        pid: i32,
        birth: u64,
        group: i32,
        session: i32,
        dev: u64,
        inode: u64,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct InputMode {
        input: u64,
        control: u64,
        local: u64,
        cc: [u8; 32],
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Address {
        member: Member,
        mode: InputMode,
    }

    #[cfg(target_os = "linux")]
    fn member(pid: i32) -> Option<Member> {
        if pid <= 1 {
            return None;
        }
        let mut text = String::new();
        File::open(format!("/proc/{pid}/stat"))
            .ok()?
            .take(MAX_STAT + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX_STAT {
            return None;
        }
        let stat = parse_process_stat(&text)?;
        if !stat.is_live() || matches!(stat.state, 'T' | 't') {
            return None;
        }
        if text.split_once('(')?.0.trim().parse::<i32>().ok()? != pid {
            return None;
        }
        let birth = text
            .get(text.rfind(')')? + 1..)?
            .split_whitespace()
            .nth(19)?
            .parse()
            .ok()?;
        let exe = std::fs::metadata(format!("/proc/{pid}/exe")).ok()?;
        Some(Member {
            pid,
            birth,
            group: stat.process_group,
            session: stat.session,
            dev: exe.dev(),
            inode: exe.ino(),
        })
    }
    #[cfg(target_os = "linux")]
    fn group_member(group: i32, session: i32, hint: Option<Member>) -> Option<Member> {
        let usable = |m: &Member| m.group == group && m.session == session;
        if let Some(m) = hint.and_then(|m| member(m.pid)).filter(usable) {
            return Some(m);
        }
        if let Some(m) = member(group).filter(usable) {
            return Some(m);
        }
        // A pipeline leader may already be reaped. Search only this owned
        // session's descendants, never unrelated host process names/argv.
        let mut todo = VecDeque::from([session]);
        let mut seen = std::collections::HashSet::new();
        while let Some(pid) = todo.pop_front() {
            if seen.len() >= MAX_MEMBERS {
                return None;
            }
            if !seen.insert(pid) {
                continue;
            }
            let Some(m) = member(pid).filter(|m| m.session == session) else {
                continue;
            };
            if usable(&m) {
                return Some(m);
            }
            let tasks = std::fs::read_dir(format!("/proc/{pid}/task")).ok()?;
            for (count, task) in tasks.enumerate() {
                if count >= MAX_THREADS {
                    return None;
                }
                let tid = task.ok()?.file_name().to_str()?.parse::<i32>().ok()?;
                let mut children = String::new();
                File::open(format!("/proc/{pid}/task/{tid}/children"))
                    .ok()?
                    .take(MAX_STAT + 1)
                    .read_to_string(&mut children)
                    .ok()?;
                if children.len() as u64 > MAX_STAT {
                    return None;
                }
                for child in children.split_whitespace() {
                    if todo.len() + seen.len() >= MAX_MEMBERS {
                        return None;
                    }
                    todo.push_back(child.parse().ok()?);
                }
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    fn capture(fd: BorrowedFd<'_>, hint: Option<Address>) -> Option<Address> {
        let raw = fd.as_raw_fd();
        let group = unsafe { libc::tcgetpgrp(raw) };
        if group <= 1 {
            return None;
        }
        let mut session = 0;
        if unsafe { libc::ioctl(raw, libc::TIOCGSID, &mut session) } < 0 {
            return None;
        }
        let m = group_member(group, session, hint.map(|a| a.member))?;
        let mut tty = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(raw, &mut tty) } < 0 || tty.c_cc.len() > 32 {
            return None;
        }
        let mut cc = [0; 32];
        cc[..tty.c_cc.len()].copy_from_slice(&tty.c_cc);
        // Read scheduling does not change which bytes the receiver interprets.
        cc[libc::VMIN] = 0;
        cc[libc::VTIME] = 0;
        let mode = InputMode {
            input: tty.c_iflag as u64,
            control: tty.c_cflag as u64,
            local: tty.c_lflag as u64,
            cc,
        };
        // Keep the last cheap native foreground check adjacent to the I/O.
        if unsafe { libc::tcgetpgrp(raw) } != group {
            return None;
        }
        Some(Address { member: m, mode })
    }
    #[cfg(not(target_os = "linux"))]
    fn capture(_: BorrowedFd<'_>, _: Option<Address>) -> Option<Address> {
        None
    }

    pub(crate) struct ReplyAuthority {
        source: Option<u64>,
        epoch: Option<u64>,
        current: Option<Address>,
        ambiguous: bool,
        last_observed: Option<Address>,
        retired_canonical: Option<Member>,
        batch: Option<Option<ReplyOwner>>,
    }
    impl ReplyAuthority {
        #[cfg(any(test, feature = "session-actor"))]
        pub(crate) fn new(source: Option<u64>) -> Self {
            Self {
                source,
                epoch: Some(1),
                current: None,
                ambiguous: false,
                last_observed: None,
                retired_canonical: None,
                batch: None,
            }
        }
        fn token(&self) -> Option<ReplyOwner> {
            (!self.ambiguous && self.current.is_some()).then_some(())?;
            Some(ReplyOwner {
                source: self.source?,
                epoch: self.epoch?,
            })
        }
        fn invalidate(&mut self) {
            if self.current.take().is_some() || !self.ambiguous {
                self.epoch = self.epoch.and_then(|e| e.checked_add(1));
            }
            self.ambiguous = true;
            if self.batch.is_some() {
                self.batch = Some(None);
            }
        }
        // An observed raw -> canonical restoration is a receiver retirement,
        // even while the exiting application still owns the foreground group.
        // Draining output alone cannot authorize that restored receiver.
        fn observe_address(&mut self, address: Address) {
            if let Some(previous) = self.last_observed {
                if previous.member == address.member
                    && previous.mode.local & libc::ICANON as u64 == 0
                    && address.mode.local & libc::ICANON as u64 != 0
                {
                    self.retired_canonical = Some(address.member);
                }
            }
            self.last_observed = Some(address);
        }
        fn retired(&self, address: Address) -> bool {
            self.retired_canonical == Some(address.member)
                && address.mode.local & libc::ICANON as u64 != 0
        }
        fn observe(
            &mut self,
            before: Option<Address>,
            after: Option<Address>,
            outcome: Option<ReadOutcome>,
        ) {
            if let Some(address) = before {
                self.observe_address(address);
            }
            if let Some(address) = after {
                self.observe_address(address);
            }
            let stable = before.filter(|a| Some(*a) == after && !self.retired(*a));
            match outcome {
                Some(ReadOutcome::Data(_)) => {
                    let owner = if let Some(address) = stable {
                        if self.current == Some(address) && !self.ambiguous {
                            self.token()
                        } else if self.current.is_none() && !self.ambiguous {
                            self.current = Some(address);
                            self.token()
                        } else {
                            self.invalidate();
                            None
                        }
                    } else {
                        self.invalidate();
                        None
                    };
                    self.batch = Some(match self.batch {
                        None => owner,
                        Some(previous) if previous == owner => owner,
                        _ => None,
                    });
                }
                Some(ReadOutcome::WouldBlock) => {
                    if let Some(address) = stable {
                        if self.current != Some(address) || self.ambiguous {
                            self.invalidate();
                            self.current = Some(address);
                            self.retired_canonical = None;
                            self.ambiguous = false;
                        }
                    } else {
                        self.invalidate();
                    }
                }
                _ => self.invalidate(),
            }
        }
        #[cfg(any(test, feature = "session-actor"))]
        pub(crate) fn take_batch(&mut self) -> Option<ReplyOwner> {
            self.batch.take().flatten()
        }
        #[cfg(feature = "session-actor")]
        pub(crate) fn admits(&mut self, owner: ReplyOwner, fd: BorrowedFd<'_>) -> bool {
            if self.token() != Some(owner) {
                return false;
            }
            let live = capture(fd, self.current);
            if let Some(address) = live {
                self.observe_address(address);
            }
            if live == self.current && live.is_some_and(|a| !self.retired(a)) {
                true
            } else {
                self.invalidate();
                false
            }
        }
    }
    pub(crate) type SharedReplyAuthority = std::sync::Arc<std::sync::Mutex<ReplyAuthority>>;
    pub(crate) fn observed_read<R, E>(
        fd: BorrowedFd<'_>,
        authority: Option<&SharedReplyAuthority>,
        read: impl FnOnce() -> Result<R, E>,
        outcome: impl FnOnce(&R) -> ReadOutcome,
    ) -> Result<R, E> {
        let Some(authority) = authority else {
            return read();
        };
        let hint = authority.lock().ok().and_then(|a| a.current);
        let before = capture(fd, hint);
        let result = read();
        let after = capture(fd, before.or(hint));
        if let Ok(mut authority) = authority.lock() {
            authority.observe(before, after, result.as_ref().ok().map(outcome));
        }
        result
    }
    #[cfg(feature = "session-actor")]
    pub(crate) fn batch_owner(authority: Option<&SharedReplyAuthority>) -> Option<ReplyOwner> {
        authority?.lock().ok()?.take_batch()
    }
    #[cfg(test)]
    #[path = "tests.rs"]
    mod tests;
}
#[cfg(unix)]
pub(crate) use native::*;
