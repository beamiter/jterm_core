# Native Vim benchmark sample integrity

`benchmark_render.py` measures PTY Ctrl-E to a semantic full frame.
`benchmark_scroll.py` measures a source-bound scroll request through its ordered
semantic acknowledgement and response. `benchmark_horizontal.py` measures PTY
`4zl` and `4zh` to a verified four-column change. These measurements end at
the editor bridge. Displayed frame time, input-to-photon latency, GPU utilization
and GUI FPS require separate frontend measurements.

## Accepted samples

A newer render revision alone is not evidence that a scroll completed. The
vertical benchmarks require a supported frame with the same active window, buffer,
changed tick, viewport geometry and horizontal offset. The active source
viewport must advance by exactly one line; every sibling must retain its source
identity and viewport. Closing a split, editing the buffer, changing layout,
replacing a window or receiving an unrelated redraw cannot count as a fast
scroll sample. A sample that never receives the correct frame fails by timeout;
it is not silently dropped from the distribution.

The source-bound benchmark additionally requires the request's scroll ACK on
the active window, not an arbitrary sibling. Its existing requirement that the
semantic acknowledgement precede the successful response remains in place.
The legacy benchmark still uses full frames, keeping source extraction cost
separate from delta transport savings. Cursor movement and Unicode paint runs
are not mistaken for source-generation changes.

The horizontal benchmark holds four source rows in one 120-column window.
Each repeated pattern is four cells wide. A move can leave the visible text
identical, so every source run must start and end at the expected UTF-8 bytes
and cover the expected columns. All four rows must be present in a keyframe or
in the updates of a delta based on the immediately preceding revision. A
stale range or unrelated frame fails the run.

`benchmark_metrics.py` keeps these decisions independent of Vim and GUI code.
Its regression suite exercises stale/unrelated frames, wrong-split ACKs, changed
text, topology and viewport identity, single/split layouts and invalid workloads.
The real-Vim smoke gate complements those synthetic cases; it does not replace
frontend pixel, input-method, compositor or hardware acceptance tests.

## Statistics and reproducibility

P95 uses the nearest-rank convention, `ceil(0.95 * N)` with one-based ranks.
For 20 observations this is the 19th; for 100 it is the 95th. Empty, negative
and non-finite latency samples are rejected. Preserve sample count, percentile
method, Vim version, window count, workload, runtime revision and machine
conditions when comparing results. Old reports used a different percentile
index; remeasure rather than treating that difference as a speed improvement.

The vertical benchmarks reserve at least `samples + 200` source lines to avoid
counting a no-op at EOF as a completed scroll. They support one or two windows.
The horizontal benchmark alternates two moves right and two left. Its starting
offset must be a multiple of four from 0 to 3840. All run with wrapping disabled.

Run from the repository root:

```sh
python3 runtime/vim9/test_benchmark_metrics.py -v
python3 runtime/vim9/benchmark_render.py --lines 100000 --samples 100 --windows 1 2
python3 runtime/vim9/benchmark_scroll.py --lines 100000 --samples 160 --windows 1 2
python3 runtime/vim9/benchmark_horizontal.py --offset 2400 --samples 64
```

All three accept `--runtime /path/to/bridge.vim` for controlled runtime
comparisons. The vertical CI smoke job checks sample correctness with only
five scrolls and no wall-time threshold. Use paired measurements of the same
workload for optimization decisions, followed by real GUI scroll, click and
selection validation.

## Large quickfix snapshots

The following command creates 256 diagnostics with 2,048 characters each and
requests seven snapshots per fixture. Use `--runtime` to compare another
bridge on the same host.

```sh
python3 runtime/vim9/benchmark_serialization.py --state-samples 7
```

Each snapshot must contain an ordered prefix of the expected messages and the
exact omitted count. The wall time includes loopback delivery and Python JSON
decoding. On Linux, readable `/proc/<pid>/schedstat` also supplies Vim CPU time
for the same interval. Neither timer includes populating the quickfix list.

