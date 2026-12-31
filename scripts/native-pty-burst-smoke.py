#!/usr/bin/env python3
"""Check native desktop key delivery to a raw PTY, independent of Codex paste handling.

python3 scripts/native-pty-burst-smoke.py --output /tmp/new-bursts anvil=/path/to/anvil
Use --job-control --rounds 3 to verify foreground Ctrl+C and resumed
input after launching with SIGINT and SIGQUIT both ignored and blocked.
Use --stream-lines 8192 --timeout 90 for a separate primary-screen test
that types during colored output and verifies the final painted marker.
For a changing load, try --stream-lines 1024,32768,4096 --workload mixed
--cadence-ms 25. Each round measures keys sent while the writer was active.
Add --async-capture to keep typing while one worker samples the final frame.
On X11, add --memory-capture to defer PNG encoding until after the final key.
Compare only like sampling modes. The recorded intervals include scheduler jitter.
The capture_key_ms summary counts successful data keys dispatched through
completion of the first matching screenshot, including later PTY receipts.
The post_write_key_ms subset covers keys dispatched after the writer finished.
Use --frost-renderer tiny-skia to select the CPU backend in the isolated
child. The default leaves backend selection to Frost.
X11 uses Python 3.10+, Pillow, libXtst, libXi, xvfb-run, dbus-run-session,
xdotool, ImageMagick import and xset. For native Wayland pass --backend wayland
--pointer-client /path/to/native-pointer with native-keyboard in the same
directory. Only synthetic input on the private seat is captured.

An independent X client counts native key presses, including OS auto-repeat.
On Wayland the toolkit generates repeats. Report them separately from the
four fixed-length byte comparisons and verify input after the key release.
The raw terminal program records bytes before shell or CLI line editing. Compare
these records with a separate Codex submission test for paste interpretation.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
import ctypes as c
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import subprocess
import sys
import threading
import time
import tty


STREAM_READY = b"\x1b[2J\x1b[4;8H\x1b[48;2;67;233;143m          \x1b[0m   READY\r\n"
STREAM_END = b"\x1b[48;2;232;113;28m          \x1b[0m   FINAL AUDIT\r\n"


def write_all(data):
    remaining = memoryview(data)
    while remaining:
        count = os.write(1, remaining)
        if not count:
            raise OSError("PTY write made no progress")
        remaining = remaining[count:]


def stream_lines(value):
    try:
        counts = [int(item) for item in value.split(",")]
    except ValueError:
        raise argparse.ArgumentTypeError("--stream-lines expects N or N,N,...") from None
    if min(counts) < 1:
        raise argparse.ArgumentTypeError("--stream-lines must be positive")
    return counts[0] if len(counts) == 1 else counts


def round_lines(lines, number):
    return lines[number - 1] if isinstance(lines, list) else lines


def stream_rows(workload):
    # Keep byte counts equal for the ASCII and Unicode controls. The latter
    # also exercises a keycap, a ZWJ cluster and a decomposed accent.
    if workload == "plain":
        return [(f"{i:04} checking local cache ./src/modules/tests/probe-{i:03}.rs:42:11 "
                 "complete OK status=success completed 128 unit tests with code 0\r\n").encode()
                for i in range(128)]
    if workload == "wide":
        return [(f"{i:04} 编译项目 ./src/路径/测试-{i:03}.rs:42:11 "
                 "检查本地缓存与单元测试 已完成任务 1️⃣ 👩🏽‍💻 e\u0301\r\n").encode()
                for i in range(128)]
    if workload != "rgb":
        raise ValueError(f"Unknown workload {workload!r}")
    rows = []
    for i in range(128):
        bars = b"".join(b"\x1b[38;2;" + (b"50;200;230" if i & (1 << bit) else b"240;190;40")
                        + b"m|" for bit in range(10))
        rows.append(b"\x1b[38;2;241;88;200m>>" + bars
                    + b"\x1b[0m output load sample 0123456789 /tmp/probe.rs:42:11\r\n")
    return rows


def stream_output(out, lines, rounds, workload="rgb"):
    # Reuse a bounded block per row type even for a million-line run.
    # The reader must still be able to timestamp keys if the writer blocks.
    kinds = ("plain", "wide") * 2 if workload == "mixed" else (workload,)
    rows = {kind: stream_rows(kind) for kind in set(kinds)}
    blocks = {kind: b"".join(group) for kind, group in rows.items()}
    for number in range(1, rounds + 1):
        length, extra = divmod(round_lines(lines, number), len(kinds))
        phases = []
        for index, kind in enumerate(kinds):
            count = length + (index < extra)
            if count:
                repeats, remainder = divmod(count, len(rows[kind]))
                phases.append((blocks[kind], repeats, b"".join(rows[kind][:remainder])))
        name = out / f"stream-{number}"
        if number > 1:
            while not name.with_suffix(".reset").exists():
                time.sleep(.01)
            write_all(STREAM_READY)
        while not name.with_suffix(".go").exists():
            time.sleep(.005)
        start = time.monotonic_ns()
        name.with_suffix(".started").touch()
        written = 0
        starts = []
        for block, repeats, tail in phases:
            starts.append(time.monotonic_ns())
            for _ in range(repeats):
                write_all(block)
            write_all(tail)
            written += repeats * len(block) + len(tail)
        write_all(STREAM_END)
        stats = dict(write_started_ns=start, write_finished_ns=time.monotonic_ns(),
                     output_bytes=written + len(STREAM_END), workload=workload,
                     phase_started_ns=starts)
        tmp = name.with_suffix(".tmp")
        tmp.write_text(json.dumps(stats))
        tmp.replace(name.with_suffix(".json"))


def reader(out, lines=None, rounds=1, workload="rgb", *, job_control=False):
    """Use the terminal's actual PTY, with no extra PTY proxy or echo."""
    if not os.isatty(0):
        raise RuntimeError("Expected a terminal on stdin")
    deadline = time.monotonic() + 60
    while not (out / "go").exists():
        if time.monotonic() >= deadline:
            raise TimeoutError("No calibration request")
        time.sleep(.02)
    if job_control:
        import native_job_control
        return native_job_control.reader(out, rounds, STREAM_READY)
    tty.setraw(0)
    if lines:
        write_all(STREAM_READY)
        threading.Thread(target=stream_output, args=(out, lines, rounds, workload), daemon=True).start()
    else:
        os.write(1, b"\x1b[?1049h\x1b[?2004h\x1b[2J\x1b[HRaw PTY fixture"
                    b"\x1b[6;3H\x1b[48;2;67;233;143m     \x1b[0m\x1b[H")
    with (out / "rx.jsonl").open("x", buffering=1) as stream:
        (out / "ready").touch()
        while data := os.read(0, 4096):
            stream.write(json.dumps([time.monotonic_ns(), data.hex()]) + "\n")


