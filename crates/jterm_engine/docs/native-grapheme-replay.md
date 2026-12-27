# Native grapheme replay

The native Ember and Frost rich-text scanners can write adjacent printable
ASCII cells together when their host accepts a single contiguous mutation.
The default host contract keeps individual scalar callbacks. The last byte
of a run, the physical right edge and the first write through a wrap still
use scalar transactions. This preserves the checkpoint for a later selector,
combining mark or keycap, even after the next PTY read or a scroll.

When an ASCII run follows a non-ASCII head, the scanner validates the
anchor and checks the first byte with the same grapheme rules as ordinary
printing. A Unicode Prepend character can join the next printable byte.
In that case the scalar path handles the whole run. Earlier annotations
may stay in the row when their last column precedes the new span. Frost
uses a bounded overwrite for this case and preserves the earlier clusters,
the idle notification and the source of the repeat command.

Batching requires ordinary one-column ASCII, a tracked row and enough
remaining generation numbers. The guards exclude insert mode, horizontal
margins, shifted character sets, wide cells in the overwritten span, wrap
seams, annotations in or after the span, underline colors and copy padding.
The checks apply again after moving between rows. A host should decline
when it needs per-cell ownership, idle tracking or other callbacks.

The scalar path also recognizes pairs of plain Han ideographs with a
guaranteed break and fixed width. This uses the existing version checks
for the Unicode width and segmentation tables. Combining marks, emoji
sequences and presentation selectors retain their full context.

A fixed-width scalar still runs the native graphic transaction and anchors
the actual written cell after the host callback. Earlier checkpoints are
retired by that write. When no selector can change its width, the scanner
can omit preparation for growth, contraction and no-wrap replay. Frost
still queries the host at the right edge, including a pending wrap. Keycap
bases and emoji with reversible text presentation keep their original
checkpoints.

A host may independently allow fixed-width Han prefixes with
`permits_grapheme_han_prefix`. The scanner examines up to 33 consecutive
ideographs in the U+4E00 to U+9FFF range. It checks the incoming anchor,
each host width and the entire physical cell range before advancing.
The last scalar remains available for a width selector or combining mark
in a future read. Each earlier glyph still has its ordinary graphic
effects and each Frost scalar keeps its own raw capture. Only the creation
and retirement of intermediate anchors are combined. Hosts that can change
modes, rows or parser state during those callbacks must leave this off.

The rich Frost scanner also borrows complete short rendition changes at
Ground. It invalidates the previous anchor before dispatch. Split escape
sequences, subparameters and malformed commands stay with the incremental
parser.

## Reproduce

Run from `crates/jterm_engine` on Linux. The example uses the same thread CPU
clock as `unicode_operation_baseline`. Choose an available CPU in the
`taskset` command, or omit `taskset` to let the scheduler place the process.

```sh
cargo test --locked --lib rich_ascii
cargo test --locked --lib ascii_prefix
cargo test --locked --lib scalar_boundaries
cargo test --locked --lib fixed_scalar_anchors
cargo test --locked --lib frost_still_checks_edge
cargo test --locked --lib native_han_prefix
cargo test --locked --lib rich_han_prefix
cargo test --locked --lib rich_frost_sgr
work=$(mktemp -d)
git -C "$(git rev-parse --show-toplevel)" archive b08b4eb2 crates/jterm_engine | tar -xf - -C "$work"
prior="$work/crates/jterm_engine"
for build in prior current
do
    manifest=Cargo.toml
    if [ "$build" = prior ]; then manifest="$prior/Cargo.toml"; fi
    cargo build --manifest-path "$manifest" --target-dir "$work/$build" \
        --locked --release --example native_grapheme_replay
    replay="$work/$build/release/examples/native_grapheme_replay"
    "$replay" --smoke
    taskset -c 4 "$replay" > "$work/$build.csv"
done
python3 - "$work/prior.csv" "$work/current.csv" <<'PY'
import collections, csv, statistics, sys
samples = collections.defaultdict(list)
for build, path in zip(("prior", "current"), sys.argv[1:]):
    with open(path) as source:
        for row in csv.DictReader(source):
            key = row["fixture"], row["profile"], build, row["batch"]
            samples[key].append(int(row["thread_cpu_ns"]) / 1e6)
columns = [("current", "false"), ("prior", "true"), ("current", "true")]
for fixture, profile in sorted({key[:2] for key in samples}):
    values = [statistics.median(samples[fixture, profile, build, batch])
              for build, batch in columns]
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

The scalar column disables both optional text prefixes in the current
engine. The prior column uses `b08b4eb2` with ASCII batching enabled.
The current column enables both ASCII and Han prefixes. Both current
columns include the short Frost rendition path. The example compares
final screen state after every pair.

| Fixture | Bytes | Ember scalar | Ember prior | Ember current | Frost scalar | Frost prior | Frost current |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| plain | 253,952 | 16.495 | 1.173 | 1.153 | 41.579 | 1.265 | 1.265 |
| color | 1,089,536 | 21.539 | 8.168 | 8.284 | 49.149 | 12.879 | 11.134 |
| split | 1,089,536 | 26.893 | 16.296 | 16.438 | 59.067 | 25.007 | 25.206 |
| wrapped | 1,400,832 | 141.855 | 4.044 | 3.967 | 656.401 | 12.880 | 12.827 |
| wide | 159,744 | 4.425 | 4.437 | 3.085 | 5.459 | 5.436 | 3.650 |
| han | 303,104 | 8.239 | 8.291 | 4.662 | 10.338 | 10.293 | 5.527 |
| wide-log | 532,480 | 23.185 | 16.284 | 13.841 | 46.056 | 21.802 | 18.650 |
| path | 380,928 | 22.774 | 2.513 | 2.059 | 49.232 | 2.970 | 2.347 |
| mixed | 192,512 | 10.950 | 5.616 | 5.624 | 15.541 | 8.515 | 8.550 |
| edge | 688,128 | 36.601 | 3.042 | 3.023 | 50.278 | 5.748 | 5.669 |

`color` repeats the ten truecolor bars and path suffix from
`scripts/native-pty-burst-smoke.py`. `split` sends the same bytes in
seven-byte chunks. The other fixtures use 64 KiB chunks. `wrapped` writes
340 ASCII cells per line. `edge` starts each keycap at column 160.

`wide` repeats a short CJK sentence. `han` cycles through 3,072 different
ideographs. `wide-log` follows the raw PTY driver's `--workload wide`
input, with 130 bytes per row. `path` puts a long ASCII path and result
after a Chinese status label. `mixed` checks ASCII following a combining
cluster, a keycap and an emoji with a skin tone modifier.
