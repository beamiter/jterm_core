# Catalog refreshes, workflow ranking, history pages and GIF disposal

The baseline is [Round 5](round-5.md) (`5e5a997`). The tests ran on a shared
Linux x86-64 host with Rust 1.101.0. Timing tables show median thread CPU
time for individual operations in release builds. They exclude the UI.

## Workspace catalog

SQLite now walks a pin index backwards, using the numeric row ID to break
ties. It can stop after 4,096 rows. Previously it read every conversation
and sorted the IDs before loading the selected rows. The selected rows
still sort by pin, recency and stable identity for display. Pagination
continues to follow numeric IDs. All pages and refreshes agreed in each
fixture below.

| Catalog | Earlier refresh | Updated refresh | Earlier → updated first page | Initial index build | Extra space |
| --- | ---: | ---: | ---: | ---: | ---: |
| 10,000 CLI sessions | 56.10 ms | 20.54 ms | 1.14 → 1.16 ms | 22.58 ms | 84 KiB |
| 50,000 CLI sessions | 213.40 ms | 21.61 ms | 1.15 → 1.08 ms | 175.30 ms | 412 KiB |
| 10,000 API sessions | 66.06 ms | 31.37 ms | 1.78 → 1.75 ms | 21.02 ms | 84 KiB |

The isolated harness ran the store methods with simplified `WorkspaceFacts`
and SQLite 3.54.1 in memory. Every 127th session was pinned. Every other
API session had a completed job with a 256-byte result. After warm-up,
we alternated versions for nine refresh pairs and 31 pairs of 256-row
pages. The build column is a single measurement on each populated database
after `VACUUM`. Space is the increase in occupied SQLite pages.

Provider scans now reuse prepared statements and compare each session
after restoring local titles, archive flags, pins and tags. Rescanning
512 unchanged sessions made zero changes in SQLite, down from 512.
The last column isolates the cost of maintaining the pin index.

| 512 sessions per transaction | Earlier | Updated | Updated without index |
| --- | ---: | ---: | ---: |
| New | 50.30 ms | 15.90 ms | 13.66 ms |
| Unchanged | 50.78 ms | 4.59 ms | 3.84 ms |
| Changed preview | 52.54 ms | 19.68 ms | 15.55 ms |

Each workload started with 1,024 CLI sessions. We rotated the three
versions over seven measured rounds after warm-up. Inserts used fresh
IDs each round. The changed rows received a different preview each time.

## Workflow picker

For the query `aaa`, scoring `baaa`, `a-a-a` and `caaa` in sequence
gave 55, 69 and 58. Skim 0.3.7 could carry a bonus from the middle entry
into the last one. Isolating the scoring matrix when the first query
character repeats restores the tie at 55. With two visible results,
`baaa` now keeps its place ahead of `caaa`.

For matrix scoring, the picker can stop at the last possible match for
the final query character. This helps when a match is in the metadata
and the command has a long unrelated suffix. The full entry length still
determines when Skim switches to its linear scorer.

| Search over 1,024 workflows | Earlier | Updated |
| --- | ---: | ---: |
| Metadata only, `build` | 1,276 µs | 820 µs |
| 1 KiB padding, `ops` | 30,902 µs | 1,210 µs |
| 1 KiB padding, `备份` | 367 µs | 113 µs |
| 1 KiB padding, `data` | 33,670 µs | 33,340 µs |
| 1 KiB padding, `DATA` miss | 107 µs | 114 µs |
| 8 KiB padding, `zone` | 2,861 µs | 3,010 µs |

The isolated harness used the [example's](../../../examples/workflow_picker.rs)
inputs and 15-row limit for 21 alternating pairs after warm-up. The padding
repeats `data`, so that query still scores almost the whole entry.
Visible rows agreed on the timing fixtures. In a separate comparison,
399,920 scores and misses matched independent full-entry scoring, including
Unicode and cases around the linear cutoff. Another 16,384 edits checked
visible rows and selection. Run the example for wall times and order hashes.

```sh
cargo run --locked --release --example workflow_picker
```

## History viewport

Two optional copy boundaries now use the archive's 16-bit column width.
On x86-64 each row's metadata shrank from 96 to 72 bytes. The saving is
384 bytes for 16 rows, 960 bytes for 40 rows and 3,072 bytes for 128 rows.
The public offsets still use `usize`. Across 3,136 comparisons, all fields
other than timings and delivery bytes agreed.

| Movement | Earlier per capture | Updated per capture | Pairs faster |
| --- | ---: | ---: | ---: |
| Same page | 109 ns | 113 ns | 16/32 |
| One row | 2,380 ns | 2,271 ns | 21/32 |
| Three rows | 3,617 ns | 3,468 ns | 23/32 |
| Eight rows | 6,450 ns | 6,155 ns | 21/32 |
| Full page | 39,978 ns | 36,652 ns | 21/32 |
| Separate 40-row page benchmark | 21,280 ns | 21,251 ns | 9/32 |

We repeated the [scroll and page benchmarks](round-5.md#history-viewport)
in 32 alternating pairs. Each process contributed the mean per-capture
time across corpora, heights and retention modes for each movement.
The separate page benchmark had nearly identical medians but ran slower
in 23 pairs. The byte savings were consistent.

## GIF disposal

When a GIF patch drawn on a blank canvas is cleared with `Background`, the
next frame can start with a blank canvas. Clearing the whole canvas has
the same effect, including when the encoded patch extends beyond it.
For 16 interlaced 32 × 24 patches on a 1,024 × 512 canvas, this avoids
15 copies of 2 MiB each. All 32 MiB of retained RGBA data still count
toward the decoder budget.

| Disposal | Earlier peak RSS | Updated peak RSS |
| --- | ---: | ---: |
| Background | 32,560 KiB | 3,284 KiB |
| Keep | 32,516 KiB | 32,468 KiB |

The table shows median Linux `VmHWM` in nine alternating pairs of fresh
processes after decoding and hashing all pixels. Most blank pages can
remain untouched on this system. RSS depends on the allocator and OS.
A separate comparison of 640 GIFs covering 2,606 frames found identical
decoded output.

Copy the [example](../../../crates/jterm_media/examples/gif_disposal.rs)
to the baseline and use the same encoded files for both builds.

```sh
cd crates/jterm_media
cargo build --locked --release --example gif_disposal
for mode in background keep; do
  cargo run --locked --release --example gif_disposal -- encode "$mode" "$mode.gif"
  cargo run --locked --release --example gif_disposal -- measure "$mode.gif"
done
```

## Regression checks

```sh
cargo test --locked --lib ten_thousand_conversations_page
cargo test --locked --lib reopening_indexes_existing_pins
cargo test --locked --lib cli_organization_is_source_qualified
cargo test --locked --lib workflows::picker
cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml history_page_copy_boundaries
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml --test gif
```
