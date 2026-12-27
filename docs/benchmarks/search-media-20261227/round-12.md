# Single-row updates, draft saves, multilingual searches and GIF disposal

These comparisons use [Round 11](round-11.md) (`1892f42`) as the baseline.
The two builds ran in alternating order on the same logical CPU on a
shared Linux x86-64 host with Rust 1.101.0. Timings are medians of
thread CPU time. Compare within each run since host load varied.

## Single-row terminal updates

The receiver now checks one edited row directly. It validates the row
index, width, underline runs and grapheme metadata before changing the
frame. Only multiple patches need a viewport-sized index for lookup
and duplicate detection. Grouping the properties supplied together by
a captured frame reduced the size of `Delta` and `Update` from 304 to
272 bytes on this host. `CellFrame` stayed at 224 bytes.

| Receiver workload | Earlier | Updated |
| --- | ---: | ---: |
| 40 rows, plain text | 70.16 ns | 64.08 ns |
| 40 rows, plain text with retained frame | 671.35 ns | 674.18 ns |
| 40 rows, underline with retained frame | 178.05 ns | 183.01 ns |
| 128 rows, plain text | 130.59 ns | 79.67 ns |
| 128 rows, plain text with retained frame | 2,575.81 ns | 2,319.40 ns |
| 128 rows, underline | 72.95 ns | 57.68 ns |
| 128 rows, combining mark | 114.38 ns | 66.50 ns |
| 128 rows, underline and combining mark | 113.10 ns | 94.71 ns |

We ran the [delta example](../../../crates/jterm_engine/examples/delta_apply_baseline.rs)
with a thread CPU clock in place of the wall clock. After one warm-up
pair, each of 21 process pairs applied one warm-up delta followed by
256 timed updates. In the retained case, a snapshot stayed alive
during each update. Otherwise the receiver owned the row table. The
plain-text case with an owned table improved in 16 pairs at 40 rows
and 19 pairs at 128 rows. With a retained frame at 40 rows the plain
and underline medians moved slightly higher.

We repeated the single-row measurements from Round 11. For 8,192
consecutive plain updates with an owned table, 17 pairs gave 250 to
152 ns at 40 rows and 315 to 223 ns at 128 rows. Reusing the 256
updates for 64 replays after five warm-ups gave 96 to 77 ns and 119
to 80 ns respectively across 21 pairs.

A separate 17-pair test included publication, delivery and acknowledgment
over 32 sequences of 128 updates after one warm-up. At 128 rows, scrolling
on every update took 4,405 ns, down from 4,467 ns. Scrolling every eighth
update and editing one row otherwise took 1,168 ns, up from 1,138 ns.

For a single scroll applied to the same immutable 128-row base, time
rose from 687 to 699 ns. Including delta construction and destruction,
it rose from 4,661 to 4,827 ns. Application still required no allocations
and the full operation still requested 4,096 bytes in one allocation.
This comparison used 13 pairs, 128 warm-ups and 20,000 iterations per
process. Dense redraws including construction rose from 19,293 to
20,155 ns.

A differential run checked 73,728 raw deltas over heights from 1 to
512. It checked cell contents and allocation identity on success and
an unchanged receiver on rejection. The [allocation tests](../../../crates/jterm_engine/tests/frame_budget.rs)
include a 257-row frame with one change. Applying it requires zero
allocations with a private table and one with a shared table.

```sh
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --receiver
```

## Draft saves and reopening chats

When the workspace needs a single chat as JSON, it can now return the
first validated encoding that fits the 8 MiB limit. Previously it
serialized once to measure the size and again to produce the reply.
Large escaped inputs still go through the same compaction order and
size checks. The host does not retain a cache between requests.

