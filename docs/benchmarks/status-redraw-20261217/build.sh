#!/bin/bash
# From the repository root, create two instrument-free release builds in
# a new directory. Use the same Rust probes for both.
set -euo pipefail
report="$(cd "$(dirname "$0")" && pwd)"
work=$1
mkdir "$work"
work=$(cd "$work" && pwd)
pkg=crates/jterm_engine
scripts=scripts/terminal-performance
mkdir -p "$work/base/$pkg" "$work/final"
cp -a "$pkg"/{Cargo.toml,Cargo.lock,src,examples,tests} "$work/base/$pkg/"
gzip -dc "$report/baseline.patch.gz" | (cd "$work/base" && patch -s -p1)
for label in base final; do
    source="$pkg"
    if [[ $label == base ]]; then
        source="$work/base/$pkg"
    fi
    cargo build --manifest-path "$source/Cargo.toml" --locked --release \
        --target-dir "$work/$label/target" --lib
    dir="$work/$label"
    cp "$work/$label/target/release/libjterm_engine.rlib" "$dir/"
    for probe in "$scripts"/{status-redraw,frame-status,observe-native}.rs "$report/esc-diff.rs"; do
        rustc --edition=2021 -C opt-level=3 -L "dependency=$work/$label/target/release/deps" \
            --extern "jterm_engine=$dir/libjterm_engine.rlib" "$probe" \
            -o "$dir/$(basename "$probe" .rs)"
    done
    "$dir/esc-diff" > "$dir/differential"
done
cmp "$work/base/differential" "$work/final/differential"
cat "$work/final/differential"
if cmp -s "$work/base/status-redraw" "$work/final/status-redraw" ||
   cmp -s "$work/base/frame-status" "$work/final/frame-status"; then
    echo 'Baseline and candidate executables must differ.' >&2
    exit 1
fi
