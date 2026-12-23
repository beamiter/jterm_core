#!/usr/bin/env python3
"""Check native X11 key delivery to a raw PTY, independent of Codex paste handling.

python3 scripts/native-pty-burst-smoke.py --output /tmp/new-bursts anvil=/path/to/anvil
Needs Python 3.10+, Pillow, libXtst, libXi, xvfb-run, dbus-run-session, xdotool,
ImageMagick import and xset. Use a fresh output directory. Only the synthetic
input from this private Xvfb session is captured. No model or shell evaluation
is involved in the measured input.

An independent X client counts native key presses, including OS auto-repeat.
The raw terminal program records bytes before shell or CLI line editing. Compare
these records with a separate Codex submission test for paste interpretation.
"""
import argparse
import ctypes as c
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import time
import tty


def reader(out):
    """Use the terminal's actual PTY, with no extra PTY proxy or echo."""
    if not os.isatty(0):
        raise RuntimeError("Expected a terminal on stdin")
    deadline = time.monotonic() + 60
    while not (out / "go").exists():
        if time.monotonic() >= deadline:
            raise TimeoutError("No calibration request")
        time.sleep(.02)
    tty.setraw(0)
    os.write(1, b"\x1b[?1049h\x1b[?2004h\x1b[2J\x1b[HRaw PTY fixture"
                b"\x1b[6;3H\x1b[48;2;67;233;143m     \x1b[0m\x1b[H")
    with (out / "rx.jsonl").open("x", buffering=1) as stream:
        (out / "ready").touch()
        while data := os.read(0, 4096):
            stream.write(json.dumps([time.monotonic_ns(), data.hex()]) + "\n")


if __name__ == "__main__" and sys.argv[1:2] == ["--reader"]:
    reader(Path(sys.argv[2]))
    sys.exit(0)


def load_burst():
    path = Path(__file__).with_name("native-codex-burst-smoke.py")
    spec = importlib.util.spec_from_file_location("burst", path)
    module = importlib.util.module_from_spec(spec)
    previous = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


burst = load_burst()
sidebar = burst.sidebar
clock = burst.clock
SPECIAL = {"Left": b"\x1b[D", "Right": b"\x1b[C", "Up": b"\x1b[A",
           "Down": b"\x1b[B", "BackSpace": b"\x7f", "Return": b"\r", "space": b" "}
ALPHABET = "abcdefghijklm0123456789nopqrstuvwxyz"


def cases():
    yield "type-128", list((ALPHABET * 4)[:128]) + ["Return"]
    yield "navigation", [*"az09", "Left", "Left", "BackSpace", "x", "Right", "space",
                         "Up", "Down", "BackSpace", "Return"] * 8
    yield "repeat-taps", ["k"] * 256 + ["Return"]
    yield "type-513", list((ALPHABET * 15)[:513]) + ["Return"]
    yield "hold", ["h"]


def prepare(out):
    out.mkdir(mode=0o700)
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH", "VK_DRIVER_FILES") if k in os.environ}
    for key, name in {"HOME": "home", "XDG_CONFIG_HOME": "config", "XDG_DATA_HOME": "data",
                      "XDG_STATE_HOME": "state", "XDG_RUNTIME_DIR": "runtime",
                      "XDG_CACHE_HOME": "cache"}.items():
        (out / name).mkdir(mode=0o700)
        env[key] = str(out / name)
    work = out / "work"
    work.mkdir()
    launcher = out / "fixture-shell"
    command = [sys.executable, str(Path(__file__).resolve()), "--reader", str(out)]
    launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + "\n")
    launcher.chmod(0o700)
    env.update(LANG="C.UTF-8", TERM="xterm-256color", SHELL=str(launcher))
    return env, work


class XIEventMask(c.Structure):
    _fields_ = [("deviceid", c.c_int), ("mask_len", c.c_int), ("mask", c.c_void_p)]


class XGenericEventCookie(c.Structure):
    _fields_ = [("type", c.c_int), ("serial", c.c_ulong), ("send_event", c.c_int),
                ("display", c.c_void_p), ("extension", c.c_int), ("evtype", c.c_int),
                ("cookie", c.c_uint), ("data", c.c_void_p)]


class XIKeyboardEvent(c.Structure):
    _fields_ = XGenericEventCookie._fields_[:6] + [
        ("time", c.c_ulong), ("deviceid", c.c_int), ("sourceid", c.c_int), ("detail", c.c_int)]


