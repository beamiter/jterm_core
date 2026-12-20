from PIL import ImageGrab
from pathlib import Path
import json, os, subprocess, sys, tempfile, time

SOURCE="import json,os,sys,time\nfrom pathlib import Path\ndeadline=time.monotonic()+8\ng=os.get_terminal_size(1)\ninitial=g\nwhile (g.columns,g.lines)!=(97,29) and time.monotonic()<deadline:\n    time.sleep(.01)\n    g=os.get_terminal_size(1)\nassert (g.columns,g.lines)==(97,29), (initial,g)\nPath(__file__).with_name(\"pty-geometry.json\").write_text(json.dumps(dict(columns=g.columns,rows=g.lines)))\ns=sys.stdout.buffer\nfor i in range(10000):\n    if i==123:\n        s.write(b\"\\x1b[48;2;203;54;89m                  \\x1b[0m archivedprobeXYZexact \\r\\n\")\n    elif i==6500:\n        s.write(b\"\\x1b[48;2;244;146;20m                  \\x1b[0m secondArchivedMarkerXYZ \\r\\n\")\n    else:\n        s.write(f\"stock retained row {i:06d} synthetic fixed payload\\r\\n\".encode())\ns.write(b\"\\x1b[48;2;29;147;211m                  \\x1b[0m END-10000\\r\\n\")\ns.flush()\ntime.sleep(180)"
binary=Path(sys.argv[1]).resolve()
evidence=Path(sys.argv[2])
with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp)
    (root/"producer.py").write_text(SOURCE)
    with (evidence/"jterm.log").open("w") as log:
        child=subprocess.Popen([binary,root/"producer.py",root],stdout=log,stderr=log)

        def capture():
            return ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")

        def pixels(im,wanted):
            return sum(1 for rgb in im.getdata() if all(abs(x-y)<=5 for x,y in zip(rgb,wanted)))

        def wait_for(predicate):
            end=time.monotonic()+18
            while time.monotonic()<end:
                state=predicate()
                if state is not None:
                    return state
                if child.poll() is not None:
                    raise RuntimeError(f"native witness exited {child.returncode}")
                time.sleep(.05)
            capture().save(evidence/"timeout.png")
            raise RuntimeError("native witness timed out")

        def xd(*args):
            return subprocess.run(["xdotool",*args],text=True,capture_output=True,timeout=5)

        def live():
            w=xd("search","--onlyvisible","--name","^JTerm Find Native Witness$")
            if w.returncode!=0 or len(w.stdout.splitlines())!=1:
                return
            im=capture()
            if pixels(im,(29,147,211))>=250 and not pixels(im,(203,54,89)):
                im.save(evidence/"01-live-tail.png")
                return w.stdout.strip()

        def selected():
            state=root/"selected.txt"
            if not state.is_file():
                return
            im=capture()
            count=pixels(im,(203,54,89))
            if count>=250:
                im.save(evidence/"02-archived-find.png")
                return count,state.read_text().strip()

        try:
            w=wait_for(live)
            subprocess.run([os.environ["JTERM_FIND_SAMPLE_BIN"],w,"live","jterm"],check=True)
            assert xd("windowfocus","--sync",w,"key","--clearmodifiers","ctrl+shift+f").returncode==0
            cold=os.environ.get("JTERM_FIND_COLD")=="1"
            command=["/usr/bin/python", "/checkout/tools/diag-ghostty-find-ready.py", w,
                     "jterm", evidence/"atspi-find-count.json"]
            subprocess.run(command+(["cold"] if cold else []), check=True)
            count,grid=wait_for(selected)
            if not cold:
                subprocess.run(["/usr/bin/python", "/checkout/tools/diag-ghostty-find-ready.py", w,
                                "jterm", evidence/"atspi-alternate.json", "alternate"], check=True)
            subprocess.run([os.environ["JTERM_FIND_SAMPLE_BIN"],w,"archive","jterm"],check=True)
            (evidence/"pty-geometry.json").write_text((root/"pty-geometry.json").read_text())
            print(json.dumps(dict(receipt="jterm-native-archived-find",rows_written=10000,
                                  unique_target_row=123,archived_pixels=count,grid=grid,
                                  exact_find_tag=True,proof="correctness only")),flush=True)
        finally:
            child.terminate()
            child.wait(timeout=5)
