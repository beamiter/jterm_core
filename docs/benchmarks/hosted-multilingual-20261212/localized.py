"""Capture localized build reports over a PTY and replay with the standard peer checks."""
import argparse
import errno
import fcntl
import gzip
import hashlib
import json
import os
from pathlib import Path
import pty
import runpy
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time

# Three two-byte alphabets, wide text, mixed normalization and emoji.
CATALOG = [
    ("Français", "Bibliothèque", "prêt"),
    ("Ελληνικά", "Ρυθμίσεις", "έτοιμο"),
    ("Русский", "Сборка", "готово"),
    ("中文", "校验全部组件", "已完成"),
    ("Čeština", "Stavění", "úspěch"),
    ("Español", "Cafetería", "revisión"),
    ("Ελληνικά", "Έλεγχος", "πρόοδος"),
    ("Українська", "Компіляція", "завершено"),
    ("English", "cafe\u0301", "done 🙂"),
]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def rows(count):
    for n in range(count):
        language, component, result = CATALOG[n % len(CATALOG)]
        yield dict(id=n, locale=language, name=component, result=result, passed=n % 7 != 0)


def record(command, cwd):
    master, slave = pty.openpty()
    environment = dict(TERM="xterm-256color", LANG="C.UTF-8", LC_ALL="C.UTF-8")
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        with subprocess.Popen(command, cwd=cwd, env=environment, stdin=subprocess.DEVNULL,
                              stdout=slave, stderr=subprocess.DEVNULL) as process:
            os.close(slave)
            slave = -1
            data = bytearray()
            deadline = time.monotonic() + 30
            try:
                while True:
                    timeout = max(0, deadline - time.monotonic())
                    if not timeout or not select.select([master], [], [], timeout)[0]:
                        raise TimeoutError(command[0])
                    try:
                        part = os.read(master, 65536)
                    except OSError as error:
                        if error.errno == errno.EIO:
                            break
                        raise
                    if not part:
                        break
                    data.extend(part)
                if process.wait(timeout=5):
                    raise RuntimeError(command)
            finally:
                if process.poll() is None:
                    process.kill()
    finally:
        os.close(master)
        if slave >= 0:
            os.close(slave)
    if not data.endswith(b"\r\n") or b"\x1b[" not in data:
        raise ValueError("expected colored, line-oriented PTY output")
    return bytes(data)


def capture(root):
    items = list(rows(512))
    (root / "build.json").write_text(json.dumps(items, ensure_ascii=False) + "\n", encoding="utf-8")
    (root / "build.log").write_text("".join(
        f"{r['id']:04} {r['locale']} | {r['name']} | status={r['result']}\n" for r in items),
        encoding="utf-8")
    # Whole-capture counts allow at least 8 MiB per trial and leave 360
    # shared rows after page pruning in the pinned Ghostty build.
    commands = [
        ("locale-jq", 45, ["jq", "--color-output", "--sort-keys", ".", "build.json"]),
        ("locale-grep", 116, ["grep", "--color=always", "-nH", "status=", "build.log"]),
    ]
    result = {}
    for key, copies, command in commands:
        tool = Path(shutil.which(command[0])).resolve()
        data = record([tool, *command[1:]], root)
        (root / key).write_bytes(data)
        result[key] = dict(command=command, executable_sha256=digest(tool.read_bytes()),
                           input_sha256=digest((root / command[-1]).read_bytes()),
                           payload_sha256=digest(data), lines=data.count(b"\r\n"),
                           bytes=len(data), repeats=copies)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe", choices=("verify", "feed", "history", "reads"))
    args, rest = parser.parse_known_args()
    folder = Path(__file__).resolve().parent
    inputs = json.loads((folder / "capture.json").read_bytes())
    if args.probe == "verify":
        with tempfile.TemporaryDirectory() as temp:
            regenerated = capture(Path(temp))
            for name, item in inputs.items():
                for field in ("input_sha256", "payload_sha256", "bytes", "lines", "repeats"):
                    if regenerated[name][field] != item[field]:
                        raise ValueError(f"{name}: changed {field}")
                print(name, "matched", regenerated[name]["payload_sha256"])
        return

    # Use the same adapters, trial rotation, depth checks and projection
    # comparisons as the eight original captures. Only the inputs change.
    scripts = {"feed": "styled-captures.py", "history": "styled-history-check.py",
               "reads": "styled-history-read.py"}
    runner = runpy.run_path(str(folder.parents[2] / "scripts/terminal-performance" / scripts[args.probe]))
    sources = runner if args.probe == "feed" else runner["SOURCES"]
    captures = sources["CAPTURES"]
    captures.clear()
    for name, item in inputs.items():
        path = folder / f"{name}.bin.gz"
        data = gzip.decompress(path.read_bytes())
        if digest(data) != item["payload_sha256"] or len(data) * item["repeats"] < 8 * 1024**2:
            raise ValueError(f"{name}: changed capture or insufficient replay size")
        captures[name] = (str(path), None, item["repeats"])
    sys.argv = [sys.argv[0], *rest]
    runner["main"]()


if __name__ == "__main__":
    main()
