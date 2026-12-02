#!/usr/bin/env python3
"""Exercise the Organism event export using two real jsh PTYs and a private journal."""

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time


def run_shell(binary, directory, environment, session, command):
    child, terminal = pty.fork()
    if child == 0:
        os.chdir(directory)
        os.execve(binary, [binary, "--norc", "--session", session], environment)

    reaped = False
    try:
        fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
        pending = [command, b"exit 0"]
        ready = b"\x1b[?2004h"
        received = b""
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if select.select([terminal], [], [], 0.1)[0]:
                try:
                    received += os.read(terminal, 8192)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                if pending and ready in received:
                    paste = b"\x1b[200~" + pending.pop(0) + b"\x1b[201~\r"
                    if os.write(terminal, paste) != len(paste):
                        raise RuntimeError(f"Incomplete paste for {session}")
                    received = b""
                else:
                    received = received[-len(ready):]
            who, status = os.waitpid(child, os.WNOHANG)
            if who:
                reaped = True
                if status != 0 or pending:
                    raise RuntimeError(f"jsh exited before completing {session}: {status}")
                return
        raise RuntimeError(f"jsh PTY timed out in {session}")
    finally:
        os.close(terminal)
        if not reaped:
            try:
                os.kill(child, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(child, 0)


def check_events(binary, directory, environment, session, code):
    command = [binary, "--shell-events", session]
    raw = subprocess.check_output(command, env=environment, timeout=15)
    if raw != subprocess.check_output(command, env=environment, timeout=15):
        raise ValueError(f"Event replay changed identities in {session}")
    if b"PRIVATE_EVENT_WITNESS" in raw or os.fsencode(directory) in raw:
        raise ValueError(f"Evidence contains command text or local paths in {session}")
    events = [json.loads(line) for line in raw.splitlines()]
    if len(events) < 2 or any(event["session_id"] != session for event in events):
        raise ValueError(f"Missing or cross-session execution evidence in {session}")
    start, finish = events[:2]
    if (start["event_type"] != "OperationStarted" or finish["event_type"] != "CommandCompleted"
            or finish["payload"]["exit_code"] != code
            or start["operation_id"] != finish["operation_id"]
            or start["correlation_id"] != finish["correlation_id"]
            or start["event_id"] != finish["causation_id"]):
        raise ValueError(f"Execution outcome or correlation disagrees in {session}")
    print(f"{session}: PTY exit {code} and identical replay verified")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jsh", required=True, type=Path)
    parser.add_argument("--sessiond", required=True, type=Path)
    args = parser.parse_args()
    jsh = args.jsh.resolve(strict=True)
    sessiond = args.sessiond.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="organism-live-pty-") as directory:
        environment = {"HOME": directory, "XDG_STATE_HOME": directory, "PATH": os.defpath,
                       "TERM": "xterm-256color", "JSH_EXECUTION_JOURNAL": "1",
                       "JSH_EXECUTION_JOURNAL_PATH": str(Path(directory) / "executions.jsonl")}
        cases = [("organism-a", b"printf PRIVATE_EVENT_WITNESS_A; false", 1),
                 ("organism-b", b"printf PRIVATE_EVENT_WITNESS_B; true", 0)]
        for session, command, _ in cases:
            run_shell(jsh, directory, environment, session, command)
        for session, _, code in cases:
            check_events(sessiond, directory, environment, session, code)


if __name__ == "__main__":
    main()
