#!/usr/bin/env python3
"""Verify a real GTK history anchor during concurrent PTY output and resize."""
import fcntl, io, json, os, signal, struct, subprocess, sys, time
from pathlib import Path
from PIL import Image, ImageChops
import termios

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

if len(sys.argv)==2:
    root=Path(sys.argv[1])
    wait("GTK initial allocation not ready",(root/"ready").is_file,25)
    assert winsize()[:2]==[29,121],winsize()
    n=int((root/"count.txt").read_text())
    history=bytearray()
    for i in range(n):
        if i==102:
            history+=b"\x1b[48;2;18;241;197m"+b" "*100+b"\x1b[0m\r\n"
        elif i<70:
            history+=(f"long preceding row {i:03d} "+"w"*70+"\r\n").encode()
        else:
            history+=f"history public row {i:05d}\r\n".encode()
    history+=b"\x1b[48;2;245;24;40m"+b" "*35+b"\x1b[0m"
    with os.fdopen(os.dup(1),"wb") as writer:
        writer.write(history)
        writer.flush()
    old=None
    burst=0
    total=0
    first_ns=None
    last_ns=None
    while True:
        current=winsize()
        if current!=old:
            record(root/"grid.json",current)
            old=current
        if (root/"begin-live-output").is_file() and burst<170:
            now=time.monotonic_ns()
            first_ns=first_ns or now
            append=b"\r\n".join(f"fresh synthetic PTY line {total+i:05d}".encode() for i in range(4))
            os.write(1,b"\r\n"+append)
            total+=4
            burst+=1
            last_ns=time.monotonic_ns()
            record(root/"producer-receipt.json",{"first_ns":first_ns,"last_ns":last_ns,"rows":total,"complete":False})
        elif burst==170:
            os.write(1,b"\r\n\x1b[48;2;120;132;246m"+b" "*31+b"\x1b[0m")
            record(root/"producer-receipt.json",{"first_ns":first_ns,"last_ns":time.monotonic_ns(),"rows":total,"complete":True})
            burst+=1
        time.sleep(.008)

def capture():
    return Image.open(io.BytesIO(subprocess.check_output(["grim","-"],timeout=4))).convert("RGB")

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

binary=Path(sys.argv[1]).resolve()
root=Path(sys.argv[2])
root.mkdir(parents=True,exist_ok=True)
(root/"count.txt").write_text(sys.argv[3])
env=dict(os.environ,HOME=str(root),XDG_CONFIG_HOME=str(root),XDG_CACHE_HOME=str(root),
         JTERM_NATIVE_RETAINED_HISTORY="1")
tool=(18,241,197)
live=(245,24,40)
live_end=(120,132,246)
notes=[]

assert os.environ.get("WAYLAND_DISPLAY") and os.environ["GDK_BACKEND"]=="wayland"
assert not os.environ.get("DISPLAY"), "no XWayland fallback"

def sway(*args):
    return json.loads(subprocess.check_output(["swaymsg","-r",*args],timeout=4))

def send(command):
    receipt=sway(command)
    assert receipt and all(r["success"] for r in receipt),receipt

def tree(root):
    yield root
    for item in root.get("nodes",[])+root.get("floating_nodes",[]):
        yield from tree(item)

def shift(name):
    subprocess.run(["wtype","-M","shift","-k",name,"-m","shift","-s","100"],check=True,timeout=4)

