#!/usr/bin/env python3
"""Exercise a real Aether, Anvil, Forge, Ember or Frost PTY, window, compositor and SDL audio output.

Requires Linux, xvfb-run, Bash, Pillow with XCB, NumPy, Noto Color Emoji,
FFmpeg and ffplay. Run once per binary, for example:
  python3 scripts/native-media-smoke.py ../frost/target/debug/frost --out evidence
  python3 scripts/native-media-smoke.py ../ember/target/debug/ember --out evidence --wgpu
"""
import argparse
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

import numpy as np
from PIL import ImageGrab

from inline_media import packet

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


def grab():
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"])


def wait_for(process, label, predicate, out, timeout=15):
    deadline = time.monotonic() + timeout
    while process.poll() is None and time.monotonic() < deadline:
        result = predicate()
        if result is not None:
            return result
        time.sleep(0.03)
    grab().save(out / "failure.png")
    raise RuntimeError(f"{label} failed (exit {process.poll()}). See {out}")


def media_rectangle(image, color, min_x):
    # A filled rectangle excludes icons, tab chrome and colored text. Require
    # the new rectangle to the right of all previously observed animations.
    r, g, b = np.asarray(image).transpose(2, 0, 1)
    if color == "red":
        mask = (r > 180) & (b < 70) & (g < 70)
    else:
        mask = (b > 180) & (r < 70) & (g < 70)
    mask[:, :min_x] = False
    # Flag emoji and window icons may contain the same intense reds.
    # Keep a contiguous filled block, never the union of detached islands.
    def largest_run(indices):
        return max(np.split(indices, np.flatnonzero(np.diff(indices) > 1) + 1), key=len)

    ys = largest_run(np.flatnonzero(mask.sum(axis=1) >= 35))
    if len(ys) < 30:
        return None
    xs = largest_run(np.flatnonzero(mask[ys].sum(axis=0) >= 0.95 * len(ys)))
    if len(xs) < 35:
        return None
    return tuple(int(v) for v in (xs.min(), ys.min(), xs.max(), ys.max()))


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


def run(binary, out, wgpu):
    children = adopt_helpers()
    # A short state path keeps the workspace socket inside the disposable
    # profile even when the evidence directory has a long absolute path.
    with tempfile.TemporaryDirectory(prefix="jterm-media-") as directory:
        home = Path(directory)
        config = home / ".config" / binary.name
        config.mkdir(parents=True, mode=0o700)
        settings = ('shell = "/bin/bash"\ninitial_width = 1050\ninitial_height = 700\n'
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
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
                   XDG_DATA_HOME=str(home / ".local/share"), XDG_CACHE_HOME=str(home / ".cache"),
                   XDG_STATE_HOME=str(home / ".local/state"), XDG_RUNTIME_DIR=str(home),
                   JTERM_WORKSPACE_STATE_DIR=str(home / "workspace"),
                   LIBGL_ALWAYS_SOFTWARE="1", ICED_BACKEND="tiny-skia", JTERM_MEDIA_AUDIO="1",
                   SDL_AUDIODRIVER="disk", SDL_DISKAUDIOFILE=str(home / "output.pcm"))
        for key in ("WAYLAND_DISPLAY", "EMBER_SHELL", "FROST_SHELL",
                    "FROST_NATIVE_GRAPHEME_PROFILE",
                    "EMBER_EXPERIMENTAL_NATIVE_GRAPHEMES"):
            env.pop(key, None)
        if wgpu:
            env.update(ICED_BACKEND="wgpu", WGPU_BACKEND=os.environ.get("WGPU_BACKEND", "gl"),
                       RUST_LOG="warn,iced_wgpu::window::compositor=info,egui_wgpu=info")
        command = [binary, "--terminal", home]
        if binary.name in {"tauri-terminal-lab", "aether"}:
            env.update(GDK_BACKEND="x11", GSETTINGS_BACKEND="memory",
                       WEBKIT_DISABLE_DMABUF_RENDERER="1")
            command = [binary, "--no-restore", "-e", "/bin/bash",
                       "--noprofile", "--norc", home / ".bash_profile"]
        if gtk:
            env.update(GDK_BACKEND="x11", GSK_RENDERER="cairo", GTK_USE_PORTAL="0",
                       GTK_A11Y="none", GSETTINGS_BACKEND="memory")
            command = [binary, "--mode", "shell", "--no-restore", "-e",
                       "/bin/bash", home / ".bash_profile"]
        with open(out / "app.log", "wb") as log, subprocess.Popen(
            command, env=env, cwd=home, stdout=log,
            stderr=subprocess.STDOUT, start_new_session=True
        ) as process:
            try:
                report = exercise(process, home, out)
            finally:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                stop_session_hosts(binary, home, children())
                reap_exiting_helpers()
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(out, report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--wgpu", action="store_true",
                        help="Exercise Ember or Frost via WGPU (OpenGL by default)")
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    exe = args.binary.resolve(strict=True)
    if exe.name not in {"tauri-terminal-lab", "aether", "anvil", "forge", "frost", "ember"}:
        parser.error("expected an Aether, Anvil, Forge, Ember or Frost binary")
    if args.wgpu and exe.name not in {"ember", "frost"}:
        parser.error("--wgpu requires Ember or Frost")
    if args.worker:
        run(exe, args.out.resolve(), args.wgpu)
    else:
        args.out.mkdir(parents=True, exist_ok=True)
        evidence = tempfile.mkdtemp(prefix=exe.name + "-", dir=args.out)
        adopt_helpers()
        result = subprocess.call([
            "xvfb-run", "-a", "-s", "-screen 0 1200x800x24", sys.executable,
            __file__, str(exe), "--worker", "--out", evidence,
            *(["--wgpu"] if args.wgpu else []),
        ])
        reap_exiting_helpers()
        sys.exit(result)
