#!/usr/bin/env python3
"""Capture independently visible live and retained history across a quiet PTY width cycle."""
import fcntl, json, os, re, signal, struct, subprocess, sys, termios, time
from pathlib import Path
from PIL import ImageChops, ImageGrab

EARLY = (18, 241, 197)
LATE = (245, 24, 40)

def winsize():
    return list(struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0"*8)))

def wait(label, fn, limit=12):
    deadline=time.monotonic()+limit
    while time.monotonic()<deadline:
        if result:=fn(): return result
        time.sleep(.015)
    raise RuntimeError(label)

def record(path,payload):
    tmp=path.with_suffix(".tmp")
    tmp.write_text(json.dumps(payload))
    tmp.replace(path)


def capture():
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")

def mask(im,color):
    channels=[band.point([255 if i==v else 0 for i in range(256)]) for band,v in zip(im.split(),color)]
    return ImageChops.multiply(ImageChops.multiply(*channels[:2]),channels[2])

def assess(color):
    image=capture()
    m=mask(image,color)
    box=m.getbbox()
    if not box: return None
    ys=[y for y in range(box[1],box[3]) if m.crop((box[0],y,box[2],y+1)).getbbox()]
    return image,box,ys,m.histogram()[255]


def paint(rgb, n):
    return ('\x1b[48;2;%d;%d;%dm' % rgb).encode() + b' ' * n + b'\x1b[0m'


def producer(root):
    wait("initial allocation missing", (root / "ready").is_file, 25)
    assert winsize()[:2] == [29, 121], winsize()
    lines = []
    for i in range(28):
        line = ('BOTTOM-ID-%02d ' % i).encode() + b'w' * 65
        if i == 2:
            line += paint(EARLY, 10)
        if i == 27:
            line += paint(LATE, 10)
        lines.append(line + b' Z')
    payload = b'\x1b[?25l' + b'\r\n'.join(lines)
    with os.fdopen(os.dup(1),"wb") as writer:
        writer.write(payload)
        writer.flush()
    record(root / "initial-write.json", {"writes": 1, "bytes": len(payload)})
    previous = None
    while True:
        size = winsize()
        if size != previous:
            record(root / "grid.json", size)
            previous = size
        time.sleep(.025)


def measure(binary, root):
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root), XDG_CACHE_HOME=str(root),
               JTERM_NATIVE_RETAINED_HISTORY="1", JTERM_NATIVE_BOTTOM_PROBE="1")
    root.mkdir(parents=True, exist_ok=True)
    def xd(*args):
        return subprocess.check_output(["xdotool", *args], text=True, timeout=4).strip()

    def phase(name, columns, expected_early, expected_late, expected_live):
        def observation():
            grid_file = root / "grid.json"
            visible = root / "visible.txt"
            if not grid_file.exists() or not visible.exists():
                return None
            grid = json.loads(grid_file.read_text())
            header, _, body = visible.read_text().partition('\n')
            if grid[:2] != [29, columns] or header != f'{columns} 29':
                return None
            ids = [int(x) for x in re.findall(r'BOTTOM-ID-(\d\d)', body)]
            image = capture()
            early, late = (mask(image, color).getbbox() for color in (EARLY, LATE))
            receipt = dict(phase=name, pty=grid, visible_ids=ids,
                           early_pixels=early, late_pixels=late)
            if bool(early) != expected_early or (2 in ids) != expected_early:
                observed[:] = [(image, receipt)]
                return None
            if expected_late is not None and bool(late) != expected_late:
                observed[:] = [(image, receipt)]
                return None
            if expected_live is not None and (27 in ids) != expected_live:
                observed[:] = [(image, receipt)]
                return None
            return image, receipt
        observed = []
        try:
            image, receipt = wait(name, observation, 12)
        except RuntimeError:
            if observed:
                last_image, last_receipt = observed[-1]
                last_image.save(root / (name + "-unexpected.png"))
                print(json.dumps(last_receipt), flush=True)
            raise
        image.save(root / (name + ".png"))
        print(json.dumps(receipt), flush=True)
        return receipt

    with (root / "gtk.log").open("wb") as log:
        proc = subprocess.Popen([str(binary), str(Path(__file__).resolve()), str(root)], env=env,
                                stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            def lookup():
                r = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid", str(proc.pid)],
                                   capture_output=True,text=True,timeout=4)
                ids = r.stdout.split()
                return ids[0] if len(ids) == 1 else None
            w = wait("GTK probe window absent", lookup, 25)
            xd("windowfocus","--sync",w)
            phases = [phase("01-live-wide",121,True,True,True)]
            assert phases[0]["visible_ids"] == list(range(28)), phases[0]
            xd("windowsize","--sync",w,"520","550")
            phases.append(phase("02-live-narrow",61,False,True,True))
            xd("windowsize","--sync",w,"1000","550")
            phases.append(phase("03-live-wide-again",121,False,True,True))
            assert phases[2]["visible_ids"][-1] == 27 and phases[2]["visible_ids"][0] > 2, phases[2]
            xd("key","--clearmodifiers","shift+Home")
            # Under 29 rows of retained content, the history view may still
            # also display the late marker. Prove recovery of the exact early
            # marker and ordered IDs, not an artificial absence of the last ID.
            phases.append(phase("04-retained-wide",121,True,None,None))
            recovered = phases[3]["visible_ids"]
            assert recovered == sorted(set(recovered)) and recovered[:3] == [0, 1, 2], recovered
            xd("key","--clearmodifiers","shift+End")
            phases.append(phase("05-live-restored",121,False,True,True))
            assert phases[2]["visible_ids"] == phases[4]["visible_ids"], phases
            record(root / "bottom-proof.json", {"phases":phases,
                "producer":json.loads((root / "initial-write.json").read_text()),
                "scope":"native X11 sw snapshots, no app redraw or peer rendering"})
        finally:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=4)


if len(sys.argv) == 2:
    producer(Path(sys.argv[1]))
else:
    measure(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