class XKeyEvent(c.Structure):
    _fields_ = XGenericEventCookie._fields_[:4] + [
        ("window", c.c_ulong), ("root", c.c_ulong), ("subwindow", c.c_ulong),
        ("time", c.c_ulong), ("x", c.c_int), ("y", c.c_int), ("x_root", c.c_int),
        ("y_root", c.c_int), ("state", c.c_uint), ("keycode", c.c_uint)]


class NativeKeys(burst.Keyboard):
    def __init__(self, desktop, app_name):
        super().__init__(desktop)
        x = self.x
        x.XStringToKeysym.argtypes = [c.c_char_p]
        x.XStringToKeysym.restype = c.c_ulong
        x.XSync.argtypes = [c.c_void_p, c.c_int]
        x.XCheckTypedEvent.argtypes = [c.c_void_p, c.c_int, c.c_void_p]
        x.XGetEventData.argtypes = x.XFreeEventData.argtypes = [c.c_void_p, c.c_void_p]
        # XI2 subscriptions suppress core KeyPress events on the same window.
        # Observe each backend using its native protocol, not a root grab.
        if app_name in ("ember", "frost"):
            x.XSelectInput.argtypes = [c.c_void_p, c.c_ulong, c.c_long]
            x.XSelectInput(self.display, self.focus, 1)
        else:
            xi = c.CDLL("libXi.so.6")
            xi.XIQueryVersion.argtypes = [c.c_void_p, c.c_void_p, c.c_void_p]
            xi.XISelectEvents.argtypes = [c.c_void_p, c.c_ulong, c.c_void_p, c.c_int]
            if xi.XIQueryVersion(self.display, c.byref(c.c_int(2)), c.byref(c.c_int(0))):
                raise RuntimeError("XInput 2 required")
            bits = c.c_ubyte(1 << 2)
            mask = XIEventMask(1, 1, c.addressof(bits))
            if xi.XISelectEvents(self.display, self.focus, c.byref(mask), 1):
                raise RuntimeError("XISelectEvents failed")
        x.XSync(self.display, 0)
        desktop.command("xset", "r", "rate", "150", "40")

    def keycode(self, name):
        sym = self.x.XStringToKeysym(name.encode())
        code = self.x.XKeysymToKeycode(self.display, sym)
        if not code:
            raise ValueError(name)
        return code

    def inject(self, keys, hold):
        if self.focused() != self.focus:
            raise RuntimeError("Native window lost keyboard focus")
        codes = [self.keycode(k) for k in keys]
        stamps = []
        self.hold_dispatch = None
        if hold and len(codes) != 1:
            raise ValueError("Hold timing requires one key")
        for code in codes:
            stamps.append(clock())
            for pressed in (1, 0):
                if hold and not pressed:
                    up_started = clock()
                if not self.xt.XTestFakeKeyEvent(self.display, code, pressed, 0):
                    raise RuntimeError("XTEST key injection failed")
                if hold and pressed:
                    self.x.XFlush(self.display)
                    down_flushed = clock()
                    time.sleep(.65)
            self.x.XFlush(self.display)
            if hold:
                self.hold_dispatch = dict(down_flushed_ns=down_flushed,
                                          up_started_ns=up_started,
                                          up_flushed_ns=clock())
        self.x.XSync(self.display, 0)
        observed = []
        event = (c.c_long * 24)()
        while self.x.XCheckTypedEvent(self.display, 2, c.byref(event)):
            observed.append(XKeyEvent.from_buffer(event).keycode)
        while self.x.XCheckTypedEvent(self.display, 35, c.byref(event)):
            if self.x.XGetEventData(self.display, c.byref(event)):
                try:
                    cookie = XGenericEventCookie.from_buffer(event)
                    if cookie.evtype == 2:
                        observed.append(XIKeyboardEvent.from_address(cookie.data).detail)
                finally:
                    self.x.XFreeEventData(self.display, c.byref(event))
        return stamps, codes, observed


def receive(path):
    rows = path.read_bytes().splitlines(keepends=True)
    return [(ns, bytes.fromhex(data)) for ns, data in
            (json.loads(row) for row in rows if row.endswith(b"\n"))]


def trial(board, path, name, keys, number, offset, timeout):
    # Carry the exact read position forward. Late or duplicate bytes between
    # two trials must never vanish by resampling the offset before injection.
    hold = name == "hold"
    stamps, codes, observed = board.inject(keys, hold)
    physical = len(codes)
    if hold:
        codes *= len(observed)
        keys *= len(observed)
    expected = b"".join(SPECIAL.get(k, k.encode()) for k in keys)
    deadline = clock() + timeout * 1_000_000_000
    while True:
        chunks = receive(path)[offset:]
        got = b"".join(data for _, data in chunks)
        if clock() >= deadline or (len(got) >= len(expected) and chunks
                                   and clock() - chunks[-1][0] >= 180_000_000):
            break
        time.sleep(.012)
    valid = codes == observed and (not hold or len(observed) > 2)
    row = dict(case=name, round=number, x11_ok=valid, x11_presses=len(observed),
               physical_presses=physical, expected_hex=expected.hex(), actual_hex=got.hex(),
               expected_bytes=len(expected), received_bytes=len(got), timeout_s=timeout,
               first_to_last_ms=round((chunks[-1][0] - stamps[0]) / 1e6, 3) if chunks else None,
               ok=valid and got == expected)
    return row, offset + len(chunks)


