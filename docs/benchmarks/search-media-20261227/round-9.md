# Picker ranking, long API chats, partial scrolls and APNG canvas restoration

These measurements compare [Round 8](round-8.md) (`7323022`) with this
revision. We alternated the two versions on the same shared Linux x86-64
machine using Rust 1.101.0. Timings cover individual operations and
exclude the native UI.

## Picker ranking

For an ASCII pattern of 3 to 16 characters, the picker builds a 256-byte
table once per query. Looking up a candidate character gives the pattern
positions it can match. The scorer visits them in reverse so a single
character cannot advance the same match twice. Each prefix stores its
last hit and the best score for a match followed by a gap. Gap lengths
count Unicode scalars even when the pattern is ASCII.

The scorer preserves Skim 0.3.7's boundary values when it reuses a score
row. The original text length still determines when to use linear scoring.
Longer and non-ASCII patterns keep the previous scoring paths.

| Quick Open query over 20,000 paths | Earlier | Updated |
| --- | ---: | ---: |
| `main.rs` | 2.338 ms | 1.431 ms |
| `commands` | 4.798 ms | 2.124 ms |
| `src/cmd` | 2.813 ms | 1.382 ms |
| `worker` | 20.723 ms | 4.152 ms |
| `workspace` | 31.274 ms | 6.866 ms |
| `sss` | 26.790 ms | 3.705 ms |
| `no-hit` | 0.718 ms | 0.627 ms |
| `a` | 1.246 ms | 1.318 ms |
| `rs` | 5.462 ms | 5.179 ms |
| `数据` | 1.167 ms | 1.062 ms |
| `md` | 1.748 ms | 2.030 ms |

The [project fixture](../../../src/vim9_benchmarks.rs) uses a 24-row cap.
All paths start with `workspace/` and 60% contain a `worker` filename.
The first six queries improved in all 15 measured pairs. The last five
include misses and controls outside the new scorer. The extra control
`md` was slower in 12 pairs.

| Workflow query over 1,024 entries | Earlier | Updated |
| --- | ---: | ---: |
| Metadata only, `ops` | 552 µs | 131 µs |
| Metadata only, `build` | 852 µs | 182 µs |
| Metadata only, `dply` | 55 µs | 47 µs |
| 1 KiB padding, `data` | 27,328 µs | 11,295 µs |
| 1 KiB padding, `da` | 6,953 µs | 7,562 µs |
| 1 KiB padding, `备份` | 104 µs | 104 µs |

The [workflow example](../../../examples/workflow_picker.rs) uses a
15-row cap and repeats `data` in the command padding. We ran 21 pairs.
Both picker tables report median thread CPU time from isolated release
builds after warm-up. The example itself prints wall times and hashes of
the visible rows.

In an independent comparison, all 1,930,800 scores and misses agreed
with fresh Skim scorers on the untrimmed text. The cases included an
exhaustive binary alphabet, random inputs, long gaps and the boundaries
of both linear cutoffs. Another 51,200 project rankings agreed with a
full sort. A 16,384-edit workflow test checked both visible results and
selection against a fresh picker.

```sh
cargo test --locked --lib picker_query
cargo test --locked --release --lib vim9::benchmarks::large_project_picker -- --ignored --nocapture
cargo run --locked --release --example workflow_picker
```

## Long API chats

The active window holds up to 100 messages. After rebuilding the
snapshot, the host checks for one more indexed message than the window
contains. A truncated import still reports older history. Saving reuses
the original message pairs for overlap validation, including pairs that
snapshot validation left out.

| Messages per conversation | Earlier load | Updated load | Earlier save | Updated save |
| --- | ---: | ---: | ---: | ---: |
| 2 | 0.131 ms | 0.102 ms | 0.351 ms | 0.398 ms |
| 100 | 0.222 ms | 0.203 ms | 1.065 ms | 0.952 ms |
| 2,048 | 0.316 ms | 0.178 ms | 1.501 ms | 1.099 ms |
| 10,000 | 0.986 ms | 0.226 ms | 2.372 ms | 0.938 ms |
| 100,000 | 8.638 ms | 0.305 ms | 17.933 ms | 1.138 ms |

With 100,000 messages the older-history check used 321 SQLite virtual
machine steps, down from 300,011. At 10,000 and 100,000 messages every
pair improved. For two messages, eight of 15 saves were faster but the
median time rose by 47 µs. Larger bodies shift the cost toward snapshot
processing. Saving 100 messages of 8 KiB each took 22.27 ms, down from
23.13 ms.

The isolated comparison used SQLite 3.54.1 in memory with the store's
indexes and triggers. It ran the load, history, snapshot and save code
with simplified workspace facts, a fixed clock and no active API job.
The table reports median thread CPU time over 15 pairs after warm-up.
User and assistant messages alternated, each with a 32-byte body. Saves
wrote the unmodified snapshot and returned a new revision. The harness
compared serialized results outside the timer after each operation.