| Operation | Messages | Run 1, earlier → updated | Run 2 | Run 3 |
| --- | ---: | ---: | ---: | ---: |
| Draft | 2 × 32 B | 24 → 24 µs | 37 → 36 µs | 24 → 24 µs |
| Save | 100 × 32 B | 208 → 195 µs | 324 → 279 µs | 235 → 242 µs |
| Draft | 100 × 8 KiB | 1,904 → 1,613 µs | 2,217 → 1,907 µs | 1,882 → 1,522 µs |
| Open without template | 100 × 8 KiB | 1,335 → 1,036 µs | 2,145 → 1,653 µs | 1,359 → 1,008 µs |
| Reopen after saving | 100 × 8 KiB | 1,705 → 1,421 µs | 2,024 → 1,761 µs | 1,881 → 1,470 µs |
| Save | 100 × 8 KiB | 3,485 → 3,047 µs | 4,189 → 3,496 µs | 3,704 → 3,061 µs |
| Draft | 12 × 256 KiB | 4,050 → 3,252 µs | 2,462 → 2,036 µs | 2,855 → 2,277 µs |

Each run used one warm-up and 101 pairs for 32-byte messages or 31
pairs for larger messages. At 100 × 8 KiB, drafts improved in 77 of 93
pairs and reopening a saved chat in 76. Drafts in short chats were
essentially unchanged. The isolated harness used the store's indexes
and triggers with in-memory SQLite 3.54.1, simplified workspace facts,
a fixed clock and no active job. The store, SQLite, rusqlite and
serde_json were optimized. Both builds used the same development
build of the redaction code.

The two builds agreed at 8 MiB minus one byte, exactly 8 MiB and one
byte over. The last input lost only its block context and kept all
four turns. A backslash-heavy sample kept 14 of 16 turns in both builds.
Further comparisons covered 352 encoding and validation cases,
1,152 restore states and 2,160 successful or rejected saves. The
[file-backed benchmark](../../../src/agent_workspace/store.rs)
reports wall times including commits.

```sh
cargo test --locked --lib ai::conversation::tests
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Multilingual searches

Quick Open, the command palette and workflow search now index query
positions for 3 to 16 Unicode scalars. A query still uses one 16-bit
mask per ASCII character. Sixteen additional masks group non-ASCII
scalars by their low bits. Before advancing a prefix, the scorer
compares the full scalar, so characters such as `一` and `丐` never
match each other despite sharing a slot. Only ASCII letters fold case.
The original candidate width still selects the linear fallback.

| Quick Open fixture | Query | Earlier | Updated |
| --- | --- | ---: | ---: |
| Multilingual | `数据` | 2,312 µs | 2,242 µs |
| Multilingual | `数据表` | 5,144 µs | 2,900 µs |
| Multilingual | `数据数据` | 7,093 µs | 2,509 µs |
| Multilingual | `工作区` | 5,831 µs | 1,703 µs |
| Multilingual | `工作区模块数表` | 12,380 µs | 4,804 µs |
| Multilingual | `表.RS` | 3,636 µs | 2,405 µs |
| Multilingual | `rs` | 1,497 µs | 1,598 µs |
| Original | `数据表` | 1,287 µs | 877 µs |
| Original | `数据表.md` | 1,079 µs | 482 µs |
| Original | `文档/数表` | 1,081 µs | 702 µs |
| Original | `worker` | 4,091 µs | 4,085 µs |
| Original | `md` | 1,227 µs | 1,377 µs |

The [two fixtures](../../../src/vim9_benchmarks.rs) each contain
20,000 paths. All multilingual paths start with `工作区/模块_` and
include `数据`. The original fixture has one Chinese path per ten
entries. The isolated release harness kept 24 results, compared all
visible rows in order and ran one warm-up plus 15 measured pairs.
The three-character query `数据表` improved in all 15 pairs on each
fixture. The two-letter `md` control improved in only four pairs on
the original fixture.

A separate control used 41 pairs on the 5,418 paths from
`git ls-tree -rz --name-only 1892f42`. The `picker` query went from
303 to 304 µs, `main.rs` from 387 to 409 µs and `Cargo.toml` from
324 to 312 µs. On the [workflow fixture](../../../examples/workflow_picker.rs),
`data` with 1 KiB padding rose from 209 to 225 µs over 21 pairs.
These workloads showed no general speedup for ASCII.

We counted allocation requests separately, including reallocations.
For `数据表` against `工作区/模块_01111/用户管理/导出数据表.md`, 1,000
scores after one warm-up dropped from 2,000 allocations requesting
52,000 bytes to zero. The index now costs 360 bytes once per query
on this host, even for a miss. Previously a three-character Chinese
query had no setup allocation and an indexed ASCII query used 256
bytes. One- and two-character queries still skip the index.

An independent full sort matched 102,400 project rankings. A fresh
Skim 0.3.7 scorer agreed on 393,216 Unicode cases, 262,144 ASCII cases,
799,840 mixed cases and 2,622,880 short queries and cutoff cases.
Another three-way comparison with the baseline and a fresh scorer
covered 297,000 scores in 19,800 ordered groups, including deliberate
collisions beyond the initial eight-character probe. Workflow results
and selection matched a fresh picker across 16,384 edits.

```sh
cargo test --locked --lib picker_query
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## GIF background disposal