def run(name, binary, out, args):
    env, work = prepare(out)
    with sidebar.native_app(name, binary, out, env, work, args.mode, args.ember_renderer) as (app, env):
        desktop = sidebar.NativeWindow(app, env, out, (1592, 850))
        if name == "aether":
            desktop.key("ctrl+shift+t")
            time.sleep(1.5)

            def ready():
                with burst.Image.open(desktop.screenshot("initial")) as im:
                    return im.convert("L").crop((90, 120, 920, 480)).getextrema()[1] > 50

            sidebar.wait_for(ready, "Aether terminal", app, timeout=40)
            desktop.type(shlex.join(["env", env["SHELL"]]), delay="4")
            desktop.key("Return")
        (out / "go").touch()
        sidebar.wait_for((out / "ready").exists, "raw PTY", app)
        sidebar.capture_colors(desktop, "pty-ready", (sidebar.MARKS[0],))
        desktop.click(610, 315)
        time.sleep(.3)
        board = NativeKeys(desktop, name)
        path = out / "rx.jsonl"
        rows = []
        try:
            _, sent, received = board.inject(["q"], False)
            if sent != received:
                raise RuntimeError(f"Missing X11 calibration event: {sent} != {received}")
            warmup = sidebar.wait_for(lambda: receive(path), "raw PTY warmup", app, timeout=6)
            if b"".join(data for _, data in warmup) != b"q":
                raise RuntimeError("Unexpected raw PTY warmup bytes")
            offset = len(warmup)
            with (out / "trials.jsonl").open("x", buffering=1) as log:
                for number in range(1, args.rounds + 1):
                    for case, keys in cases():
                        row, offset = trial(board, path, case, keys, number, offset, args.timeout)
                        rows.append(row)
                        log.write(json.dumps(row) + "\n")
                        print(name, case, row["x11_presses"], row["expected_bytes"], row["received_bytes"],
                              "ok" if row["ok"] else "FAILED", flush=True)
        finally:
            board.close()
        return {"passed": sum(r["ok"] for r in rows), "total": len(rows),
                "expected_bytes": sum(r["expected_bytes"] for r in rows),
                "received_bytes": sum(r["received_bytes"] for r in rows)}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=12, help="read deadline per trial, seconds")
    parser.add_argument("--mode", default="block", choices=("block", "chat", "unified", "vte"))
    parser.add_argument("--ember-renderer", default="wgpu", choices=("wgpu", "glow"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    if min(args.rounds, args.timeout) < 1:
        parser.error("provide positive rounds and timeout")
    targets = {}
    for entry in args.frontends:
        name, sep, path = entry.partition("=")
        if not sep or name not in sidebar.APPS or name in targets or not os.access(path, os.X_OK):
            parser.error(f"invalid frontend executable {entry!r}")
        targets[name] = Path(path).resolve()
    if not os.environ.pop("JTERM_PRIVATE_PTY_TEST", ""):
        env = os.environ.copy()
        for key in ("WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        env["JTERM_PRIVATE_PTY_TEST"] = "1"
        return subprocess.call(["xvfb-run", "-a", "-s", "-screen 0 1700x1100x24",
                                "dbus-run-session", "--", sys.executable, *sys.argv], env=env)
    if os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in {"", "0"}:
        parser.error("launch inside a private Xvfb session")
    if c.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(c.get_errno(), "Could not become a child subreaper")
    output = args.output.resolve()
    os.umask(0o077)
    output.mkdir(parents=True, exist_ok=False)
    results = {}
    for name, binary in targets.items():
        digest = hashlib.sha256()
        with binary.open("rb") as executable:
            for chunk in iter(lambda: executable.read(1024 * 1024), b""):
                digest.update(chunk)
        summary = run(name, binary, output / name, args)
        results[name] = dict(summary, binary_sha256=digest.hexdigest())
        (output / "summary.json").write_text(json.dumps(results, indent=2) + "\n")
    return int(any(s["passed"] != s["total"] for s in results.values()))


if __name__ == "__main__":
    sys.exit(main())
