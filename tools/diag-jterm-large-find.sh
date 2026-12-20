#!/usr/bin/env bash
set -euo pipefail
pacman -Syu --noconfirm archlinux-keyring xorg-server-xvfb xorg-xauth xdotool dbus \
  python-pillow xclip mesa ttf-dejavu rust gcc pkgconf pcre2 gtk4 git make
useradd -m peer
runtime=$(mktemp -d)
build=$(mktemp -d)
chown peer:peer "$runtime" "$build" /evidence
chmod 700 "$runtime"
runuser -u peer -- env HOME=/home/peer cargo build --target-dir "$build" --locked --release \
  --manifest-path /checkout/crates/jterm_gtk_view/Cargo.toml --example native_find_peer_witness
for sample in live early middle late late-scroll late-action deep-action deep-live-retained deep-live-evict; do
  install -d -o peer -g peer "/evidence/$sample"
  runuser -u peer -- env HOME=/home/peer XDG_RUNTIME_DIR="$runtime" GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none \
    dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' \
    python /checkout/tools/diag-jterm-large-find.py "$build/release/examples/native_find_peer_witness" "/evidence/$sample" "$sample"
done
