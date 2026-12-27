# Quick Open, chat decoding, decorated redraws and sparse GIFs

[Round 12](round-12.md) at `028e306` is the baseline. We alternated
the order of the two builds on the same logical CPU for each experiment.
The tables show medians of thread CPU time on a shared Linux x86-64 host
with Rust 1.101.0. Host load varied, so compare entries within a row.
The commands below exercise the same operations. The examples use
wall time or memory measurements as described in each section.

## Quick Open filenames

The [project picker](../../../src/vim9_project.rs) checks the filename
to rank exact matches ahead of subsequences and path-only hits. On Unix
it can now read a normal last component directly. Trailing separators,
`.` and `..` use the standard path parser, as do all other platforms.
The filename comes from the filesystem path even when the display text
differs.

A shorter filename cannot contain the query. At equal byte lengths,
ASCII case folding leaves only an exact, case-insensitive match possible.
For longer names an ASCII query can rule out misses before validating
UTF-8. An invalid filename earns no bonus. An invalid parent directory
does not disqualify a valid filename.

| Input | Query | Earlier | Updated | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Repository | `md` | 603 µs | 356 µs | 39/41 |
| Repository | `rs` | 1,185 µs | 959 µs | 37/41 |
| Repository | `src` | 872 µs | 574 µs | 39/41 |
| Repository | `README.md` | 282 µs | 175 µs | 36/41 |
| Repository | `main.rs` | 379 µs | 379 µs | 21/41 |
| Repository | `Cargo.toml` | 328 µs | 331 µs | 19/41 |
| Repository | `jterm_core` | 195 µs | 196 µs | 17/41 |
| Original | `md` | 1,298 µs | 826 µs | 15/15 |
| Original | `main.rs` | 742 µs | 455 µs | 12/15 |
| Original | `worker` | 4,618 µs | 4,849 µs | 6/15 |
| Multilingual | `rs` | 1,492 µs | 1,147 µs | 13/15 |
| Multilingual | `导出数据` | 1,366 µs | 873 µs | 15/15 |
| Multilingual | `数据表` | 3,259 µs | 3,213 µs | 10/15 |
| Multilingual | `数据数据` | 2,318 µs | 2,556 µs | 7/15 |

The repository fixture used all 5,419 paths in `028e306`. The two
[generated fixtures](../../../src/vim9_benchmarks.rs) each have 20,000
paths. An isolated release harness warmed up once, timed each lookup
and checked all returned paths in order, up to 24. Queries that seldom
reach the filename check can see little benefit.

Two independent full sorts agreed with the picker across 102,400
rankings. An additional Unix check exhausted all paths of zero to five
bytes over a 14-byte alphabet, including invalid UTF-8 and separators.
All 579,195 last components agreed with `Path::file_name`, and 7,529,535
bonus checks agreed with scalar comparisons.

The [replay example](../../../examples/project_picker.rs) takes a
NUL-terminated UTF-8 list of up to 20,000 paths and 16 MiB. It prints
the median wall time over 41 lookups after warm-up and a hash of the
visible rows in order. Use the same input, example and Rust toolchain
in both builds when comparing hashes.

