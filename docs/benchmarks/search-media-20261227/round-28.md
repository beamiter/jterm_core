# Consecutive scrolls, repeated filenames, wide GIFs and long messages

[Round 27](round-27.md) at `3dd9283` is the baseline. Both builds in
each comparison used Rust 1.101.0 with optimizations and the same
logical CPU on a shared Linux x86-64 host. The order alternated.
Timing tables give medians. A faster pair means less time on the
updated build. A negative time change means a reduction. Local
harnesses collected the paired measurements. The command blocks
exercise the corresponding repository fixtures.

* [Terminal scrolling](#consecutive-terminal-scrolls) required 65–66%
  fewer receiver allocations on the 64-byte recordings. The second
  full update after a one-row edit took 38–44% less time, while the
  third update in a run of full redraws cost 9–10% more.
* [Quick Open](#quick-open-filename-bonuses) took 55.5% less time to
  rank 20,000 multilingual paths for `数据表` in the batch test with
  five repeating filenames. When each filename had its own number,
  the same query cost 3% more.
* [Wide GIFs](#sparse-gif-rows-on-wide-canvases) took 48.53 → 19.95 ms
  to decode 16 frames with patches on opposite sides. The decoder
  uses the same amount of scratch space.
* [API chat submission](#api-chat-text-and-submission-checks) took
  50% less time to validate 100 large Chinese messages and start
  a submission in a local SQLite benchmark. Reloading large ASCII
  messages cost 14% more, with 92 faster pairs out of 186.

## Consecutive terminal scrolls

In [Round 27](round-27.md#cell-rows-after-a-scroll), a receiver that had
just applied one full update after a single-row edit switched back to
the producer's table on a second full update. It released every private
row even if the screen had simply scrolled again.

The [receiver](../../../crates/jterm_engine/src/frame.rs) now checks
each complete, ordered update for a one-line scroll whenever it has
exclusive access to the rows. Every reused row must match the incoming
cell allocation and wrap bit. A packet can finish one line and start
another, so the last two output rows always come from the patches.
Private underline and grapheme tables check their own shifted entries
before rotating. A retained snapshot still prevents in-place changes.

The [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
produced 15,380 packets at 64 bytes. Each row below times receipt of
the last update in the sequence. “One” changes one row and “full”
changes every row. Sequences can overlap within a recording.
On CPU 2, each build ran once to warm up, then 15 alternating pairs
of fresh processes. Values are medians of the per-process wall-clock
medians. The renderer and display were outside the measurement.

| Viewport | Sequence | Count | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| 40 × 120 | One → full | 3,754 | 885 | 830 | 15/15 |
| 40 × 120 | One → full → full | 1,422 | 1,295 | 798 | 15/15 |
| 40 × 120 | One → full → one | 2,247 | 139 | 138 | 7/15 |
| 40 × 120 | Full → full | 4,910 | 414.5 | 465.5 | 0/15 |
| 40 × 120 | Full → full → full | 3,282 | 365 | 401.5 | 0/15 |
| 128 × 256 | One → full | 3,604 | 2,380.5 | 2,233 | 15/15 |
| 128 × 256 | One → full → full | 1,363 | 3,891 | 2,182 | 15/15 |
| 128 × 256 | One → full → one | 2,159 | 146 | 144 | 12/15 |
| 128 × 256 | Full → full | 4,614 | 854 | 933 | 1/15 |
| 128 × 256 | Full → full → full | 3,033 | 732 | 797 | 0/15 |

The second full update after an edit benefited most. Longer runs of
full updates cost more per packet. Across all packets the median sum
of receive intervals was 13.97 → 12.77 ms at 40 rows (10/15) and
53.46 → 43.66 ms at 128 rows (9/15). With 4,096-byte packets,
neither viewport saw the target sequence. Receive intervals summed to
0.260 → 0.315 ms at 40 rows and 0.725 → 0.711 ms at 128 rows.
Elapsed sums include interruptions on a shared host. The 40-row,
64-byte median for delta creation plus receipt rose from 32.0 to
54.5 ms despite seven faster pairs. Overall replay time showed no
reliable improvement.

A further nine pairs at 64 bytes used the thread CPU clock, including
the cost of reading it per packet. The final step of one → full → full
took 1,562 → 1,034.5 ns at 40 rows and 4,164 → 2,444 ns at 128 rows,
both 9/9. The final step of three full updates took 589 → 625 ns
and 973 → 1,035 ns, both 0/9. At 40 rows the CPU sum for delta
creation plus receipt was 59.18 → 56.72 ms (5/9).

In three separate runs, the number of allocations during receipt
at 64 bytes fell from 3,202 to 1,081 at 40 rows and 3,155 to 1,090
at 128 rows. Requested bytes fell from 2,203,552 to 769,616 and from
6,803,760 to 2,421,792 respectively. Counts and bytes were unchanged
when each update held the previous snapshot or packets contained
1,024 or 4,096 bytes.

The [regression test](../../../crates/jterm_engine/tests/frame_budget.rs)
detaches all three tables, rejects a duplicate row and checks that the
original frame remains intact. Following two consecutive scrolls, the
next decorated edit required three allocations on the baseline and
zero on the updated receiver. Holding a snapshot restored sharing with
the producer on a subsequent scroll.

Each replay checked the reconstructed frame against the producer
after every packet. Both builds reproduced all three published hashes
for the 1,024- and 4,096-byte packets. They also agreed on 13,312 steps with
runs of up to five scrolls, 9,984 steps mixing edits with individual
scrolls, 4,608 alternating updates and 73,728 raw deltas. Rejections
left the previous frame intact in all 54,350 invalid raw cases.

Extract the recordings as linked above, then run from the repository
root. In the CSV output the sixth field gives receipt time in nanoseconds
and the seventh gives the changed row count.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 40 120 captures/*.bin > packets-40.csv
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 128 256 captures/*.bin > packets-128.csv
```

## Quick Open filename bonuses

Many directories can have the same basename even when their paths
score differently. In a [project scan](../../../src/vim9_project.rs)
for a non-ASCII query, a 16-entry table borrows the last name in
each slot and remembers its bonus. The table stores both matches and
misses. It checks the entire native filename before reuse, including
any invalid UTF-8. The two middle bytes, last byte and length select a
slot. Two names that map to the same slot can replace each other.

Names longer than 128 bytes or no longer than the query go directly
to the classifier. The table stops probing after 32 consecutive
unsuccessful lookups. ASCII queries retain their byte filter.
The exact-name cutoff still compares the basename directly. Each
surviving path gets its own display score and tie breakers.

The [measurements](round-28-picker.csv) compare ordered results for up
to 24 files. An optimized local harness ran both versions in one process
on CPU 0 and timed the ranking call with the thread CPU clock. Each
series discards a warm-up pair. Two series started in opposite orders
and timed one ranking at a time, with 41 and 37 pairs on Git paths,
25 and 21 elsewhere. A third series averaged nine rankings per sample
for 31 more pairs on selected cases. CSV time columns use nanoseconds
per ranking. Empty fields denote an unmeasured series.

* `git` contains all 5,481 paths from `3dd9283`. Every path is ASCII.
* `multi` repeats five multilingual files in numbered modules.
  `unique` puts the number **after** the first possible match for
  `数`, so an unchanged basename can have a different scoring suffix.
* `shared` and `prefix` put numbers in `workspace/module_00000` and
  `workspace_00000/module`, respectively.
* `names1`, `names8`, `names32` and `names20000` cycle through that
  many filenames of the form `数据_00000_报表.rs` under different
  modules. Each synthetic snapshot has 20,000 paths.

The table shows selected results from the nine-ranking samples.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| git | `文` | 40.5 | 43.8 | 8.1% | 13/31 |
| git | `文档` | 37.6 | 42.8 | 13.7% | 12/31 |
| git | `frame.rs` | 169.3 | 177.7 | 5.0% | 16/31 |
| git | `workflow` | 129.6 | 116.3 | -10.3% | 18/31 |
| git | `rs` | 942.7 | 932.0 | -1.1% | 17/31 |
| git | `md` | 356.5 | 359.1 | 0.7% | 15/31 |
| multi | `工作区` | 528.3 | 334.7 | -36.6% | 29/31 |
| multi | `模块_` | 405.5 | 318.2 | -21.5% | 30/31 |
| multi | `模块_002` | 543.5 | 467.8 | -13.9% | 27/31 |
| multi | `工作区数表` | 2,804.8 | 2,595.7 | -7.5% | 24/31 |
| multi | `数据导出` | 271.6 | 251.3 | -7.5% | 17/31 |
| multi | `数据表` | 1,055.1 | 469.3 | -55.5% | 31/31 |
| multi | `数表r` | 1,046.1 | 427.6 | -59.1% | 31/31 |
| multi | `数据.rs` | 1,328.2 | 483.1 | -63.6% | 31/31 |
| multi | `表.RS` | 1,321.8 | 665.3 | -49.7% | 31/31 |
| multi | `导出数表` | 860.8 | 461.8 | -46.4% | 31/31 |
| multi | `数据` | 250.9 | 277.4 | 10.6% | 13/31 |
| multi | `数户` | 352.0 | 399.3 | 13.4% | 9/31 |
| multi | `据` | 2,057.4 | 1,655.3 | -19.5% | 28/31 |
| multi | `表` | 1,756.8 | 1,329.9 | -24.3% | 28/31 |
| multi | `模` | 699.4 | 373.9 | -46.5% | 31/31 |
| multi | `rs` | 1,155.3 | 1,233.0 | 6.7% | 12/31 |
| unique | `模块数表` | 2,979.4 | 2,458.7 | -17.5% | 22/31 |
| unique | `工作区数表` | 3,065.3 | 2,868.7 | -6.4% | 19/31 |
| unique | `模块_002` | 953.3 | 1,004.9 | 5.4% | 11/31 |
| unique | `数不知道表` | 1,197.8 | 1,171.5 | -2.2% | 16/31 |
| unique | `数据Z表` | 1,254.3 | 1,392.4 | 11.0% | 13/31 |
| shared | `worker_19999` | 838.0 | 886.7 | 5.8% | 10/31 |
| shared | `wkr` | 2,332.0 | 2,565.1 | 10.0% | 6/31 |
| shared | `ww` | 1,256.1 | 1,385.8 | 10.3% | 8/31 |
| shared | `rs` | 2,378.6 | 2,624.0 | 10.3% | 8/31 |
| prefix | `ww` | 1,356.3 | 1,380.7 | 1.8% | 12/31 |
| prefix | `worker_19999` | 846.2 | 843.5 | -0.3% | 16/31 |
| prefix | `rs` | 2,171.6 | 2,407.8 | 10.9% | 8/31 |
| names1 | `数据表` | 1,777.4 | 570.5 | -67.9% | 31/31 |
| names1 | `模块_` | 352.1 | 336.4 | -4.5% | 23/31 |
| names1 | `表.RS` | 2,260.1 | 1,136.0 | -49.7% | 31/31 |
| names8 | `数据表` | 3,006.0 | 1,905.5 | -36.6% | 31/31 |
| names8 | `模块_` | 342.5 | 344.4 | 0.6% | 21/31 |
| names8 | `表.RS` | 2,294.5 | 1,123.7 | -51.0% | 30/31 |
| names32 | `数据表` | 3,017.8 | 3,117.9 | 3.3% | 8/31 |
| names32 | `模块_` | 356.1 | 356.7 | 0.2% | 13/31 |
| names32 | `表.RS` | 2,221.0 | 2,319.5 | 4.4% | 10/31 |
| names20000 | `数据表` | 3,117.9 | 3,216.3 | 3.2% | 13/31 |
| names20000 | `模块_` | 349.0 | 355.1 | 1.8% | 15/31 |
| names20000 | `表.RS` | 2,322.9 | 2,168.4 | -6.6% | 21/31 |

In a separate instrumented build, `工作区` and `模块_` each needed
20,000 filename decisions on `multi`, with only five full classifications.
For `数据表`, 19,965 out of 19,970 lookups reused a result. All three
queries took less time in each run order. Two shorter queries, `数据`
and `数户`, cost 11% and 13% more in the batch. The first needed just
72 lookups, while the second never reached the filename classifier.
Their timings varied in the two single-ranking series.

With `数据表` on the numbered filenames, the cache served 19,999
of 20,000 decisions with one name and 19,992 with eight. The two
middle bytes distinguish adjacent numbers even when the prefix and
extension are identical. With 32 or 20,000 names, there were no hits
before the cache stopped probing. In both cases the batch took about
3% more time. The table is local to one call and borrows every key.

ASCII queries skip the table, yet the batch cost of `rs` rose by 10–11%
on `shared` and `prefix`. On Git paths it fell by 1%. A separate trial
moved the ASCII decision outside the file loop. In that build, `rs` on
`shared` still cost 4.5% more than the baseline and `frame.rs` on Git
paths cost 20.3% more. We discarded the trial. Its measurements are
separate from the CSV, which compares the two shipped implementations.

A separate Unix check varied every byte pair in six layouts and
compared 12,582,912 classifications with a scalar reference. This
included 9,068,544 checks of invalid UTF-8. Another 6,720 full sorts
used independent display paths, repeated basenames, trailing slashes,
dot components and invalid bytes at seven result limits. An additional
102,400 randomized ranking checks used fresh Skim matchers and full
sorting. The ordered results agreed throughout.

```sh
cargo test --locked --lib filename_bonus
cargo test --locked --lib repeated_unicode_filenames
cargo test --locked --lib undecodable_basename
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 3dd9283 | cargo run --locked --release --example project_picker -- 文 数 frame.rs workflow rs md
```

## Sparse GIF rows on wide canvases

Moving sprites may leave a large gap between the leftmost and
rightmost retained pixels. From 2,048 pixels wide, the
[GIF decoder](../../../crates/jterm_media/src/gif_animation.rs) now
divides each row into eight bands. The existing byte per row records
which bands might contain retained pixels. If at most half the bands
across the canvas are marked, the decoder copies only those bands
and clips each copy to the exact horizontal bounds of kept patches.
It clears just the intersection with any pending disposal. Full-width
clears reset the row masks. Partial clears can overestimate occupancy.
Narrower canvases still use whole-row flags.

The [fixtures](../../../crates/jterm_media/examples/gif_disposal.rs)
retain 16 RGBA frames at exactly 32 MiB. The `keep` cases move a
32 × 24 patch by 89 columns and 91 rows per frame, with clipping.
The `wide-sides` case alternates between two full-height strips near
opposite edges. The `wide-column` control stays within one band.
Summing the copy ranges from the patch geometry gives the following
byte counts for the 15 transfers between frames. These exclude patch
writes, zero initialization and allocator behavior.

| Fixture | Canvas | Earlier bytes | Updated bytes |
| --- | --- | ---: | ---: |
| `medium-keep` | 2,048 × 256 | 19,466,792 | 2,686,788 |
| `wide-keep` | 4,096 × 128 | 9,284,680 | 3,906,200 |
| `wide-sides` | 4,096 × 128 | 29,376,512 | 6,897,664 |
| `wide-column` | 4,096 × 128 | 514,560 | 514,560 |

A local harness used 13 alternating pairs of fresh processes on CPU 1.
Each process checked the frame and delay hash during warm-up and then
averaged two in-memory decodes including release. The table gives
median thread CPU times. Seven separate process pairs measured median
peak RSS via Linux `VmHWM`. Unprefixed controls use 1,024 × 512 pixels.

| Fixture | Earlier → updated (ms) | Faster pairs | Earlier → updated RSS (KiB) |
| --- | ---: | ---: | ---: |
| `medium-keep` | 33.378 → 16.029 | 12/13 | 22,572 → 12,832 |
| `wide-keep` | 25.915 → 18.878 | 10/13 | 13,376 → 10,084 |
| `wide-sides` | 48.526 → 19.952 | 13/13 | 31,924 → 17,580 |
| `wide-column` | 11.443 → 11.644 | 6/13 | 9,908 → 9,912 |
| `wide-sprite` | 5.757 → 6.502 | 6/13 | 4,428 → 4,480 |
| `wide-clipped` | 31.013 → 24.875 | 6/13 | 13,328 → 13,380 |
| `wide-half-width` | 48.352 → 51.447 | 5/13 | 27,860 → 27,836 |
| `wide-inset` | 33.929 → 30.111 | 6/13 | 21,472 → 21,376 |
| `keep` | 24.767 → 26.275 | 5/13 | 18,556 → 18,516 |
| `sprite` | 4.063 → 5.282 | 4/13 | 4,776 → 4,680 |
| `background` | 4.277 → 4.553 | 6/13 | 3,236 → 3,240 |

The shorter runs varied on controls. The largest slowdown, `sprite`,
was 30% despite using the narrower canvas path in both builds.
Another 13 pairs per control averaged 16 decodes per process for
the moving sprites and `background`, and five for `wide-column`.

| Control | Earlier → updated (ms) | Faster pairs |
| --- | ---: | ---: |
| `sprite` | 4.465 → 4.602 | 5/13 |
| `background` | 4.270 → 4.942 | 4/13 |
| `wide-sprite` | 5.700 → 5.337 | 8/13 |
| `wide-column` | 11.718 → 11.871 | 6/13 |

The [regression test](../../../crates/jterm_media/tests/gif.rs)
checks the half-occupied threshold, one extra band on a single row,
non-divisible widths, clipped patches and temporary overlays.
The `image` decoder agreed on all 55 non-interlaced frames. For the
interlaced variant it reported a truncated image at the first solid
9 × 7 patch. Both jterm builds match the expected pixels, so that
variant uses a separate full-canvas reference.

An external test exercised all 256 masks at eight widths, including a
2,047-pixel control. Both builds and an independent full-canvas
compositor agreed on 2,048 GIFs and 26,624 frames, including delays.
Both builds rejected each file one byte below its budget and with
the last byte removed. Another 4,096 wide GIFs matched a compositor
built from the raw palette indices. A separate comparison against
`3dd9283` reproduced pixels and delays for 14,336 generated GIFs
with 114,688 frames. Both versions rejected each of those files at
one byte below budget, one byte short and half length.

```sh
cd crates/jterm_media
cargo test --locked --test gif
cargo build --locked --release --example gif_disposal
samples=$(mktemp -d)
for mode in medium-keep wide-keep wide-sides wide-column wide-sprite wide-clipped wide-half-width wide-inset keep sprite background
do
  target/release/examples/gif_disposal encode "$mode" "$samples/$mode.gif"
  target/release/examples/gif_disposal time "$samples/$mode.gif"
  target/release/examples/gif_disposal measure "$samples/$mode.gif"
done
cd ../..
```

## API chat text and submission checks

The [history reader](../../../src/agent_workspace/store.rs) now uses
`simdutf8` for SQLite text fields of 512 bytes or more in messages,
catalog rows, templates and drafts. Shorter fields, invalid bytes and
non-text values follow the original SQLite conversion path. This keeps
the column errors and UTF-8 offsets. Starting a submission checks the
same rows and pair boundaries as a load. It records the presence of
each message without copying its body.

A local optimized harness on CPU 3 compared thread CPU time against
`3dd9283`. Both sides used in-memory SQLite 3.54.1 with the application
indexes and triggers, a fixed clock and nonce, simplified workspace facts
and a fixed owner check. There was no live job. Each sample reset the
row before timing and compared replies afterwards. A load started with
an empty template. The other operations used a saved snapshot. ASCII
messages were zero-padded numbers. Han and emoji messages repeated
`中` and `💬`, respectively.

Six series alternated order within each pair and switched starting
builds between series. Each discarded a warm-up pair. Times below are
medians of the six series medians. Faster pairs count all measured
samples.

| Operation | Messages × bytes | Earlier → updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Load | 2 × 32 ASCII | 25.6 → 26.1 | +1.9% | 162/606 |
| Reload | 100 × 32 ASCII | 126.9 → 130.2 | +2.6% | 285/606 |
| Edit draft | 100 × 32 ASCII | 130.4 → 140.4 | +7.7% | 258/606 |
| Submit | 100 × 32 ASCII | 203.0 → 192.4 | -5.2% | 375/606 |
| Reload | 100 × 33 Han | 144.0 → 133.5 | -7.3% | 389/606 |
| Submit | 100 × 33 Han | 225.4 → 203.3 | -9.8% | 400/606 |
| Load | 100 × 8,190 Han | 3,408.7 → 1,918.9 | -43.7% | 158/186 |
| Reload | 100 × 8,190 Han | 3,991.5 → 2,110.4 | -47.1% | 179/186 |
| Edit draft | 100 × 8,190 Han | 5,798.0 → 3,623.5 | -37.5% | 155/186 |
| Submit | 100 × 8,190 Han | 4,431.1 → 2,204.5 | -50.2% | 174/186 |
| Reject stale submission | 100 × 8,190 Han | 5,200.6 → 1,661.8 | -68.0% | 170/186 |
| Reload | 100 × 8,192 Emoji | 7,080.4 → 4,732.8 | -33.2% | 145/186 |
| Edit draft | 100 × 8,192 Emoji | 7,581.9 → 5,403.8 | -28.7% | 151/186 |
| Load | 100 × 8,192 ASCII | 1,972.8 → 1,912.1 | -3.1% | 88/186 |
| Reload | 100 × 8,192 ASCII | 2,754.0 → 3,130.6 | +13.7% | 92/186 |
| Edit draft | 100 × 8,192 ASCII | 4,417.4 → 4,539.9 | +2.8% | 100/186 |
| Submit | 100 × 8,192 ASCII | 2,565.9 → 2,684.0 | +4.6% | 117/186 |
| Submit | 12 × 262,144 ASCII | 4,517.4 → 3,362.2 | -25.6% | 127/186 |
| Reload | 4 × 262,143 Han | 9,498.8 → 4,344.1 | -54.3% | 163/186 |
| Submit | 4 × 262,143 Han | 8,948.3 → 4,041.0 | -54.8% | 172/186 |

The largest repeatable gains came from large non-ASCII text. Short
windows and ASCII inputs gave mixed results. Seven separate pairs
counted Rust allocations outside SQLite. Submitting with 100 messages
of 8,190 bytes reduced requests from 224 to 118 and requested bytes
from 1,655,991 to 828,927. With 12 messages of 256 KiB, four fit the
1 MiB window. Requested bytes fell from 2,099,271 to 1,050,567.
Loads and draft edits kept the same allocation counts.

A local differential test matched all 573,440 SQLite TEXT and BLOB
conversions, including malformed strings and offsets on either side
of 512 bytes. Both revisions agreed on 5,005 submission attempts,
including 4,835 rejections. The checks compared replies and persisted
state after conflicts, malformed rows and incomplete pairs. A further
5,632 page reads, 512 loads, 512 draft writes, 1,152 restoration
combinations and 2,160 saves agreed, including error and rollback paths.

The [repository benchmark](../../../src/agent_workspace/store.rs)
includes 100 Han messages of 8,190 bytes each. It measures elapsed
time with a file-backed store.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```