On one busy Linux host with Vim 9.1, five runs alternating the bridge at
`c9295f52` and the grouped trimming implementation gave these median Vim CPU
times per request. Both processes ran at nice level 10 on CPU 1. Each table
entry is the median of five seven-request medians. The same number of rows
fit on both versions. Temporary path lengths can affect that number.

| Repeated character | Rows retained | Previous CPU ms | Grouped trimming CPU ms |
|---|---:|---:|---:|
| x | 256 | 2.92 | 2.31 |
| 汉 | 143 | 154.94 | 7.14 |
| 😀 | 108 | 370.73 | 5.59 |
| Double quote | 213 | 34.43 | 3.20 |

These are local measurements. The previous emoji fixture ranged from 187 to
397 ms across runs. Keep CPU measurements separate from frontend latency.

## Cursor movement and host decode

Measure the initial full paint separately from repeated `l`, `j`, `k` and `h`
keys. The single window has 40 CJK characters in each string literal. The
vertical split uses Latin text, CJK, a combining accent and emoji. A third
fixture uses 94 accented characters per literal. Its visible rows fit the
byte budget while its 16 overscan rows do not. Each fixture starts
at line 240 with a distinct CursorLine background. Horizontal moves leave all
rows intact and vertical moves replace exactly the first two screen rows.
The benchmark verifies the cursor's line, byte column, viewport, buffer, edit
tick and immediate base revision for each delta. At 120 moves it expects a
periodic full frame with the original rows.

```sh
python3 runtime/vim9/benchmark_serialization.py --cursor-samples 64
VIM9_TEST_VIM=/usr/bin/vim cargo +1.89 test --release --locked --lib vim9::benchmarks -- --ignored --nocapture --test-threads=1
```

The Python measurement includes the time from the PTY write through decoding
the requested paint in the harness. On the same busy Vim 9.1 Linux host,
five runs alternated `c9295f52` and the updated runtime at nice level 10 on
CPU 3. Times below are Vim CPU milliseconds. The first paint starts at the
render request after opening the file. The per-key column is the median of
the five 64-move means. Initial split paint times overlapped across runs.

| Fixture | First paint before | First paint after | Per key before | Per key after |
|---|---:|---:|---:|---:|
| CJK | 46.97 | 43.54 | 35.60 | 17.90 |
| Split | 25.16 | 25.49 | 12.91 | 7.51 |
| Near byte budget | 113.78 | 86.76 | 91.70 | 36.14 |

The Rust benchmark replays three protocol 9 events per layout from the CJK
and split fixtures, reserialized as compact JSON. Each full frame and each delta
applied to its preceding frame must give identical results through both
deserializers. The typed path first visits the complete JSON object, including
unknown fields in nested windows, runs and row updates. This checks Unicode
escapes, number ranges and nesting depth before decoding the payload.
Reserved `serde_json` object keys and escaped member names use the previous
`Value` path. Linux thread CPU times include this check, frame validation or
delta application and disposal of the result. They exclude capture, sockets,
locking, GUI work and wake-up latency. Each result is the median of seven
16-replay batches with alternating order.

One Rust 1.89 release run at nice level 10 on the same host measured the
following CPU microseconds for two decode paths using identical input bytes.

| Layout and event | Bytes | Via JSON Value | Checked typed |
|---|---:|---:|---:|
| CJK keyframe | 589,427 | 3,328 | 865 |
| CJK cursor | 210,692 | 1,399 | 455 |
| CJK two rows | 237,098 | 1,540 | 498 |
| Split keyframe | 263,896 | 1,405 | 410 |
| Split cursor | 81,317 | 563 | 192 |
| Split two rows | 94,922 | 638 | 218 |

The same Rust command times Quick Open over a fixed in-memory index of 20,000
files and a 24-result limit. The seven queries include filename, directory,
Unicode and missing results. Its medians use seven four-ranking batches. The
index scan is outside the measurement.
