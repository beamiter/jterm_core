# Workspace polling, picker ranking, history export and interlaced animation

The baseline is [Round 6](round-6.md) (`0cd389f`). We alternated the two
versions on a shared Linux x86-64 machine with Rust 1.101.0. The first
three sections report median thread CPU time for isolated operations.
They exclude the native UI.

## Workspace polling

An empty queue used to trigger an ordered scan over all conversations.
The host now checks for at most 65 pending conversation IDs and the
presence of pending messages. When both queues are empty it returns
without taking a write lock. Up to 64 pending conversations can be looked
up directly and sorted newest first. With more work pending, SQLite can
still walk conversations in descending ID order until the batch fills.

| One poll with 50,000 conversations | Earlier | Updated |
| --- | ---: | ---: |
| Empty | 25.36 ms | 0.092 ms |
| One message only | 17.96 ms | 0.348 ms |
| Oldest conversation only | 17.76 ms | 0.453 ms |
| Oldest 64 conversations | 35.22 ms | 16.39 ms |
| Oldest 65 conversations | 33.85 ms | 35.99 ms |
| All conversations | 17.93 ms | 17.43 ms |

The 65-row case still traverses the catalog and pays for the extra queue
check. New documents had identical IDs, order, text and revisions across
all cases. A forced failure while indexing a message rolled back the
metadata update too. Retrying the batch indexed both documents.

Request recovery now uses a partial SQLite index containing only active
row IDs. Checking zero, one and 32 active requests took 0.050, 0.124
and 0.465 ms, down from 16.35, 16.45 and 28.92 ms. The checks verified
the same live owner process for each request. In a separate
50,000-row SQL fixture, building the empty index took 10.85 ms and
4 KiB. Claiming and releasing a single row went from 26 to 31 µs.

The harness ran the store's backfill, FTS5, redaction and ownership
methods with SQLite 3.54.1 in memory. It decoded the conversation fields
needed for indexing. Both versions used the same development builds of
the dependencies with optimized store code. We reset the pending rows
outside the timer, ran one warm-up and measured nine poll pairs and 19
recovery pairs. FTS5 integrity checks passed after each workload.

```sh
cargo test --locked --lib agent_workspace::store
```

## Quick Open

For `aaa`, the paths `src/baaa.rs` and `src/caaa.rs` both score 55.
When `src/a-a-a.rs` appeared between them, Skim 0.3.7 could award 58 to
the last path and change the top two results. The project and command
pickers now share the workflow picker's protection against carried
bonuses. Matching still ignores ASCII case in Vim. Workflows retain
their smart case rule.

Matrix scoring can skip text outside the first and last possible matches.
Keeping one character before the first match preserves word boundaries
and the first-column bonus. The full path length still determines whether
to switch to linear scoring.

| Query over 20,000 paths | Earlier | Updated |
| --- | ---: | ---: |
| `a` | 3.75 ms | 3.04 ms |
| `rs` | 21.88 ms | 22.77 ms |
| `main.rs` | 3.83 ms | 3.68 ms |
| `commands` | 8.93 ms | 7.79 ms |
| `src/cmd` | 4.90 ms | 4.55 ms |
| `数据` | 3.10 ms | 2.12 ms |
| `no-hit` | 1.35 ms | 0.79 ms |
| `.rs` | 10.62 ms | 4.14 ms |

The isolated release harness used the [Quick Open fixture](../../../src/vim9_benchmarks.rs)
and a 24-result cap for 15 pairs after warm-up. Every path starts with
`workspace/`, so `rs` often scores most of the path. Adding the dot
allows a much shorter window. The seven original queries and the extra
extension query returned identical visible rows to the baseline.
In 25,600 additional comparisons over mixed Unicode paths, the top results
matched a full sort with an independent matcher per entry.

On the [workflow fixture](../../../examples/workflow_picker.rs) the
`zone` query with 8 KiB padding fell from 2.83 to 0.95 ms. The metadata
query `dply` rose from 64 to 79 µs. These are medians of 21 pairs over
1,024 entries, including the same 15-row cap as Round 6. All 16,384
mixed edits matched a fresh picker using independent full-entry scores.

```sh
cargo test --locked --release --lib vim9::benchmarks::large_project_picker -- --ignored --nocapture
cargo test --locked --lib repeated_letters_cannot
cargo test --locked --lib trimmed_scores
cargo run --locked --release --example workflow_picker
```

## Retained text

When a single-width row contains combining marks, export now copies
unchanged spans between grapheme annotations. A replacement in omitted
padding, a synthetic wrap boundary or ambiguous trailing spaces still
requires the original cell information.

| Export of 1,024 lines | Earlier | Updated |
| --- | ---: | ---: |
| Plain ASCII | 20.4 µs | 21.5 µs |
| One combining mark per row | 1,108.6 µs | 46.7 µs |
| Same with color | 1,243.6 µs | 102.4 µs |
| Multibyte prefix and one combining mark | 934.7 µs | 156.7 µs |
| Dense combining marks | 814.8 µs | 479.9 µs |
| Wide characters and emoji | 698.1 µs | 649.0 µs |

In 24 alternating pairs, each process reused the output buffer for
32 exports and checked the bytes against the input before and after
timing. Both single-mark ASCII samples improved in every pair. The
separate mixed-text search series took 1.9% longer, with all non-timing
fields unchanged. Short-query runs took 4.2% longer on plain mixed text
and 1.2% longer on styled text. Copy the updated example to the baseline
to compare.

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example history_operation_baseline -- --retained-text
```

## Adam7 patches

Each pass of an interlaced PNG visits a subset of pixels. Writing these
pixels at their patch offsets avoids a 16,711,744-byte temporary RGBA
image for a 2,044 × 2,044 patch. Conversion needs at most one RGBA
scanline. Both retained frames still count toward the 32 MiB budget.

| Two 2,048 × 2,048 frames | Earlier peak RSS | Updated peak RSS |
| --- | ---: | ---: |
| Interlaced RGBA8 Source | 51,128 KiB | 34,840 KiB |
| Interlaced RGBA8 Over | 51,060 KiB | 34,884 KiB |
| Interlaced grayscale with alpha, 16-bit Over | 51,052 KiB | 34,804 KiB |
| Noninterlaced RGBA8 Over | 34,872 KiB | 34,836 KiB |

Each measurement used a fresh Linux process to decode and hash every
frame, then read `VmHWM`. The table shows medians over seven pairs.
The hashes agreed. Separate tests compared 352 interlaced and scanline
pairs across color modes, sample depths, offsets and disposal rules.
All 8,960 frames agreed between versions and between encodings.

The [fixture generator](adam7.py) uses Python's standard library.
Use the same files and Rust toolchain for both builds. Measure each
file in a new process to keep the encoder out of the RSS results.

```sh
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml --test apng
output=$(mktemp -d)
python3 docs/benchmarks/search-media-20261227/adam7.py "$output"
for input in "$output"/adam7-*-over.png "$output"/adam7-*-source.png; do
  cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
    --example apng_patch -- measure "$input"
done
```
