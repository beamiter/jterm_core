"""Prove incomplete outcomes for the untouched bounded GTK Find controller."""
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from PIL import ImageGrab

PRODUCER = r'''
import os,sys,time
from pathlib import Path
count=int(Path("fixture-rows").read_text())
end=time.monotonic()+8
while tuple(os.get_terminal_size(1))!=(97,29):
    if time.monotonic()>=end:
        raise RuntimeError("producer never reached the real 97x29 grid")
    time.sleep(.01)
out=sys.stdout.buffer
for n in range(count):
    if n == 123:
        out.write(b"\x1b[48;2;203;54;89m                  \x1b[0m retainedEarlyUniqueXQZ\r\n")
    elif n == 50000:
        out.write(b"\x1b[48;2;244;146;20m                  \x1b[0m retainedMiddleUniqueXQZ\r\n")
    elif n == count-5300:
        out.write(b"\x1b[48;2;96;164;192m                  \x1b[0m retainedDeepContinuationXQZ stableDeepArchiveTag\r\n")
    elif n == 99900:
        out.write(b"\x1b[48;2;22;168;119m                  \x1b[0m retainedLateUniqueXQZ\r\n")
    else:
        out.write(f"large-document row {n:06d} retained repeatable neutral padding for native Find\r\n".encode())
out.write(b"\x1b[48;2;29;147;211m                  \x1b[0m retainedLiveUniqueXQZ\r\n")
out.flush()
run_until=time.monotonic()+120
from pathlib import Path
trigger=Path("release-live-output")
if os.environ.get("HOME")==os.getcwd():
    while not trigger.exists() and time.monotonic()<run_until:
        time.sleep(.025)
    if trigger.exists():
        out.write(b"retainedDeepContinuationXQZ newLiveDuplicateTag\r\n")
        for n in range(60):
            out.write(f"append-only isolation row {n:03d}\r\n".encode())
        out.write(b"\x1b[48;2;71;197;126m                  \x1b[0m nativeAppendWitnessXYZ\r\n")
        out.flush()
while time.monotonic()<run_until:
    time.sleep(.1)
'''
binary, evidence = Path(sys.argv[1]), Path(sys.argv[2])
logpath = evidence/"large-jterm.log"
with tempfile.TemporaryDirectory() as td, logpath.open("w") as log:
    root = Path(td)
    script = root/"producer.py"
    script.write_text(PRODUCER)
    (root/"fixture-rows").write_text("35000" if sys.argv[3] == "deep-live-retained" else "100000")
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


    last_origin = None

    def test(query, expected=None):
        global last_origin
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
        last_origin = int(re.search(r"\borigin=(\d+)\b", coverage[-1])[1])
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
        if position in ("late-action","deep-action","deep-live-evict","deep-live-retained"):
            deep = position != "late-action"
            append_live = position.startswith("deep-live-")
            evicts = position == "deep-live-evict"
            query = "retainedDeepContinuationXQZ" if deep else markers["late"][0]
            assert not test(query, "Results { current: 0, total: 0, truncated: true }")
            assert xd("key","--clearmodifiers","ctrl+shift+h").returncode == 0
            modal = wait(lambda: xd("search","--onlyvisible","--name",
                                  "^Find terminal history$").stdout.strip())
            assert modal and "\n" not in modal, modal
            assert xd("windowfocus","--sync",modal).returncode == 0
            assert xd("type","--delay","5",query).returncode == 0
            assert xd("key","Return").returncode == 0
            def exact_primary():
                clip = subprocess.run(["xclip","-selection","primary","-o"],
                                      capture_output=True, timeout=2)
                return not clip.returncode and clip.stdout == query.encode()
            def latest_modal():
                return next((row for row in reversed(logpath.read_text().splitlines())
                             if row.startswith("LARGE_MODAL_TRACE ")), "")
            def continue_button():
                line = latest_modal()
                return re.search(r'button=Some\("Continue search"\)/true@(\d+),(\d+)', line)
            if deep:
                # Read the actual budget pause and native control before resuming.
                assert wait(continue_button), latest_modal()
                print("LARGE_MODAL_PAUSE",latest_modal(),flush=True)
                assert not exact_primary(), "expected work-limit boundary before deep match"
                ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB").save(
                    evidence/"100k-stock-retained-paused.png")
                if append_live:
                    # Keep the real stock modal open while its originating PTY
                    # archives a new occurrence of the same exact query.
                    (root/"release-live-output").touch()
                    def tail_changed():
                        pic = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
                        return sum(max(abs(a-b) for a,b in zip(pixel,(71,197,126))) <= 5
                                   for pixel in pic.crop((0,0,384,pic.height)).getdata()) >= 250
                    assert wait(tail_changed), "actual output update not observed behind modal"
                    print("LARGE_MODAL_AFTER_APPEND",latest_modal(),flush=True)
                resume = wait(continue_button)
                assert xd("mousemove","--window",modal,*resume.groups(),"click","1").returncode == 0
            if evicts:
                assert wait(lambda: "History changed. Start a new search." in latest_modal())
                assert "Match selected in retained history." not in latest_modal()
                assert "entry_selection=None" in latest_modal(), latest_modal()
                assert not exact_primary(), "invalidation unexpectedly published the query to PRIMARY"
                print("LARGE_MODAL_EVICTION",latest_modal(),flush=True)
                # The disabled Continue must not strand keyboard focus.
                # Enter alone restarts the unchanged query on current history.
                assert wait(lambda: "focus=GtkText" in latest_modal()
                            and "entry_selection=None" in latest_modal())
                print("LARGE_MODAL_RESTART_FOCUS",latest_modal(),flush=True)
                assert xd("key","Return").returncode == 0
            try:
                assert wait(exact_primary)
            except RuntimeError:
                print("LARGE_MODAL_FAILED", latest_modal(), flush=True)
                ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB").save(
                    evidence/"100k-retained-no-match.png")
                raise
            ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB").save(
                evidence/"100k-stock-retained-history.png")
            if append_live:
                # The selected query alone is ambiguous; copy the stock
                # read-only result context to disambiguate the two occurrences.
                assert xd("key","ctrl+a","ctrl+c").returncode == 0
                def right_context():
                    copied = subprocess.run(["xclip","-selection","clipboard","-o"],
                                            capture_output=True, timeout=2)
                    old = b"retainedDeepContinuationXQZ stableDeepArchiveTag" in copied.stdout
                    new = b"retainedDeepContinuationXQZ newLiveDuplicateTag" in copied.stdout
                    return not copied.returncode and (new and not old if evicts else old and not new)
                assert wait(right_context), "stock modal selected the wrong retained occurrence"
                result = "revoked_then_restarted" if evicts else "original_cursor_preserved"
                print(f"LARGE_FIND_LIVE_CONTINUATION result={result}", flush=True)
            assert xd("key","Escape").returncode == 0
            assert wait(lambda: xd("search","--onlyvisible","--name",
                                   "^Find terminal history$").returncode == 1)
            print(f"LARGE_FIND_RETAINED_ACTION position={position} viewport_unchanged=true "
                  "exact_primary=true closed_with_escape=true", flush=True)
        elif position == "late-scroll":
            query, rgb = markers["late"]
            assert not test(query, "Results { current: 0, total: 0, truncated: true }")
            initial_origin = last_origin
            # Wheel over the terminal body, not the GTK Find input.
            assert xd("mousemove","--window",window,"430","290",
                      "click","--repeat","48","--delay","16","4").returncode == 0
            time.sleep(.35)
            def count_rgb(pic):
                return sum(max(abs(a-b) for a,b in zip(pixel,rgb)) <= 5
                           for pixel in pic.crop((0,0,384,pic.height)).getdata())
            before = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
            assert count_rgb(before) < 20, "late swatch must not already be visible before search"
            before.save(evidence/"100k-late-before-retry.png")
            assert test(query, "Results { current: 1, total: 1, truncated: true }")
            assert 90 < initial_origin - last_origin < 4000, (initial_origin,last_origin)
            def late_result():
                pic = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
                pixels = count_rgb(pic)
                if pixels >= 250:
                    pic.save(evidence/"100k-late-after-retry.png")
                    return pixels
            print(f"LARGE_FIND_VIEWPORT_RECOVERY before={initial_origin} after={last_origin} "
                  f"late_pixels={wait(late_result)}", flush=True)
        elif position == "live":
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
