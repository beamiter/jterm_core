#!/usr/bin/env bash
set -euo pipefail
if [[ ${1-} != --inside-display ]]; then
  # Disposable Arch image only. Keep distro signature policy and package
  # version checks; do not substitute the host's apt version.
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
status=$(mktemp -d)
ghostty --version | tee "$status/version.txt"
grep -E 'Ghostty 1\.4\.0([[:space:]-]|$)' "$status/version.txt"
ghostty -e /bin/sh -c 'printf "\033[48;2;41;210;117m                    \033[0m\r\nPEER-STOCK-READY\r\n"; sleep 15' \
  >"$status/peer.stdout" 2>"$status/peer.stderr" &
peer=$!
trap 'kill "$peer" 2>/dev/null || true; wait "$peer" 2>/dev/null || true' EXIT
if ! python - <<'PY'
from PIL import ImageGrab
import json,os,subprocess,time
deadline=time.monotonic()+10
while time.monotonic()<deadline:
    result=subprocess.run(["xdotool","search","--onlyvisible","--class","ghostty"],
                          text=True,capture_output=True)
    if result.returncode==0:
        im=ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
        seen=sum(1 for r,g,b in im.getdata() if abs(r-41)<=5 and abs(g-210)<=5 and abs(b-117)<=5)
        if seen>=250:
            print(json.dumps(dict(receipt="native-ghostty-pty-sentinel", version="1.4.0",
                                  visual_backend="X11 software", painted_rgb_pixels=seen,
                                  window_count=len(result.stdout.splitlines()))))
            break
    time.sleep(.1)
else:
    raise SystemExit("no native Ghostty test-window pixels")
PY
then
  tail -40 "$status/peer.stderr"
  exit 1
fi