if __name__ == "__main__" and sys.argv[1:2] == ["--job-reader"]:
    reader(Path(sys.argv[2]), rounds=int(sys.argv[3]), job_control=True)
    sys.exit(0)


if __name__ == "__main__" and sys.argv[1:2] == ["--reader"]:
    reader(Path(sys.argv[2]), stream_lines(sys.argv[3]) if len(sys.argv) > 3 else None,
           int(sys.argv[4]) if len(sys.argv) > 4 else 1,
           sys.argv[5] if len(sys.argv) > 5 else "rgb")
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
# A software-rendered client may deliver an in-flight frame after key-up.
# Bound this by the PTY clock, independently of the longer burst timeout.
RELEASE_GRACE_NS = 500_000_000


def cases():
    yield "type-128", list((ALPHABET * 4)[:128]) + ["Return"]
    yield "navigation", [*"az09", "Left", "Left", "BackSpace", "x", "Right", "space",
                         "Up", "Down", "BackSpace", "Return"] * 8
    yield "repeat-taps", ["k"] * 256 + ["Return"]
    yield "type-513", list((ALPHABET * 15)[:513]) + ["Return"]
    yield "hold", ["h"]


def prepare(out, stream_lines=None, rounds=1, *, integrated_mode=None, workload="rgb",
            job_control=False):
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
    command = [sys.executable, "-B", str(Path(__file__).resolve())]
    if job_control:
        command.extend(["--job-reader", str(out), str(rounds)])
    else:
        command.extend(["--reader", str(out)])
    if stream_lines:
        counts = ",".join(map(str, stream_lines)) if isinstance(stream_lines, list) else str(stream_lines)
        command.extend([counts, str(rounds), workload])
    launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + "\n")
    launcher.chmod(0o700)
    env.update(LANG="C.UTF-8", TERM="xterm-256color", SHELL=str(launcher))
    if integrated_mode:
        # Keep the integrated jsh session. Launch the reader as a command,
        # since opening a plain terminal tab would silently change modes.
        env.update(AETHER_STARTUP=integrated_mode, SHELL="/bin/bash",
                   PATH=str(out) + os.pathsep + env.get("PATH", os.defpath))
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
    backend = "x11"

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


