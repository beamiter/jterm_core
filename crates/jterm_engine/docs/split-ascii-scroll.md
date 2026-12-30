# Split ASCII scrolling in Hosted terminals

Commit `6368c89` lets the first partially painted row join the following
CRLF lines in one scroll. Its test reference is the byte-at-a-time feed.
The benchmark reference is the engine from `d07bae0`.

## Instruction counts

Valgrind 3.24 Cachegrind instruction references for one process, including
startup, twelve repetitions of each existing scroll input and a final frame
read, with rustc 1.101.0 release libraries. Both builds used the same Linux
x86-64 machine, a 182 × 50 grid, 360 retained rows, grapheme mode and 4 KiB
packets. These are headless engine results. They exclude PTY scheduling,
window painting and physical display delay.

| Input | Before | After | Change |
| --- | ---: | ---: | ---: |
| wrap-half | 9,976,109 | 8,082,248 | −18.98% |
| wide-ascii | 13,527,677 | 11,140,441 | −17.65% |
| wrap-odd | 8,172,092 | 7,867,742 | −3.72% |
| wrap-long | 5,167,012 | 5,135,392 | −0.61% |
| wrap-plain | 21,145,341 | 21,148,390 | +0.01% |
| random-var | 7,212,410 | 7,058,096 | −2.14% |
| full-column | 6,884,711 | 6,532,020 | −5.12% |
| short-ascii | 3,516,472 | 3,541,956 | +0.72% |

The candidate won all nine alternating CPU-time pairs for `wrap-half` at
8 MiB and ten of twelve on another logical CPU at 32 MiB. Even identical
binaries had large timing differences on this shared machine. The ordering
on `wrap-plain` reversed between the two series. Repeat on a quiet host
before drawing timing conclusions.

## Reproduction

In each checkout, run from the repository root in Bash with a fresh
target directory. The small probe uses the stock adapter's argument
handling and feed loop. Omitting per-cell printing keeps the instruction
counts focused on the engine.

```bash
set -eu
out=$(mktemp -d)
export CARGO_TARGET_DIR="$out/target"
cargo build --locked --release --manifest-path crates/jterm_engine/Cargo.toml
sed '/    let frame = terminal.frame()?;/,$d' scripts/terminal-performance/styled-app-native.rs > "$out/probe.rs"
cat >> "$out/probe.rs" <<'RS'
    let frame=terminal.frame()?;
    let cursor = frame.cursor();
    println!("{elapsed} {cpu_elapsed} {} {} {} {} {}",cursor.row,cursor.col,cursor.pending_wrap,terminal.history_rows(),terminal.history_extent().end);
    Ok(())
}
RS
lib="$CARGO_TARGET_DIR/release"
dirs=()
for dir in "$lib"/deps "$lib"/build/*/*/out; do
  if [ -d "$dir" ]; then dirs+=(-L "dependency=$dir"); fi
done
rustc --edition=2021 -O -Awarnings --extern "jterm_engine=$lib/libjterm_engine.rlib" "${dirs[@]}" "$out/probe.rs" -o "$out/probe"
python3 -B - "$out" <<'PY'
from pathlib import Path
import runpy, sys
for name, payload in runpy.run_path("scripts/terminal-performance/hosted-control-panel.py")["scroll_inputs"]():
    Path(sys.argv[1], name).write_bytes(payload)
PY
cd "$out"
for case in wrap-half wide-ascii wrap-odd wrap-long wrap-plain random-var full-column short-ascii; do
  valgrind --tool=cachegrind --cachegrind-out-file="$case.cache" ./probe "./$case" 12 360 --rows=50 --columns=182
done
```

For correctness, run `cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml --test history_ascii_batch`.
The split-line tests compare command output, row identities, retained
history charges, visible rows, cursor state and resized frames.

An additional run used the unchanged `styled-app-native.rs` adapter with
`PAYLOAD 2 360 --columns=182 --rows=50 --transcript` on both builds.
After omitting the two timing fields, all eight output files matched
byte for byte, including the tracked row identities.
