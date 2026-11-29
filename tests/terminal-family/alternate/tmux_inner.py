#!/usr/bin/env python3
"""Run a deterministic real tmux server/pane test on a host with Unix sockets."""

import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time


def until(fn, label):
    stop = time.monotonic() + 8
    while time.monotonic() < stop:
        if fn():
            return
        time.sleep(0.03)
    raise RuntimeError("timeout: " + label)


def fixture(root):
    def emit(s):
        os.write(1, s.encode())

    emit("\x1b[2J\x1b[HINNER-PRIMARY")
    until(lambda: (root / "enter").exists(), "request to enter")
    emit("\x1b[?1049h\x1b[HALT-ONLY")
    until(lambda: (root / "leave").exists(), "request to leave")
    emit("\x1b[?1049l")
    until(lambda: (root / "finish").exists(), "finish")


def run():
    exe = shutil.which("tmux")
    if not exe:
        raise SystemExit("tmux binary missing")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        socket = root / "tmux.sock"
        config = root / "tmux.conf"
        config.write_text(
            "set -g default-terminal tmux-256color\nsetw -g alternate-screen on\n"
        )
        ctl = [exe, "-S", str(socket), "-f", str(config)]
        env = {k: v for k, v in os.environ.items() if k != "TMUX"}

        def tm(*args):
            return subprocess.check_output([*ctl, *args], env=env, text=True, timeout=5)

        def inspect():
            return tm(
                "display-message", "-p", "-t", "audit:0.0", "#{alternate_on}"
            ).strip(), tm("capture-pane", "-p", "-t", "audit:0.0")

        def check(name, mode, present, absent):
            seen = {}

            def matches():
                state, screen = inspect()
                seen.update(stage=name, alternate_on=state, text=screen)
                return state == mode and present in screen and absent not in screen

            until(matches, name)
            return seen

        started = False
        try:
            cmd = shlex.join(
                [sys.executable, str(Path(__file__).resolve()), "--fixture", str(root)]
            )
            tm("new-session", "-d", "-x", "40", "-y", "10", "-s", "audit", cmd)
            started = True
            rows = [check("primary", "0", "INNER-PRIMARY", "ALT-ONLY")]
            (root / "enter").touch()
            rows.append(check("alternate", "1", "ALT-ONLY", "INNER-PRIMARY"))
            tm("resize-window", "-t", "audit:0", "-x", "32", "-y", "8")
            rows.append(check("resize-in-alternate", "1", "ALT-ONLY", "INNER-PRIMARY"))
            (root / "leave").touch()
            rows.append(check("restored", "0", "INNER-PRIMARY", "ALT-ONLY"))
            print(json.dumps(rows, indent=2))
            (root / "finish").touch()
        finally:
            if started:
                subprocess.run(
                    [*ctl, "kill-server"],
                    env=env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--fixture":
        fixture(Path(sys.argv[2]))
    else:
        run()
