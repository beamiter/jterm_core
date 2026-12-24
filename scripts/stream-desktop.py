#!/usr/bin/env python3
"""Run inside a visible JTS terminal on Linux, Windows or macOS.

Requires Python, mss 10.2+, NumPy and FFmpeg. Captures the primary display in
memory, retaining only picture numbers and times. Keep the terminal visible.
No desktop images or audio recordings are written or transmitted.
"""
import argparse
import json
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import time

import numpy as np

from stream_probe import frame_number, make_fixture, media_rectangle


def read_picture(image, expected):
    h, w, _ = image.shape
    if w < 35 or h < 30:
        return None
    # Only a stream with the fixed light/dark pattern is a candidate.
    if [int(image[h // 8, x * w // 8, 1]) >= 20 for x in (1, 3, 5, 7)] != [True, False] * 2:
        return None
    bits = []
    for i in range(12):
        r, g, b = map(int, image[h // 2, (2 * i + 5) * w // 32])
        bits.append(r << 16 | g << 8 | b)
    n = frame_number(bits)
    return n if n is not None and n < expected else None


def sample(display, box, expected):
    monitor = display.primary_monitor
    # MSS talks to X11, GDI or CoreGraphics in memory. Do not fall back to
    # a command-line screenshot utility or put desktop images in temp files.
    rgb = np.asarray(display.grab(box or monitor))[:, :, 2::-1]
    if box is not None:
        n = read_picture(rgb, expected)
        return (box, n) if n is not None else (None, None)
    # CoreGraphics may return more physical pixels than logical points.
    sx = monitor["width"] / rgb.shape[1]
    sy = monitor["height"] / rgb.shape[0]
    candidates = rgb.copy()
    for color in ("red", "blue"):
        for _ in range(8):
            rect = media_rectangle(candidates, color, 0)
            if rect is None:
                break
            x, y, right, bottom = rect
            area = candidates[y:bottom + 1, x:right + 1]
            n = read_picture(area, expected)
            if n is not None:
                return dict(left=monitor["left"] + round(x * sx),
                            top=monitor["top"] + round(y * sy),
                            width=round((right + 1 - x) * sx),
                            height=round((bottom + 1 - y) * sy)), n
            # Discard this candidate locally, then look for a second one.
            area[:] = 0
    return None, None


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--seconds", type=int, default=34)
    cli.add_argument("--av1", action="store_true")
    cli.add_argument("--mute", action="store_true")
    cli.add_argument("--capture-display", action="store_true",
                     help="allow in-memory screen sampling while the test plays")
    args = cli.parse_args()
    if not sys.stdout.isatty() or not args.capture_display:
        cli.error("run inside the terminal under test and specify --capture-display")
    if not 4 <= args.seconds <= 170:
        cli.error("the source picture identifier supports 4–170 seconds")
    try:
        from mss import MSS
    except ImportError:
        cli.error("install mss >= 10.2 to capture the display in memory")
    out = args.out.resolve()
    samples = []
    box = None
    expected = args.seconds * 24
    polls = 0
    with tempfile.TemporaryDirectory() as temp, MSS() as display:
        movie = make_fixture(Path(temp), args.seconds, desktop=True)
        command = [sys.executable, "-B", str(Path(__file__).with_name("stream_media.py")),
                   str(movie), "--width", "16", "--height", "6", "--stretch"]
        if args.av1:
            command.append("--av1")
        if args.mute:
            command.append("--mute")
        stream = sys.stdout.buffer
        stream.write(b"\033[?1049h\033[2J\033[2;3H")
        stream.flush()
        try:
            start = time.monotonic()
            with subprocess.Popen(command) as sender:
                try:
                    while time.monotonic() - start < args.seconds + 85:
                        box, n = sample(display, box, expected)
                        at = time.monotonic() - start
                        polls += 1
                        if n is not None and n < expected and (not samples or n > samples[-1][0]):
                            samples.append((n, round(at, 5)))
                        if n == expected - 1 or sender.poll() not in (None, 0):
                            break
                        if not samples and at > 70:
                            break
                        time.sleep(0.006 if box else 0.05)
                finally:
                    if sender.poll() is None and (not samples or samples[-1][0] != expected - 1):
                        sender.terminate()
                    try:
                        code = sender.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        sender.kill()
                        code = sender.wait()
        finally:
            stream.write(b"\033[?1049l")
            stream.flush()
    gaps = np.diff([s[1] for s in samples])
    seconds_seen = sorted({n // 24 for n, _ in samples})
    passed = code == 0 and len(seconds_seen) == args.seconds and samples[-1][0] == expected - 1
    result = dict(platform=platform.platform(), seconds=args.seconds, codec="av1" if args.av1 else "h264",
                  first_visible_seconds=samples[0][1] if samples else None,
                  max_gap_ms=round(float(gaps.max() * 1000), 2) if gaps.size else None,
                  audio_requested=not args.mute, audio_measured=False, passed=passed, sender_exit=code,
                  polls=polls, distinct_frames=len(samples), expected_frames=expected, samples=samples,
                  seconds_seen=seconds_seen,
                  observed_fps=round(float(1 / gaps.mean()), 3) if gaps.size else None,
                  p95_gap_ms=round(float(np.percentile(gaps, 95) * 1000), 2) if gaps.size else None)
    out.write_text(json.dumps(result, indent=2) + "\n", encoding="utf8")
    print(f"Visible pictures {len(samples)}/{expected}. Report {out}")
    if not passed:
        raise SystemExit("missing visual markers or final picture")


if __name__ == "__main__":
    main()
