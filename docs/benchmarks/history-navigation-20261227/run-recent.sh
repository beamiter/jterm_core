#!/usr/bin/env bash
# Run from the repository root. Only the scratch crate exposes the private reader.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir "$scratch/src"
case "${1:-}" in
    --verify)
        cp "$here/check-recent.rs" "$scratch/src/main.rs"
        git show c9295f52:src/review_input.rs > "$scratch/src/base_review.rs"
        git show c9295f52:src/command_history.rs |
            sed -e 's/crate::review_input/crate::original_input/g' \
                -e 's/^fn read_recent_from/pub(crate) fn read_recent_from/' > "$scratch/src/base_history.rs"
        ;;
    "") cp "$here/recent.rs" "$scratch/src/main.rs" ;;
    *) echo "usage: $0 [--verify]" >&2; exit 2 ;;
esac
cp src/review_input.rs crates/jterm_engine/examples/support/operation_clock.rs "$scratch/src/"
sed -e 's/^fn read_recent_from/pub(crate) fn read_recent_from/' \
    -e 's/^fn compacted_tail/pub(crate) fn compacted_tail/' \
    src/command_history.rs > "$scratch/src/command_history.rs"
cp Cargo.lock "$scratch/"
{
    printf '[package]\nname = "history-ops"\nversion = "0.1.0"\nedition = "2021"\n[dependencies]\n'
    grep -E '^(libc|memchr|serde|serde_json|jagent|log) = ' Cargo.toml
} > "$scratch/Cargo.toml"
# Cargo prunes unrelated entries in the temporary copy of the root lock.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/history-ops}"
cargo run --manifest-path "$scratch/Cargo.toml" --release --offline --quiet
