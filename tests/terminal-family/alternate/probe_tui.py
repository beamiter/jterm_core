"""Collect output-side DEC mode switches from real TUIs in a fresh Linux PTY."""

import errno
import fcntl
import json
import os
import pty
import re
import select
import sys
import shutil
import signal
import struct
import tempfile
import termios
import time
from pathlib import Path

mode = re.compile(rb"\x1b\[\?([\d;]+)([hl])")


def size(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def observe(app, args, trigger, quit_keys, workdir, env, use_self_pid=False):
    exe = shutil.which(app)
    if exe is None:
        return {"app": app, "status": "absent"}
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        size(0, 24, 80)
        actual = [exe, *args]
        if use_self_pid:
            actual.extend(["-p", str(os.getpid())])
        os.execve(exe, actual, env)
    resize_offset = None
    data, sent, resized = bytearray(), False, False
    status = None
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            ready, _, _ = select.select([fd], [], [], 0.1)
            if ready:
                try:
                    chunk = os.read(fd, 65536)
                except OSError as err:
                    if err.errno == errno.EIO:
                        break
                    raise
                if not chunk:
                    break
                data.extend(chunk)
            if not resized and trigger in data:
                resize_offset = len(data)
                size(fd, 32, 61)
                resized = True
                send_after = time.monotonic() + 0.4
            if resized and not sent and time.monotonic() >= send_after:
                os.write(fd, quit_keys)
                sent = True
        waited, status = os.waitpid(pid, os.WNOHANG)
        if not waited:
            for _ in range(10):
                time.sleep(0.01)
                waited, status = os.waitpid(pid, os.WNOHANG)
                if waited:
                    break
        if not waited:
            os.kill(pid, signal.SIGKILL)
            _, status = os.waitpid(pid, 0)
    finally:
        os.close(fd)
    name = "less-X" if "-X" in args else Path(app).name
    if len(sys.argv) > 1:
        dest = Path(sys.argv[1])
        dest.mkdir(parents=True, exist_ok=True)
        (dest / (name + ".bin")).write_bytes(data)
    return {
        "app": app,
        "name": name,
        "resize_offset": resize_offset,
        "geometry": [[24, 80], [32, 61]],
        "args": args,
        "resized": resized,
        "sent": sent,
        "exit": os.waitstatus_to_exitcode(status),
        "alt_modes": [
            (int(number), match[2].decode())
            for match in mode.finditer(data)
            for number in match[1].split(b";")
            if number in (b"47", b"1047", b"1048", b"1049")
        ],
    }


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        fixture = "".join(f"LINE-{i:03d} 中 e\u0301\n" for i in range(100))
        (root / "input.txt").write_text(fixture, encoding="utf-8")
        env = {
            "PATH": os.defpath,
            "HOME": tmp,
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
            "XDG_CONFIG_HOME": tmp,
            "XDG_STATE_HOME": tmp,
            "XDG_CACHE_HOME": tmp,
            "LESSHISTFILE": "-",
        }
        vim = shutil.which("vim") or shutil.which("vim.tiny") or "vim"
        cases = [
            (
                vim,
                ["-Nu", "NONE", "-n", "-i", "NONE", "input.txt"],
                b"LINE-000",
                b"GiDONE\x1b:wq\r",
                False,
            ),
            ("less", ["input.txt"], b"LINE-000", b"q", False),
            ("less", ["-X", "input.txt"], b"LINE-000", b"q", False),
            ("htop", ["-d", "10"], b"\x1b[?1049h", b"q", True),
        ]
        for app, args, trigger, quit_keys, self_pid in cases:
            record = observe(app, args, trigger, quit_keys, tmp, env, self_pid)
            if app == vim:
                record["file_exact"] = (root / "input.txt").read_text(
                    encoding="utf-8"
                ) == fixture.replace("LINE-099", "DONELINE-099")
            print(json.dumps(record, ensure_ascii=False))


if __name__ == "__main__":
    main()
