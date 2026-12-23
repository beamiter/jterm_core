#!/bin/bash
set -eu
temp=$(mktemp -d "${BENCH_WORKDIR:-/tmp}/bench.XXXXXXXX")
trap 'rm -rf "$temp"' EXIT
export HOME="$temp" XDG_CACHE_HOME="$temp/cache" XDG_CONFIG_HOME="$temp/config" XDG_DATA_HOME="$temp/data" XDG_RUNTIME_DIR="$temp/runtime" CODEX_HOME="$temp/codex"
mkdir -p -m 700 "$XDG_CACHE_HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_RUNTIME_DIR" "$CODEX_HOME"
export BENCH_XVFB=1
dbus-run-session -- python3 bench.py "$@"