A `Background` disposal can clear part of a canvas before the next
frame. If the clipped rectangle spans every column and at least half
the rows, the decoder starts from a zeroed canvas and copies the rows
above and below the clear. Smaller or narrower clears retain the
contiguous copy followed by a partial clear.

| 16 frames at 1024 × 512 | Earlier | Updated | Peak RSS earlier → updated |
| --- | ---: | ---: | ---: |
| Clear 504 rows | 40.61 ms | 12.14 ms | 34,608 → 7,772 KiB |
| Clear 256 rows | 37.46 ms | 22.04 ms | 34,568 → 21,116 KiB |
| Clipped to 504 rows | 38.91 ms | 12.18 ms | 34,532 → 7,732 KiB |
| Clear one row | 33.72 ms | 33.92 ms | 34,600 → 34,588 KiB |
| Clear 16 columns | 34.11 ms | 34.36 ms | 34,588 → 34,596 KiB |
| Leave a column on both sides | 41.62 ms | 43.67 ms | 34,532 → 34,588 KiB |
| Keep preceding canvas | 30.01 ms | 31.68 ms | 32,540 → 32,580 KiB |
| Move small patches over a blank canvas | 2.76 ms | 2.91 ms | 3,212 → 3,292 KiB |

The [GIF example](../../../crates/jterm_media/examples/gif_disposal.rs)
starts the `restore` and `half` fixtures with a full frame, then a
patch to clear and 14 temporary overlays with `Previous` disposal.
This repeats the same clear. The clipped case used a 1043 × 512
rectangle at (0, 8). Both the uncut 504-row and half-height clears
improved in all 13 process pairs. The clipped case improved in 12.
A separate 16-pair comparison within one process confirmed all three
improvements. The narrow-border and `Keep` controls changed direction
in that comparison. Moving 32 × 24 patches over a blank canvas was
about 5.5% slower in both comparisons.

The example reports memory and pixel hashes. A separate timing harness
warmed up once per process, hashed the pixels and delays and averaged
two decodes and drops from memory. Fixture order rotated. Peak RSS is
the median Linux `VmHWM` over seven separate process pairs after a
single decode and hash. The RSS reduction depends on the allocator
and how the OS handles untouched zero pages. The retained pixel budget
still charges all 32 MiB.

Both revisions decoded 4,096 eight-frame GIFs with matching pixels
and delays across all 32,768 frames. They also agreed on exact budgets,
rejection one byte below budget and rejection of truncated data. Cases
included clipping, interlace, transparency, local and global palettes,
consecutive restores and clears around the half-height cutoff.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test gif
tmp=$(mktemp -d)
cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- encode restore "$tmp/restore.gif"
cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- measure "$tmp/restore.gif"
```
