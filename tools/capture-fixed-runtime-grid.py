#!/usr/bin/env python3
"""Check the exact real GTK window paints the final marked PTY row."""
from pathlib import Path
import fcntl
import json
import os
import struct
import subprocess
import sys
import tempfile
import termios
import time

from PIL import Image

MAGENTA = (227, 45, 151)
SENTINEL = "JTERM-FIXED-GRID 界e\u0301".encode()


RESIZED = "JTERM-FIXED-RESIZED 界e\u0301".encode()
REFLOW = ("JTERM-REFLOW-HEAD:" + "A" * 66 + "界e\u0301-尾:JTERM-REFLOW-END").encode()


def wait(label, check, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if found := check():
            return found
        time.sleep(.025)
    raise RuntimeError(label)


def winsize():
    rows, cols, xpixels, ypixels = struct.unpack("HHHH", fcntl.ioctl(
        1, termios.TIOCGWINSZ, b"\0" * 8))
    return {"rows": rows, "cols": cols, "xpixels": xpixels, "ypixels": ypixels}


def producer(root):
    wait("GTK grid never reached an allocation", (root / "ready").is_file)
    assert os.isatty(1)
    initial = winsize()
    assert initial["rows"] >= 24 and initial["cols"] >= 40, initial
    (root / "initial-tty.json").write_text(json.dumps(initial))
    marker = b"\r\n\x1b[48;2;227;45;151m" + b" " * 36 + b"\x1b[0m"
    text = b"".join(f"A 界e\u0301 mixed row {i:04d}\r\n".encode() for i in range(2048))
    with os.fdopen(os.dup(1), "wb") as stream:
        stream.write(text + SENTINEL + marker + b"\r\n")
        stream.flush()
        wait("no external window resize requested", (root / "resize-request").is_file)

        previous = None

        def shrunken_tty():
            nonlocal previous
            ws = winsize()
            if ws != previous:
                with (root / "tty-resize-observed.jsonl").open("a") as log:
                    log.write(json.dumps(ws) + "\n")
                previous = ws
            return ws if 24 <= ws["rows"] < initial["rows"] and ws["cols"] == initial["cols"] else None

        ws = wait("TIOCGWINSZ did not observe height-only shrink", shrunken_tty)
        (root / "resized-tty.json").write_text(json.dumps(ws))
        mixed = b"".join(f"B 界e\u0301 resized row {i:04d}\r\n".encode()
                         for i in range(ws["rows"] - 3))
        stream.write(b"\x1b[2J\x1b[H" + mixed + RESIZED + marker)
        stream.flush()
        wait("no retained-line phase requested", (root / "width-setup").is_file)
        stream.write(b"\x1b[2J\x1b[H" + REFLOW)
        stream.flush()
        (root / "width-tx-hex.txt").write_text(REFLOW.hex())
        wait("no external width resize requested", (root / "width-request").is_file)

        def narrow_size():
            current = winsize()
            return current if current["cols"] < ws["cols"] and current["rows"] == ws["rows"] else None

        width_ws = wait("PTY did not narrow", narrow_size)
        (root / "width-tty.json").write_text(json.dumps(width_ws))
        # Deliberately never write to the PTY again; the visible two rows
        # can only come from retained bytes and its resize reflow.
        time.sleep(12)


def frame_and_copy(child, window, root, evidence, resized):
    receipt = "resize-frame-receipt" if resized else "frame-receipt"
    phase = "resized" if resized else "initial"

    def receipt_for_live_window():
        assert child.poll() is None
        stamp = root / receipt
        return stamp.read_text() if stamp.is_file() else None

    text = wait(f"real PTY snapshot missing for {phase}", receipt_for_live_window)
    (evidence / (phase + "-frame.txt")).write_text(text)
    sizes = {k: int(v) for k, v in (field.split("=") for field in text.split())}
    tty = json.loads((root / (phase + "-tty.json")).read_text())
    assert (sizes["cols"], sizes["rows"]) == (tty["cols"], tty["rows"]), (sizes, tty)
    assert sizes["pitch"] == 17 and sizes["selection_row"] + 1 == sizes["marker_row"], sizes
    assert sizes["rows"] - 2 == sizes["marker_row"], sizes
    time.sleep(.2)
    path = evidence / (phase + "-frame.png")
    subprocess.run(["import", "-window", window, str(path)], check=True, timeout=4)
    with Image.open(path) as raw:
        image = raw.convert("RGB")
        y = 6 + sizes["marker_row"] * sizes["pitch"]
        assert y + sizes["pitch"] <= image.height, (y, image.height)
        expected = image.crop((0, y, image.width, y + sizes["pitch"]))
        marker_pixels = sum(rgb == MAGENTA for rgb in expected.getdata())
    assert marker_pixels >= 3500, (phase, marker_pixels)
    y = 6 + sizes["selection_row"] * sizes["pitch"] + 8
    subprocess.run(["xdotool", "windowfocus", window, "mousemove", "--window",
                    window, "24", str(y), "click", "1", "key", "ctrl+shift+c"],
                   check=True, timeout=5)
    target = RESIZED if resized else SENTINEL

    def byte_match():
        read = subprocess.run(["xclip", "-selection", "clipboard", "-o"],
                              capture_output=True, timeout=2)
        (evidence / (phase + "-clipboard.bin")).write_bytes(read.stdout)
        return read.stdout if read.stdout == target else None

    copied = wait(f"{phase} clipboard mismatch", byte_match, seconds=3)
    result = {"phase": phase, "geometry": sizes, "pty_winsize": tty,
              "exact_marker_pixels_in_row": marker_pixels, "clipboard_hex": copied.hex()}
    print(json.dumps(result), flush=True)
    return result


def main(binary, evidence):
    with tempfile.TemporaryDirectory(prefix="jterm-fixed-runtime-") as tmp:
        root = Path(tmp)
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp)
        with (evidence / "gtk.log").open("wb") as log:
            child = subprocess.Popen([str(binary), str(Path(__file__).resolve()), tmp],
                                     env=env, stdout=log, stderr=subprocess.STDOUT)
            try:
                def find_window():
                    search = subprocess.run(
                        ["xdotool", "search", "--onlyvisible", "--pid", str(child.pid),
                         "--name", "^Fixed runtime grid probe$"], capture_output=True,
                         text=True, timeout=3)
                    return search.stdout.strip() if search.returncode == 0 else None

                window = wait("No GTK X11 window", find_window)
                initial = frame_and_copy(child, window, root, evidence, False)
                assert initial["geometry"]["rows"] == 38, initial
                (root / "resize-request").touch()
                subprocess.run(["xdotool", "windowsize", "--sync", window, "1000", "550"],
                               check=True, timeout=4)
                bounds = subprocess.check_output(["xdotool", "getwindowgeometry", "--shell", window],
                                                 text=True, timeout=3)
                (evidence / "resized-x11-geometry.txt").write_text(bounds)
                wait("selection did not remain pinned during the resize",
                     (root / "resize-selection-held").is_file)
                wait("PTY did not observe the resized window while selection was held",
                     (root / "resized-tty.json").is_file)
                assert not (root / "resize-frame-receipt").exists(), "live paint replaced a selection"
                # Ordinary terminal input ends selection through TerminalPane.
                # A lowercase ASCII key is neither a test shortcut nor a GTK
                # app command. The producer uses synthetic data only.
                subprocess.run(["xdotool", "windowfocus", window, "key", "a"], check=True, timeout=5)
                result = frame_and_copy(child, window, root, evidence, True)
                assert result["geometry"]["lens_height"] == 550, result
                assert result["geometry"]["rows"] < initial["geometry"]["rows"], result
                # End the previous copy selection through normal input before
                # asking the producer for the one retained logical line.
                subprocess.run(["xdotool", "windowfocus", window, "key", "a"], check=True, timeout=5)
                (root / "width-setup").touch()

                def reflow_frame(name):
                    path = root / name
                    wait(name + " missing", path.is_file)
                    data = path.read_bytes()
                    (evidence / name).write_bytes(data)
                    header, body = data.split(b"\n", 1)
                    assert b"".join(body.splitlines()) == REFLOW, body
                    return list(map(int, header.split()))

                wide = reflow_frame("reflow-wide.txt")
                assert wide == [121, 29, 1000, 1], wide
                (root / "width-request").touch()
                subprocess.run(["xdotool", "windowsize", "--sync", window, "520", "550"],
                               check=True, timeout=4)
                narrow = reflow_frame("reflow-narrow.txt")
                wait("missing width PTY ioctl", (root / "width-tty.json").is_file)
                tty = json.loads((root / "width-tty.json").read_text())
                assert narrow == [tty["cols"], tty["rows"], 520, 2], (narrow, tty)
                assert narrow[0] < 121 and narrow[1] == 29
                assert bytes.fromhex((root / "width-tx-hex.txt").read_text()) == REFLOW
                x1, y1, x2, y2 = map(int, (root / "reflow-pointer.txt").read_text().split())
                assert 0 <= x1 < 520 and 0 <= x2 < 520 and 0 <= y1 < y2 < 550
                subprocess.run(["xdotool", "windowfocus", window, "mousemove", "--window", window,
                                str(x1), str(y1), "mousedown", "1", "sleep", ".08",
                                "mousemove", "--window", window, str(x2), str(y2),
                                "sleep", ".08", "mouseup", "1", "key", "ctrl+shift+c"],
                               check=True, timeout=6)

                def retained_copy():
                    read = subprocess.run(["xclip", "-selection", "clipboard", "-o"],
                                          capture_output=True, timeout=2)
                    (evidence / "reflow-clipboard.bin").write_bytes(read.stdout)
                    return read.stdout if read.stdout == REFLOW else None

                copy = wait("native wrapped-line clipboard mismatch", retained_copy, seconds=3)
                retained = {"phase": "retained_width_reflow", "wide": wide, "narrow": narrow,
                            "pty_winsize": tty, "logical_line_hex": REFLOW.hex(),
                            "clipboard_hex": copy.hex(), "pointer": [x1, y1, x2, y2]}
                print(json.dumps(retained), flush=True)
                (evidence / "summary.json").write_text(json.dumps([initial, result, retained], indent=2) + "\n")
            finally:
                for name in ("initial-tty.json", "resized-tty.json", "tty-resize-observed.jsonl",
                             "width-tty.json", "width-tx-hex.txt", "reflow-pointer.txt"):
                    if (root / name).is_file():
                        (evidence / name).write_bytes((root / name).read_bytes())
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=5)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        producer(Path(sys.argv[1]))
    else:
        main(*(Path(s).resolve(strict=True) for s in sys.argv[1:]))
