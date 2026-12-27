# Chat saves, short queries, frame updates and indexed PNG

The baseline is [Round 9](round-9.md) (`4c81285`). These comparisons
alternate the two versions on the same shared x86-64 Linux machine
using Rust 1.101.0. The tables report median thread CPU times. They
exclude frontend rendering, network traffic and external service time.

## Draft and chat saves

The host used to commit a write before loading the chat for its reply.
If that load failed, the caller received an error but could no longer
retry with the same revision. The host now loads the reply inside the
transaction. It also reads the current API job with the conversation,
decodes JSON directly from the SQLite row and reuses prepared statements.

We forced a failure by changing the template to invalid JSON in an
`AFTER UPDATE` trigger. The baseline advanced both draft and conversation
revisions from 0 to 1 on the failed draft edit. A failed chat save left
two messages, two indexed documents and a pending metadata update.
The new version rolled back all three tables and both revisions. Retrying
with the original revision succeeded after removing the trigger.
The FTS5 integrity check passed.

| Messages | Operation | Earlier | Updated |
| ---: | --- | ---: | ---: |
| 0 | Save | 171 µs | 93 µs |
| 2 | Load | 42 µs | 33 µs |
| 2 | Save | 233 µs | 137 µs |
| 2 | Edit draft | 43 µs | 33 µs |
| 100 | Save | 1,016 µs | 911 µs |
| 100 | Edit draft | 334 µs | 348 µs |
| 100,000 | Load | 162 µs | 144 µs |
| 100,000 | Save | 1,102 µs | 945 µs |
| 100,000 | Edit draft | 388 µs | 346 µs |

The isolated harness used SQLite 3.54.1 in memory with the store's
indexes and triggers, simplified workspace facts, a fixed clock and no
active API job. We optimized SQLite, rusqlite and the store code, using
the same development builds of other dependencies for both versions.
The SQLite build differs from Round 9, so compare within this table.

We ran one warm-up and 65 measured pairs with 32-byte messages. Each
fixture ran loads first, then saves of an unchanged snapshot and finally
alternating Chinese and English drafts. With two messages the updated
save was faster in 58 pairs. With 100 messages of 8 KiB each, 15 pairs
showed save time rising from 32.96 to 33.60 ms. Serialized replies agreed
after every operation. Another 1,152 cases checked draft visibility,
job states, submission epochs, revisions and read positions.

The [chat window benchmark](../../../src/agent_workspace/store.rs)
prints median wall times for a file-backed workspace, including commits.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Short queries and filename matches

