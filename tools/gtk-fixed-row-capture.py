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
    # Recover the coverage of uniquely coloured ink by modelling its
    # anti-alias blend onto the fixture's white TextView background.
    # Counting only fully solid pixels lost valid GTK glyph-edge samples.
    directions = [tuple(255 - value for value in rgb) for rgb in COLORS]
    norms = [sum(value * value for value in vec) for vec in directions]
    with Image.open(path) as raw:
        image = raw.convert("RGB")
        assert image.getpixel((image.width * 3 // 4, image.height * 3 // 4)) == (255, 255, 255)
        by_color = [[] for _ in COLORS]
        scale = int(os.environ.get("GDK_SCALE", "1"))
        assert scale in (1, 2), scale
        for y in range(115 * scale):
            for x in range(128 * scale):
                rgb = image.getpixel((x, y))
                delta = tuple(255 - value for value in rgb)
                if max(delta) < 12:
                    continue
                fits = []
                for index, (vec, norm) in enumerate(zip(directions, norms, strict=True)):
                    coverage = sum(a * b for a, b in zip(delta, vec, strict=True)) / norm
                    residual = sum((a - coverage * b) ** 2 for a, b in zip(delta, vec, strict=True))
                    fits.append((residual, index, coverage))
                residual, index, coverage = min(fits)
                if residual < 16 and coverage >= .15:
                    by_color[index].append((x, y, coverage))
    result = []
    for pixels in by_color:
        assert len(pixels) > 30, len(pixels)
        x = min(a for a, _, _ in pixels)
        y = min(b for _, b, _ in pixels)
        bottom = max(b for _, b, _ in pixels)
        mask = [(a - x, b - y, round(255 * coverage)) for a, b, coverage in pixels]
        digest = hashlib.sha256(json.dumps(mask).encode()).hexdigest()
        result.append({"y": y, "bottom": bottom, "x": x, "samples": len(pixels),
                       "coverage_sum": sum(c for _, _, c in pixels), "shape": digest})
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
            status = child.wait(timeout=5)
            print(json.dumps(receipt))
            (root / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
            assert status == 0, f"GTK geometry or selection failed: {status}"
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
