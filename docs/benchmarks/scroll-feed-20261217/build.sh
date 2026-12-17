#!/bin/bash
# Run from the repository root with a new output directory.
set -euo pipefail
report=$(cd "$(dirname "$0")" && pwd)
mkdir "$1"
work=$(cd "$1" && pwd)
pkg=crates/jterm_engine
scripts=scripts/terminal-performance
mkdir -p "$work/base/$pkg" "$work/prior/$pkg" "$work/final"
cp -a "$pkg"/{Cargo.toml,Cargo.lock,src,tests,examples} "$work/base/$pkg/"
gzip -dc "$report/baseline.patch.gz" | (cd "$work/base" && patch -s -p1)
cp -a "$work/base/$pkg/." "$work/prior/$pkg/"
gzip -dc "$report/../status-redraw-20261217/baseline.patch.gz" | (cd "$work/prior" && patch -s -p1)
for tag in prior base final; do
    dir="$work/$tag"
    source="$dir/$pkg"
    probes=("$scripts/frame-status.rs")
    if [[ $tag != prior ]]; then
        probes+=("$scripts"/{scroll-feed,status-redraw,observe-native}.rs "$report/scroll-diff.rs")
    fi
    if [[ $tag == final ]]; then
        source="$pkg"
    fi
    cargo build --manifest-path "$source/Cargo.toml" --locked --release --lib \
        --target-dir "$dir/target"
    for probe in "${probes[@]}"; do
        rustc --edition=2021 -C opt-level=3 -L "dependency=$dir/target/release/deps" \
            --extern "jterm_engine=$dir/target/release/libjterm_engine.rlib" \
            "$probe" -o "$dir/$(basename "$probe" .rs)"
    done
    if [[ $tag != prior ]]; then
        "$dir/scroll-diff" > "$dir/proof"
    fi
done
cmp "$work/base/proof" "$work/final/proof"
cat "$work/final/proof"
test "$(sha256sum "$work"/{prior,base,final}/frame-status | cut -d' ' -f1 | sort -u | wc -l)" = 3
