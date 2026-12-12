"""Run under a private, otherwise empty Xvfb display with the GTK probe."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def xdo(*args):
    return subprocess.check_output(["xdotool", *map(str, args)], timeout=5, text=True).strip()


def adjust_window(process, directory):
    # The child reports its actual PTY geometry. Resize between observations,
    # keeping the measured interval free of window management or test input.
    deadline = time.monotonic() + 14
    win = None
    width, height = 992, 740
    while time.monotonic() < deadline and process.poll() is None:
        time.sleep(0.15)
        if win is None:
            try:
                found = xdo("search", "--all", "--onlyvisible", "--pid", process.pid,
                            "--name", "^Jterm engine pixel probe$").splitlines()
            except subprocess.CalledProcessError:
                continue
            if len(found) != 1:
                raise RuntimeError(f"expected one probe window, found {found}")
            win = found[0]
            xdo("windowfocus", "--sync", win)
        grid = directory / "pixel-grid"
        if not grid.exists():
            continue
        columns, rows = json.loads(grid.read_bytes())
        print(win, width, height, columns, rows, flush=True)
        if [columns, rows] == [120, 40]:
            time.sleep(0.15)
            if json.loads(grid.read_bytes()) == [120, 40]:
                (directory / "pixel-begin").touch()
                return win
        width += (120 - columns) * 8
        height += (40 - rows) * 18
        if not (200 < width < 1600 and 120 < height < 1200):
            break
        xdo("windowsize", win, width, height)
    raise RuntimeError("could not stabilize 120 by 40 PTY")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--samples", type=int, default=100)
    args = parser.parse_args()
    root = args.directory.resolve()
    root.mkdir()
    executable = args.host.resolve()
    digest = hashlib.sha256(executable.read_bytes()).hexdigest()
    witness = Path(__file__).resolve().with_name("terminal-key-to-pixel.py")
    host = subprocess.Popen([executable, witness, root, str(args.samples)])
    try:
        window = adjust_window(host, root)
        subprocess.run([sys.executable, witness, "measure", root, "--samples", str(args.samples),
                        "--window-id", window, "--host-pid", str(host.pid), "--stage-timing",
                        "--display-kind", "xvfb", "--binary-sha256", digest,
                        "--output", root / "receipt.json"], check=True, timeout=60)
        data = json.loads((root / "receipt.json").read_text())
        print(args.host.name, data["status"], data["median_ms"], data["p95_ms"], data["p99_ms"])
    finally:
        (root / "stop-host").touch()
        try:
            host.wait(timeout=3)
        except subprocess.TimeoutExpired:
            host.terminate()
            host.wait(timeout=5)


if __name__ == "__main__":
    main()
