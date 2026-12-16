#!/usr/bin/env python3
"""Native GTK reflow with one source write and a real two-row clipboard selection."""
import fcntl
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import termios
import time

PREFIX = "JTERM-REFLOW-HEAD:"
TAIL = "界e\u0301-尾:JTERM-REFLOW-END"


def source_for(case):
    if case == "control":
        left = PREFIX + "A" * 66
    elif case == "wide-pair-boundary":
        # At width 61 there is one column left, too little for the next glyph.
        left = PREFIX + "A" * (60 - len(PREFIX))
    else:
        raise ValueError(case)
    return left.encode(), TAIL.encode()


def wait(label, check, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(.025)
    raise RuntimeError(label)


def winsize():
    rows, cols, xpixels, ypixels = struct.unpack("HHHH", fcntl.ioctl(
        1, termios.TIOCGWINSZ, b"\0" * 8))
    return {"rows": rows, "cols": cols, "xpixels": xpixels, "ypixels": ypixels}


def producer(root):
    wait("GTK grid was not ready", (root / "ready").is_file)
    assert os.isatty(1)
    before = winsize()
    assert (before["cols"], before["rows"]) == (121, 29), before
    (root / "wide-tty.json").write_text(json.dumps(before))
    source = (root / "source.bin").read_bytes()
    with os.fdopen(os.dup(1), "wb") as stream:
        stream.write(b"\x1b[2J\x1b[H" + source)
        stream.flush()
    wait("no width change", (root / "width-request").is_file)

    def narrowed():
        now = winsize()
        return now if now["cols"] < before["cols"] and now["rows"] == before["rows"] else None

    (root / "narrow-tty.json").write_text(json.dumps(wait("PTY did not shrink", narrowed)))
    wait("no expansion requested", (root / "expand-request").is_file)
    def expanded():
        now = winsize()
        return now if (now["cols"], now["rows"]) == (121, 29) else None
    final_size = wait("PTY did not regain original width", expanded)
    pending = root / "expanded-tty.tmp"
    pending.write_text(json.dumps(final_size))
    pending.replace(root / "expanded-tty.json")
    # No new terminal output after the original source write.
    time.sleep(15)


def exercise(binary, evidence):
    with tempfile.TemporaryDirectory(prefix="jterm-native-width-") as tmp:
        root = Path(tmp)
        case = os.environ.get("JTERM_REFLOW_CASE", "control")
        left, tail = source_for(case)
        source = left + tail
        (root / "source.bin").write_bytes(source)
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp)
        with (evidence / "gtk.log").open("wb") as log:
            process = subprocess.Popen([str(binary), str(Path(__file__).resolve()), tmp],
                                       env=env, stdout=log, stderr=subprocess.STDOUT)
            try:
                def live_window():
                    assert process.poll() is None
                    found = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid",
                                            str(process.pid), "--name", "^Native width copy probe$"],
                                           text=True, capture_output=True, timeout=2)
                    return found.stdout.strip() if found.returncode == 0 else None

                def frame(name):
                    path = root / name
                    wait(name + " missing", path.is_file)
                    data = path.read_bytes()
                    (evidence / name).write_bytes(data)
                    header, body = data.split(b"\n", 1)
                    rows = body.split(b"\n")
                    if name in ("reflow-narrow.txt", "expanded-held.txt") and len(rows) == 2 and case == "wide-pair-boundary":
                        # Only a single visual spacer in the last unused cell
                        # of row one is allowed; it must not enter clipboard text.
                        assert len(rows) == 2 and rows[0] in (left, left + b" "), rows
                        assert rows[1] == tail, rows
                    else:
                        assert b"".join(rows) == source, body
                    return list(map(int, header.split()))

                window = wait("no visible window", live_window)
                wide = frame("reflow-wide.txt")
                assert wide == [121, 29, 1000, 1], wide
                (root / "width-request").touch()
                subprocess.run(["xdotool", "windowsize", "--sync", window, "520", "550"],
                               check=True, timeout=4)
                narrow = frame("reflow-narrow.txt")
                wait("missing PTY receipt", (root / "narrow-tty.json").is_file)
                tty = json.loads((root / "narrow-tty.json").read_text())
                assert narrow == [61, 29, 520, 2] and (tty["cols"], tty["rows"]) == (61, 29)
                pointer = list(map(int, (root / "reflow-pointer.txt").read_text().split()))
                x1, y1, x2, y2 = pointer
                assert 0 <= x1 < 520 and 0 <= x2 < 520 and 0 <= y1 < y2 < 550
                subprocess.run(["xdotool", "windowfocus", window, "mousemove", "--window", window,
                                str(x1), str(y1), "mousedown", "1", "sleep", ".08",
                                "mousemove", "--window", window, str(x2), str(y2),
                                "sleep", ".08", "mouseup", "1", "key", "ctrl+shift+c"],
                               check=True, timeout=6)

                def pasted():
                    result = subprocess.run(["xclip", "-selection", "clipboard", "-o"],
                                            capture_output=True, timeout=2)
                    (evidence / "clipboard.bin").write_bytes(result.stdout)
                    return result.stdout if result.stdout == source else None

                copy = wait("cross-line clipboard did not match", pasted, seconds=3)
                (root / "expand-request").touch()
                subprocess.run(["xdotool", "windowsize", "--sync", window, "1000", "550"],
                               check=True, timeout=4)
                kept = frame("expanded-held.txt")
                assert kept[:3] == [121, 29, 1000] and kept[3] in (1,2), kept
                # A normal click outside the selected content must let the visible
                # buffer refresh now; copying stale content cannot pass below.
                subprocess.run(["xdotool", "mousemove", "--window", window, "30", "200", "click", "1"],
                               check=True, timeout=3)
                (root / "clear-done").touch()
                cleared = frame("expanded-cleared.txt")
                assert cleared == [121, 29, 1000, 1], cleared
                xp,yp,xq,yq=map(int,(root/"expanded-pointer.txt").read_text().split())
                assert 0 <= xp < xq < 1000 and 0 <= yp == yq < 550, (xp,yp,xq,yq)
                subprocess.run(["xclip","-selection","clipboard","-i"],input=b"fresh-copy-control",
                               check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=3)
                subprocess.run(["xdotool","mousemove","--window",window,str(xp),str(yp),"mousedown","1",
                                "sleep",".08","mousemove","--window",window,str(xq),str(yq),"sleep",".08",
                                "mouseup","1","key","ctrl+shift+c"],check=True,timeout=5)
                second=wait("expanded fresh clipboard did not match", pasted, seconds=3)
                assert second==copy==source
                result = {"wide":wide,"narrow":narrow,"expanded_held":kept,"expanded_cleared":cleared,
                          "expanded_pty":json.loads((root/"expanded-tty.json").read_text()),
                          "case":case,"original_write_count":1,"source_hex":source.hex(),"clipboard_hex":second.hex()}
                print(json.dumps(result))
                (evidence / "result.json").write_text(json.dumps(result, indent=2) + "\n")
            finally:
                for name in ("wide-tty.json", "narrow-tty.json", "expanded-tty.json", "reflow-pointer.txt", "expanded-pointer.txt"):
                    path = root / name
                    if path.is_file():
                        (evidence / name).write_bytes(path.read_bytes())
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=5)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        producer(Path(sys.argv[1]))
    else:
        exercise(*(Path(s).resolve(strict=True) for s in sys.argv[1:]))
