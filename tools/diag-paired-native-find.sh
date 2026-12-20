#!/usr/bin/env bash
set -euo pipefail
pacman -Syu --noconfirm archlinux-keyring ghostty xorg-server-xvfb xorg-xauth xdotool dbus \
  python-pillow mesa ttf-dejavu rust gcc pkgconf pcre2 gtk4 git make libx11 python-gobject at-spi2-core
test "$(pacman -Q ghostty)" = 'ghostty 1.4.0-2'
pacman -Q ghostty gtk4 libadwaita mesa rust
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
printf 'PAIRED_NATIVE_ORDER jterm_then_ghostty\n'
runuser -u peer -- env HOME=/home/peer XDG_RUNTIME_DIR="$runtime" GDK_BACKEND=x11 JTERM_FIND_SAMPLE_BIN="$build/frame-sample" GSK_RENDERER=cairo GTK_A11Y=atspi LIBGL_ALWAYS_SOFTWARE=1 \
  dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' \
  python /checkout/tools/diag-jterm-native-find.py "$build/release/examples/native_find_peer_witness" /receipts/jterm
runuser -u peer -- env HOME=/home/peer XDG_RUNTIME_DIR="$runtime" GDK_BACKEND=x11 GTK_A11Y=atspi JTERM_FIND_SAMPLE_BIN="$build/frame-sample" LIBGL_ALWAYS_SOFTWARE=1 \
  dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' \
  bash /checkout/tools/diag-ghostty-14-native.sh --inside-display
printf 'Ghostty PTY at producer write: '; cat /evidence/pty-geometry.json; printf '\n'
printf 'JTerm PTY at producer write: '; cat /receipts/jterm/pty-geometry.json; printf '\n'
python - <<'PY'
import json
from pathlib import Path
expected=dict(columns=97, rows=29)
for name,base in (("Ghostty","/evidence"),("JTerm","/receipts/jterm")):
    geometry=json.loads(Path(base,"pty-geometry.json").read_text())
    assert geometry==expected, (name, geometry, expected)
print("paired matched 97x29 PTY grid and archived native witness", flush=True)
PY
