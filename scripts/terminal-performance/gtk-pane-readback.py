#!/usr/bin/env python3
"""Measure the native_rectangle_probe GTK terminal on a private Xvfb display."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

PROBE = Path(__file__).resolve().with_name("terminal-key-to-pixel.py")


def focus_and_resize(host, directory):
    window = None
    for _ in range(100):
        if host.poll() is not None:
            raise RuntimeError("GTK host exited before mapping its terminal")
        search = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--pid", str(host.pid),
             "--name", "Native rectangle prototype"], capture_output=True, text=True, timeout=5)
        if search.returncode == 0 and search.stdout.strip():
            window = search.stdout.splitlines()[0]
            break
        time.sleep(0.1)
    if window is None:
        raise TimeoutError("GTK window not found")
    time.sleep(1)
    subprocess.run(["xdotool", "windowfocus", "--sync", window], timeout=5, check=True)
    width, height = 1000, 700
    grid = directory / "pixel-grid"
    previous = None
    for _ in range(60):
        time.sleep(0.1)
        if not grid.exists():
            continue
        current = json.loads(grid.read_text())
        if current == [120, 40]:
            return window
        if current == previous:
            continue
        previous = current
        width += (120 - current[0]) * 8
        height += (40 - current[1]) * 17
        subprocess.run(["xdotool", "windowsize", "--sync", window, str(width), str(height)],
                       timeout=5, check=True)
    raise TimeoutError(f"PTY did not reach 120 by 40, last reported {previous}")


def run(args):
    env = dict(os.environ, GTK_A11Y="none", GDK_BACKEND="x11", GSK_RENDERER=args.renderer)
    if args.library_path:
        env["LD_LIBRARY_PATH"] = args.library_path
    binary = args.host.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="jterm-readback-") as temporary:
        directory = Path(temporary)
        witness = directory / "witness.py"
        witness.write_text(
            "import runpy, sys\nfrom pathlib import Path\n"
            f"runpy.run_path({str(PROBE)!r})['inside_terminal']("
            f"Path(sys.argv[1]), {args.samples}, {args.stage_timing}, True)\n")
        host = subprocess.Popen([binary, witness, directory], env=env)
        try:
            window = focus_and_resize(host, directory)
            (directory / "pixel-begin").touch()
            subprocess.run([
                sys.executable, PROBE, "measure", directory, "--samples", str(args.samples),
                "--window-id", window, "--host-pid", str(host.pid), "--binary-sha256", digest,
                "--display-kind", "xvfb", "--output", args.output,
                *(["--stage-timing"] if args.stage_timing else []),
            ], check=True)
        finally:
            host.terminate()
            try:
                host.wait(timeout=5)
            except subprocess.TimeoutExpired:
                host.kill()
                host.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--samples", type=int, default=30)
    parser.add_argument("--stage-timing", action="store_true", help="join key, PTY and readback timestamps")
    parser.add_argument("--renderer", choices=("cairo", "gl", "vulkan"), default="cairo",
                        help="request a GSK renderer, which GTK may fall back from")
    parser.add_argument("--library-path", help="optional host-only dynamic library search path")
    parser.add_argument("--xvfb-worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not 1 <= args.samples <= 10000 or args.output.exists():
        parser.error("use 1..10000 samples and a fresh output path")
    if args.xvfb_worker:
        run(args)
    else:
        sys.exit(subprocess.call([
            "xvfb-run", "-a", "-s", "-screen 0 1600x1000x24",
            sys.executable, __file__, "--xvfb-worker", *sys.argv[1:],
        ]))