```sh
git ls-tree -rz --name-only 028e306 | cargo run --locked --release --example project_picker -- md rs README.md src main.rs 数据表 jterm_core
cargo test --locked --lib vim9::project
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## Chat snapshot decoding

The [conversation decoder](../../../src/ai/conversation.rs) previously
scanned the entire JSON document to read its version before decoding
the fields. For the compact v2 form emitted by the application, it now
tries the bounded v2 decoder immediately after the 8 MiB size check.
The prefix and suffix only select the parser. It still checks the version,
all fields, semantic constraints and end of input. If decoding fails,
the version probe preserves the original precedence of envelope errors.
Older or differently formatted documents can still use the original path.

| Input per snapshot | Encoded bytes | Run 1, earlier → updated | Run 2 | Run 3 |
| --- | ---: | ---: | ---: | ---: |
| 2 × 32 B | 273 | 1.42 → 1.01 µs | 1.78 → 1.29 µs | 1.91 → 1.38 µs |
| 100 × 8 KiB | 822,202 | 565 → 400 µs | 828 → 575 µs | 741 → 599 µs |
| 100 × 7,700 B of UTF-8 | 773,002 | 234 → 122 µs | 469 → 245 µs | 439 → 233 µs |
| 100 messages with newlines | 924,602 | 1,099 → 635 µs | 2,010 → 1,067 µs | 1,996 → 1,404 µs |
| 100 messages with quotes | 771,002 | 4,019 → 2,122 µs | 6,179 → 4,061 µs | 10,981 → 8,438 µs |
| 16 × 256 KiB | 4,194,912 | 3,978 → 3,244 µs | 6,740 → 5,233 µs | 13,695 → 9,168 µs |

Each run included one warm-up and 51 pairs with optimized code and
serde_json 1.0.157. Time includes validation and dropping the result.
The two-message case averaged 100 decodes per sample. Each larger case
shown used one decode per sample.

The database also pays for redaction, SQL and response encoding.
With 100 quote-heavy messages of 8,250 bytes each, saving a draft
took 9.95 ms, down from 13.46 ms, and reopening a chat took 8.49 ms,
down from 10.52 ms. Saving 100 numeric messages of 8 KiB each rose
from 6.50 to 7.14 ms. The 31-pair in-memory SQLite 3.54.1 comparison
used the store's indexes and triggers, a fixed clock, simplified workspace
facts, a development build of redaction code and no active job.

Out of 32,238 inputs, both revisions returned identical re-encodings for
1,428 and identical error variants and messages for 30,810. Further
checks covered 352 history combinations, 1,152 restore states and 2,160
save cases including rollbacks.

```sh
cargo test --locked --lib ai::conversation::tests
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Decorated terminal redraws

When a scan of up to 128 terminal rows finds a change on every row,
the [frame delta](../../../crates/jterm_engine/src/frame.rs) can share
the immutable underline and grapheme tables. The receiver checks every
metadata entry against the public row patches before modifying the frame.
Omitting a decorated row is invalid. If the caller omits an undecorated
replacement, sparse application preserves the original row and its metadata.
The delta keeps complete metadata tables alive even if the destination
frame goes away. If only a few rows carry decorations, this retains some
empty slots until the delta is dropped.

| Workload | Apply and drop | Construct, apply and drop |
| --- | ---: | ---: |
| Redraw 40 rows | 3,586 → 1,494 ns | 12,211 → 4,438 ns |
| Change decorations on all 40 rows | 3,829 → 1,542 ns | 12,034 → 4,309 ns |
| Redraw 128 rows | 11,640 → 4,863 ns | 37,336 → 12,624 ns |
| Change decorations on all 128 rows | 10,543 → 5,188 ns | 36,720 → 15,125 ns |
| Change one plain row out of 128 | 3,498 → 3,701 ns | 5,496 → 5,179 ns |
| Scroll 128 rows | 908 → 989 ns | 8,674 → 7,583 ns |

The [delta example](../../../crates/jterm_engine/examples/delta_apply_baseline.rs)
used the same immutable base and a thread CPU clock in place of wall
time. After a warm-up pair, each of 13 process pairs ran 128 warm-ups
and 20,000 timed iterations per case. The table reports the median of
the per-process means. The two columns were measured in separate runs.
The four decorated redraws improved in all 13 pairs for application.
Standalone 128-row scrolling improved in only five pairs.

With a live destination frame, applying a decorated 128-row redraw
dropped from two allocations requesting 3,104 bytes to zero. Including
construction, it went from five allocations requesting 12,320 bytes to
one requesting 4,096 bytes. Plain scroll allocation counts held at
zero and one respectively.

A separate receiver comparison used a warm-up update followed by 256
consecutive updates per process. For 128 rows of changing decorations,
13 pairs gave 9,523 → 5,778 ns without a retained frame and
10,194 → 5,540 ns while retaining the previous frame during each
update. Without a retained frame, the single plain row control moved
from 197 to 215 ns, with seven pairs faster. Repeating the comparison
for 21 pairs gave 194 to 173 ns for that control, with 12 pairs faster.
The dense cases improved again, from 13,542 to 5,933 ns without a
retained frame and from 12,729 to 5,946 ns with one.

Keeping all the original deltas alive during replay exposes a cost.
When a one-row edit follows a full redraw, the receiver may have to
detach a table still held by the earlier delta. In 13 pairs at 128 rows,
alternating full and single-row edits rose from 4,537 to 5,832 ns per
update. A full redraw every eighth update rose from 1,352 to 1,470 ns.
Updating every row each time fell from 9,353 to 3,495 ns. Each process
warmed up once, then replayed 16 sequences of 128 updates. Times include
receiver setup, an initial full-height update and receiver destruction.

