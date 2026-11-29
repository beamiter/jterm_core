#!/usr/bin/env python3
"""Replay producer captures and run a live Neovim PTY against a jterm_engine example."""

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time

SEED = b"SHELL-AUDIT-SENTINEL\r\n$ "
SWITCH = re.compile(rb"\x1b\[\?1049([hl])")


class Engine:
    def __init__(self, executable):
        self.child = subprocess.Popen(
            [executable, "24", "80"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )

    def command(self, line):
        self.child.stdin.write(line + "\n")
        self.child.stdin.flush()
        response = self.child.stdout.readline()
        if not response:
            raise RuntimeError("engine exited")
        return response.rstrip("\n")

    def feed(self, data):
        return bytes.fromhex(self.command("F " + data.hex())[2:]) if data else b""

    def state(self):
        _, alt, history, row, col, unsupported, text = self.command("S").split(" ", 6)
        return dict(
            alt=alt == "true",
            history=int(history),
            cursor0=[int(row), int(col)],
            unsupported=int(unsupported),
            primary=b"SHELL-AUDIT-SENTINEL" in bytes.fromhex(text),
        )

    def resize(self):
        assert self.command("R 32 61") == "R"

    def close(self):
        self.child.stdin.close()
        self.child.wait(timeout=4)


def replay(executable, data, offset, name):
    engine = Engine(executable)
    events = []
    try:
        engine.feed(SEED)
        start = 0
        points = [(m.end(), m[1].decode()) for m in SWITCH.finditer(data)]
        points.extend([(offset, "resize"), (len(data), "eof")])
        for end, tag in sorted(points, key=lambda p: p[0]):
            engine.feed(data[start:end])
            start = end
            if tag == "resize":
                engine.resize()
            events.append(dict(tag=tag, offset=end, **engine.state()))
    finally:
        engine.close()
    if name == "less-X":
        assert all(not e["alt"] for e in events)
    else:
        assert any(e["tag"] == "h" and e["alt"] and not e["primary"] for e in events)
        assert any(e["tag"] == "l" and not e["alt"] and e["primary"] for e in events)
        assert events[-1]["primary"] and not events[-1]["alt"]
    return {"app": name, "checkpoints": events}


def winsize(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def live_nvim(engine_path, nvim):
    with tempfile.TemporaryDirectory() as dir_name:
        root = Path(dir_name)
        fixture = root / "input.txt"
        original = "NVIMFIX 界 e\u0301\n" + "".join(f"row {n}\n" for n in range(75))
        fixture.write_text(original, encoding="utf8")
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(root)
            winsize(0, 24, 80)
            env = {
                "HOME": dir_name,
                "PATH": os.defpath,
                "XDG_RUNTIME_DIR": dir_name,
                "LC_ALL": "C.UTF-8",
                "TERM": "xterm-256color",
            }
            os.execve(nvim, [nvim, "--clean", "-n", "-i", "NONE", str(fixture)], env)
        engine = Engine(engine_path)
        offset = None
        data = bytearray()
        count = 0
        sent = False
        reaped = False
        try:
            engine.feed(SEED)
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if select.select([fd], [], [], 0.05)[0]:
                    try:
                        part = os.read(fd, 65536)
                    except OSError as exc:
                        if exc.errno == errno.EIO:
                            break
                        raise
                    if not part:
                        break
                    data.extend(part)
                    reply = engine.feed(part)
                    if reply:
                        os.write(fd, reply)
                        count += len(reply)
                if offset is None and b"NVIMFIX" in data and engine.state()["alt"]:
                    offset = len(data)
                    engine.resize()
                    winsize(fd, 32, 61)
                    redraw_from = offset
                if offset is not None and not sent and b"NVIMFIX" in data[redraw_from:]:
                    os.write(fd, b"ggiAPP-\x1b:wq\r")
                    sent = True
            for _ in range(50):
                done, status = os.waitpid(pid, os.WNOHANG)
                if done:
                    reaped = True
                    break
                time.sleep(0.01)
            if not reaped:
                raise TimeoutError("Neovim did not exit")
            assert (
                os.waitstatus_to_exitcode(status) == 0 and offset is not None and sent
            )
            assert fixture.read_bytes() == ("APP-" + original).encode()
            result = replay(engine_path, bytes(data), offset, "nvim")
            result.update(file_exact=True, reply_bytes=count, live_final=engine.state())
            return result
        finally:
            if not reaped:
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                os.waitpid(pid, 0)
            engine.close()
            os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, required=True)
    parser.add_argument("--nvim", default="nvim")
    parser.add_argument("--raw", type=Path)
    parser.add_argument("--index", type=Path)
    args = parser.parse_args()
    if bool(args.raw) != bool(args.index):
        parser.error("supply --raw and --index together")
    engine = args.engine.resolve()
    if args.index:
        for line in args.index.read_text().splitlines():
            rec = json.loads(line)
            assert rec.get("exit") == 0 and rec.get("resized") and rec.get("sent")
            if "file_exact" in rec and not rec["file_exact"]:
                raise ValueError("Vim did not persist the expected file")
            name = rec["name"]
            result = replay(
                engine,
                (args.raw / (name + ".bin")).read_bytes(),
                rec["resize_offset"],
                name,
            )
            print(json.dumps(result), flush=True)
    nvim = shutil.which(args.nvim)
    if not nvim:
        parser.error("nvim executable not found")
    print(json.dumps(live_nvim(engine, str(Path(nvim).resolve()))))


if __name__ == "__main__":
    main()