[One- and two-character searches](round-8.md#short-picker-queries) now
fold each candidate character once. For a two-character query the picker
updates the prefix score only on hits and accounts for gaps using the
distance in Unicode scalars. If every retained Quick Open result has an
exact filename, later files need an exact name to compete. The picker
still scores the path to break ties.

| Quick Open input | Query | Earlier | Updated |
| --- | --- | ---: | ---: |
| 20,000 generated paths | `rs` | 5,069 µs | 3,660 µs |
| 20,000 generated paths | `md` | 1,769 µs | 1,852 µs |
| 20,000 generated paths | `ww` | 3,065 µs | 2,491 µs |
| 20,000 generated paths | `main.rs` | 1,496 µs | 966 µs |
| 20,000 generated paths | `数据` | 1,266 µs | 1,228 µs |
| 5,415 repository paths | `rs` | 1,780 µs | 1,491 µs |
| 5,415 repository paths | `md` | 832 µs | 771 µs |
| 5,415 repository paths | `README.md` | 668 µs | 319 µs |
| 5,415 repository paths | `Cargo.toml` | 440 µs | 488 µs |
| 5,415 repository paths | `picker` | 303 µs | 341 µs |

The isolated release harness kept 24 results and compared every visible
path in order. It used 15 pairs on the [generated fixture](../../../src/vim9_benchmarks.rs)
and 41 on the NUL-separated paths from `git ls-tree -rz --name-only 4c81285`.
Both sets used one warm-up. The `md` query was faster in 8 of 15 pairs
on the generated fixture and 30 of 41 on the repository. Its median moved
in opposite directions.

| Workflow query over 1,024 entries | Earlier | Updated |
| --- | ---: | ---: |
| Metadata only, `os` | 156 µs | 107 µs |
| Metadata only, `ops` | 145 µs | 166 µs |
| 1 KiB padding, `aa` | 6,511 µs | 5,488 µs |
| 1 KiB padding, `da` | 7,563 µs | 5,168 µs |
| 1 KiB padding, `data` | 10,859 µs | 11,762 µs |

The [workflow example](../../../examples/workflow_picker.rs) repeats
`data` in the padding and keeps 15 rows. We compared 21 pairs. The
two-character `da` query improved in every pair, while the four-character
control was slower in 15 pairs. The example prints wall time and order
hashes.

All 2,622,880 short-query comparisons matched a fresh Skim 0.3.7 scorer.
An independent full sort agreed on 51,200 project rankings. A separate
16,384-edit workflow run checked the visible results and selected entry.

```sh
cargo test --locked --lib picker_query
cargo test --locked --release --lib vim9::benchmarks::large_project_picker -- --ignored --nocapture
cargo run --locked --release --example workflow_picker
```

## Applying frame updates

An edit to a combining mark or underline color can leave the cell
allocation and wrap bit unchanged. After validating every patch, the
receiver now reuses the cell row table if all edited rows still have
those same cells and wrap bits. It applies the decoration updates even
when it keeps the original table. Separately allocated cells with equal
contents still replace the original cells.

| Apply one delta to the same base | Earlier | Updated |
| --- | ---: | ---: |
| 40 rows, one row of decorations | 1,384 ns | 499 ns |
| 40 rows, dense redraw | 3,554 ns | 3,611 ns |
| 128 rows, one row of decorations | 3,898 ns | 1,059 ns |
| 128 rows, decorations on all rows | 10,899 ns | 8,170 ns |
| 128 rows, one plain row | 2,959 ns | 2,832 ns |
| 128 rows, one-line full-screen scroll | 3,106 ns | 3,106 ns |
| 128 rows, cursor only | 115 ns | 123 ns |

At 128 rows, changing both the underline color and combining mark
requested 3,104 bytes in two allocations, down from 6,192 bytes in
three. With a retained snapshot and sequential updates, the same edit
took 991 ns, down from 3,708 ns. A plain row in this sequential test
rose from 2,616 to 2,696 ns. A separate wall-time run showed a 14.1%
increase for a 128-row scroll, with seven of 15 pairs faster. The
thread CPU comparison above was flat for that workload.

We used the [delta example](../../../crates/jterm_engine/examples/delta_apply_baseline.rs)
on both revisions, replacing its wall clock with the thread CPU clock.
After one warm-up pair, we took the median of 17 process pairs. Each
process averaged 20,000 applications and drops after 128 warm-ups. The
sequential test used one warm-up followed by 256 updates. We counted
allocations in separate builds. The example excludes frame capture and
delta construction. A randomized comparison verified 6,912 updates
against full frames and patches with independently allocated cells.

```sh
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline
JTERM_COUNT_ALLOCS=1 cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --receiver
```

## Indexed PNG

The PNG decoder now expands palette indices directly into RGBA. This
avoids a second pass to expand packed RGB when the image has no
transparency table. Opaque APNG frames still use the original scratch
budget and can replace pixels without blending.

| Index depth | 1024 × 512 earlier | Updated | 4096 × 2048 earlier | Updated |
| --- | ---: | ---: | ---: | ---: |
| 1 bit | 2.321 ms | 1.205 ms | 55.66 ms | 39.89 ms |
| 2 bits | 2.110 ms | 1.379 ms | 59.62 ms | 40.82 ms |
| 4 bits | 2.206 ms | 1.262 ms | 62.13 ms | 44.15 ms |
| 8 bits | 1.533 ms | 0.931 ms | 46.59 ms | 33.89 ms |
| 8 bits with `tRNS` | 0.942 ms | 0.981 ms | 37.23 ms | 36.24 ms |

Each of the four opaque 1024 × 512 images improved in all 11 process
pairs. On the larger canvas the retained pixel budget remains 32 MiB.
The 16-frame APNG control with a near-full-width replacement rose from
39.40 to 40.61 ms, with five of 11 pairs faster.

Each process warmed up once, checked the pixel hash and timed decoding
and dropping the raster from memory. We took the median of process
averages over six decodes for the smaller images and two for the larger
images. The [palette example](../../../crates/jterm_media/examples/png_palette.rs)
uses the same pixel patterns and reports wall times with Rust's PNG
encoder supplying the inputs.

Separately, 1,024 ten-frame clips encoded with and without Adam7 yielded
20,480 frames across 2,048 files. Pixels and delays agreed byte for byte
across both revisions. The cases covered all four index depths, partial
transparency tables, replacement and blending, and restoration after
clearing a region. Both versions rejected truncated files and budgets
one byte below the required size.

A separate 260-case comparison covered still images, animation and the
Kitty image path. Both decoders rejected all 48 inputs missing a palette
and rendered out-of-range indices as opaque black in 124 cases. At a
width of 2,048 pixels, both accepted a single-frame APNG up to 2,184
rows without a transparency table and 2,048 rows with one. Both rejected
one extra row in each case under the 64 MiB scratch limit.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test still --test apng
cargo run --locked --release --manifest-path "$manifest" --example png_palette
```
