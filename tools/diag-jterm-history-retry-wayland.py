"""Real native GTK keyboard retry after history eviction on a private Sway seat."""
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from PIL import Image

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
logpath = evidence / "wayland-jterm.log"
query = "retainedDeepContinuationXQZ"
stock = os.environ["JTERM_NATIVE_RETRY_ARM"] == "stock"
assert not os.environ.get("DISPLAY"), "do not allow XWayland"
assert os.environ["GDK_BACKEND"] == "wayland"
assert os.environ["WAYLAND_DISPLAY"]
with tempfile.TemporaryDirectory() as td, logpath.open("w") as log:
    root = Path(td)
    script = root/"producer.py"
    script.write_text(PRODUCER)
    (root/"fixture-rows").write_text("100000")
    child = subprocess.Popen([binary, script, root, "--large"], stdout=log, stderr=log)
    # Preserve a live keyboard on the headless seat between individual
    # virtual key commands; its device would otherwise disappear on exit.
    keyboard = subprocess.Popen(["wtype", "-s", "110000"], stdout=log, stderr=log)
    try:
        def cmd(*args, timeout=8, check=True):
            return subprocess.run(args, capture_output=True, timeout=timeout, check=check)

        def wait(fn, what):
            end = time.monotonic()+25
            while time.monotonic()<end:
                if child.poll() is not None:
                    raise RuntimeError(logpath.read_text())
                if value := fn():
                    return value
                time.sleep(.08)
            raise RuntimeError(what + ": " + logpath.read_text()[-4000:])

        def picture():
            png = cmd("grim","-").stdout
            return Image.open(io.BytesIO(png)).convert("RGB")

        def swatch(rgb, save):
            pic = picture()
            if sum(max(abs(a-b) for a,b in zip(p,rgb))<=5 for p in pic.getdata()) >=250:
                pic.save(evidence / save)
                return True

        def windows(tree):
            yield tree
            for node in tree.get("nodes",[]) + tree.get("floating_nodes",[]):
                yield from windows(node)

        def window(title, focus=True):
            listing = json.loads(cmd("swaymsg","-t","get_tree").stdout)
            return next((node for node in windows(listing) if node.get("name")==title
                         and (not focus or node.get("focused"))),None)

        def trace():
            return next((s for s in reversed(logpath.read_text().splitlines())
                         if s.startswith("LARGE_MODAL_TRACE ")), "")

        def wl_type(*params):
            cmd("wtype",*params)

        def selection():
            c = cmd("wl-paste","--primary","--no-newline",check=False)
            return None if c.returncode else c.stdout

        main = wait(lambda: window("JTerm Find Native Witness"),"native main window")
        assert main.get("app_id")=="io.github.beamiter.NativeFindProbe" and not main.get("window"), main
        assert wait(lambda: swatch((29,147,211),"100k-tail-native.png"), "97×29 PTY tail paint")
        wl_type("-M","ctrl","-M","shift","-k","h","-m","shift","-m","ctrl")
        modal = wait(lambda: window("Find terminal history"),"native modal window")
        assert not modal.get("window"), modal
        wl_type(query)
        wl_type("-k","Return")
        wait(lambda: 'button=Some("Continue search")/true' in trace(),"native Continue")
        assert selection()!=query.encode()
        picture().save(evidence/"100k-paused-native.png")
        (root/"release-live-output").touch()
        assert wait(lambda: swatch((71,197,126),"100k-append-native.png"),"native appended PTY pixels")
        assert keyboard.poll() is None, "virtual keyboard did not stay on native seat"
        observations=[]
        for k in range(10):
            state=trace()
            if "focused_button=Continue search" in state:
                break
            # A live seat is present throughout. Wait for decoration/frame
            # and focus notifications without requiring any particular tab count.
            wl_type("-k","Tab","-s","140")
            time.sleep(.1)
            observations.append(trace())
        print("WAYLAND_FOCUS_TRAVERSAL",json.dumps(observations),flush=True)
        assert "focused_button=Continue search" in trace(), trace()
        wl_type("-k","Return","-s","180")
        wait(lambda: "History changed. Start a new search." in trace(),"expected stale result revocation")
        assert "Match selected in retained history." not in trace()
        assert "entry_selection=None" in trace()
        assert selection()!=query.encode()
        picture().save(evidence/"100k-eviction-native.png")
        if stock:
            assert "focus=GtkText" not in trace(), trace()
            wl_type("-k","Return","-s","180")
            time.sleep(.2)
            assert "History changed. Start a new search." in trace()
            assert selection()!=query.encode()
            print("WAYLAND_STOCK_ENTER_NO_RETRY",trace(),flush=True)
            for _ in range(8):
                if "focused_button=Find" in trace():
                    break
                wl_type("-k","Tab","-s","140")
                time.sleep(.1)
            assert "focused_button=Find" in trace(), trace()
            wl_type("-k","Return")
        else:
            assert wait(lambda:"focus=GtkText" in trace(),"failed Continue restored text focus without selecting it")
            print("WAYLAND_MODAL_RESTART_FOCUS",trace(),flush=True)
            wl_type("-k","Return")
        wait(lambda:"Match selected in retained history." in trace(),"real restart")
        wait(lambda:selection()==query.encode(),"native primary selection is the current result")
        wl_type("-M","ctrl","-k","a","-k","c","-m","ctrl")
        def exact_latest():
            c=cmd("wl-paste","--no-newline",check=False)
            return not c.returncode and (query+" newLiveDuplicateTag").encode() in c.stdout \
                and (query+" stableDeepArchiveTag").encode() not in c.stdout
        assert wait(exact_latest,"stock result clipboard contains only the post-eviction match")
        picture().save(evidence/"100k-restarted-native.png")
        wl_type("-k","Escape")
        assert wait(lambda: not window("Find terminal history",False),"Escape dismissed native modal")
        assert wait(lambda:window("JTerm Find Native Witness"),"focus returned to native parent")
        receipt=dict(native_wayland=True,xwayland=False,history_rows=100000,producer_grid=[97,29],
                     actual_append=True,stale_revoked=True,enter_only_restart=not stock,
                     stock_manual_restart=stock,
                     exact_primary=True,copied_new_context=True,esc_focus_parent=True)
        print("NATIVE_WAYLAND_HISTORY_RETRY",json.dumps(receipt),flush=True)
        (evidence/"wayland-receipt.json").write_text(json.dumps(receipt,indent=2)+"\n")
    finally:
        if keyboard.poll() is None:
            keyboard.terminate()
        keyboard.wait(timeout=5)
        child.terminate()
        child.wait(timeout=5)
