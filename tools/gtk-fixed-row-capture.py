#!/usr/bin/env python3
"""Verify actual native TextView ink is neither clipped nor overlapping."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

from PIL import Image

COLORS = ((204, 0, 0), (0, 102, 204), (0, 136, 51), (136, 51, 153), (187, 85, 0))


def poll(child, get):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        assert child.poll() is None, f"GTK probe exited {child.returncode}"
        if value := get():
            return value
        time.sleep(0.025)
    raise RuntimeError("GTK did not reach the native capture barrier")


def ink(path):
    with Image.open(path) as raw:
        image = raw.convert("RGB")
        by_color = {rgb: [] for rgb in COLORS}
        for offset, rgb in enumerate(image.getdata()):
            if rgb in by_color:
                by_color[rgb].append((offset % image.width, offset // image.width))
    result = []
    for rgb in COLORS:
        pixels = by_color[rgb]
        assert len(pixels) > 12, (rgb, len(pixels))
        x = min(a for a, _ in pixels)
        y = min(b for _, b in pixels)
        bottom = max(b for _, b in pixels)
        digest = hashlib.sha256(json.dumps([(a-x, b-y) for a, b in pixels]).encode()).hexdigest()
        result.append({"y": y, "bottom": bottom, "x": x, "solid_pixels": len(pixels), "shape": digest})
    return result


def main():
    binary, output = map(Path, sys.argv[1:])
    root = output.resolve()
    assert root.is_dir()
    env = dict(os.environ, JTERM_GTK_ROW_PROBE_WAIT_DIR=str(root))
    with (root / "probe.log").open("wb") as log:
        child = subprocess.Popen([str(binary.resolve())], stdout=log, stderr=subprocess.STDOUT, env=env)
        try:
            def window():
                result = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid", str(child.pid),
                                         "--name", "^GTK fallback row feasibility$"],
                                        capture_output=True, text=True, timeout=3)
                windows = result.stdout.splitlines()
                return windows[0] if result.returncode == 0 and len(windows) == 1 else None
            owned = poll(child, window)
            receipt = {}
            for stage in ("natural", "tagged"):
                poll(child, lambda: (root / (stage + ".ready")).is_file())
                time.sleep(.25)
                image = root / (stage + ".png")
                subprocess.run(["import", "-window", owned, str(image)], check=True, timeout=4)
                receipt[stage] = ink(image)
                (root / (stage + ".continue")).touch()
            assert child.wait(timeout=5) == 0
            print(json.dumps(receipt))
            (root / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
            natural, tagged = receipt["natural"], receipt["tagged"]
            for row, (before, after) in enumerate(zip(natural, tagged, strict=True)):
                assert before["shape"] == after["shape"] and before["x"] == after["x"], (row, before, after)
            for above, below in zip(tagged, tagged[1:]):
                assert above["bottom"] < below["y"], (above, below)
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=3)


if __name__ == "__main__":
    main()
