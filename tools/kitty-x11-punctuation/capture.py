"""Observe actual Kitty PTY bytes under controlled XTest input."""
import ctypes as c
import json
import os
from pathlib import Path
import re
import select
import subprocess as sp
import sys
import time
import tty

CHORDS = {
    "left": ((), "Left"),
    "ctrl-comma": (("Control_L",), "comma"),
    "ctrl-period": (("Control_L",), "period"),
    "ctrl-shift-comma": (("Control_L", "Shift_L"), "comma"),
}


def capture(folder, flags):
    tty.setraw(0)
    os.write(1, f"\x1b[>{flags}u\x1b[?u".encode())
    deadline = time.monotonic() + 5
    query = b""
    while not re.fullmatch(rb"\x1b\[\?\d+u", query):
        timeout = deadline - time.monotonic()
        assert timeout > 0 and select.select([0], [], [], timeout)[0], query
        query += os.read(0, 4096)
    assert query == f"\x1b[?{flags}u".encode(), query
    (folder / "ready").write_text(query.hex())
    chunks = []
    deadline = time.monotonic() + 15
    while not (folder / "stop").exists():
        assert time.monotonic() < deadline
        if select.select([0], [], [], .04)[0]:
            data = os.read(0, 4096)
            assert data, "PTY closed"
            chunks.append((time.monotonic_ns(), data.hex()))
    (folder / "raw.json").write_text(json.dumps(chunks))


def xkeys():
    x = c.CDLL("libX11.so.6")
    xt = c.CDLL("libXtst.so.6")
    x.XOpenDisplay.argtypes = [c.c_char_p]
    x.XOpenDisplay.restype = c.c_void_p
    x.XStringToKeysym.argtypes = [c.c_char_p]
    x.XStringToKeysym.restype = c.c_ulong
    x.XKeysymToKeycode.argtypes = [c.c_void_p, c.c_ulong]
    x.XKeysymToKeycode.restype = c.c_ubyte
    x.XSync.argtypes = [c.c_void_p, c.c_int]
    xt.XTestFakeKeyEvent.argtypes = [c.c_void_p, c.c_uint, c.c_int, c.c_ulong]
    display = x.XOpenDisplay(None)
    assert display

    def key(name, down):
        code = x.XKeysymToKeycode(display, x.XStringToKeysym(name.encode()))
        assert code and xt.XTestFakeKeyEvent(display, code, int(down), 0), name
        x.XSync(display, 0)
    return key


def run(output):
    sp.run(["setxkbmap", "us"], check=True)
    sp.run(["xset", "r", "off"], check=True)
    key = xkeys()
    rows = []
    for flags in (0, 1, 2, 3):
        folder = output / f"flags-{flags}"
        folder.mkdir()
        title = f"kitty-oracle-flags-{flags}"
        with (folder / "kitty.log").open("wb") as log:
            child = sp.Popen(
                ["kitty", "--config", "NONE", "-o", "linux_display_server=x11",
                 "-o", "shell_integration=disabled", "-o", "clear_all_shortcuts=yes",
                 "--title", title, sys.executable, __file__, "capture", str(folder), str(flags)],
                stdout=log, stderr=sp.STDOUT,
            )
            try:
                deadline = time.monotonic() + 10
                while not (folder / "ready").exists():
                    assert child.poll() is None and time.monotonic() < deadline, title
                    time.sleep(.02)
                ids = sp.check_output(["xdotool", "search", "--sync", "--onlyvisible", "--name", f"^{title}$"], timeout=5).splitlines()
                assert len(ids) == 1, ids
                sp.run(["xdotool", "windowfocus", "--sync", ids[0]], check=True, timeout=5)
                assert sp.check_output(["xdotool", "getwindowfocus"]).strip() == ids[0]
                time.sleep(.12)
                events = {}
                for name, (mods, keyname) in CHORDS.items():
                    for mod in mods:
                        key(mod, True)
                    time.sleep(.08)
                    press = time.monotonic_ns()
                    key(keyname, True)
                    time.sleep(.18)
                    release = time.monotonic_ns()
                    key(keyname, False)
                    time.sleep(.18)
                    end = time.monotonic_ns()
                    for mod in reversed(mods):
                        key(mod, False)
                    time.sleep(.08)
                    events[name] = [press, release, end]
                (folder / "events.json").write_text(json.dumps(events, indent=2))
                (folder / "stop").touch()
                assert child.wait(timeout=5) == 0
                raw = json.loads((folder / "raw.json").read_text())
                for name, (press, release, end) in events.items():
                    rows.append({"flags": flags, "chord": name,
                                 "press_hex": "".join(v for t, v in raw if press <= t < release),
                                 "release_hex": "".join(v for t, v in raw if release <= t < end)})
                assert all(any(lo <= t < hi for lo, _, hi in events.values()) for t, _ in raw), raw
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
    (output / "observed.json").write_text(json.dumps(rows, indent=2) + "\n")
    for row in rows:
        print(json.dumps(row), flush=True)
    for row in rows:
        if row["chord"] == "left":
            assert row["press_hex"], row
            assert bool(row["release_hex"]) == bool(row["flags"] & 2), row


if __name__ == "__main__":
    if sys.argv[1] == "capture":
        capture(Path(sys.argv[2]), int(sys.argv[3]))
    else:
        run(Path(sys.argv[1]).resolve())
