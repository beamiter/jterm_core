#!/usr/bin/env python3
r"""Hold Quick Select shortcuts past dismissal on a private native desktop.

python3 scripts/native-quick-select-hold-smoke.py --output /tmp/new-holds \
    ember=/path/to/ember frost=/path/to/frost
Use --case slot for Alt+1 in isolation. For native Wayland add --backend
wayland --pointer-client /path/to/native-pointer with native-keyboard beside
it. This uses the private seats and dependencies of native-quick-select-smoke.py
plus xset on X11. The script records only synthetic input in a raw PTY.

Check that each unmodified key actually repeats. Then release the modifiers
before the main key, leave it down after the copy and compare the clipboard
and PTY bytes. A new press of the same key must reach the PTY exactly once.
"""
from contextlib import contextmanager, ExitStack
import importlib.util
import json
from pathlib import Path
import sys
import time


def load(name):
    path = Path(__file__).with_name(name + ".py")
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    previous = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


quick = load("native-quick-select-smoke")
sidebar = quick.sidebar
# Only the Python traceback matches "code". Its path includes a space and
# non-ASCII text, and differs from both the original spelling and file name.
CASES = {
    "slot": ("1", ("Alt_L",), quick.PYTHON),
    "names": ("n", ("Alt_L",), "code.py"),
    "paths": ("Return", ("Control_L", "Shift_L"), "/work/项目 甲/code.py"),
    "json": ("Return", ("Shift_L",), json.dumps([quick.PYTHON], ensure_ascii=False)),
    "lines": ("Return", ("Control_L",), quick.PYTHON),
    "enter": ("Return", (), quick.PYTHON),
}


class Keyboard:
    def __init__(self, desktop, args):
        self.desktop = desktop
        self.board = None
        if args.backend == "wayland":
            # Use one stable US keymap. Replacing devices between key-down
            # and key-up would invalidate a physical repeat test.
            board = load("native-pty-burst-smoke").WaylandKeys
            self.board = board(desktop, args.pointer_client.with_name("native-keyboard"))
            self.codes = self.board.codes | {"Alt_L": 56, "Control_L": 29, "Shift_L": 42}
            desktop.app.fixtures.callback(self.board.close)
        else:
            desktop.command("xset", "r", "rate", "220", "35")

    def change(self, key, pressed):
        if self.board:
            self.board.transition(self.codes[key], pressed)
        else:
            self.desktop.command("xdotool", "keydown" if pressed else "keyup", key)

    @contextmanager
    def down(self, key):
        self.change(key, True)
        try:
            yield
        finally:
            self.change(key, False)

    def send(self, key, modifiers=(), *, hold=False, wait_for_copy=None):
        if self.board:
            self.board.focused()
        with ExitStack() as pressed:
            for modifier in modifiers:
                pressed.enter_context(self.down(modifier))
            with self.down(key):
                if hold:
                    time.sleep(.08)
                    pressed.close()
                    if wait_for_copy:
                        wait_for_copy()
                    time.sleep(.60)


def key_bytes(key):
    return b"\r" if key == "Return" else key.encode()


def calibrate(keyboard, key, received, sent):
    keyboard.send(key, hold=True)
    time.sleep(.25)
    actual = received.read_bytes()
    bare = actual[len(sent):]
    if not actual.startswith(sent) or len(bare) < 3 or bare != key_bytes(key) * len(bare):
        raise RuntimeError(f"Bare {key} did not repeat correctly: {bare!r}")
    return actual, len(bare) - 1


def trial(desktop, keyboard, case, received, sent):
    key, modifiers, expected = CASES[case]
    sidebar.write_clipboard(desktop, quick.SENTINEL)
    sidebar.wait_for(lambda: sidebar.read_clipboard(desktop) == quick.SENTINEL,
                     "private clipboard", desktop.app, timeout=4)
    keyboard.send("space", ("Control_L", "Shift_L"))
    time.sleep(.45)
    for letter in "code":
        keyboard.send(letter)
        time.sleep(.035)
    time.sleep(.22)
    desktop.screenshot(case + "-picker")

    def copied():
        sidebar.wait_for(lambda: sidebar.read_clipboard(desktop) not in (None, quick.SENTINEL),
                         case + " copy while held", desktop.app, timeout=8)

    keyboard.send(key, modifiers, hold=True, wait_for_copy=copied)
    time.sleep(.25)
    actual = received.read_bytes()
    if actual != sent:
        raise RuntimeError(f"{case} leaked PTY bytes {actual[len(sent):]!r} before a new press")
    clipboard = sidebar.read_clipboard(desktop)
    if clipboard != expected:
        raise RuntimeError(f"{case} expected {expected!r}, got {clipboard!r}")
    keyboard.send(key)
    keyboard.send("z")
    want = sent + key_bytes(key) + b"z"
    sidebar.wait_for(lambda: received.stat().st_size >= len(want), case + " fresh input",
                     desktop.app, timeout=5)
    time.sleep(.25)
    actual = received.read_bytes()
    if actual != want:
        raise RuntimeError(f"{case} expected fresh {want[len(sent):]!r}, got {actual[len(sent):]!r}")
    if sidebar.read_clipboard(desktop) != expected:
        raise RuntimeError(f"{case} clipboard changed after key release")
    return want


def run(desktop, name, args, sent):
    keyboard = Keyboard(desktop, args)
    received = desktop.output / "received"
    cases = args.case or list(CASES)
    repeats = {}
    for key in dict.fromkeys(CASES[case][0] for case in cases):
        sent, repeats[key] = calibrate(keyboard, key, received, sent)
        print(name, "bare", key, repeats[key], "repeats", flush=True)
    for case in cases:
        sent = trial(desktop, keyboard, case, received, sent)
        print(name, case, "ok", flush=True)
    return dict(passed=cases, bare_repeats=repeats, pty_bytes=len(sent), backend=args.backend,
                pid=desktop.app.pid, window=desktop.window)


if __name__ == "__main__":
    sys.exit(quick.main(hold_test=run, cases=CASES, description=__doc__))
