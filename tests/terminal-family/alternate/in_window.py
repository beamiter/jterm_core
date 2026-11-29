#!/usr/bin/env python3
"""Exercise real TUIs through the controlling terminal of a disposable product pane."""

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import shlex
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time
import tty

from reference_probe import query_position

APPS = ("vim", "nvim", "less", "less-X", "htop", "tmux")
MODES = re.compile(rb"\x1b\[\?([0-9;]+)([hl])")
MARKER = "FAMILY-TUI-INPUT"
PRIMARY = b"FAMILY-PRIMARY"
DOCUMENT = (
    MARKER + " 界 e\u0301  Z\n" + "".join(f"family-row-{n:03}\n" for n in range(200))
)


def write_all(fd, data):
    view = memoryview(data)
    while view:
        view = view[os.write(fd, view) :]


def set_size(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def switches(raw):
    return [
        m[2].decode()
        for m in MODES.finditer(raw)
        if {b"47", b"1047", b"1049"}.intersection(m[1].split(b";"))
    ]


def relay(outer, argv, env, exercise):
    """Feed bytes to the actual host and return its replies to the application."""
    cols, rows = os.get_terminal_size(outer)
    pid, fd = pty.fork()
    if pid == 0:
        try:
            os.chdir(env["HOME"])
            set_size(0, rows, cols)
            os.execve(argv[0], argv, env)
        finally:
            os._exit(127)
    data = bytearray()
    reaped = False
    deadline = time.monotonic() + 25
    try:
        while time.monotonic() < deadline:
            ready, _, _ = select.select([outer, fd], [], [], 0.05)
            if fd in ready:
                try:
                    chunk = os.read(fd, 65536)
                except OSError as error:
                    if error.errno == errno.EIO:
                        break
                    raise
                if not chunk:
                    break
                if len(data) + len(chunk) > 8 * 1024 * 1024:
                    raise RuntimeError("TUI transcript exceeded 8 MiB")
                write_all(outer, chunk)
                data.extend(chunk)
            if outer in ready:
                reply = os.read(outer, 4096)
                if not reply:
                    raise RuntimeError("controlling terminal closed")
                write_all(fd, reply)
            exercise(fd, data)
        else:
            raise TimeoutError(f"TUI timed out: {Path(argv[0]).name}")
        for _ in range(50):
            done, status = os.waitpid(pid, os.WNOHANG)
            if done:
                reaped = True
                if os.waitstatus_to_exitcode(status) != 0:
                    raise RuntimeError(f"TUI exit {os.waitstatus_to_exitcode(status)}")
                return switches(data)
            time.sleep(0.02)
        raise TimeoutError("PTY closed before child exit")
    finally:
        os.close(fd)
        if not reaped:
            try:
                os.killpg(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


def single(outer, name, program, root, env):
    fixture = root / "document"
    fixture.write_text(DOCUMENT)
    editor = name in ("vim", "nvim")
    args = {
        "vim": ["-Nu", "NONE", "-n", "-i", "NONE", str(fixture)],
        "nvim": ["--clean", "-n", "-i", "NONE", str(fixture)],
        "less": [str(fixture)],
        "less-X": ["-X", str(fixture)],
        "htop": ["-d", "10", "-p", str(os.getpid())],
    }[name]
    resized = None
    sent = False
    cols, rows = os.get_terminal_size(outer)

    def drive(fd, data):
        nonlocal resized, sent
        ready = b"\x1b[?1049h" in data if name == "htop" else MARKER.encode() in data
        if resized is None and ready:
            set_size(fd, max(5, rows - 2), max(12, cols - 3))
            resized = time.monotonic()
        if resized is not None and not sent and time.monotonic() - resized > 0.5:
            write_all(fd, b"ggiEDIT-\x1b:wq\r" if editor else b"q")
            sent = True

    modes = relay(outer, [program, *args], env, drive)
    if not sent or (
        modes != []
        if name == "less-X"
        else not modes or modes[0] != "h" or modes[-1] != "l"
    ):
        raise ValueError(f"{name} unexpected switches or exit before resize: {modes}")
    if editor and fixture.read_bytes() != ("EDIT-" + DOCUMENT).encode():
        raise ValueError("saved file differs from the UTF-8 fixture")
    return dict(
        switches=modes, child_pty_resized=True, file_exact=True if editor else None
    )


def mux(outer, program, root, env):
    less = shutil.which("less")
    if not less:
        raise FileNotFoundError("less missing for tmux nested test")
    fixture = root / "document"
    fixture.write_text(DOCUMENT)
    socket = root / "server"
    config = root / "tmux.conf"
    config.write_text(
        "set -g default-terminal tmux-256color\nsetw -g alternate-screen on\n"
    )
    ctl = [program, "-S", str(socket), "-f", str(config)]
    pane = "family:0.0"

    def tm(*args):
        return subprocess.check_output(
            [*ctl, *args], env=env, text=True, stderr=subprocess.PIPE, timeout=5
        )

    def view():
        return tm("capture-pane", "-p", "-t", pane)

    def state():
        return tm(
            "display-message",
            "-p",
            "-t",
            pane,
            "#{session_id} #{pane_id} #{alternate_on}",
        ).strip()

    started = False
    try:
        tm("new-session", "-d", "-s", "family", "/bin/sh")
        started = True
        line = (
            "printf 'INNER-PRIMARY\\n'; "
            + shlex.join([less, str(fixture)])
            + "; printf 'INNER-DONE\\n'"
        )
        tm("send-keys", "-t", pane, "-l", line)
        tm("send-keys", "-t", pane, "Enter")
        record = []
        for attach in range(2):
            step = 0
            identity = None

            def drive(fd, data):
                nonlocal step, identity
                if step == 0 and MARKER.encode() in data:
                    current = state().split()
                    if current[-1] != "1" or MARKER not in view():
                        return
                    identity = current[:2]
                    if attach and identity != record[0]["identity"]:
                        raise ValueError("tmux pane changed")
                    write_all(fd, b"q" if attach else b"\x02d")
                    step = 1
                if attach and step == 1 and b"INNER-DONE" in data:
                    if state().split()[-1] != "0" or "INNER-PRIMARY" not in view():
                        return
                    write_all(fd, b"exit\r")
                    step = 2

            modes = relay(outer, [*ctl, "attach-session", "-t", "family"], env, drive)
            if step != attach + 1 or not modes or modes[0] != "h" or modes[-1] != "l":
                raise ValueError(
                    f"tmux client lifecycle: stage={step}, switches={modes}"
                )
            record.append(dict(identity=identity, switches=modes))
        return dict(clients=record, inner_restored=True)
    finally:
        if started:
            subprocess.run(
                [*ctl, "kill-server"],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=5,
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--host",
        choices=("aether", "anvil", "ember", "forge", "frost", "xterm"),
        required=True,
    )
    parser.add_argument("--app", choices=APPS, action="append")
    parser.add_argument("--output", type=Path, required=True, help="new JSON receipt")
    options = parser.parse_args()
    if options.output.exists():
        parser.error("evidence path exists")
    chosen = options.app or APPS
    results = []
    with (
        open("/dev/tty", "r+b", buffering=0) as dev,
        tempfile.TemporaryDirectory() as tmp,
    ):
        outer = dev.fileno()
        cols, rows = os.get_terminal_size(outer)
        if cols < 40 or rows < 10:
            parser.error("requires a terminal of at least 40 columns by 10 rows")
        saved = termios.tcgetattr(outer)
        try:
            tty.setraw(outer)
            for name in chosen:
                entry = dict(app=name)
                try:
                    root = Path(tmp) / name
                    root.mkdir(mode=0o700)
                    env = {
                        k: v
                        for k, v in os.environ.items()
                        if k
                        in (
                            "PATH",
                            "TERM",
                            "TERMINFO",
                            "TERMINFO_DIRS",
                            "COLORTERM",
                            "VIMRUNTIME",
                        )
                    }
                    env.update(
                        HOME=str(root),
                        XDG_RUNTIME_DIR=str(root),
                        LC_ALL="C.UTF-8",
                        LESSHISTFILE="-",
                    )
                    exe = "less" if name == "less-X" else name
                    program = shutil.which(exe) or (
                        shutil.which("vim.tiny") if name == "vim" else None
                    )
                    if not program:
                        raise FileNotFoundError(exe)
                    entry["executable"] = program
                    write_all(outer, b"\x1b[2J\x1b[H" + PRIMARY + b"\r\n$ ")
                    entry["before_cpr"] = query_position(outer)
                    entry.update(
                        mux(outer, program, root, env)
                        if name == "tmux"
                        else single(outer, name, program, root, env)
                    )
                    entry["after_cpr"] = query_position(outer)
                    if (
                        name in ("vim", "nvim", "less")
                        and entry["before_cpr"] != entry["after_cpr"]
                    ):
                        raise ValueError(
                            "primary cursor position changed after application exit"
                        )
                    entry["status"] = "passed"
                except (FileNotFoundError, PermissionError) as exc:
                    entry.update(status="blocked", reason=str(exc))
                except (
                    OSError,
                    ValueError,
                    RuntimeError,
                    subprocess.SubprocessError,
                ) as exc:
                    detail = getattr(exc, "stderr", None) or str(exc)
                    entry.update(status="failed", reason=str(detail))
                finally:
                    results.append(entry)
                    write_all(outer, b"\x1b[?1049l\x1b[0m\x1b[?25h")
        finally:
            termios.tcsetattr(outer, termios.TCSANOW, saved)
    report = dict(
        host=options.host,
        scope="application-pty-in-dedicated-window",
        term=os.environ.get("TERM"),
        display=os.environ.get("WAYLAND_DISPLAY") or os.environ.get("DISPLAY"),
        geometry=[cols, rows],
        cases=results,
    )
    with options.output.open("x") as out:
        json.dump(report, out, indent=2)
        out.write("\n")
    if any(row["status"] != "passed" for row in results):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
