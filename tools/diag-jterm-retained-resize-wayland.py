#!/usr/bin/env python3
"""Verify a real GTK history anchor during concurrent PTY output and resize."""
import fcntl, io, json, os, signal, struct, subprocess, sys, time
from pathlib import Path
from PIL import Image, ImageChops
import termios

CLIP = "p" * 60 + "界e\u0301🙂BY"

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
        elif i==104:
            history+=CLIP.encode("utf-8")+b"\r\n"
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
        assert wait("native probe did not acquire keyboard focus",lambda:lookup().get("focused"))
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
        (root/"begin-live-output").touch()
        producer_file=root/"producer-receipt.json"
        wait("ongoing PTY producer never wrote",producer_file.is_file)

        for phase, width, columns in (("02-history-narrow",520,61),("03-history-wide-again",1000,121)):
            start=time.monotonic_ns()
            send(f"[con_id={w}] resize set width {width} px height 550 px; [con_id={w}] move position 30 40")
            def actual():
                f=root/"grid.json"
                if not f.exists(): return None
                grid=json.loads(f.read_text())
                observation=assess(tool)
                if grid[:2]!=[29,columns] or not observation: return None
                im,box,ys,count=observation
                if not (.92*wide_area <= count <= 1.05*wide_area): return None
                if abs(box[1]-mark[1][1])>2: return None
                if columns==61 and (len(ys)<int(len(mark[2])*1.75) or box[2]-box[0]>520): return None
                if columns==121 and (len(ys)!=len(mark[2]) or box[2]-box[0]<=600): return None
                return im,box,ys,count,grid
            try:
                im,box,ys,count,grid=wait(phase+" retained witness not painted at exact new PTY width",actual,10)
            except RuntimeError:
                capture().save(root/(phase+"-unexpected.png"))
                raise
            im.save(root/(phase+".png"))
            notes.append({"phase":phase,"pty":grid,"picture_bbox":box,"visible_pixel_area":count,
                          "resize_action_ns":start,"sampled_after_resize_ns":time.monotonic_ns()-start})
            record(root/"phases.json",notes)
        def completed_producer():
            report=json.loads(producer_file.read_text())
            return report if report["complete"] else None
        produced=wait("ongoing producer did not complete",completed_producer,10)
        assert produced["rows"]==680
        for phase in notes:
            assert produced["first_ns"]<phase["resize_action_ns"]<produced["last_ns"], (produced,phase)
        def resize_for_copy(width, cols):
            send(f"[con_id={w}] resize set width {width} px height 550 px; [con_id={w}] move position 30 40")
            def page():
                texture=assess(tool)
                return texture if texture and json.loads((root/"grid.json").read_text())[:2]==[29,cols] else None
            return wait(f"history still visible for clipboard at {cols} columns",page)
        def select_copy(texture, cols):
            _, rect, ys, count=texture
            assert rect[1]==mark[1][1] and count==13600, (cols,rect,count)
            cell_w,cell_h=8,17
            x0=rect[0]+1
            wrapped=cols==61
            # Row 104 follows the 100-cell marker on row 102 and one
            # short history line. At width 61, the mark gains a row and
            # the Han head at column 60 spills onto the next visual row.
            y0=rect[1]+(3 if wrapped else 2)*cell_h+cell_h//2
            y1=y0+cell_h if wrapped else y0
            x1=rect[0]+(7 if wrapped else 67)*cell_w+1
            assert 0<=x0<x1<1280 and 0<=y0<=y1<800
            subprocess.run([os.environ["JTERM_DIAG_VIRTUAL_POINTER"],str(x0),str(y0),str(x1),str(y1)],
                           check=True,timeout=5)
            capture().save(root/f"04-native-selection-{cols}.png")
            subprocess.run(["wtype","-M","ctrl","-M","shift","-k","c","-m","shift","-m","ctrl","-s","100"],
                           check=True,timeout=4)
            def output_selection():
                read=subprocess.run(["wl-paste","--no-newline"],capture_output=True,timeout=4)
                if read.returncode==0:
                    return read.stdout
                (root/"clipboard-stderr.log").write_bytes(read.stderr)
                return None
            copied=wait(f"clipboard absent in actual {cols}-column view",output_selection)
            assert copied==CLIP.encode("utf-8"), (cols,copied.hex(),CLIP.encode("utf-8").hex())
            print("WAYLAND_WIDE_CLIPBOARD",cols,copied.hex(),flush=True)
            return copied.hex()
        assert assess(tool),"archive witness not visible when concurrent output stopped"
        a=select_copy(resize_for_copy(520,61),61)
        # Clear the previous selection with a real click well outside it before
        # resizing. A press on an existing selection can enter GTK's drag path
        # instead of starting a fresh range; this is a new copy gesture.
        subprocess.run([os.environ["JTERM_DIAG_VIRTUAL_POINTER"],"431","394","431","394"],
                       check=True,timeout=5)
        retained=resize_for_copy(1000,121)
        retained[0].save(root/"before-copy-wide-reset.png")
        b=select_copy(retained,121)
        assert a==b
        record(root/"native-copy.json",{"native_selection":True,"utf8_hex":a,
               "widths":[61,121],"expected_utf8_hex":CLIP.encode("utf-8").hex(),"gdk_backend":"wayland"})
        shift("End")
        im=wait("newest live marker not rendered",lambda:(v if (v:=assess(live_end)) and not assess(tool) else None))
        im[0].save(root/"05-live-again.png")
        record(root/"receipt.json",{"passed":True,"offered_history_rows":int(sys.argv[3]),
            "history_wide_area":wide_area,"phases":notes,"producer":produced,
            "scope":"native Wayland GTK on a private software headless Sway output, real PTY resize and concurrent producer; not latency benchmark"})
    finally:
        if keyboard.poll() is None:
            keyboard.terminate()
        keyboard.wait(timeout=5)
        os.killpg(proc.pid,signal.SIGTERM)
        proc.wait(timeout=4)
