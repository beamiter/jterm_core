#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == session ]]; then
  evidence="$3"
  export WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman
  export WLR_LIBINPUT_NO_DEVICES=1 GDK_BACKEND=wayland GTK_A11Y=none GSK_RENDERER=cairo GTK_CSD=0
  unset DISPLAY WAYLAND_DISPLAY SWAYSOCK
  conf="$XDG_RUNTIME_DIR/sway.conf"
  cat > "$conf" <<'SWAY'
xwayland disable
seat seat0 fallback true
output HEADLESS-1 resolution 1280x800
default_border none
default_floating_border none
for_window [app_id="io.github.beamiter.NativeWidthCopyProbe"] floating enable, border none
focus_follows_mouse no
SWAY
  sway -c "$conf" > "$evidence/sway.log" 2>&1 &
  sway_pid=$!
  trap 'kill "$sway_pid" 2>/dev/null || :; wait "$sway_pid" 2>/dev/null || :' EXIT
  shopt -s nullglob
  for i in {1..100}; do
    wayland_sockets=("$XDG_RUNTIME_DIR"/wayland-*)
    sway_sockets=("$XDG_RUNTIME_DIR"/sway-ipc.*.sock)
    if [[ ${#wayland_sockets[@]} -gt 0 && ${#sway_sockets[@]} == 1 ]] && [[ -S "${wayland_sockets[0]}" ]]; then
      export WAYLAND_DISPLAY="${wayland_sockets[0]##*/}" SWAYSOCK="${sway_sockets[0]}"
      break
    fi
    kill -0 "$sway_pid" || { cat "$evidence/sway.log" >&2; exit 1; }
    sleep .1
  done
  test -n "${WAYLAND_DISPLAY:-}" && test -n "${SWAYSOCK:-}"
  swaymsg -r -t get_outputs > "$evidence/outputs.json"
  python3 tools/diag-jterm-retained-resize-wayland.py "$2" "$evidence" "$4"
  exit
fi
