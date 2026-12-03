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


def run_shell(binary, directory, environment, session, command, after_paste=None):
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
                    if after_paste is not None:
                        after_paste()
                        after_paste = None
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
    return events


def check_live_feed(jsh, sessiond, directory, environment):
    session = "organism-a"
    watcher = subprocess.Popen([sessiond, "--watch-shell-events", session],
                               env=environment, stdout=subprocess.PIPE)
    pending = bytearray()

    def snapshot():
        deadline = time.monotonic() + 10
        while b"\n" not in pending:
            remaining = max(0, deadline - time.monotonic())
            if not select.select([watcher.stdout], [], [], remaining)[0]:
                raise RuntimeError("Timed out awaiting the shell event snapshot")
            chunk = os.read(watcher.stdout.fileno(), 8192)
            if not chunk:
                raise RuntimeError("The shell event stream exited early")
            pending.extend(chunk)
        line, _, rest = pending.partition(b"\n")
        pending[:] = rest
        frame = json.loads(line)
        if frame["schema_version"] != 1 or frame["session_id"] != session:
            raise ValueError("Unexpected snapshot framing or session")
        if b"PRIVATE_EVENT_WITNESS" in line or os.fsencode(directory) in line:
            raise ValueError("A snapshot leaked command text or a local path")
        return frame["events"]

    gate = Path(directory) / "release-shell"

    def confirm_start_before_release():
        nonlocal started
        events = snapshot()
        if len(events) != 1 or events[0]["event_type"] != "OperationStarted":
            raise ValueError("A running command must have exactly one Start and no Finish")
        started = events[0]
        gate.touch()

    started = None
    try:
        if snapshot():
            raise ValueError("Missing journal must initially project an empty snapshot")
        run_shell(jsh, directory, environment, session,
                  b"while [ ! -f release-shell ]; do sleep 0.05; done; printf PRIVATE_EVENT_WITNESS_A; false",
                  after_paste=confirm_start_before_release)
        # An intermediate snapshot may precede the shell's final `exit` record.
        expected = check_events(sessiond, directory, environment, session, 1)
        events = snapshot()
        while events != expected:
            events = snapshot()
        if events[0] != started or events[1]["causation_id"] != started["event_id"]:
            raise ValueError("Live projection changed identity between Start and Finish")

        other = "organism-b"
        run_shell(jsh, directory, environment, other, b"printf PRIVATE_EVENT_WITNESS_B; true")
        check_events(sessiond, directory, environment, other, 0)
        if pending or select.select([watcher.stdout], [], [], 0.7)[0]:
            raise ValueError("A different session must not generate a snapshot update")

        journal = Path(environment["JSH_EXECUTION_JOURNAL_PATH"])
        records = [json.loads(line) for line in journal.read_text().splitlines()]
        start, finish = records[:2]
        if start["session_id"] != session or finish["event"] != "finish" or finish["id"] != start["id"]:
            raise ValueError("Missing journal fixture for the original command")
        with journal.open("a") as stream:
            stream.write(json.dumps(dict(finish, exit_code=7)) + "\n")
        finish_id = events[1]["event_id"]
        if snapshot() != [event for event in expected if event["event_id"] != finish_id]:
            raise ValueError("Conflicted completion was not withdrawn from the live view")

        # Model the owner's atomic file replacement during retention.
        foreign_ids = {row["id"] for row in records if row.get("session_id") == other}
        replacement = journal.with_suffix(".compacted")
        with os.fdopen(os.open(replacement, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as stream:
            for row in records:
                if row["id"] in foreign_ids:
                    stream.write(json.dumps(row) + "\n")
        os.replace(replacement, journal)
        if snapshot():
            raise ValueError("A replaced journal must remove records outside retention")
        watcher.stdout.close()
        if watcher.wait(timeout=5) != 0:
            raise ValueError("Idle watcher failed to exit when its consumer disconnected")

        journal.chmod(0o660)
        denied = subprocess.run([sessiond, "--watch-shell-events", session],
                                env=environment, capture_output=True, timeout=5)
        if denied.returncode != 1 or denied.stdout:
            raise ValueError("An untrusted journal must fail without publishing an empty snapshot")
        journal.chmod(0o600)
        check_idle_trust_revocation(sessiond, environment, session)
    finally:
        if watcher.poll() is None:
            watcher.kill()
            watcher.wait(timeout=5)
        watcher.stdout.close()
    print(f"{session}: live Start, Finish, conflict, retention, disconnect and permissions verified")


def check_idle_trust_revocation(sessiond, environment, session):
    journal = Path(environment["JSH_EXECUTION_JOURNAL_PATH"])
    command = [sessiond, "--watch-shell-events", session]
    for boundary, private, untrusted in [
        (journal.parent, 0o700, 0o770),
        (journal.parent / "executions.lock", 0o600, 0o660),
    ]:
        watcher = subprocess.Popen(command, env=environment, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE)
        try:
            if not select.select([watcher.stdout], [], [], 5)[0]:
                raise RuntimeError("Idle trust watcher did not publish its initial snapshot")
            initial = watcher.stdout.readline()
            if not initial or json.loads(initial)["session_id"] != session:
                raise ValueError("Idle trust watcher published an invalid initial snapshot")
            before = journal.stat()
            boundary.chmod(untrusted)
            stdout, stderr = watcher.communicate(timeout=5)
            if watcher.returncode != 1 or stdout or b"writable" not in stderr:
                raise ValueError("Idle subscription failed to revoke an untrusted namespace")
            after = journal.stat()
            if (before.st_ino, before.st_mtime_ns, before.st_ctime_ns) != (
                    after.st_ino, after.st_mtime_ns, after.st_ctime_ns):
                raise ValueError("Trust revocation unexpectedly modified the journal")
        finally:
            boundary.chmod(private)
            if watcher.poll() is None:
                watcher.kill()
                watcher.wait(timeout=5)
            watcher.stdout.close()
            watcher.stderr.close()
        # Reconnection reads a fresh authoritative snapshot after trust is restored.
        recovered = subprocess.check_output([sessiond, "--shell-events", session],
                                            env=environment, timeout=5)
        if [json.loads(line) for line in recovered.splitlines()] != json.loads(initial)["events"]:
            raise ValueError("Trust restoration changed the authoritative event snapshot")
    print(f"{session}: idle directory and lock revocation, unchanged journal and reconnect verified")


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
        check_live_feed(jsh, sessiond, directory, environment)


if __name__ == "__main__":
    main()