To exercise the full store locally, run the [chat window benchmark](../../../src/agent_workspace/store.rs).
It uses a temporary file-backed workspace and reports median wall times
including SQLite commits. The absolute times depend on local storage.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Partial scrolls

When a small region scrolls, the engine combines the source position of
each row with its last mutation revision. This identifies moved, new and
edited rows, including edits outside the scrolling region. Unmodified
rows can reuse their cells and underline runs from the previous frame.
The engine still checks public wrap flags independently. Full-screen
upward scrolls and large changes keep the dense capture path.

| Frame capture plus delta construction | Earlier | Updated |
| --- | ---: | ---: |
| 40 rows, scroll rows 3–8 | 2,349 ns | 794 ns |
| 40 rows, insert alternating text in region | 2,599 ns | 1,731 ns |
| 40 rows, vary text and underline color in region | 2,870 ns | 2,635 ns |
| 40 rows, repaint one row | 1,421 ns | 1,447 ns |
| 128 rows, scroll rows 3–8 | 6,152 ns | 1,025 ns |
| 128 rows, insert alternating text in region | 6,613 ns | 2,973 ns |
| 128 rows, vary text and underline color in region | 7,064 ns | 5,263 ns |
| 128 rows, full scroll | 3,818 ns | 3,880 ns |

Every region workload improved in all 16 pairs. At 40 rows the colored
log's capture time alone rose 9.8%, while delta construction fell 46.6%.
The 40-row hyperlink control took 854 ns, up from 835 ns.

The [frame example](../../../crates/jterm_engine/examples/frame_publication_baseline.rs)
uses 40 × 120 and 128 × 256 grids. The `--scroll-log` workloads alternate
`foo` and `bar` with optional underline colors. We summed capture and delta
wall times per sample, took the median of 400 samples after 48 warm-ups
and then the median across 16 processes. Input parsing is measured
separately. All 7,200 standard and 3,200 log records per pair agreed on
non-timing fields. Applying each delta reconstructed the corresponding
frame. Use the same updated example on both revisions for the log cases.

A separate randomized run compared 3,840 captured frames with a full
replay from an empty terminal. All frames and 7,680 delta checks agreed,
including nonadjacent frames, mixed scroll directions, line insertion
and deletion, hyperlinks, wide characters and combining marks.

```sh
manifest=crates/jterm_engine/Cargo.toml
cargo run --locked --release --manifest-path "$manifest" --example frame_publication_baseline
cargo run --locked --release --manifest-path "$manifest" --example frame_publication_baseline -- --scroll-log
```

## APNG canvas restoration

Clearing a small overlay on a transparent canvas leaves the next frame
with an empty background. The decoder can start it with zero-filled
pixels. When restoring a nonempty canvas, the decoder skips copying a
wide rectangle that must be cleared or replaced. Narrow patches still
use a contiguous copy. The cutoff is half the canvas width.

| 16 frames at 1024 × 512 | Earlier peak RSS | Updated peak RSS | Earlier CPU | Updated CPU |
| --- | ---: | ---: | ---: | ---: |
| `blank`, 32 × 24 overlays on an empty canvas | 32,836 KiB | 5,444 KiB | 50.81 ms | 29.77 ms |
| `restore`, temporary overlays after a wide clear | 34,744 KiB | 8,000 KiB | 54.60 ms | 31.31 ms |
| `tiny`, 32 × 24 overlays on a retained background | 34,756 KiB | 34,712 KiB | 51.18 ms | 51.50 ms |
| `slice`, 8 × 512 overlays on a retained background | 34,768 KiB | 34,752 KiB | 52.85 ms | 51.11 ms |

Every clip still counts as 32 MiB of retained RGBA pixels. Peak RSS
depends on how the allocator and operating system handle zero-filled
pages. All 11 pairs improved for `blank` and `restore`. The narrow controls
showed little difference. In another workload with large repeated
replacements, median CPU time rose 7.9% in one run and fell 15.6% in
another.

We ran the [updated example](../../../crates/jterm_media/examples/apng_patch.rs)
against both decoders with the same RGBA8 files, one process per sample.
The table shows median Linux `VmHWM` and process CPU time including
startup, file reading, decoding and hashing. In separate checks, pixel
and delay hashes agreed on 8,960 frames across 704 scanline and Adam7
inputs. Both versions rejected truncated files and budgets one byte
below the required size.

An independent set of 560 ten-frame animations encoded both ways
produced identical RGBA bytes across revisions. The 1,120 inputs cover
grayscale and RGB, with and without alpha, at both 8 and 16 bits.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test apng
output=$(mktemp -d)
for mode in blank restore tiny slice
do
  cargo run --locked --release --manifest-path "$manifest" --example apng_patch -- encode "$mode" rgba8 "$output/$mode.png"
  cargo run --locked --release --manifest-path "$manifest" --example apng_patch -- measure "$output/$mode.png"
done
```