class WaylandKeys:
    """One virtual device with a stable US keymap and a roundtrip per transition."""

    backend = "wayland"
    codes = {"Left": 105, "Right": 106, "Up": 103, "Down": 108,
             "BackSpace": 14, "Return": 28, "space": 57}
    for row, start in (("1234567890", 2), ("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)):
        codes.update(zip(row, range(start, start + len(row))))

    def __init__(self, desktop, client):
        self.desktop = desktop
        keymap = desktop.output / "keyboard.xkb"
        keymap.write_text("""xkb_keymap {
 xkb_keycodes { include "evdev+aliases(qwerty)" };
 xkb_types { include "complete" };
 xkb_compatibility { include "complete" };
 xkb_symbols { include "pc+us+inet(evdev)" };
};
""")
        with (desktop.output / "keyboard.log").open("w") as log:
            self.device = subprocess.Popen([client, "--stream", keymap], env=desktop.env, text=True,
                                           stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log)
        try:
            self.ack("ready")
        except BaseException:
            self.close()
            raise

    def ack(self, expected):
        stream = self.device.stdout
        if not select.select([stream], [], [], 5)[0] or stream.readline().strip() != expected:
            raise RuntimeError(f"Wayland keyboard missed {expected!r}, see keyboard.log")

    def transition(self, code, pressed):
        self.device.stdin.write(f"{code} {int(pressed)}\n")
        self.device.stdin.flush()
        self.ack("ok")

    def focused(self):
        node = self.desktop.window_node()
        if (not node or node["id"] != self.desktop.window or not node["focused"]
                or node["pid"] != self.desktop.app.pid or node["shell"] != "xdg_shell"):
            raise RuntimeError("Native Wayland window lost keyboard focus")

    def inject(self, keys, hold, *, path=None, offset=0, timeout=12):
        if hold:
            raise ValueError("Use the client-side repeat probe on Wayland")
        self.focused()
        codes = [self.codes[key] for key in keys]
        stamps, acknowledged = [], []
        # Bound the entire dispatch as well as each drain. A slow series
        # of successful compositor roundtrips must not consume the next
        # group's whole PTY read budget.
        budget = timeout * 1_000_000_000
        dispatch_deadline = clock() + 2 * budget
        expected = 0
        for key, code in zip(keys, codes):
            # Sway's libwayland disconnects a client whose output queue
            # crosses 4096 bytes. A press/release already costs 48 bytes.
            # Bound in-flight input without consuming or resetting receipts:
            # trial() still checks the entire concatenated stream exactly.
            if path and stamps and len(stamps) % 48 == 0:
                deadline = min(dispatch_deadline, clock() + budget)
                while sum(len(data) for _, data in receive(path)[offset:]) < expected:
                    if clock() >= deadline:
                        raise TimeoutError(f"Wayland PTY stalled at a burst boundary ({expected} bytes)")
                    time.sleep(.005)
            stamps.append(clock())
            if stamps[-1] >= dispatch_deadline:
                raise TimeoutError("Wayland keyboard dispatch timed out")
            self.transition(code, True)
            self.transition(code, False)
            acknowledged.append(code)
            expected += len(SPECIAL.get(key, key.encode()))
        return stamps, codes, acknowledged

    def close(self):
        # EOF lets the fixture release any held keys before destroying the device.
        self.device.stdin.close()
        try:
            self.device.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.device.kill()
            self.device.wait()
        finally:
            self.device.stdout.close()


def receive(path):
    rows = path.read_bytes().splitlines(keepends=True)
    return [(ns, bytes.fromhex(data)) for ns, data in
            (json.loads(row) for row in rows if row.endswith(b"\n"))]


def read_until_quiet(path, offset, minimum, timeout, *, since=0):
    deadline = clock() + timeout * 1_000_000_000
    while True:
        chunks = receive(path)[offset:]
        got = b"".join(data for _, data in chunks)
        if len(got) >= minimum and chunks and clock() - max(since, chunks[-1][0]) >= 180_000_000:
            return chunks, got, True
        if clock() >= deadline:
            return chunks, got, False
        time.sleep(.012)


def wayland_hold(board, path, number, offset, timeout):
    # The compositor sends one press and one release. The toolkit owns the
    # repeat timer, so there is no independent exact repeat count as on X11.
    board.focused()
    first = clock()
    board.transition(board.codes["h"], True)
    down_acked = clock()
    try:
        time.sleep(.65)
        before_release = b"".join(data for _, data in receive(path)[offset:])
    finally:
        up_started = clock()
        board.transition(board.codes["h"], False)
    # The last PTY read can precede the compositor's release acknowledgement
    # by several frames. Only a quiet interval *after* release counts.
    released = clock()
    chunks, held, quiet = read_until_quiet(path, offset, 3, timeout, since=released)
    last_delay = max(0, chunks[-1][0] - released) if chunks else 0
    offset += len(chunks)
    # A following distinct key proves delivery resumed and catches repeats
    # arriving after the release, including when this is the final trial.
    board.inject(["z"], False)
    chunks, probe, settled = read_until_quiet(path, offset, 1, timeout)
    valid = len(before_release) >= 3 and held == b"h" * len(held)
    row = dict(case="hold", round=number, physical_presses=1, wayland_acks=1,
               first_ns=first, last_ns=first, injected_ns=released,
               hold_dispatch=dict(down_flushed_ns=down_acked, up_started_ns=up_started,
                                  up_flushed_ns=released),
               before_release_hex=before_release.hex(), actual_hex=held.hex(),
               hold_repeats=max(0, len(before_release) - 1), after_release_hex=probe.hex(),
               release_ack_ns=released, last_input_after_release_ns=last_delay,
               hold_released=quiet and last_delay <= RELEASE_GRACE_NS and settled and probe == b"z",
               timeout_s=timeout)
    row["ok"] = valid and row["hold_released"]
    return row, offset + len(chunks)


def trial(board, path, name, keys, number, offset, timeout):
    # Carry the exact read position forward. Late or duplicate bytes between
    # two trials must never vanish by resampling the offset before injection.
    hold = name == "hold"
    if hold and board.backend == "wayland":
        return wayland_hold(board, path, number, offset, timeout)
    if board.backend == "wayland":
        stamps, codes, observed = board.inject(keys, hold, path=path, offset=offset, timeout=timeout)
    else:
        stamps, codes, observed = board.inject(keys, hold)
    injected = clock()
    physical = len(codes)
    if hold:
        codes *= len(observed)
        keys *= len(observed)
    expected = b"".join(SPECIAL.get(k, k.encode()) for k in keys)
    chunks, got, quiet = read_until_quiet(path, offset, len(expected), timeout)
    valid = codes == observed and (not hold or len(observed) > 2)
    row = dict(case=name, round=number,
               physical_presses=physical, expected_hex=expected.hex(), actual_hex=got.hex(),
               expected_bytes=len(expected), received_bytes=len(got), timeout_s=timeout,
               first_to_last_ms=round((chunks[-1][0] - stamps[0]) / 1e6, 3) if chunks else None,
               ok=valid and quiet and got == expected)
    if board.backend == "wayland":
        row.update(wayland_acks=len(observed), first_ns=stamps[0], last_ns=stamps[-1],
                   injected_ns=injected)
    else:
        row.update(x11_ok=valid, x11_presses=len(observed))
    return row, offset + len(chunks)


def stream_marker(path):
    with sidebar.Image.open(path) as image:
        return stream_marker_pixels(image)


def stream_marker_pixels(image):
    # Some primary-screen renderers tint backgrounds. Require a solid bar,
    # not just scattered orange pixels from text or window decorations.
    channels = image.convert("RGB").split()
    r, g, b = [channel.point(lambda v: 255 if abs(v - target) <= 18 else 0)
               for channel, target in zip(channels, sidebar.MARKS[1])]
    mask = sidebar.ImageChops.darker(r, sidebar.ImageChops.darker(g, b))
    if mask.histogram()[255] < 200:
        return False
    pixels = mask.tobytes()
    return any(b"\xff" * 32 in pixels[i:i + mask.width] for i in range(0, len(pixels), mask.width))


def quantiles_ms(values):
    samples = sorted(values)

    def percentile(pct):
        return samples[(len(samples) * pct - 1) // 100] if samples else None

    return dict(count=len(samples), p50=percentile(50), p95=percentile(95),
                p99=percentile(99), max=percentile(100))


def write_key_ms(rows):
    """Nearest-rank quantiles of valid key receipts, excluding the final probe."""
    return quantiles_ms(delay for row in rows if "write_finished_ns" in row
                        for stamp, delay in zip(row["sent_ns"][:-1], row.get("key_ms", []))
                        if row["write_started_ns"] <= stamp <= row["write_finished_ns"])


def first_match(row):
    return next((sample for sample in row["frame_samples"] if sample["matched"]), None)


def capture_key_ms(rows, *, after_write=False):
    """Pool on-time rounds by dispatch cutoff, including older frame traces."""
    def delays():
        for row in rows:
            if not row["ok"]:
                continue
            if after_write and "write_finished_ns" not in row:
                continue
            match = first_match(row)
            if match is None:
                continue
            for stamp, delay in zip(row["sent_ns"][:-1], row["key_ms"]):
                if after_write and stamp <= row["write_finished_ns"]:
                    continue
                if row["write_started_ns"] <= stamp <= match["capture_ns"]:
                    yield delay

    return quantiles_ms(delays())


def disable_stream_repeat(desktop):
    # This control is only available for the private Xvfb stream probe. Do
    # not change repeat in hold tests, where generated presses are expected.
    desktop.command("xset", "r", "off")
    status = desktop.command("xset", "q").stdout
    if "auto repeat: off" not in " ".join(status.split()):
        raise RuntimeError("Could not confirm X11 auto-repeat is disabled")


class MemoryCapture:
    """Keep only the latest window pixels on the single capture worker."""
    def __init__(self, desktop):
        from PIL import ImageGrab

        self.grab = ImageGrab.grab
        self.display = desktop.env["DISPLAY"]
        # NativeWindow.screenshot targets the application window. The private
        # Xvfb window stays fixed, so resolve its root coordinates before go.
        geometry = desktop.command("xdotool", "getwindowgeometry", "--shell", desktop.window)
        fields = dict(line.split("=", 1) for line in geometry.stdout.splitlines())
        x, y, w, h = (int(fields[key]) for key in ("X", "Y", "WIDTH", "HEIGHT"))
        self.box = (x, y, x + w, y + h)
        self.last = None

    def capture(self):
        # An explicit display uses XCB independently of keyboard Xlib state.
        with self.grab(xdisplay=self.display) as root:
            x, y, right, bottom = self.box
            if not (0 <= x < right <= root.width and 0 <= y < bottom <= root.height):
                raise RuntimeError("Stream window extends outside the private X11 display")
            self.last = root.crop(self.box)
        return self.last


def sample_marker(desktop, name, memory=None):
    start = clock()
    image = memory.capture() if memory else desktop.screenshot(name)
    captured = clock()
    matched = stream_marker_pixels(image) if memory else stream_marker(image)
    return dict(start_ns=start, capture_ns=captured, checked_ns=clock(), matched=matched)


def stream_trial(board, desktop, path, lines, number, offset, timeout, *, gate=None,
                 cadence_ms=None, async_capture=False, memory_capture=False):
    if memory_capture and (board.backend != "x11" or not async_capture):
        raise ValueError("Memory capture requires asynchronous X11 sampling")
    name = path.parent / f"stream-{number}"
    if number > 1:
        name.with_suffix(".reset").touch()
    # A previous round's last frame cannot satisfy the new observation.
    ready = name.name + "-ready"
    sidebar.capture_colors(desktop, ready, sidebar.MARKS[:1],
                           valid=lambda _: not stream_marker(path.parent / f"{ready}.png"))
    memory = MemoryCapture(desktop) if memory_capture else None
    stamps, sent, observed = [], [], []
    expected = bytearray()

    def key(letter):
        times, codes, seen = board.inject([letter], False)
        stamps.extend(times)
        sent.extend(codes)
        observed.extend(seen)
        expected.extend(letter.encode())

    finished = name.with_suffix(".json")
    # Synchronize writers only after each desktop has painted a clean
    # calibration frame. Key dispatch continues independently per client.
    timing = gate(number) if gate else {}
    name.with_suffix(".go").touch()
    started = name.with_suffix(".started")
    if cadence_ms is None:
        sidebar.wait_for(started.exists, "PTY writer", desktop.app, timeout=timeout)
    else:
        # A 50 ms readiness poll can miss an entire short burst of output.
        deadline = clock() + timeout * 1_000_000_000
        while not started.exists():
            if desktop.app.poll() is not None:
                raise RuntimeError("Frontend exited before streaming output")
            if clock() >= deadline:
                raise TimeoutError("Timed out waiting for PTY writer")
            time.sleep(.001)
    deadline = clock() + timeout * 1_000_000_000
    next_key = 0
    visible = None
    samples = []
    pending = None

    def record(sample):
        samples.append(sample)
        # Only this thread observes completion. Keep the original deadline
        # tests below, including the diagnostic join after a timeout.
        sample["observed_ns"] = clock()

    # Only screenshot acquisition and the pixel check run off-thread.
    # Xlib and keyboard state stay on this thread. Never queue a second frame
    # behind a slow capture or catch up by injecting a burst of missed keys.
    with (ThreadPoolExecutor(max_workers=1) if async_capture else nullcontext()) as pool:
        while clock() < deadline:
            if desktop.app.poll() is not None:
                raise RuntimeError("Frontend exited during streaming output")
            if pending is not None and pending.done():
                sample = pending.result()
                pending = None
                record(sample)
                if sample["matched"]:
                    observed_at = sample["observed_ns"]
                    if observed_at < deadline:
                        visible = observed_at
                    break
            if clock() >= next_key:
                key("abcdefghijklmno"[len(stamps) % 15])
                next_key = (clock() + 150_000_000 if cadence_ms is None
                            else stamps[-1] + cadence_ms * 1_000_000)
            if pending is None and finished.exists():
                if pool is not None:
                    pending = pool.submit(sample_marker, desktop, name.name, memory)
                else:
                    sample = sample_marker(desktop, name.name)
                    record(sample)
                    if sample["matched"]:
                        if sample["capture_ns"] < deadline:
                            visible = sample["capture_ns"]
                        break
            interval = .002 if pending is not None else .02
            time.sleep(.02 if cadence_ms is None and pool is None else
                       min(interval, max(0, min(next_key, deadline) - clock()) / 1e9))
        if pending is not None:
            # Join before the distinct final probe. A late frame is diagnostic.
            record(pending.result())

    # The distinct final probe catches late, missing and duplicated bytes.
    key("z")
    chunks, got, quiet = read_until_quiet(path, offset, len(expected), timeout, since=clock())
    # Save the exact sample checked by the worker, even on a late or missed
    # marker or failed receipt. Never take a replacement frame after the probe.
    if memory and memory.last is not None:
        memory.last.save(name.with_suffix(".png"), compress_level=1)
    arrivals = [when for when, data in chunks for _ in data]
    valid = (sent == observed and len(stamps) == len(expected) and got == expected and quiet
             and all(end >= start for start, end in zip(stamps, arrivals)))
    row = dict(case="stream", round=number, stream_lines=lines, timeout_s=timeout,
               cadence_ms=cadence_ms or 150,
               native_ok=sent == observed, quiet=quiet,
               physical_presses=len(sent), expected_hex=expected.hex(), actual_hex=got.hex(),
               expected_bytes=len(expected), received_bytes=len(got), sent_ns=stamps,
               received_ns=arrivals, visible_ns=visible, ok=valid and visible is not None)
    row["wayland_acks" if board.backend == "wayland" else "x11_presses"] = len(observed)
    if board.backend == "x11":
        row.update(x11_expected_codes=sent, x11_observed_codes=observed)
    row.update(timing)
    row.update(async_capture=async_capture, memory_capture=memory_capture, frame_samples=samples,
               key_interval_ms=quantiles_ms(round((b - a) / 1e6, 3)
                                            for a, b in zip(stamps, stamps[1:-1])))
    if valid:
        row["key_ms"] = [round((end - start) / 1e6, 3)
                         for start, end in zip(stamps[:-1], arrivals)]
    if finished.exists():
        row.update(json.loads(finished.read_text()))
        start, end = row["write_started_ns"], row["write_finished_ns"]
        row["write_ms"] = round((end - start) / 1e6, 3)
        # A tiny burst may finish before even the first native key dispatch.
        # Record actual overlap without imposing a machine-speed threshold.
        row["keys_during_write"] = sum(start <= t <= end for t in stamps)
        row["arrivals_during_write"] = sum(start <= t <= end for t in arrivals)
        if visible is not None:
            row["total_visible_ms"] = round((visible - start) / 1e6, 3)
            row["flush_to_visible_ms"] = round((visible - end) / 1e6, 3)
    row["write_key_ms"] = write_key_ms([row])
    row["all_key_ms"] = quantiles_ms(row.get("key_ms", []))
    match = first_match(row)
    for stage in ("capture_ns", "checked_ns", "observed_ns"):
        row["first_match_" + stage] = match[stage] if match else None
    row["post_capture_keys"] = (sum(t > match["capture_ns"] for t in stamps[:-1])
                                if match else None)
    row["capture_key_ms"] = capture_key_ms([row])
    row["post_write_key_ms"] = capture_key_ms([row], after_write=True)
    return row, offset + len(chunks)


def check_aether_mode(path, mode):
    # The test profile fixes WebKit to its default theme at 1x. Check the
    # actual selected tab above its label. A new plain shell can also paint
    # a perfectly valid final marker, even when Block or Chat was requested.
    buttons = {"vte": 294, "block": 236, "unified": 176, "chat": 116}
    with sidebar.Image.open(path) as image:
        for name, offset in buttons.items():
            center = image.width - offset
            band = image.crop((center - 8, 11, center + 9, 14)).convert("RGB")
            color = (69, 105, 207) if name == mode else (34, 45, 63)
            matches = sum(all(abs(a - b) <= 16 for a, b in zip(pixel, color))
                          for pixel in band.getdata())
            if matches < band.width * band.height * .8:
                raise RuntimeError(f"Aether did not show {mode} at {path.name} ({name} tab)")


def run(name, binary, out, args):
    integrated = name == "aether" and (args.stream_lines or args.job_control) and args.mode != "vte"
    env, work = prepare(out, args.stream_lines, args.rounds, workload=args.workload,
                        integrated_mode=args.mode if integrated else None, job_control=args.job_control)
    if name == "frost" and args.frost_renderer:
        env["ICED_BACKEND"] = args.frost_renderer
    if args.job_control:
        import native_job_control
        binary = native_job_control.launcher(out, binary)
    size = (1592, 850)
    with sidebar.native_app(name, binary, out, env, work, args.mode, args.ember_renderer, args.backend,
                            initial_size=size if args.backend == "wayland" else sidebar.WINDOW_SIZE) as (app, env):
        desktop = sidebar.native_window(app, env, out, args.backend, size, args.pointer_client)
        if integrated:
            sidebar.focus_aether_prompt(desktop, args.mode)
            time.sleep(.4)
            desktop.type("fixture-shell", delay="45")
            desktop.key("Return")
        elif name == "aether":
            sidebar.open_aether_terminal(desktop)
            desktop.type(shlex.join(["env", env["SHELL"]]), delay="4")
            desktop.key("Return")
        (out / "go").touch()
        try:
            sidebar.wait_for((out / "ready").exists, "PTY readiness", app)
        except TimeoutError:
            desktop.screenshot("pty-timeout")
            raise
        sidebar.capture_colors(desktop, "pty-ready", (sidebar.MARKS[0],))
        desktop.click(610, 315)
        time.sleep(.3)
        if args.job_control:
            try:
                result = native_job_control.exercise(out, desktop, app, args, sidebar.wait_for)
                if name == "aether":
                    check_aether_mode(out / "pty-ready.png", args.mode)
                    check_aether_mode(out / "job-resumed.png", args.mode)
                print(name, "job-control", result["passed"], "ok", flush=True)
                return result
            except Exception:
                desktop.screenshot("job-failure")
                raise
        board = (WaylandKeys(desktop, args.pointer_client.with_name("native-keyboard"))
                 if args.backend == "wayland" else NativeKeys(desktop, name))
        path = out / "rx.jsonl"
        rows = []
        try:
            if args.disable_x11_repeat:
                disable_stream_repeat(desktop)
            _, sent, received = board.inject(["q"], False)
            if sent != received:
                raise RuntimeError(f"Missing calibration event: {sent} != {received}")
            warmup = sidebar.wait_for(lambda: receive(path), "raw PTY warmup", app, timeout=6)
            if b"".join(data for _, data in warmup) != b"q":
                raise RuntimeError("Unexpected raw PTY warmup bytes")
            offset = len(warmup)
            with (out / "trials.jsonl").open("x", buffering=1) as log:
                for number in range(1, args.rounds + 1):
                    for case, keys in ([("stream", None)] if args.stream_lines else cases()):
                        if case == "stream":
                            lines = round_lines(args.stream_lines, number)
                            row, offset = stream_trial(board, desktop, path, lines, number, offset,
                                                       args.timeout, cadence_ms=args.cadence_ms,
                                                       async_capture=args.async_capture,
                                                       memory_capture=args.memory_capture)
                        else:
                            row, offset = trial(board, path, case, keys, number, offset, args.timeout)
                        rows.append(row)
                        log.write(json.dumps(row) + "\n")
                        counts = ((row["hold_repeats"], "repeats") if "hold_repeats" in row else
                                  (row.get("x11_presses", row.get("wayland_acks")),
                                   row["expected_bytes"], row["received_bytes"]))
                        print(name, case, *counts, "ok" if row["ok"] else "FAILED", flush=True)
        finally:
            board.close()
        fixed = [r for r in rows if "expected_bytes" in r]
        summary = {"passed": sum(r["ok"] for r in rows), "total": len(rows),
                   "expected_bytes": sum(r["expected_bytes"] for r in fixed),
                   "received_bytes": sum(r["received_bytes"] for r in fixed),
                   "backend": args.backend, "pid": app.pid, "window": desktop.window}
        if args.stream_lines:
            summary.update(stream_lines=args.stream_lines, mode=args.mode, workload=args.workload,
                           cadence_ms=args.cadence_ms or 150, write_key_ms=write_key_ms(rows),
                           capture_key_ms=capture_key_ms(rows),
                           post_write_key_ms=capture_key_ms(rows, after_write=True),
                           async_capture=args.async_capture, memory_capture=args.memory_capture,
                           x11_repeat_disabled=args.disable_x11_repeat)
            if name == "aether":
                check_aether_mode(out / "pty-ready.png", args.mode)
                for row in rows:
                    if row["ok"]:
                        check_aether_mode(out / f"stream-{row['round']}.png", args.mode)
        elif args.backend == "wayland":
            holds = [r for r in rows if r["case"] == "hold"]
            summary.update(hold_repeats=min(r["hold_repeats"] for r in holds),
                           hold_released=all(r["hold_released"] for r in holds))
    if args.stream_lines and len(receive(path)) != offset:
        raise RuntimeError(f"Unaccounted PTY input after the final probe for {name}")
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--pointer-client", type=Path, help="native-pointer beside native-keyboard")
    parser.add_argument("--rounds", type=int, help="repeat count (default 1 or length of line list)")
    exercise = parser.add_mutually_exclusive_group()
    exercise.add_argument("--job-control", action="store_true",
                          help="verify foreground Ctrl+C and continued input after a background launch")
    exercise.add_argument("--stream-lines", type=stream_lines, metavar="N[,N,...]",
                          help="type during primary-screen output of N lines or a list of round sizes")
    parser.add_argument("--workload", choices=("rgb", "plain", "wide", "mixed"),
                        help="colored output (default), ASCII, Unicode, or alternating ASCII/Unicode")
    parser.add_argument("--cadence-ms", type=int, help="target streaming key interval (default 150 ms)")
    parser.add_argument("--async-capture", action="store_true",
                        help="measure final frames independently of streaming keyboard input")
    parser.add_argument("--memory-capture", action="store_true",
                        help="check X11 stream pixels in memory with --async-capture (Pillow XCB)")
    parser.add_argument("--disable-x11-repeat", action="store_true",
                        help="control for extra server-generated presses in private X11 stream runs")
    parser.add_argument("--timeout", type=int, default=12, help="seconds per PTY drain or final frame")
    parser.add_argument("--mode", default="block", choices=("block", "chat", "unified", "vte"))
    parser.add_argument("--ember-renderer", default="wgpu", choices=("wgpu", "glow"))
    parser.add_argument("--frost-renderer", choices=("wgpu", "tiny-skia"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    if isinstance(args.stream_lines, list):
        if args.rounds is not None and args.rounds != len(args.stream_lines):
            parser.error("--rounds must match the number of --stream-lines values")
        args.rounds = len(args.stream_lines)
    elif args.rounds is None:
        args.rounds = 1
    if min(args.rounds, args.timeout) < 1:
        parser.error("provide positive rounds and timeout")
    if args.cadence_ms is not None and args.cadence_ms < 1:
        parser.error("--cadence-ms must be positive")
    if args.memory_capture and (not args.stream_lines or not args.async_capture or args.backend != "x11"):
        parser.error("--memory-capture requires X11 with --stream-lines and --async-capture")
    if args.stream_lines is None and (args.workload or args.cadence_ms or args.async_capture):
        parser.error("--workload, --cadence-ms and --async-capture require --stream-lines")
    if args.disable_x11_repeat and (args.stream_lines is None or args.backend != "x11"):
        parser.error("--disable-x11-repeat requires an X11 stream test")
    args.workload = args.workload or "rgb"
    targets = {}
    for entry in args.frontends:
        name, sep, path = entry.partition("=")
        if (not sep or name not in sidebar.APPS or name in targets
                or not Path(path).is_file() or not os.access(path, os.X_OK)):
            parser.error(f"invalid frontend executable {entry!r}")
        targets[name] = Path(path).resolve()
    if ((args.stream_lines or args.job_control) and "aether" in targets
            and args.mode != "vte" and not shutil.which("jsh")):
        parser.error("Aether integrated output tests require jsh on PATH")
    if args.backend == "wayland":
        if not args.pointer_client:
            parser.error("Wayland requires --pointer-client /path/to/native-pointer")
        args.pointer_client = args.pointer_client.resolve()
        keyboard = args.pointer_client.with_name("native-keyboard")
        if not keyboard.is_file() or not os.access(keyboard, os.X_OK):
            parser.error("Wayland requires native-keyboard beside native-pointer")
    elif not os.environ.pop("JTERM_PRIVATE_PTY_TEST", ""):
        env = os.environ.copy()
        for key in ("WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        env["JTERM_PRIVATE_PTY_TEST"] = "1"
        return subprocess.call(["xvfb-run", "-a", "-s", "-noreset -screen 0 1700x1100x24",
                                "dbus-run-session", "--", sys.executable, *sys.argv], env=env)
    elif os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in {"", "0"}:
        parser.error("launch inside a private Xvfb session")
    if c.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(c.get_errno(), "Could not become a child subreaper")
    output = args.output.resolve()
    os.umask(0o077)
    output.mkdir(parents=True, exist_ok=False)
    session = nullcontext()
    if args.backend == "wayland":
        import native_wayland_desktop
        session = native_wayland_desktop.session(output, args.pointer_client, repeat_probe=True)
    with session:
        return check_targets(targets, output, args)


def check_targets(targets, output, args):
    results = {}
    for name, binary in targets.items():
        digest = hashlib.sha256()
        with binary.open("rb") as executable:
            for chunk in iter(lambda: executable.read(1024 * 1024), b""):
                digest.update(chunk)
        summary = run(name, binary, output / name, args)
        if name == "frost":
            summary["requested_backend"] = args.frost_renderer or "auto"
        elif name == "ember":
            summary["requested_backend"] = args.ember_renderer
        results[name] = dict(summary, binary_sha256=digest.hexdigest())
        (output / "summary.json").write_text(json.dumps(results, indent=2) + "\n")
    return int(any(s["passed"] != s["total"] for s in results.values()))


if __name__ == "__main__":
    sys.exit(main())
