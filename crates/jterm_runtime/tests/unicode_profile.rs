#![cfg(feature = "terminal")]

use jterm_runtime::{
    exit_status::PtyExit,
    terminal::{Pty, TerminalOutput, TerminalProfile},
};
use std::process::Command;

struct Passive;

impl Pty for Passive {
    fn write(&self, _: &[u8]) -> Result<(), String> {
        panic!("unexpected PTY reply")
    }

    fn resize(&self, _: u16, _: u16) -> Result<(), String> {
        Ok(())
    }

    fn stop(&self) {}

    fn start_reader(
        &self,
        _: impl FnMut(Vec<u8>) + 'static,
        _: impl FnOnce(PtyExit) + 'static,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn only_explicit_vte_sessions_archive_ed2() {
    // Isolate the environment from concurrent PTY tests in this process.
    const CHILD: &str = "JTERM_TEST_EXPECT_VTE";
    if let Ok(expected) = std::env::var(CHILD) {
        let vte = expected == "yes";
        for profile in [TerminalProfile::Standalone, TerminalProfile::Embedded] {
            let output = TerminalOutput::new(Passive, 20, 4, profile, |_, _| false).unwrap();
            output.apply("👩\u{200d}💻".as_bytes()).unwrap();
            let col = output.handle().inspect(|t| t.frame().unwrap().cursor().col);
            assert_eq!(col, if vte { 4 } else { 2 });
            // Negotiating scalar widths must not enable scrollback retention.
            output.apply(b"\x1b[?2027l\x1b[2J").unwrap();
            assert_eq!(
                output.handle().inspect(|t| t.history_rows()),
                usize::from(vte)
            );
            output.apply(b"\x1b[3J").unwrap();
            assert_eq!(output.handle().inspect(|t| t.history_rows()), 0);
        }
        return;
    }
    for profile in [None, Some("vte"), Some("invalid")] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.env_remove("JTERM_UNICODE_PROFILE");
        if let Some(profile) = profile {
            child.env("JTERM_UNICODE_PROFILE", profile);
        }
        child.env(CHILD, if profile == Some("vte") { "yes" } else { "no" });
        assert!(child.status().unwrap().success());
    }
}
