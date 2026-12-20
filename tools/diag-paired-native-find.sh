#!/usr/bin/env bash
set -euo pipefail
pacman -Syu --noconfirm archlinux-keyring xorg-server-xvfb xorg-xauth xdotool dbus \
  python-pillow mesa ttf-dejavu rust gcc pkgconf pcre2 gtk4 git make libx11 python-gobject at-spi2-core
pacman -Q gtk4 mesa rust
rustc -V
getent passwd peer >/dev/null || useradd -m peer
build=$(mktemp -d)
runtime=$(mktemp -d)
mkdir -p /receipts/jterm /receipts/ghostty
chown -R peer:peer "$build" "$runtime" /receipts/jterm /receipts/ghostty
chmod 700 "$runtime"
runuser -u peer -- env HOME=/home/peer cargo build --target-dir "$build" --locked --release \
  --manifest-path /checkout/crates/jterm_gtk_view/Cargo.toml --example native_find_peer_witness
test -x "$build/release/examples/native_find_peer_witness"
cc -std=c11 -O3 -Wall -Wextra -Werror /checkout/tools/diag-find-frame-sample.c -o "$build/frame-sample" $(pkg-config --cflags --libs x11)
mountpoint -q /evidence
# Fresh real frontend processes, with no prior query, shared compiled binary.
for index in {1..8}; do
  out="/receipts/jterm/cold-$index"
  install -d -o peer -g peer "$out"
  runuser -u peer -- env HOME=/home/peer XDG_RUNTIME_DIR="$runtime" GDK_BACKEND=x11 JTERM_FIND_SAMPLE_BIN="$build/frame-sample" GSK_RENDERER=cairo GTK_A11Y=atspi LIBGL_ALWAYS_SOFTWARE=1 JTERM_FIND_COLD=1 \
    dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' \
    python /checkout/tools/diag-jterm-native-find.py "$build/release/examples/native_find_peer_witness" "$out"
done
python - <<'PY'
import json, statistics
from pathlib import Path
rows=[]
for i in range(1,9):
    root=Path(f"/receipts/jterm/cold-{i}")
    geo=json.loads((root/"pty-geometry.json").read_text())
    assert geo=={"columns":97,"rows":29},geo
    r=json.loads((root/"cold-time.json").read_text())
    assert r["input_to_paint_us"]>0 and r["enter_to_paint_us"]>0
    rows.append(r["input_to_paint_us"])
print("FIND_COLD_SUMMARY", json.dumps({
    "rows":10000,"grid":[97,29],"input_to_paint_us":rows,
    "median_us":statistics.median(rows),"max_us":max(rows),
    "scope":"fresh-process first JTerm Find after a loaded transcript; no comparator or physical latency"
}))
PY
