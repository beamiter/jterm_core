#!/usr/bin/env python3
"""Exercise a real Aether, Anvil, Forge, Ember or Frost PTY, window, compositor and SDL audio output.

Requires Linux, xvfb-run, Bash, Pillow with XCB, NumPy, Noto Color Emoji,
FFmpeg and ffplay. Run once per binary, for example:
  python3 scripts/native-media-smoke.py ../frost/target/debug/frost --out evidence
  python3 scripts/native-media-smoke.py ../ember/target/debug/ember --out evidence --wgpu
For native Wayland add --backend wayland and install Sway, swaymsg, grim and dbus-daemon.
The driver owns a headless output with Xwayland disabled and does not use a desktop seat.
"""
import argparse
from contextlib import contextmanager, nullcontext
import ctypes as ct
from io import BytesIO
import json
import os
from pathlib import Path
import runpy
import select
import signal
import subprocess
import sys
import tempfile
import time
import threading

import numpy as np
from PIL import Image, ImageGrab

from inline_media import packet
from stream_probe import frame_number, make_fixture, media_rectangle
from stream_pcm import pcm_activity

DATA = Path(__file__).resolve().parents[1] / "crates/jterm_media/tests/data"
CLIPS = (("gif", "colors.gif"), ("h264", "colors.mp4"), ("av1", "colors-av1.webm"))


def adopt_helpers():
    helper = Path(__file__).parent / "terminal-performance/native-resource-processes.py"
    processes = runpy.run_path(str(helper))
    processes["enable_subreaper"]()
    return processes["owned_child_pids"]


def reap_exiting_helpers():
    # The GUI and xvfb-run can both exit just before their helpers do.
    # Only collect completed children here. Never signal a browser or X server.
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            if not os.waitpid(-1, os.WNOHANG)[0]:
                time.sleep(0.02)
        except ChildProcessError:
            break


def stop_session_hosts(binary, home, children):
    # The workspace host calls setsid() and outlives its GUI. The worker
    # adopts it so we can target the exact fixture and reap it on exit.
    command = os.fsencode(binary) + b"\0--jterm-session-host\0"
    profile = b"HOME=" + os.fsencode(home)
    for pid in children:
        if os.waitpid(pid, os.WNOHANG)[0]:
            continue
        proc = Path("/proc") / str(pid)
        fd = os.pidfd_open(pid)
        try:
            if ((proc / "cmdline").read_bytes() != command
                    or os.readlink(proc / "exe") != str(binary)
                    or profile not in (proc / "environ").read_bytes().split(b"\0")):
                continue
            poll = select.poll()
            poll.register(fd, select.POLLIN)
            signal.pidfd_send_signal(fd, signal.SIGTERM)
            if not poll.poll(3000):
                signal.pidfd_send_signal(fd, signal.SIGKILL)
                if not poll.poll(3000):
                    raise RuntimeError(f"Session host {pid} did not exit")
            os.waitpid(pid, 0)
        except (FileNotFoundError, ProcessLookupError):
            os.waitpid(pid, os.WNOHANG)
        finally:
            os.close(fd)


def wayland_display():
    # The worker creates a private compositor before entering this path.
    return "DISPLAY" not in os.environ and bool(os.environ.get("WAYLAND_DISPLAY"))


def wayland_window(pid):
    tree = subprocess.check_output(["swaymsg", "-r", "-t", "get_tree"], timeout=5)
    pending = [json.loads(tree)]
    while pending:
        node = pending.pop()
        if (node.get("pid") == pid and node.get("shell") == "xdg_shell"
                and node.get("window") is None and node.get("visible")
                and type(node.get("id")) is int and node["id"] > 0):
            return {key: node.get(key) for key in ("id", "pid", "shell", "window", "rect")}
        pending.extend(node.get("nodes", ()))
        pending.extend(node.get("floating_nodes", ()))
    return None


def wayland_grab(region=None):
    command = ["grim", "-t", "ppm"]
    if region:
        x, y, width, height = region
        command.extend(["-g", f"{x},{y} {width}x{height}"])
    with Image.open(BytesIO(subprocess.check_output([*command, "-"], timeout=5))) as shot:
        if region and shot.size != (width, height):
            raise RuntimeError("Unexpected Wayland scanline geometry")
        return shot.convert("RGB")


