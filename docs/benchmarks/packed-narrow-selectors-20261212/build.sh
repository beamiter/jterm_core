#!/usr/bin/env bash
set -eu
w=$1
variant=$2
mode=$3
cpu_args=()
export RUSTFLAGS=
if [ "$mode" = native ]; then
    export RUSTFLAGS='-C target-cpu=native'
    cpu_args=(-C target-cpu=native)
fi
export CARGO_TARGET_DIR="$w/$variant-$mode-target"
cargo build --locked --release --lib --manifest-path "$w/$variant/crates/jterm_engine/Cargo.toml"
deps="$CARGO_TARGET_DIR/release/deps"
lib=$(find "$deps" -name 'libjterm_engine-*.rlib' -print -quit)
rustc --edition=2021 -C opt-level=3 "${cpu_args[@]}" "$w/adapter.rs" --extern "jterm_engine=$lib" -L "dependency=$deps" -o "$w/git-$variant-$mode"
