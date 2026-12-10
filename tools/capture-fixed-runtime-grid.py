#!/usr/bin/env python3
"""Check the exact real GTK window paints the final marked PTY row."""
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import time

from PIL import Image

MAGENTA = (227, 45, 151)
SENTINEL = "JTERM-FIXED-GRID 界e\u0301".encode()


def producer(root):
    for _ in range(600):
        if (root / "ready").is_file():
            break
        time.sleep(.02)
    else:
        raise RuntimeError("GTK grid never reached an allocation")
    assert os.isatty(1)
    text = b""
    for i in range(2048):
        text += f"A 界e\u0301 mixed row {i:04d}\r\n".encode()
    text += SENTINEL + b"\r\n\x1b[48;2;227;45;151m" + b" " * 36 + b"\x1b[0m\r\n"
    with os.fdopen(os.dup(1), "wb") as stream:
        stream.write(text)
    time.sleep(30)


def main(binary, evidence):
    with tempfile.TemporaryDirectory(prefix="jterm-fixed-runtime-") as tmp:
        root = Path(tmp)
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp)
        with (evidence / "gtk.log").open("wb") as log:
            child = subprocess.Popen([str(binary), str(Path(__file__).resolve()), tmp],
                                     env=env, stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(225):
                    assert child.poll() is None
                    stamp = root / "frame-receipt"
                    if stamp.is_file() and stamp.stat().st_size > 0:
                        break
                    time.sleep(.05)
                else:
                    raise RuntimeError("real PTY marker not found in fixed-row snapshot")
                text = stamp.read_text()
                (evidence / "frame.txt").write_text(text)
                sizes = dict(v.split("=") for v in text.split())
                assert int(sizes["rows"]) == 38 and int(sizes["pitch"]) == 17, sizes
                window = subprocess.check_output(
                    ["xdotool", "search", "--onlyvisible", "--pid", str(child.pid),
                     "--name", "^Fixed runtime grid probe$"], text=True, timeout=3).strip()
                time.sleep(.2)
                path = evidence / "actual-frame.png"
                subprocess.run(["import", "-window", window, str(path)], check=True, timeout=4)
                with Image.open(path) as raw:
                    image = raw.convert("RGB")
                    counts = image.getcolors(maxcolors=image.width * image.height)
                    marker = next((count for count, rgb in counts if rgb == MAGENTA), 0)
                assert marker >= 3500, marker
                y = 6 + int(sizes["selection_row"]) * int(sizes["pitch"]) + 8
                subprocess.run(["xdotool", "windowfocus", window, "mousemove", "--window",
                                window, "24", str(y), "click", "1", "key", "ctrl+shift+c"],
                               check=True, timeout=5)
                copied = b""
                for _ in range(40):
                    read = subprocess.run(["xclip", "-selection", "clipboard", "-o"],
                                          capture_output=True, timeout=2)
                    copied = read.stdout
                    if copied == SENTINEL:
                        break
                    time.sleep(.05)
                (evidence / "clipboard.bin").write_bytes(copied)
                assert copied == SENTINEL, (copied, SENTINEL)
                print(json.dumps({"geometry": sizes, "exact_marker_pixels": marker,
                                  "clipboard_hex": copied.hex()}))
            finally:
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=5)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        producer(Path(sys.argv[1]))
    else:
        main(*(Path(s).resolve(strict=True) for s in sys.argv[1:]))
