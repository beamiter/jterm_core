#!/usr/bin/env bash
set -euo pipefail
if [[ ${1-} != --inside-display ]]; then
  pacman -Syu --noconfirm archlinux-keyring ghostty xorg-server-xvfb xorg-xauth xdotool dbus python-pillow mesa ttf-dejavu
  test "$(pacman -Q ghostty)" = 'ghostty 1.4.0-2'
  pacman -Q ghostty gtk4 libadwaita mesa
  getent passwd peer >/dev/null || useradd -m peer
  runtime=$(mktemp -d)
  chown peer:peer "$runtime"
  chmod 700 "$runtime"
  exec runuser -u peer -- env HOME=/home/peer XDG_RUNTIME_DIR="$runtime" GDK_BACKEND=x11 \
    LIBGL_ALWAYS_SOFTWARE=1 dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' \
    bash /peer-check.sh --inside-display
fi
work=$(mktemp -d)
trap 'if [[ -n ${peer-} ]]; then kill "$peer" 2>/dev/null || true; wait "$peer" 2>/dev/null || true; fi; rm -rf "$work"' EXIT
export XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data"
mkdir -p "$XDG_CONFIG_HOME/ghostty" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$XDG_DATA_HOME"
cat > "$XDG_CONFIG_HOME/ghostty/config" <<'CONF'
font-family = DejaVu Sans Mono
font-size = 11
window-width = 99
window-height = 33
background = 171823
foreground = e7e7e7
search-background = 9b3ae8
search-selected-background = 3de580
search-selected-foreground = 121212
scrollback-limit-lines = 12000
scrollback-limit-bytes = 50000000
CONF
ghostty --version | grep -E 'Ghostty 1\.4\.0([[:space:]-]|$)'
cat > "$work/producer.py" <<'PY'
import json,os,sys,time
from pathlib import Path
deadline=time.monotonic()+8
g=os.get_terminal_size(1)
initial=g
while (g.columns,g.lines)!=(97,29) and time.monotonic()<deadline:
    time.sleep(.01)
    g=os.get_terminal_size(1)
assert (g.columns,g.lines)==(97,29), (initial,g)
Path("/evidence/pty-geometry.json").write_text(json.dumps(dict(columns=g.columns,rows=g.lines)))
s=sys.stdout.buffer
for i in range(10000):
    if i==123:
        s.write(b"\x1b[48;2;203;54;89m                  \x1b[0m archivedprobeXYZexact \r\n")
    elif i==6500:
        s.write(b"\x1b[48;2;244;146;20m                  \x1b[0m secondArchivedMarkerXYZ \r\n")
    else:
        s.write(f"stock retained row {i:06d} synthetic fixed payload\r\n".encode())
s.write(b"\x1b[48;2;29;147;211m                  \x1b[0m END-10000\r\n")
s.flush()
time.sleep(180)
PY
ghostty -e /usr/bin/python "$work/producer.py" >"$work/peer.stdout" 2>"$work/peer.stderr" &
peer=$!
if ! python - <<'PY'
from PIL import ImageGrab
import json,os,subprocess,time
from pathlib import Path

TAIL=(29,147,211)
ARCHIVED=(203,54,89)
HIGHLIGHT=(61,229,128)
CANDIDATE=(155,58,232)

def screenshot():
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")

def hits(image,wanted):
    width,height=image.size
    a,b,c=wanted
    return [(i%width,i//width) for i,(r,g,v) in enumerate(image.getdata())
            if abs(r-a)<=5 and abs(g-b)<=5 and abs(v-c)<=5]

deadline=time.monotonic()+12
window=None
while time.monotonic()<deadline:
    result=subprocess.run(["xdotool","search","--onlyvisible","--class","ghostty"],
                          text=True,capture_output=True)
    if result.returncode==0 and len(result.stdout.splitlines())==1:
        im=screenshot()
        if len(hits(im,TAIL))>=250 and not hits(im,ARCHIVED):
            im.save("/evidence/01-live-tail.png")
            window=result.stdout.strip()
            break
    time.sleep(.08)
assert window is not None,"Ghostty could not prove the loaded live tail with archive offscreen"
def xd(*args):
    return subprocess.check_output(["xdotool",*args],text=True,timeout=4).strip()

subprocess.run([os.environ["JTERM_FIND_SAMPLE_BIN"],window,"live","ghostty"],check=True)
xd("windowfocus","--sync",window)
xd("key","--clearmodifiers","ctrl+shift+f")
# Prove readiness before entering the explicit navigation command.
subprocess.run(["/usr/bin/python","/checkout/tools/diag-ghostty-find-ready.py",window],check=True)
before=screenshot()
assert len(hits(before,TAIL))>=250 and not hits(before,ARCHIVED), "archive already navigated without Enter"
before.save("/evidence/02-query-before-navigation.png")
xd("key","Return")
deadline=time.monotonic()+8
while time.monotonic()<deadline:
    im=screenshot()
    a=hits(im,ARCHIVED)
    h=hits(im,HIGHLIGHT)
    if len(a)>=250 and len(h)>=30:
        early=(min(y for x,y in a),max(y for x,y in a))
        selected=(min(y for x,y in h),max(y for x,y in h))
        if min(early[1],selected[1])>=max(early[0],selected[0]):
            im.save("/evidence/03-archived-find.png")
            subprocess.run([os.environ["JTERM_FIND_SAMPLE_BIN"],window,"archive","ghostty"],check=True)
            print(json.dumps(dict(receipt="ghostty-native-archived-find", arch_version="1.4.0-2",
                                  rows_written=10000, unique_target_row=123,
                                  archived_pixels=len(a), highlight_pixels=len(h),
                                  archived_y=early,highlight_y=selected,proof="same visible row after deliberate Enter; not timing")),
                  flush=True)
            subprocess.run(["/usr/bin/python","/checkout/tools/diag-ghostty-find-ready.py",
                            window,"ghostty","alternate"],check=True)
            break
    time.sleep(.08)
else:
    screenshot().save("/evidence/02-archived-find-unexpected.png")
    raise SystemExit("native Find did not present the exact archive row and highlight")
PY
then
  tail -40 "$work/peer.stderr"
  exit 1
fi
