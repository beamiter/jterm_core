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
    child = subprocess.Popen([binary, script, root, "--large"], stdout=log, stderr=log)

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

    def test(query, expected):
        assert xd("key","--clearmodifiers","ctrl+a").returncode == 0
        assert xd("type","--delay","5",query).returncode == 0
        assert xd("key","Return").returncode == 0
        prefix = f"LARGE_FIND_STATUS query={query} status="
        value = wait(lambda: next((line for line in logpath.read_text().splitlines()
                                   if line.startswith(prefix)), None))
        print(value, flush=True)
        assert value == prefix + expected, value

    try:
        window = wait(tail)
        assert xd("windowfocus","--sync",window,"key","--clearmodifiers","ctrl+shift+f").returncode == 0
        test("retainedLiveUniqueXQZ", "Results { current: 1, total: 1, truncated: true }")
        test("missingSyntheticNeverWrittenXQZ", "Results { current: 0, total: 0, truncated: true }")
        print("LARGE_FIND_PROOF grid=97x29 rows_written=100000 retained_live_hit=true no_false_complete_miss=true",flush=True)
    finally:
        child.terminate()
        child.wait(timeout=5)
