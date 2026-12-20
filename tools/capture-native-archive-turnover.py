#!/usr/bin/env python3
"""Verify oldest/newest painted viewports after a bounded history turns over."""
import fcntl, os, signal, struct, subprocess, sys, termios, time
from pathlib import Path
from PIL import ImageChops, ImageGrab

EARLY=(18,241,197)
NEW=(204,45,177)
SEAM=(245,24,40)
TAIL=(120,132,246)

def wait(label, fn, limit=14):
    until=time.monotonic()+limit
    while time.monotonic()<until:
        if result:=fn(): return result
        time.sleep(.025)
    raise RuntimeError(label)

def dimensions():
    return struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0"*8))[:2]

def row(color,label,text):
    return ("\x1b[48;2;%d;%d;%dm"%(color)+ " "*13 + "\x1b[0m " + label + text + "\r\n").encode()

if len(sys.argv)==2:
    root=Path(sys.argv[1])
    wait("isolated GTK geometry did not initialize",(root/"ready").is_file,25)
    assert dimensions()==(29,121)
    with os.fdopen(os.dup(1),"wb") as out:
        for i in range(900):
            out.write(row(EARLY,"early-archive-",f"{i:04d}"))
        out.write(row(SEAM,"first-live-","witness"))
        out.flush()
        wait("parent never released synthetic append",(root/"go").is_file,24)
        for i in range(1500):
            out.write(row(NEW,"later-archive-",f"{i:04d}"))
        out.write(row(TAIL,"final-live-","witness"))
        out.flush()
        (root/"appended").touch()
        while True:
            rows,cols=dimensions()
            current=(rows,cols)
            if locals().get("previous")!=current:
                tmp=root/"grid.tmp"
                tmp.write_text(f"{rows} {cols}")
                tmp.replace(root/"grid")
                previous=current
            time.sleep(.01)

def bits(im,color):
    rgb=[band.point([255 if offset==wanted else 0 for offset in range(256)]) for band,wanted in zip(im.split(),color)]
    loc=ImageChops.multiply(ImageChops.multiply(*rgb[:2]),rgb[2])
    return loc.histogram()[255]

def snap():
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")

def check(present,absent,first=None,contains=None):
    if first is not None or contains is not None:
        file=root/"visible.txt"
        if not file.exists(): return None
        text=file.read_text()
        if first is not None and (not text or text.splitlines()[0].strip()!=first): return None
        if contains is not None and contains not in text: return None
    im=snap()
    if all(bits(im,color)>=1000 for color in present) and not any(bits(im,color) for color in absent):
        return im

binary=Path(sys.argv[1]).resolve()
root=Path(sys.argv[2]).resolve()
root.mkdir(parents=True,exist_ok=True)
env=dict(os.environ,HOME=str(root),XDG_CONFIG_HOME=str(root),XDG_CACHE_HOME=str(root),JTERM_NATIVE_RETAINED_HISTORY="1",JTERM_NATIVE_ARCHIVE_TURNOVER="1")

def xd(*args):
    return subprocess.check_output(["xdotool",*args],text=True,timeout=4).strip()

with (root/"native.log").open("wb") as log:
    child=subprocess.Popen([str(binary),os.path.abspath(__file__),str(root)],env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
    try:
        def lookup():
            r=subprocess.run(["xdotool","search","--onlyvisible","--pid",str(child.pid)],capture_output=True,text=True,timeout=4)
            ids=r.stdout.split()
            return ids[0] if len(ids)==1 else None
        win=wait("one native probe window",lookup,25)
        xd("windowfocus","--sync",win)
        wait("initial live seam visibly painted",lambda:check([SEAM],[NEW,TAIL]))
        xd("key","--clearmodifiers","shift+Home")
        wait("old history before turnover",lambda:check([EARLY],[SEAM,NEW,TAIL],first="early-archive-0000")).save(root/"before-oldest.png")
        (root/"go").touch()
        wait("synthetic 1500-row append issued",(root/"appended").is_file)
        xd("key","--clearmodifiers","shift+End")
        wait("confirmed live tail after full append",lambda:check([TAIL,NEW],[EARLY,SEAM])).save(root/"newest.png")
        xd("key","--clearmodifiers","shift+Home")
        wait("oldest still-retained viewport after turnover",lambda:check([NEW],[EARLY,SEAM,TAIL],first="later-archive-0473")).save(root/"wide-oldest.png")
        for width,cols in [(520,61),(1000,121)]:
            xd("windowsize","--sync",win,str(width),"550")
            wait("exact resized PTY grid",lambda: (root/"grid").is_file() and (root/"grid").read_text()==f"29 {cols}")
            wait("oldest visible viewport at actual resized width",lambda:check([NEW],[EARLY,SEAM,TAIL],first="later-archive-0473")).save(root/f"older-{cols}.png")
        xd("key","--clearmodifiers","shift+End")
        wait("latest live viewport restored after width round trip",lambda:check([TAIL,NEW],[EARLY,SEAM],contains="final-live-witness")).save(root/"final-live.png")
        print("GTK_ARCHIVE_TURNOVER_OK cap=1000 original=900 appended=1500 grid=121-61-121 native_pixels=true exact_first_retained_later=0473")
    finally:
        os.killpg(child.pid,signal.SIGTERM)
        child.wait(timeout=4)