def grab():
    if wayland_display():
        return wayland_grab()
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"])


def wayland_matches(bounds, color):
    left, top, right, bottom = bounds
    pixel = wayland_grab(((left + right) // 2, (top + bottom) // 2, 1, 1))
    red, _, blue = pixel.getpixel((0, 0))
    return red >= 180 and blue <= 70 if color == "red" else blue >= 180 and red <= 70


def wayland_counter(bounds):
    left, top, right, bottom = bounds
    width = right - left + 1
    row = wayland_grab((left, (top + bottom) // 2, width, 1))
    bits = [int.from_bytes(bytes(row.getpixel(((2 * i + 5) * width // 32, 0))), "big")
            for i in range(12)]
    return frame_number(bits)


@contextmanager
def pixel_probe():
    """Read one pixel or a scanline between full screenshot checks."""
    if wayland_display():
        yield wayland_matches, wayland_counter
        return
    # Pillow grabs the entire root even for a 1x1 crop. Avoid copying nearly
    # 4 MB per poll while waiting for the next one-second marker. The full
    # rectangle must still pass the original screenshot assertions.
    ptr, number, word = ct.c_void_p, ct.c_int, ct.c_ulong
    x = ct.CDLL("libX11.so.6")
    for name, result, args in [
        ("XOpenDisplay", ptr, [ct.c_char_p]),
        ("XDefaultRootWindow", word, [ptr]),
        ("XGetImage", ptr, [ptr, word, number, number, ct.c_uint, ct.c_uint, word, number]),
        ("XGetPixel", word, [ptr, number, number]),
        ("XDestroyImage", number, [ptr]),
        ("XCloseDisplay", number, [ptr]),
    ]:
        fn = getattr(x, name)
        fn.restype, fn.argtypes = result, args
    display = x.XOpenDisplay(None)
    if not display:
        raise RuntimeError("could not open the test X display")
    try:
        root = x.XDefaultRootWindow(display)

        def matches(bounds, color):
            left, top, right, bottom = bounds
            # AllPlanes, ZPixmap, same 0xRRGGBB visual as the screenshot.
            image = x.XGetImage(display, root, (left + right) // 2,
                                (top + bottom) // 2, 1, 1, -1, 2)
            if not image:
                return True  # Fall through to full validation.
            try:
                rgb = x.XGetPixel(image, 0, 0)
            finally:
                x.XDestroyImage(image)
            red, blue = (rgb >> 16) & 255, rgb & 255
            return red >= 180 and blue <= 70 if color == "red" else blue >= 180 and red <= 70

        def counter(bounds):
            left, top, right, bottom = bounds
            width = right - left + 1
            image = x.XGetImage(display, root, left, (top + bottom) // 2, width, 1, -1, 2)
            if not image:
                return None
            try:
                bits = [x.XGetPixel(image, (2 * i + 5) * width // 32, 0)
                        for i in range(12)]
            finally:
                x.XDestroyImage(image)
            return frame_number(bits)

        yield matches, counter
    finally:
        x.XCloseDisplay(display)


def sdl_write_position(audio):
    try:
        return round(audio.stat().st_size / 192000, 4)
    except FileNotFoundError:
        return None


class FrameMeter:
    """Measure a lower bound on distinct pictures visible on the isolated display.

    The probe samples one scanline independently of full screenshots. Store
    source indices and timestamps so poll jitter can be audited separately.
    """
    def __init__(self, seconds):
        self.seconds = seconds
        self.samples = []
        self.markers = {}
        self.polls = 0
        self.max_poll = 0
        self.error = None
        self.stop = threading.Event()
        self.worker = None

    def observe(self, n, elapsed, audio=None, *, captured_head=None):
        if n is None or n >= 24 * self.seconds or (self.samples and n <= self.samples[-1][0]):
            return
        second = n // 24
        if second not in self.markers:
            head = sdl_write_position(audio) if audio is not None else captured_head
            self.markers[second] = (round(elapsed, 5), head)
        self.samples.append((n, round(elapsed, 5)))

    def start(self, bounds, start, audio):
        def run():
            try:
                with pixel_probe() as (_, counter):
                    last = time.monotonic()
                    while not self.stop.is_set():
                        n = counter(bounds)
                        t = time.monotonic()
                        self.max_poll = max(self.max_poll, t - last)
                        last = t
                        self.polls += 1
                        self.observe(n, t - start, audio)
                        self.stop.wait(0.009)
            except Exception as error:
                self.error = str(error)

        self.worker = threading.Thread(target=run, daemon=True)
        self.worker.start()

    def finish(self):
        self.stop.set()
        if self.worker:
            self.worker.join()

    def report(self):
        observations = self.samples
        gaps = [1000 * (b[1] - a[1]) for a, b in zip(observations, observations[1:])]
        elapsed = (observations[-1][1] - observations[0][1]) if gaps else 0
        return dict(samples=observations, polls=self.polls, error=self.error,
                    last_picture=observations[-1][0] if observations else None,
                    max_poll_ms=round(self.max_poll * 1000, 2),
                    observed_fps=round(len(gaps) / elapsed, 3) if elapsed else None,
                    p95_gap_ms=round(float(np.percentile(gaps, 95)), 2) if gaps else None,
                    max_gap_ms=round(max(gaps), 2) if gaps else None)


def wait_for(process, label, predicate, out, timeout=15):
    deadline = time.monotonic() + timeout
    while process.poll() is None and time.monotonic() < deadline:
        result = predicate()
        if result is not None:
            return result
        time.sleep(0.03)
    grab().save(out / "failure.png")
    raise RuntimeError(f"{label} failed (exit {process.poll()}). See {out}")


def emoji_yellow_pixels(pixels, baseline):
    # The fixture starts with two identical smileys separated by one space.
    # Require two similarly sized glyphs on the same line. A delayed window
    # icon alone can otherwise contribute over 100 yellow pixels on startup.
    r, g, b = pixels.transpose(2, 0, 1)
    yellow = (r > 170) & (g > 95) & (b < 115) & np.any(pixels != baseline, axis=2)

    def spans(mask):
        indices = np.flatnonzero(mask)
        return [run for run in np.split(indices, np.flatnonzero(np.diff(indices) > 1) + 1)
                if len(run) >= 8]

    for rows in spans(yellow.sum(axis=1) >= 8):
        band = yellow[rows]
        glyphs = spans(band.sum(axis=0) >= 3)
        for left, right in zip(glyphs, glyphs[1:]):
            if (abs(len(left) - len(right)) <= 2
                    and 2 <= right[0] - left[-1] <= 2 * len(left)
                    and min(band[:, left].sum(), band[:, right].sum()) >= 80):
                return int(band.sum())
    return 0


def exercise(process, home, out):
    wait_for(process, "PTY launch", lambda: True if (home / "ready").exists() else None,
             out, timeout=40)
    time.sleep(0.7)
    baseline = np.asarray(grab())
    (home / "emoji.go").touch()

    def emoji():
        shot = grab()
        count = emoji_yellow_pixels(np.asarray(shot), baseline)
        if count:
            shot.save(out / "emoji.png")
            return count

    report = {"emoji_yellow_pixels": wait_for(process, "emoji", emoji, out)}
    min_x = 0
    audio = home / "output.pcm"
    for clip, _ in CLIPS:
        audio.unlink(missing_ok=True)
        (home / f"{clip}.go").touch()

        def sample(color):
            shot = grab()
            bounds = media_rectangle(shot, color, min_x)
            if bounds is not None:
                shot.save(out / f"{clip}-{color}.png")
                return bounds

        red = wait_for(process, clip + " red", lambda: sample("red"), out, timeout=20)
        blue = wait_for(process, clip + " blue", lambda: sample("blue"), out)
        if any(abs(a - b) > 2 for a, b in zip(red, blue)):
            raise RuntimeError(f"{clip} frame bounds changed {red} -> {blue}")
        min_x = red[2] + 3
        report[clip] = {"bounds": red}
        if clip != "gif":
            # The fixtures contain a 440 Hz tone. An SDL device open or a
            # silence-only buffer is insufficient evidence of playback.
            def tone():
                if not audio.exists() or audio.stat().st_size < 96_000:
                    return None
                samples = np.fromfile(audio, dtype="<i2")[::2].astype(float)
                peak = np.argmax(np.abs(np.fft.rfft(samples))) * 48_000 / len(samples)
                if abs(peak - 440) < 5 and np.max(np.abs(samples)) > 200:
                    return round(float(peak), 2)

            report[clip]["audio_hz"] = wait_for(process, clip + " PCM", tone, out)
            time.sleep(0.8)
    return report



def stream_fixture(home, seconds, av1, mute, width, fps, cluster_ms, compact, defaults=False):
    import shlex
    fixture = make_fixture(home, seconds)
    command = [sys.executable, "-B", str(Path(__file__).resolve().with_name("stream_media.py")),
               str(fixture)]
    if not defaults:
        command.extend(["--width", "16", "--height", "6", "--stretch"])
    if width != 320:
        command.extend(["--max-width", str(width)])
    if fps != 24:
        command.extend(["--fps", str(fps)])
    if cluster_ms != 100:
        command.extend(["--cluster-ms", str(cluster_ms)])
    if av1:
        command.append("--av1")
    if mute:
        command.append("--mute")
    # Allow room for the native pixel size and the sender's final CRLF.
    row = 2 if compact or defaults else 5
    return f"""export HISTFILE=/dev/null
printf '\\033[2J\\033[{row};3H'
touch "$HOME/ready"
while [[ ! -e "$HOME/start" ]]; do sleep 0.02; done
""" + shlex.join(command) + """ && touch "$HOME/complete"
exec sleep 90
"""


def capture_numbered(process, home, out, start, meter, fps):
    """Use exact picture numbers, so a later red cannot fill an earlier gap."""
    audio = home / "output.pcm"
    seconds = meter.seconds
    captures, rss = {}, {}
    bounds = None

    def capture():
        nonlocal bounds
        shot = grab()
        at = time.monotonic() - start
        # Full-screen detection can take hundreds of milliseconds. Sample
        # the write head before scanning, even if the sink is not open yet.
        head = sdl_write_position(audio) if bounds is None else None
        rect = media_rectangle(shot, "red", 0) or media_rectangle(shot, "blue", 0)
        if rect is None:
            return None
        x, y, right, bottom = rect
        bits = []
        for i in range(12):
            r, g, b = shot.getpixel((x + (2 * i + 5) * (right - x + 1) // 32, (y + bottom) // 2))
            bits.append(r << 16 | g << 8 | b)
        n = frame_number(bits)
        if n is None or n >= seconds * 24:
            return None
        if bounds is None:
            bounds = rect
            meter.observe(n, at, captured_head=head)
            meter.start(rect, start, audio)
        elif any(abs(a - b) > 2 for a, b in zip(rect, bounds)):
            raise RuntimeError(f"stream placement changed {bounds} -> {rect}")
        captures[n // 24] = shot
        return rect

    wait_for(process, "first numbered picture", capture, out, timeout=70)
    deadline = time.monotonic() + seconds * 2 + 30
    requested = {0, 1, seconds - 1}
    while process.poll() is None and time.monotonic() < deadline:
        if meter.error:
            raise RuntimeError(meter.error)
        n, at = meter.samples[-1]
        second = n // 24
        if second not in rss:
            rss[second] = (int(Path(f"/proc/{process.pid}/statm").read_text().split()[1])
                           * os.sysconf("SC_PAGE_SIZE") // 1024)
            observed, head = meter.markers[second]
            print(f"marker={second} captured_s={observed} sdl_written_s={head}", flush=True)
        if second in requested and second not in captures:
            capture()
        if n == seconds * 24 - 1 or (fps < 24 and second == seconds - 1):
            break
        # Carry on after a missed second to preserve the complete PCM
        # and frame trace. The missing marker still fails the test.
        if time.monotonic() - start - at > 15:
            break
        time.sleep(0.02)
    for second, shot in captures.items():
        color = "red" if second % 2 == 0 else "blue"
        shot.save(out / f"stream-{second:03d}-{color}.png")
    return bounds, rss


def exercise_stream(process, home, out, seconds, av1, expect_audio, settle, matches, meter, fps):
    wait_for(process, "PTY launch", lambda: True if (home / "ready").exists() else None,
             out, timeout=85)
    # A WebKit PTY can launch before the view has a running frame clock.
    # Keep an optional startup delay outside the measured playback interval.
    time.sleep(settle)
    audio = home / "output.pcm"
    start = time.monotonic()
    (home / "start").touch()
    times, audio_heads, rss = [], [], []
    bounds = None
    if seconds * 24 <= 4096:
        bounds, memory = capture_numbered(process, home, out, start, meter, fps)
        for second in range(seconds):
            at, head = meter.markers.get(second, (None, None))
            times.append(at)
            audio_heads.append(head)
            rss.append(memory.get(second))
    else:
        # Longer diagnostic clips have no 12-bit counter. Validate colour.
        for second in range(seconds):
            color = "red" if second % 2 == 0 else "blue"

            def sample():
                if bounds and not matches(bounds, color):
                    return None
                shot = grab()
                # Capture the SDL write head before scanning or saving the screenshot.
                # This measures the software queue, not a physical speaker.
                now = round(time.monotonic() - start, 4)
                head = round(audio.stat().st_size / 192000, 4) if audio.exists() else None
                if bounds:
                    x, y, right, bottom = bounds
                    r, g, b = shot.getpixel(((x + right) // 2, (y + bottom) // 2))
                    if (color == "red" and (r < 180 or b > 70)
                            or color == "blue" and (b < 180 or r > 70)):
                        return None
                observed = media_rectangle(shot, color, 0)
                if observed is None:
                    return None
                if second in (0, 1, seconds - 1):
                    shot.save(out / f"stream-{second:03d}-{color}.png")
                return observed, now, head

            box, at, head = wait_for(process, f"stream {second}s {color}", sample, out,
                               timeout=70 if second == 0 else 5)
            if bounds and any(abs(a - b) > 2 for a, b in zip(box, bounds)):
                raise RuntimeError(f"stream placement changed {bounds} -> {box}")
            bounds = box
            times.append(at)
            audio_heads.append(head)
            print(f"marker={second} captured_s={at} sdl_written_s={head}", flush=True)
            rss.append(int(Path(f"/proc/{process.pid}/statm").read_text().split()[1])
                       * os.sysconf("SC_PAGE_SIZE") // 1024)
    wait_for(process, "stream EOF", lambda: True if (home / "complete").exists() else None,
             out, timeout=8)
    report = dict(seconds=seconds, codec="av1" if av1 else "h264", bounds=bounds,
                  settle_seconds=settle,
                  transition_seconds=times, gui_rss_kib=rss, sdl_written_seconds=audio_heads)
    if expect_audio:
        report["sdl_write_lead_ms"] = [None if v is None else round(1000 * (v - i), 1)
                                       for i, v in enumerate(audio_heads)]

        # sdl_write_lead_ms is relative to each nominal second marker.
        # Also retain the actual source picture timestamp for missed frames.
        if seconds * 24 <= 4096:
            first = {}
            for n, _ in meter.samples:
                first.setdefault(n // 24, n)
            report["marker_pictures"] = [first.get(i) for i in range(seconds)]
            report["sdl_write_minus_frame_pts_ms"] = [
                round(1000 * (v - n / 24), 1) if v is not None and n is not None else None
                for v, n in zip(audio_heads, report["marker_pictures"])
            ]

        def tone():
            if not audio.exists() or audio.stat().st_size < (seconds - 0.1) * 192000:
                return None
            with audio.open("rb") as handle:
                handle.seek(-192000, 2)
                samples = np.fromfile(handle, dtype="<i2", count=96000)[::2].astype(float)
            peak = np.argmax(np.abs(np.fft.rfft(samples))) * 48000 / len(samples)
            if abs(peak - 440) < 5 and np.max(np.abs(samples)) > 200:
                return round(float(peak), 2)

        report["audio_hz"] = wait_for(process, "stream PCM", tone, out, timeout=10)
        # Inspect every complete 100 ms block, not only the tail. Exclude
        # padding outside the first and last non-silent blocks.
        report["pcm"] = pcm_activity(audio)
    if seconds * 24 <= 4096:
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline and not meter.error:
            if meter.samples and meter.samples[-1][0] >= seconds * 24 - 1:
                break
            time.sleep(0.02)
    return report


def run(binary, out, wgpu, stream, av1, mute, settle, width, fps, cluster_ms, compact, defaults=False):
    children = adopt_helpers()
    # A short state path keeps the workspace socket inside the disposable
    # profile even when the evidence directory has a long absolute path.
    with tempfile.TemporaryDirectory(prefix="jterm-media-") as directory:
        home = Path(directory)
        config = home / ".config" / binary.name
        config.mkdir(parents=True, mode=0o700)
        initial_width, initial_height = (560, 380) if compact else (1050, 700)
        settings = ('shell = "/bin/bash"\n'
                    f'initial_width = {initial_width}\ninitial_height = {initial_height}\n'
                    'font_size = 23.0\nrestore_session = false\n')
        if binary.name in {"ember", "frost"}:
            settings += 'jsh_update_check = "never"\n'
        if binary.name == "ember":
            renderer = "wgpu" if wgpu else "glow"
            settings += f'app_renderer = "{renderer}"\n'
        gtk = binary.name in {"anvil", "forge"}
        if gtk:
            settings = ('shell = "/bin/bash"\nfont = "DejaVu Sans Mono 16"\n'
                        'jsh_update_check = "never"\nopacity = 1.0\n')
        if stream and not compact:
            # Use the app's real default window, fonts and renderer. Only
            # configure the isolated shell and suppress unrelated startup UI.
            settings = 'shell = "/bin/bash"\njsh_update_check = "never"\n'
            if not gtk:
                settings += 'restore_session = false\n'
            if wgpu and binary.name == "ember":
                settings += 'app_renderer = "wgpu"\n'
        (config / "config.toml").write_text(settings)
        (config / "config.toml").chmod(0o600)
        (home / "emoji.ansi").write_bytes(
            "\x1b[2;3H😀 😀 👩🏽‍💻 🏳️‍🌈 🇨🇳 🚀".encode()
        )
        for index, (clip, file) in enumerate(CLIPS):
            body = packet((DATA / file).read_bytes(), width=10, height=4, stretch=True)
            prefix = f"\x1b[5;{3 + 14 * index}H".encode()
            (home / f"{clip}.ansi").write_bytes(prefix + body)
        (home / ".bash_profile").write_text(r"""export HISTFILE=/dev/null
printf '\033[2J\033[H'
touch "$HOME/ready"
for test in emoji gif h264 av1; do
    while [[ ! -e "$HOME/$test.go" ]]; do sleep 0.03; done
    cat "$HOME/$test.ansi"
done
exec sleep 90
""")
        if stream:
            (home / ".bash_profile").write_text(
                stream_fixture(home, stream, av1, mute, width, fps, cluster_ms, compact, defaults))
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
                   XDG_DATA_HOME=str(home / ".local/share"), XDG_CACHE_HOME=str(home / ".cache"),
                   XDG_STATE_HOME=str(home / ".local/state"), XDG_RUNTIME_DIR=str(home),
                   JTERM_WORKSPACE_STATE_DIR=str(home / "workspace"),
                   LIBGL_ALWAYS_SOFTWARE="1", ICED_BACKEND="tiny-skia", JTERM_MEDIA_AUDIO="1",
                   SDL_AUDIODRIVER="disk", SDL_DISKAUDIOFILE=str(home / "output.pcm"))
        if defaults:
            # Retain the sound track and observe the actual opt-in policy.
            for key in tuple(env):
                if key.startswith("JTERM_MEDIA_"):
                    del env[key]
        backend = "wayland" if wayland_display() else "x11"
        if backend == "x11":
            env.pop("WAYLAND_DISPLAY", None)
        for key in ("EMBER_SHELL", "FROST_SHELL",
                    "FROST_NATIVE_GRAPHEME_PROFILE",
                    "EMBER_EXPERIMENTAL_NATIVE_GRAPHEMES"):
            env.pop(key, None)
        if wgpu:
            env.update(ICED_BACKEND="wgpu", WGPU_BACKEND=os.environ.get("WGPU_BACKEND", "gl"),
                       RUST_LOG="warn,iced_wgpu::window::compositor=info,egui_wgpu=info")
        command = [binary, "--terminal", home]
        if binary.name in {"tauri-terminal-lab", "aether"}:
            env.update(GDK_BACKEND=backend, GSETTINGS_BACKEND="memory",
                       WEBKIT_DISABLE_DMABUF_RENDERER="1")
            command = [binary, "--no-restore", "-e", "/bin/bash",
                       "--noprofile", "--norc", home / ".bash_profile"]
        if gtk:
            env.update(GDK_BACKEND=backend, GSK_RENDERER=os.environ.get("GSK_RENDERER", "cairo"), GTK_USE_PORTAL="0",
                       GTK_A11Y="none", GSETTINGS_BACKEND="memory")
            command = [binary, "--mode", "shell", "--no-restore", "-e",
                       "/bin/bash", home / ".bash_profile"]
        if stream and not compact and not wgpu:
            for key in ("ICED_BACKEND", "GSK_RENDERER", "WGPU_BACKEND",
                        "LIBGL_ALWAYS_SOFTWARE", "WEBKIT_DISABLE_DMABUF_RENDERER",
                        "WEBKIT_DISABLE_COMPOSITING_MODE"):
                env.pop(key, None)
        with open(out / "app.log", "wb") as log, subprocess.Popen(
            command, env=env, cwd=home, stdout=log,
            stderr=subprocess.STDOUT, start_new_session=True
        ) as process:
            try:
                identity = {"pid": process.pid, "backend": backend}
                if backend == "wayland":
                    window = wait_for(process, "native Wayland window",
                                      lambda: wayland_window(process.pid), out, timeout=40)
                    (out / "wayland-surface.json").write_text(json.dumps(window, indent=2) + "\n")
                    identity["window"] = window["id"]
                    from native_wayland_desktop import check_surface
                    check_surface(out, ".", identity)
                if stream:
                    meter = FrameMeter(stream)
                    try:
                        with pixel_probe() as (matches, _):
                            report = exercise_stream(process, home, out, stream, av1,
                                                     not (mute or defaults), settle, matches, meter, fps)
                    except Exception as error:
                        # Retain diagnostic evidence if a one-second marker
                        # is lost. A partial run must never produce a pass.
                        audio = home / "output.pcm"
                        partial = dict(error=str(error), seconds=stream,
                                       codec="av1" if av1 else "h264",
                                       pcm=pcm_activity(audio) if audio.exists() else None)
                        (out / "partial.json").write_text(json.dumps(partial, indent=2) + "\n")
                        raise
                    finally:
                        meter.finish()
                        (out / "frames.json").write_text(json.dumps(meter.report()) + "\n")
                    report["scanline"] = {key: value for key, value in meter.report().items()
                                          if key != "samples"}
                    report["scanline"]["distinct_frames"] = len(meter.samples)
                    report.update(video_width=width, video_height=width * 9 // 16, fps=fps,
                                  cluster_ms=cluster_ms)
                    if binary.name in {"ember", "frost"}:
                        report.update(requested_window=[initial_width, initial_height] if compact else None,
                                      renderer_override="wgpu" if wgpu else "software" if compact else None)
                else:
                    report = exercise(process, home, out)
            finally:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                stop_session_hosts(binary, home, children())
        report.update(identity)
        if stream and stream * 24 <= 4096:
            # At lower target rates the sender may omit the final source
            # picture. Never infer a complete 24 Hz run solely from colours.
            scan = report["scanline"]
            scan["expected_last"] = stream * 24 - 1 if fps == 24 else None
            report["missing_seconds"] = [i for i, t in enumerate(report["transition_seconds"])
                                         if t is None]
            report["picture_check"] = (not scan["error"] and not report["missing_seconds"]
                                       and (fps != 24 or scan["last_picture"] == scan["expected_last"]))
        if stream and defaults:
            pcm = home / "output.pcm"
            report.update(default_audio=True, default_placement=True,
                          sdl_bytes=pcm.stat().st_size if pcm.exists() else 0,
                          audio_check=not pcm.exists())
        elif stream and not mute:
            pcm = report["pcm"]
            report["audio_check"] = (pcm["longest_gap_ms"] == 0
                                     and pcm["active_blocks"] >= stream * 10 - 2)
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        if not report.get("picture_check", True) or not report.get("audio_check", True):
            raise RuntimeError(f"incomplete pictures or interrupted PCM. See {out}")
        print(out, report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11",
                        help="use private Xvfb or native headless Sway")
    parser.add_argument("--wgpu", action="store_true",
                        help="Exercise Ember or Frost via WGPU (OpenGL by default)")
    parser.add_argument("--compact", action="store_true",
                        help="request a 560×380 Ember or Frost window for a software-rendered stream")
    parser.add_argument("--stream", type=int, metavar="SECONDS",
                        help="test a paced stream instead of individual files (at least 3 seconds)")
    parser.add_argument("--defaults", action="store_true",
                        help="send a stream with native placement, receiver audio policy and no tuning")
    parser.add_argument("--settle", type=float, metavar="SECONDS",
                        help="wait after PTY launch and before starting a stream (default 0)")
    parser.add_argument("--stream-width", type=int, choices=(160, 320),
                        help="transmit at 160×90 or 320×180 (default 320×180)")
    parser.add_argument("--stream-fps", type=int,
                        help="transmit 1 to 24 frames per second (default 24)")
    parser.add_argument("--cluster-ms", type=int,
                        help="Matroska cluster duration in ms, between 50 and 500 (default 100)")
    parser.add_argument("--av1", action="store_true", help="stream AV1 instead of H.264")
    parser.add_argument("--mute", action="store_true", help="video-only stream")
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    exe = args.binary.resolve(strict=True)
    if exe.name not in {"tauri-terminal-lab", "aether", "anvil", "forge", "frost", "ember"}:
        parser.error("expected an Aether, Anvil, Forge, Ember or Frost binary")
    if args.wgpu and exe.name not in {"ember", "frost"}:
        parser.error("--wgpu requires Ember or Frost")
    if args.compact and (exe.name not in {"ember", "frost"} or not args.stream):
        parser.error("--compact requires Ember or Frost and --stream")
    if args.settle is not None and (not args.stream or not 0 <= args.settle <= 60):
        parser.error("--settle requires --stream and a delay between 0 and 60 seconds")
    if not args.stream and (args.stream_width is not None or args.stream_fps is not None):
        parser.error("--stream-width and --stream-fps require --stream")
    if args.stream_fps is not None and not 1 <= args.stream_fps <= 24:
        parser.error("--stream-fps must be between 1 and 24")
    if args.cluster_ms is not None and (not args.stream or not 50 <= args.cluster_ms <= 500):
        parser.error("--cluster-ms requires --stream and a value between 50 and 500")
    if (args.stream is not None and args.stream < 3) or ((args.av1 or args.mute) and not args.stream):
        parser.error("expected --stream SECONDS with at least 3 seconds")
    if args.defaults and (not args.stream or args.mute or args.compact or args.wgpu
                          or any(v is not None for v in (args.settle, args.stream_width,
                                                         args.stream_fps, args.cluster_ms))):
        parser.error("--defaults requires --stream and accepts only --av1 as a playback override")
    if args.worker:
        display = nullcontext()
        if args.backend == "wayland":
            from native_wayland_desktop import display_session
            display = display_session(args.out.resolve())
        else:
            os.environ.pop("WAYLAND_DISPLAY", None)
            os.environ.pop("WAYLAND_SOCKET", None)
        try:
            with display:
                run(exe, args.out.resolve(), args.wgpu, args.stream, args.av1, args.mute,
                    0 if args.settle is None else args.settle, args.stream_width or 320,
                    args.stream_fps or 24, args.cluster_ms or 100, args.compact, args.defaults)
        finally:
            reap_exiting_helpers()
    else:
        args.out.mkdir(parents=True, exist_ok=True)
        evidence = tempfile.mkdtemp(prefix=exe.name + "-", dir=args.out)
        adopt_helpers()
        prefix = ["xvfb-run", "-a", "-s", "-screen 0 1200x800x24"] if args.backend == "x11" else []
        result = subprocess.call([
            *prefix, sys.executable, __file__, str(exe), "--worker", "--out", evidence,
            "--backend", args.backend,
            *(["--wgpu"] if args.wgpu else []),
            *(["--compact"] if args.compact else []),
            *(["--defaults"] if args.defaults else []),
            *(["--stream", str(args.stream)] if args.stream else []),
            *(["--settle", str(args.settle)] if args.settle is not None else []),
            *(["--stream-width", str(args.stream_width)] if args.stream_width else []),
            *(["--stream-fps", str(args.stream_fps)] if args.stream_fps else []),
            *(["--cluster-ms", str(args.cluster_ms)] if args.cluster_ms else []),
            *(["--av1"] if args.av1 else []),
            *(["--mute"] if args.mute else []),
        ])
        reap_exiting_helpers()
        sys.exit(result)