with (root/"gtk.log").open("wb") as log:
    proc=subprocess.Popen([str(binary),os.path.abspath(__file__),str(root)], env=env,
                          stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
    keyboard=subprocess.Popen(["wtype","-s","110000"],stdout=log,stderr=log)
    try:
        def lookup():
            windows=[item for item in tree(sway("-t","get_tree"))
                     if item.get("app_id")=="io.github.beamiter.NativeWidthCopyProbe"
                     and item.get("pid")==proc.pid and not item.get("window")]
            return windows[0] if len(windows)==1 else None
        initial=wait("exact native GTK probe window absent",lookup,25)
        w=initial["id"]
        send(f"[con_id={w}] focus")
        assert wait("native probe did not acquire keyboard focus",lambda:(lookup() or {}).get("focused"))
        send(f"[con_id={w}] resize set width 1000 px height 550 px; [con_id={w}] move position 30 40")
        record(root/"initial-window.json",initial)
        l=wait("live PTY final pixel marker never appeared",lambda:assess(live),35)
        l[0].save(root/"00-live.png")
        assert not assess(tool),"archive witness already visible before navigation"
        shift("Home")
        def top_settled():
            im=capture()
            end=mask(im,live).getbbox()
            mid=mask(im,tool).getbbox()
            return im if not end and not mid else None
        wait("native Shift+Home did not reach the oldest retained rows",top_settled)
        shift("F6")
        mark=wait("interior retained witness not painted after advancing 96 rows",lambda:assess(tool))
        mark[0].save(root/"01-history-wide.png")
        assert 6<len(mark[2])<40 and mark[1][2]-mark[1][0]>600 and mark[1][1]>65,mark[1:]
        wide_area=mark[3]
        # The clock measures the fixture's real key dispatch to an exact
        # compositor screenshot. Calibrate that screenshot observer alone.
        def sample_ns(action):
            import statistics
            v=sorted(action)
            return {"p50_ms":statistics.median(v)/1e6,
                    "p95_ms":v[(95*len(v)+99)//100-1]/1e6,"n":len(v)}
        left, top, right, bottom=mark[1]
        x0,y0,x1,y1=left-4,top-3,right+4,bottom+3
        assert 0<=x0<left<right<x1 and 0<=y0<top<bottom<y1
        geo=f"{x0},{y0} {x1-x0}x{y1-y0}"
        def color_receipt(im, dx=0, dy=0):
            found=mask(im,tool)
            b=found.getbbox()
            if b is None:
                return None
            return (b[0]+dx,b[1]+dy,b[2]+dx,b[3]+dy,found.histogram()[255])
        def pixel_result(roi=True):
            if not roi:
                return color_receipt(capture())
            raw=subprocess.check_output(["grim","-g",geo,"-t","ppm","-"],timeout=4)
            im=Image.open(io.BytesIO(raw)).convert("RGB")
            assert im.size==(x1-x0,y1-y0)
            return color_receipt(im,x0,y0)
        first=(*mark[1],mark[3])
        calibration={True:[],False:[]}
        for n in range(24):
            for roi in ((True,False) if n%2 else (False,True)):
                calibration_start=time.monotonic_ns()
                b=pixel_result(roi)
                assert b==first,b
                calibration[roi].append(time.monotonic_ns()-calibration_start)
        samples=[]
        for n in range(36):
            for target,key in ((False,"Home"),(True,"F6")):
                assert bool(pixel_result()) != target
                started=time.monotonic_ns()
                proc_key=subprocess.Popen(["wtype","-M","shift","-k",key,"-m","shift"])
                end=None
                observations=0
                until=time.monotonic()+3
                try:
                    while time.monotonic()<until:
                        candidate=pixel_result()
                        observations+=1
                        if (candidate == first if target else candidate is None):
                            end=time.monotonic_ns()
                            break
                finally:
                    assert proc_key.wait(timeout=4)==0
                assert end is not None, (target,n)
                # Independent full output must corroborate every crop after
                # timing, including absence, and never enter elapsed time.
                assert pixel_result(False)==(first if target else None)
                samples.append({"key":key,"visible":target,"sample_ns":end-started,
                                "observations":observations,"index":n})
        # First four per arm are warmup. Keep all raw rows as evidence; never
        # subtract independent percentiles or claim physical panel latency.
        kept=[v for v in samples if v["index"]>=4]
        assert len(kept)==64
        report={"scope":"headless Wayland GTK fixture dispatch-to-correct-pixels including local software capture; not core-only or physical latency",
                "rows_preloaded":int(sys.argv[3]),"native_grid":[121,29],
                "observer":{"roi_ppm":sample_ns(calibration[True]),
                            "full_png":sample_ns(calibration[False])},"crop":geo,
                "cases":{key:sample_ns([v["sample_ns"] for v in kept if v["key"]==key])
                         for key in ("Home","F6")}}
        record(root/"history-paint-samples.json",samples)
        record(root/"receipt.json",report)
    finally:
        if keyboard.poll() is None:
            keyboard.terminate()
        keyboard.wait(timeout=5)
        os.killpg(proc.pid,signal.SIGTERM)
        proc.wait(timeout=4)
