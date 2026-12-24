#!/usr/bin/env python3
"""Run inside a visible JTS terminal on Linux, Windows or macOS.

Requires Python, Pillow, NumPy and FFmpeg. Captures the primary display in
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
from PIL import ImageGrab

from stream_probe import frame_number, make_fixture, media_rectangle


def sample(box):
    # macOS full-display screenshots can be at double resolution. Keep a
    # single physical-pixel coordinate space for detection and sampling.
    if box is None or sys.platform == "darwin":
        screen = ImageGrab.grab().convert("RGB")
        if box is None:
            rect = media_rectangle(screen, "red", 0) or media_rectangle(screen, "blue", 0)
            if not rect:
                return None, None
            x, y, right, bottom = rect
            box = (x, y, right + 1, bottom + 1)
        image = screen.crop(box)
    else:
        image = ImageGrab.grab(bbox=box).convert("RGB")
    w, h = image.size
    bits = []
    for i in range(12):
        r, g, b = image.getpixel(((2 * i + 5) * w // 32, h // 2))
        bits.append(r << 16 | g << 8 | b)
    return box, frame_number(bits)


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
    out = args.out.resolve()
    samples = []
    box = None
    expected = args.seconds * 24
    polls = 0
    with tempfile.TemporaryDirectory() as temp:
        movie = make_fixture(Path(temp), args.seconds)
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
                        box, n = sample(box)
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
