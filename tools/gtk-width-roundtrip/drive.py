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


def read_json_when_ready(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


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
    for marker, name, columns in [
        ("width-request", "narrow", 61),
        ("rewiden-request", "rewide", 121),
        ("width-again-request", "narrow-again", 61),
    ]:
        wait("no " + name + " request", (root / marker).is_file)
        def aligned():
            now = winsize()
            return now if (now["cols"],now["rows"]) == (columns,29) else None
        (root / f"{name}-tty.json").write_text(json.dumps(wait("PTY grid did not settle: " + name, aligned)))
    wait("test did not finish", (root / "finished").is_file)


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
                    if "narrow" in name and case == "wide-pair-boundary":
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
                rows = [{"stage":"wide","frame":wide}]
                for marker,name,width,cols,lines in [
                    ("width-request", "narrow", 520, 61, 2),
                    ("rewiden-request", "rewide", 1000, 121, 1),
                    ("width-again-request", "narrow-again", 520, 61, 2),
                ]:
                    (root / marker).touch()
                    subprocess.run(["xdotool","windowsize","--sync",window,str(width),"550"],check=True,timeout=4)
                    geometry=subprocess.run(["xdotool","getwindowgeometry","--shell",window],
                                            check=True,text=True,capture_output=True,timeout=3).stdout
                    (evidence/f"{name}-x-configure.txt").write_text(geometry)
                    if name=="rewide":
                        # GTK deliberately defers painting while selected text is owned by the view.
                        # First witness the held frame at the new geometry, then dismiss the selection
                        # by clicking an empty visible row, without writing new terminal output.
                        snapshot=root/"stage-2.snapshot"
                        def held():
                            if not snapshot.is_file():
                                return None
                            data=snapshot.read_bytes()
                            header=data.split(b"\n",1)[0]
                            if all(key in header for key in
                                   (b"window=1000x550",b"cols=121 rows=29",
                                    b"allocation_match=true selection=true",b"physical=Some(2)")):
                                return data
                            return None
                        prior=wait("expanded geometry with selected frame not witnessed",held)
                        (evidence/"rewide-held-by-selection.snapshot").write_bytes(prior)
                        subprocess.run(["xdotool","mousemove","--window",window,"80","300","click","1"],
                                       check=True,timeout=4)
                    actual=frame(f"reflow-{name}.txt")
                    ttyfile=root/f"{name}-tty.json"
                    wait("missing PTY receipt: "+name, ttyfile.is_file)
                    tty=wait("incomplete PTY receipt: "+name,lambda: read_json_when_ready(ttyfile))
                    assert actual==[cols,29,width,lines] and (tty["cols"],tty["rows"])==(cols,29),(actual,tty)
                    record={"stage":name,"frame":actual,"pty":tty}
                    rows.append(record)
                    if lines==1:
                        continue
                    suffix="-again" if name=="narrow-again" else ""
                    points=root/f"reflow-pointer{suffix}.txt"
                    pointer=list(map(int,points.read_text().split()))
                    x1,y1,x2,y2=pointer
                    assert 0<=x1<width and 0<=x2<width and 0<=y1<y2<550,pointer
                    sentinel=("clipboard-control-"+name).encode()
                    subprocess.run(["xclip","-selection","clipboard","-in"],input=sentinel,
                                   stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True,timeout=2)
                    def read_clipboard():
                        return subprocess.run(["xclip","-selection","clipboard","-o"],
                                              capture_output=True,timeout=2).stdout
                    assert wait("sentinel owner unavailable",lambda: read_clipboard()==sentinel,seconds=2)
                    subprocess.run(["xdotool","windowfocus",window,"mousemove","--window",window,
                                    str(x1),str(y1),"mousedown","1","sleep",".08",
                                    "mousemove","--window",window,str(x2),str(y2),
                                    "sleep",".08","mouseup","1","key","ctrl+shift+c"],
                                   check=True,timeout=6)
                    def pasted():
                        value=read_clipboard()
                        (evidence/f"clipboard-{name}.bin").write_bytes(value)
                        return value if value==source else None
                    exact=wait("cross-line clipboard mismatch: "+name,pasted,seconds=3)
                    record.update(pointer=pointer,clipboard_hex=exact.hex(),prior_owner=sentinel.decode())
                (root/"finished").touch()
                result={"case":case,"source_hex":source.hex(),"stages":rows,"source_writes":1}
                print(json.dumps(result))
                (evidence/"result.json").write_text(json.dumps(result,indent=2)+"\n")
            finally:
                for diagnostic in sorted(root.glob("stage-*.snapshot")):
                    (evidence/diagnostic.name).write_bytes(diagnostic.read_bytes())
                for name in ("wide-tty.json", "narrow-tty.json", "rewide-tty.json", "narrow-again-tty.json", "reflow-pointer.txt","reflow-pointer-again.txt"):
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
