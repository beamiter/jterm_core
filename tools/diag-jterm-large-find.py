"""Prove incomplete outcomes for the untouched bounded GTK Find controller."""
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from PIL import ImageGrab

PRODUCER = r'''
import os,sys,time
end=time.monotonic()+8
while tuple(os.get_terminal_size(1))!=(97,29):
    if time.monotonic()>=end:
        raise RuntimeError("producer never reached the real 97x29 grid")
    time.sleep(.01)
out=sys.stdout.buffer
for n in range(100000):
    if n == 123:
        out.write(b"\x1b[48;2;203;54;89m                  \x1b[0m retainedEarlyUniqueXQZ\r\n")
    elif n == 50000:
        out.write(b"\x1b[48;2;244;146;20m                  \x1b[0m retainedMiddleUniqueXQZ\r\n")
    elif n == 99900:
        out.write(b"\x1b[48;2;22;168;119m                  \x1b[0m retainedLateUniqueXQZ\r\n")
    else:
        out.write(f"large-document row {n:06d} retained repeatable neutral padding for native Find\r\n".encode())
out.write(b"\x1b[48;2;29;147;211m                  \x1b[0m retainedLiveUniqueXQZ\r\n")
out.flush()
time.sleep(120)
'''
binary, evidence = Path(sys.argv[1]), Path(sys.argv[2])
logpath = evidence/"large-jterm.log"
with tempfile.TemporaryDirectory() as td, logpath.open("w") as log:
    root = Path(td)
    script = root/"producer.py"
    script.write_text(PRODUCER)
    child = subprocess.Popen([binary, script, root, "--large"], stdout=log, stderr=log,
                             env={**os.environ,"JTERM_DIAG_FIND_COVERAGE":"1"})

    def xd(*args):
        return subprocess.run(["xdotool", *args], text=True, capture_output=True, timeout=5)

    def wait(fn):
        end = time.monotonic()+20
        while time.monotonic()<end:
            if value := fn():
                return value
            assert child.poll() is None
            time.sleep(.05)
        raise RuntimeError("native large transcript witness not established")

    def tail():
        w = xd("search", "--onlyvisible", "--name", "^JTerm Find Native Witness$")
        if w.returncode or len(w.stdout.splitlines()) != 1:
            return
        im = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
        count = sum(1 for rgb in im.crop((0,0,384,im.height)).getdata()
                    if max(abs(a-b) for a,b in zip(rgb,(29,147,211)))<=5)
        if count >= 250:
            im.save(evidence/"100k-live-tail.png")
            return w.stdout.strip()


    def test(query, expected=None):
        old_lines = len(logpath.read_text().splitlines())
        assert xd("key","--clearmodifiers","ctrl+a").returncode == 0
        assert xd("type","--delay","5",query).returncode == 0
        assert xd("key","Return").returncode == 0
        prefix = f"LARGE_FIND_STATUS query={query} status="
        value = wait(lambda: next((line for line in logpath.read_text().splitlines()[old_lines:]
                                   if line.startswith(prefix)), None))
        new_lines = logpath.read_text().splitlines()[old_lines:]
        coverage = [line for line in new_lines if line.startswith("JTERM_FIND_CAPTURE")]
        assert coverage, new_lines
        print(coverage[-1], flush=True)
        print(value, flush=True)
        if expected is not None:
            assert value == prefix + expected, value
        else:
            assert value in {
                prefix + "Results { current: 1, total: 1, truncated: true }",
                prefix + "Results { current: 0, total: 0, truncated: true }",
            }, value
        return "total: 1" in value

    try:
        window = wait(tail)
        assert xd("windowfocus","--sync",window,"key","--clearmodifiers","ctrl+shift+f").returncode == 0
        markers = {"early":("retainedEarlyUniqueXQZ",(203,54,89)),
                   "middle":("retainedMiddleUniqueXQZ",(244,146,20)),
                   "late":("retainedLateUniqueXQZ",(22,168,119))}
        position = sys.argv[3]
        if position == "live":
            test("retainedLiveUniqueXQZ", "Results { current: 1, total: 1, truncated: true }")
            test("missingSyntheticNeverWrittenXQZ", "Results { current: 0, total: 0, truncated: true }")
            print("LARGE_FIND_PROOF grid=97x29 rows_written=100000 retained_live_hit=true no_false_complete_miss=true",flush=True)
        else:
            query, rgb = markers[position]
            hit = test(query)
            if hit:
                def photo_result():
                    pic = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
                    pixels = sum(max(abs(a-b) for a,b in zip(pixel,rgb))<=5
                                 for pixel in pic.crop((0,0,384,pic.height)).getdata())
                    if pixels >= 250:
                        pic.save(evidence/f"100k-{position}-found.png")
                        return pixels
                assert wait(photo_result) >= 250
            print(f"LARGE_FIND_ARCHIVE_COVERAGE position={position} hit={hit} truncated=true origin=live", flush=True)
    finally:
        child.terminate()
        child.wait(timeout=5)
