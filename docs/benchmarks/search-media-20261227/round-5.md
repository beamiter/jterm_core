# Scrolling, workflow searches, catalog loading and GIF decoding

The baseline is [Round 4](round-4.md) (`755a3dc`). Each comparison
alternated execution order on a shared Linux x86-64 machine. CPU times
measure the operation in isolation. They exclude GUI rendering.

## History viewport

The layout remembers up to 128 rows of reference boundary information.
When scrolling by one row, only the incoming row needs another lookup.
The extra canvas row beyond the mask stays uncertain until it enters
the viewport. A new layout starts with an empty cache.

| Movement | Earlier CPU per capture | Updated CPU per capture |
| --- | ---: | ---: |
| Same page | 272 ns | 118 ns |
| One row, previous page released | 1,144 ns | 1,010 ns |
| One row, previous page held | 4,260 ns | 4,132 ns |
| Three rows | 4,095 ns | 4,030 ns |
| Eight rows | 7,137 ns | 7,163 ns |
| Full page | 41,664 ns | 43,756 ns |

For each process we divided `thread_cpu_ns` by `iterations` and averaged
across corpora, heights (16, 40 and 128) and both retention modes unless
specified. The table reports the median of 24 pairs. Repeated captures were
faster in all 24 pairs. The alternating full-page jump took 5.0% longer.
The separate 40-row page benchmark took 0.8% less time. Every non-timing
field agreed across all 90 scroll and eight page cases.

```sh
for mode in viewport-scroll viewport-pages; do
  cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
    --example history_operation_baseline -- "--$mode"
done
```

## Workflow picker

Typing `aa` followed by `a` in a library containing `baaa`, `caaa` and
`abc-a-a` could select a different workflow than pasting `aaa`. A fresh
Skim scorer per query makes both paths select `abc-a-a`. The picker also
remembers one previous query, its candidate flags and the visible row
indices. The immutable workflow list stays shared between searches.

A short subsequence check rejects misses before Skim expands an entry to
Unicode scalars. This helps selective queries more than queries matching
every row. For long pastes the check stops after eight scalars. The scorer
still processes the entire bounded query.

| Search over 1,024 workflows | Earlier thread CPU | Updated thread CPU |
| --- | ---: | ---: |
| Metadata only, `dply` | 142 µs | 51 µs |
| Metadata only, `build` | 1,325 µs | 1,420 µs |
| 1 KiB template padding, `zone` | 2,424 µs | 241 µs |
| 1 KiB template padding, `备份` | 2,658 µs | 431 µs |
| 1 KiB template padding, `ops` | 23,987 µs | 26,197 µs |
| 8 KiB template padding, `tools` | 17,966 µs | 758 µs |

The isolated release harness used 21 paired runs after warm-up with a
15-row cap. Visible results agreed for the timing fixtures. Backspacing
from `opsz` to the immediately preceding `ops` with 1 KiB padding took
less than 1 µs, down from about 24 ms. This measures a cache hit. A
separate run of 16,384 mixed Unicode edits checked visible rows and
selection against a fresh baseline picker after every change.

The [example](../../../examples/workflow_picker.rs) prints median **wall**
times and row-order hashes. Copy it to the baseline before comparing.
Use the same compiler for both builds.

```sh
cargo run --locked --release --example workflow_picker
```

## Workspace catalog

A page reads each conversation together with its optional API job, then
counts all conversations. Refresh first selects at most 4,096 numeric IDs
in pinned-first order, keeping large payloads out of the sort. Admission
receipts and snapshot identity are checked when building each result.

| Operation | Earlier → updated SQL statements | Earlier → updated thread CPU |
| --- | ---: | ---: |
| API page of 256 | 642 → 2 | 8.52 → 2.75 ms |
| API refresh of 4,096 | 10,241 → 1 | 247.67 → 95.63 ms |
| CLI page of 256 | 2 → 2 | 1.12 → 1.53 ms |
| CLI refresh of 4,096 | 1 → 1 | 98.25 → 54.66 ms |

The isolated harness used the store queries and hydration methods with a
simplified `WorkspaceFacts` model and SQLite 3.54.1 in memory. Each catalog
had 10,000 records, every 127th pinned. In the API fixture every other
record had a 256-byte result. Half those jobs were running and half had
completed. Counts follow the executed SQL branches. Times are medians of
nine alternating pairs. The extra join costs time on CLI-only pages.
All 40 pages and the refresh agreed in each of four fixtures, including
idle API conversations and a variant with 4 KiB results.

## GIF decoding

The decoder reads complete rows in batches of at most 16 KiB of palette
indices. A clipped patch still consumes and validates every encoded row.
The pixel budget and frame limits are unchanged. One-row reads previously
reported a complete 3 × 4 interlaced solid-color GIF as truncated. Both
Pillow and ImageMagick confirmed the twelve pixels returned by the new
decoder. A separate test still rejects a short final batch, even when
the missing row is entirely outside the canvas.

| Canvas and encoded frames | Earlier peak RSS | Updated peak RSS |
| --- | ---: | ---: |
| 4096 × 2048, full | 42,648 KiB | 34,688 KiB |
| 31 × 17, 4096 × 2048 patch | 9,884 KiB | 1,864 KiB |
| 2048 × 2048, two full frames | 38,684 KiB | 34,744 KiB |
| 4096 × 2048, interlaced | 42,652 KiB | 34,592 KiB |

The table shows median Linux process `VmHWM` after decoding and hashing
the animation in nine pairs of fresh processes. Eight fixtures had matching
pixel hashes. The interlaced fixture took 4.8% more CPU time and the
noninterlaced full frame took 9.5% less in two further decodes per process.

Generate the file separately with the locked GIF encoder, using palette
entries (15, 40, 250) and (15, 255, 100). Set each index to
`(i / 17 + i / frame_width + frame_number) % 2` with integer division
and zero-based indices in encoded order. Use Keep disposal and make index
one transparent in the second frame. Set the retained budget to four
bytes per canvas pixel per frame.

## Regression checks

```sh
cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml viewport_reference_mask
cargo test --locked --lib workflows::picker
cargo test --locked --lib catalog_and_search_agree
cargo test --locked --lib ten_thousand_conversations_page
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml --test gif
```