We also kept the source frames and constructed, applied and dropped
each delta in turn. This includes the savings from building a smaller
delta, even when a later edit still has to copy a shared table. Using
the same sequence and 13 pairs, alternating full and single-row edits
fell from 14,864 to 9,047 ns per update. A full redraw every eighth
update fell from 4,819 to 2,431 ns. Updating every row each time fell
from 26,981 to 10,944 ns. Both comparisons exclude frame capture.

A third test used a live subscriber, releasing each delta before
acknowledgment. In nine pairs at 128 rows, alternating full and single
edits reduced time from offer to acknowledgment from 21,929 to 16,232 ns
per update. With input processing and capture included, the median fell
from 112,441 to 99,800 ns, with five pairs faster. The subscriber still
holds the previous frame during delivery. On the receiver alone, the
single edit following each full update rose from 632 to 5,383 ns.
Each process ran one warm-up sequence and four timed sequences of 128
updates from prebuilt terminal input.

We tried copying into a receiver's private table whenever possible.
Across all six orderings of the baseline, shared-table implementation
and private-copy variant, the 128-row single edit after a full redraw
took 447, 4,424 and 547 ns respectively. But consecutive full updates
without a retained snapshot took 8,933, 4,720 and 9,988 ns respectively.
We kept table sharing for its lower cost on consecutive redraws. The
next single edit can still pay for a copy.

Another 3,072 comparisons covered mixed decorations and hyperlinks at
heights from 9 to 128, including reordered rows, replaced cell arrays,
removed edits, incompatible metadata and applying to a taller base.

```sh
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
JTERM_COUNT_ALLOCS=1 cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --round-trip
cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --receiver
```

## Sparse GIF canvases

The [decoder](../../../crates/jterm_media/src/gif_animation.rs) divides
the canvas into at most 64 horizontal bands. Kept patches mark every
band they might have painted. If at most half the bands are marked and
there is no pending clear, it copies just those bands onto a zeroed
canvas. Temporary overlays leave the flags unchanged. A partial clear
can leave extra bands marked, which only costs an extra copy. Returning
to a blank canvas resets all flags.

| 16 frames at 1024 × 512 | Earlier | Updated | Peak RSS earlier → updated |
| --- | ---: | ---: | ---: |
| Scattered 32 × 24 patches, Keep | 24.80 ms | 17.02 ms | 32,544 → 21,400 KiB |
| Two distant strips, Keep | 25.83 ms | 2.59 ms | 32,568 → 4,820 KiB |
| Keep the first patch, then Previous | 23.81 ms | 2.34 ms | 32,544 → 4,712 KiB |
| Scattered 16 × 4 patches, Keep | 24.98 ms | 5.30 ms | 32,492 → 7,404 KiB |
| Clear 504 rows | 10.15 ms | 8.69 ms | 7,772 → 7,728 KiB |
| Clear 256 rows | 19.14 ms | 17.93 ms | 21,160 → 21,084 KiB |
| Moving patches on blank canvas | 2.08 ms | 2.11 ms | 3,284 → 3,208 KiB |
| Leave a column on both sides | 32.96 ms | 34.86 ms | 34,612 → 34,552 KiB |

The [GIF example](../../../crates/jterm_media/examples/gif_disposal.rs)
places a 32 × 24 patch at alternating vertical offsets 448 and 16 in
`bands` mode. In `keep` mode it moves both vertically and horizontally.
Both fixtures still charge all 32 MiB of retained pixels. Peak RSS
depends on how the allocator and OS handle untouched zero pages.

We alternated 13 process pairs per case and rotated fixture order. A
separate timing harness warmed up once, hashed all pixels and delays,
then averaged two in-memory decodes including drops. The scattered
32 × 24 case improved in 11 pairs and the other three sparse cases in
all 13. The two large clears improved in eight and seven pairs. The
narrow-border control improved in five. RSS figures are median Linux
`VmHWM` values from seven fresh process pairs after a decode and hash.

Both builds agreed on 8,192 eight-frame GIFs, including 65,536 frame
delays and 413,558,048 bytes of pixels. The checks included clipped
patches, odd heights, bands at canvas edges, temporary overlays and
consecutive clears. Exact pixel budgets succeeded. Reducing the budget
by one byte, truncating halfway or removing the trailer failed.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test gif
tmp=$(mktemp -d)
cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- encode bands "$tmp/bands.gif"
cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- measure "$tmp/bands.gif"
```
