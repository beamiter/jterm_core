# Native grapheme replay

The native Ember and Frost rich-text scanners can write adjacent printable
ASCII cells together when their host accepts a single contiguous mutation.
The default host contract keeps individual scalar callbacks. The last byte
of a run, the physical right edge and the first write through a wrap still
use scalar transactions. This preserves the checkpoint for a later selector,
combining mark or keycap, even after the next PTY read or a scroll.

The fast path needs ordinary one-column ASCII, a tracked row, a valid prior
ASCII head when present and enough remaining generation numbers. It excludes
insert mode, horizontal margins, shifted character sets, wide cells in the
overwritten span, wrap seams and rows with annotations, underline colors or
copy padding. The checks apply again after moving between rows. A host should
decline when it needs per-cell ownership, idle tracking or other callbacks.

## Reproduce

Run from `crates/jterm_engine` on Linux. The example uses the same thread CPU
clock as `unicode_operation_baseline`. Choose an available CPU in the
`taskset` command, or omit `taskset` to let the scheduler place the process.

```sh
cargo test --locked --lib rich_ascii
cargo test --locked --lib ascii_prefix
cargo build --locked --release --example native_grapheme_replay
target/release/examples/native_grapheme_replay --smoke
taskset -c 4 target/release/examples/native_grapheme_replay > /tmp/native-grapheme.csv
python3 - /tmp/native-grapheme.csv <<'PY'
import collections, csv, statistics, sys
samples = collections.defaultdict(list)
with open(sys.argv[1]) as source:
    for row in csv.DictReader(source):
        key = row["fixture"], row["profile"], row["batch"]
        samples[key].append(int(row["thread_cpu_ns"]) / 1e6)
for fixture, profile in sorted({key[:2] for key in samples}):
    values = [statistics.median(samples[fixture, profile, batch])
              for batch in ("false", "true")]
    print(fixture, profile, *(round(ms, 3) for ms in values))
PY
```

Each sample starts with a fresh 48×160 primary screen and tracked row IDs.
The example feeds 4,096 lines through the same rich-text entrypoint twice
and reverses which host goes first on the next sample. Both hosts perform
the same physical scrolls. A mismatch in admission, rows moved, final cells,
wrap flags, cursor, pending wrap or REP source fails the run. The separate
tests compare cluster text at every byte split, including a keycap that
relocates from the last column through a scroll.

The input, host setup and final comparisons stay outside the measured interval.
The interval includes parsing, grapheme handling, grid writes, native effect
dispatch and physical scrolling. Scrollback retention, UI bookkeeping, PTY
traffic and drawing require separate application measurements.

## Component measurements

Median thread CPU milliseconds over 12 alternating pairs per fixture on a
Linux x86-64 Intel Core Ultra 7 270K Plus, CPU 4, Rust 1.96.0 release build.
Other builds were running concurrently. The CSV also records elapsed time
including scheduling delays. These values describe this run and set no
machine-independent timing threshold.

| Fixture | Bytes | Ember scalar | Ember batch | Frost scalar | Frost batch |
| --- | ---: | ---: | ---: | ---: | ---: |
| plain | 253,952 | 19.353 | 1.255 | 50.680 | 1.462 |
| color | 1,089,536 | 24.324 | 9.416 | 58.096 | 15.342 |
| split | 1,089,536 | 30.644 | 18.701 | 65.808 | 29.196 |
| wrapped | 1,400,832 | 121.757 | 3.998 | 648.095 | 12.932 |
| wide | 159,744 | 6.112 | 6.126 | 8.370 | 8.379 |
| mixed | 192,512 | 13.320 | 13.337 | 21.123 | 21.175 |
| edge | 688,128 | 48.631 | 3.090 | 78.639 | 5.746 |

`color` repeats the ten truecolor bars and path suffix from
`scripts/native-pty-burst-smoke.py`. `split` sends the same bytes in
seven-byte chunks. The other fixtures use 64 KiB chunks. `wrapped` writes
340 ASCII cells per line. `edge` starts each keycap at column 160.
`wide` contains CJK characters and `mixed` creates a combining cluster
before inline ASCII. Both intentionally exercise scalar fallback.
