use super::*;
fn address(n: i32) -> Address {
    Address {
        member: Member {
            pid: n,
            birth: n as u64,
            group: n,
            session: 9,
            dev: 1,
            inode: 2,
        },
        mode: InputMode {
            input: 0,
            control: 0,
            local: 0,
            cc: [0; 32],
        },
    }
}
#[test]
fn stable_owner_and_mode_retains_one_permit_across_fragments() {
    let a = address(10);
    let mut owner = ReplyAuthority::new(Some(1));
    owner.observe(Some(a), Some(a), Some(ReadOutcome::Data(2)));
    let first = owner.take_batch().unwrap();
    owner.observe(Some(a), Some(a), Some(ReadOutcome::WouldBlock));
    owner.observe(Some(a), Some(a), Some(ReadOutcome::Data(3)));
    assert_eq!(owner.take_batch(), Some(first));
}
#[test]
fn initially_stable_canonical_producer_remains_authorized() {
    let mut canonical = address(10);
    canonical.mode.local = libc::ICANON as u64 | libc::ECHO as u64;
    let mut owner = ReplyAuthority::new(Some(1));
    owner.observe(Some(canonical), Some(canonical), Some(ReadOutcome::Data(4)));
    let token = owner.take_batch().unwrap();
    owner.observe(
        Some(canonical),
        Some(canonical),
        Some(ReadOutcome::WouldBlock),
    );
    owner.observe(Some(canonical), Some(canonical), Some(ReadOutcome::Data(4)));
    assert_eq!(owner.take_batch(), Some(token));
}
#[test]
fn restored_canonical_same_receiver_stays_retired_after_empty_boundary() {
    let raw = address(10);
    let mut canonical = raw;
    canonical.mode.local = libc::ICANON as u64 | libc::ECHO as u64;
    let mut owner = ReplyAuthority::new(Some(1));
    owner.observe(Some(raw), Some(raw), Some(ReadOutcome::Data(1)));
    let old = owner.take_batch().unwrap();
    owner.observe(Some(canonical), Some(canonical), Some(ReadOutcome::Data(4)));
    assert_eq!(owner.take_batch(), None);
    assert_ne!(owner.token(), Some(old));
    owner.observe(Some(canonical), Some(canonical), Some(ReadOutcome::Data(4)));
    assert_eq!(owner.take_batch(), None);
    owner.observe(
        Some(canonical),
        Some(canonical),
        Some(ReadOutcome::WouldBlock),
    );
    owner.observe(Some(canonical), Some(canonical), Some(ReadOutcome::Data(4)));
    assert_eq!(owner.take_batch(), None);
    // A genuine fresh raw receiver may establish a new epoch after a drain.
    owner.observe(Some(raw), Some(raw), Some(ReadOutcome::WouldBlock));
    owner.observe(Some(raw), Some(raw), Some(ReadOutcome::Data(4)));
    assert_ne!(owner.take_batch().unwrap(), old);
}
#[test]
fn mode_change_during_read_taints_entire_coalesced_batch_and_aba_retires_old_permit() {
    let a = address(10);
    let b = address(11);
    let mut owner = ReplyAuthority::new(Some(2));
    owner.observe(Some(a), Some(a), Some(ReadOutcome::Data(1)));
    let token = owner.token().unwrap();
    owner.observe(Some(a), Some(b), Some(ReadOutcome::Data(2)));
    assert_eq!(owner.take_batch(), None);
    owner.observe(Some(a), Some(a), Some(ReadOutcome::WouldBlock));
    owner.observe(Some(a), Some(a), Some(ReadOutcome::Data(1)));
    assert_ne!(owner.take_batch(), Some(token));
}
#[test]
fn unknown_and_epoch_exhaustion_never_mint_a_permit() {
    let a = address(10);
    let mut owner = ReplyAuthority::new(Some(1));
    owner.observe(None, None, Some(ReadOutcome::Data(1)));
    assert_eq!(owner.take_batch(), None);
    owner.epoch = Some(u64::MAX);
    owner.current = Some(a);
    owner.ambiguous = false;
    owner.invalidate();
    owner.observe(Some(a), Some(a), Some(ReadOutcome::WouldBlock));
    owner.observe(Some(a), Some(a), Some(ReadOutcome::Data(1)));
    assert_eq!(owner.take_batch(), None);
}
#[cfg(all(target_os = "linux", feature = "session-actor"))]
#[test]
fn actual_pty_mode_restore_changes_address_before_foreground_handoff() {
    use std::os::fd::{AsFd, FromRawFd, OwnedFd};
    let (mut master, mut slave) = (-1, -1);
    let mut commands = [-1; 2];
    let mut ready = [-1; 2];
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
    assert_eq!(unsafe { libc::pipe(commands.as_mut_ptr()) }, 0);
    assert_eq!(unsafe { libc::pipe(ready.as_mut_ptr()) }, 0);
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_IGN);
            libc::close(master);
            libc::close(commands[1]);
            libc::close(ready[0]);
            libc::setsid();
            libc::ioctl(slave, libc::TIOCSCTTY, 0);
            libc::tcsetpgrp(slave, libc::getpid());
            let mut canonical = std::mem::zeroed::<libc::termios>();
            libc::tcgetattr(slave, &mut canonical);
            let mut raw = canonical;
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(slave, libc::TCSANOW, &raw);
            libc::write(ready[1], b"R".as_ptr().cast(), 1);
            let mut command = 0u8;
            while libc::read(commands[0], (&mut command as *mut u8).cast(), 1) == 1 {
                if command == b'Q' {
                    break;
                }
                let mode = if command == b'C' { &canonical } else { &raw };
                libc::tcsetattr(slave, libc::TCSANOW, mode);
                libc::write(ready[1], b"A".as_ptr().cast(), 1);
            }
            libc::_exit(0);
        }
    }
    unsafe {
        libc::close(slave);
        libc::close(commands[0]);
        libc::close(ready[1]);
    }
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    let commands = unsafe { OwnedFd::from_raw_fd(commands[1]) };
    let ready = unsafe { OwnedFd::from_raw_fd(ready[0]) };
    let mut byte = 0u8;
    assert_eq!(
        unsafe { libc::read(ready.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
        1
    );
    let raw = capture(master.as_fd(), None).unwrap();
    assert_eq!(raw.member.pid, pid);
    assert_eq!(raw.mode.local & libc::ICANON as u64, 0);
    let mut authority = ReplyAuthority::new(Some(7));
    authority.observe(Some(raw), Some(raw), Some(ReadOutcome::Data(1)));
    let token = authority.take_batch().unwrap();
    assert!(authority.admits(token, master.as_fd()));

    // Exercise the real writer loop: the first accepted two bytes trigger a
    // synchronous child-owned mode restore before the next nonblocking attempt.
    struct CutTransport {
        master: OwnedFd,
        command: OwnedFd,
        ready: OwnedFd,
        written: Vec<u8>,
    }
    impl AsFd for CutTransport {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.master.as_fd()
        }
    }
    impl crate::session_actor::SessionTransport for CutTransport {
        fn read(&mut self, _: &mut [u8]) -> Result<ReadOutcome, String> {
            unreachable!()
        }
        fn write(&mut self, bytes: &[u8]) -> Result<crate::session_actor::WriteOutcome, String> {
            let first = self.written.is_empty();
            let bytes = if first { &bytes[..2] } else { bytes };
            let n =
                unsafe { libc::write(self.master.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            assert_eq!(n, bytes.len() as isize);
            self.written.extend_from_slice(bytes);
            if first {
                assert_eq!(
                    unsafe { libc::write(self.command.as_raw_fd(), b"C".as_ptr().cast(), 1) },
                    1
                );
                let mut ack = 0u8;
                assert_eq!(
                    unsafe { libc::read(self.ready.as_raw_fd(), (&mut ack as *mut u8).cast(), 1) },
                    1
                );
            }
            Ok(crate::session_actor::WriteOutcome::Written(n as usize))
        }
        fn resize(&mut self, _: usize, _: usize) -> Result<(), String> {
            unreachable!()
        }
        fn is_alive(&mut self) -> bool {
            true
        }
        fn try_reap(&mut self) -> Option<i32> {
            unreachable!()
        }
        fn wait_timeout(&mut self, _: u64) -> Result<i32, String> {
            unreachable!()
        }
        fn signal_terminate(&mut self) {}
        fn force_kill_and_reap(&mut self) {}
    }
    let shared = std::sync::Arc::new(std::sync::Mutex::new(authority));
    let (transport, offset, closed) = crate::session_actor::exercise_owned_partial_write(
        CutTransport {
            master: master.try_clone().unwrap(),
            command: commands.try_clone().unwrap(),
            ready: ready.try_clone().unwrap(),
            written: Vec::new(),
        },
        std::sync::Arc::clone(&shared),
        token,
    );
    assert_eq!(offset, 2);
    assert_eq!(transport.written, b"R1\x03U2");
    assert!(!closed);
    let mut authority = shared.lock().unwrap();
    assert_eq!(
        unsafe { libc::write(commands.as_raw_fd(), b"C".as_ptr().cast(), 1) },
        1
    );
    assert_eq!(
        unsafe { libc::read(ready.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
        1
    );
    let canonical = capture(master.as_fd(), Some(raw)).unwrap();
    assert_eq!(canonical.member, raw.member);
    assert_ne!(canonical.mode, raw.mode);
    assert!(!authority.admits(token, master.as_fd()));
    unsafe {
        libc::write(commands.as_raw_fd(), b"Q".as_ptr().cast(), 1);
        libc::waitpid(pid, std::ptr::null_mut(), 0);
    }
}
