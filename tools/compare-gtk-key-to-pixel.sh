#!/usr/bin/env bash
set -euo pipefail
probe=$1 base=$2 current=$3 receipt=$4 burst_lines=$5
[[ -n ${DISPLAY:-} && ${JTERM_PRIVATE_KEY_X11:-} == 1 ]]
export GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_IM_MODULE=simple GTK_A11Y=none
mkdir -p "$receipt"
app=
control="$base"
trap 'if [[ -n $app ]]; then kill "$app" 2>/dev/null || :; wait "$app" 2>/dev/null || :; fi' EXIT
n=0
for arm in base current control control current base current control base base control current; do
    binary=${!arm}
    d="$receipt/$n-$arm"
    mkdir "$d"
    cat > "$d/witness.py" <<'PY'
import runpy, sys
ns = sys.argv
sys.argv = [__PROBE__, 'witness', ns[1], '--samples', '100', '--await-geometry', '--stage-timing', '--scroll-burst-lines', __BURST__]
runpy.run_path(sys.argv[0], run_name='__main__')
PY
    /usr/bin/python3 - "$probe" "$d/witness.py" "$burst_lines" <<'PY'
import sys
from pathlib import Path
p = Path(sys.argv[2])
p.write_text(p.read_text().replace('__PROBE__', repr(sys.argv[1])).replace('__BURST__', repr(sys.argv[3])))
PY
    "$binary" "$d/witness.py" "$d" >"$d/window.log" 2>&1 &
    app=$!
    window=$(timeout 10s xdotool search --sync --onlyvisible --pid "$app" --name '^Native rectangle prototype$' | head -n1)
    [[ "$window" =~ ^[0-9]+$ ]]
    /usr/bin/python3 - "$window" "$d" <<'PY'
from pathlib import Path
import json, subprocess, sys, time
window, root = sys.argv[1], Path(sys.argv[2])
grid = root / 'pixel-grid'
for _ in range(90):
    if grid.is_file():
        break
    time.sleep(.03)
assert grid.is_file(), "no foreground PTY geometry"
def resize(w, h):
    subprocess.run(['xdotool', 'windowsize', window, str(w), str(h)], check=True, timeout=2)
    time.sleep(.16)
    return json.loads(grid.read_text())
def calibrate(dimension, limit, target, other):
    low, high = 100, limit
    while low < high:
        mid = (low + high) // 2
        size = resize(mid, other) if dimension == 0 else resize(other, mid)
        if size[dimension] >= target:
            high = mid
        else:
            low = mid + 1
    return low
w = calibrate(0, 1500, 120, 700)
h = calibrate(1, 1100, 40, w)
assert resize(w + 1, h + 1) == [120, 40], (w, h, grid.read_text())
(root / 'pixel-begin').touch()
PY
    xdotool windowfocus --sync "$window"
    xdotool mousemove --window "$window" 600 500 click 1
    digest=$(sha256sum "$binary" | cut -d ' ' -f1)
    /usr/bin/python3 "$probe" measure "$d" --samples 100 --stage-timing \
        --window-id "$window" --host-pid "$app" --binary-sha256 "$digest" \
        --display-kind xvfb --output "$d/measurement.json"
    kill "$app" 2>/dev/null || :
    wait "$app" 2>/dev/null || :
    app=
    n=$((n + 1))
done
