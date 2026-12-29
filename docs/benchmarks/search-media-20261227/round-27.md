# Terminal scrolling, Unicode file searches, wide GIFs and API chats

[Round 26](round-26.md) at `2e47571` is the baseline. Each comparison
used optimized Rust 1.101.0 builds on the same logical CPU of a shared
x86-64 Linux host. Running order alternated within each series. A faster
pair means the updated build used less time. A negative change in time
means a reduction. The commands in each section exercise the repository
fixtures. Local harnesses collected the paired measurements.

* [Terminal scrolling](#cell-rows-after-a-scroll) took 487 → 135 ns
  to apply the next single edit on a 40-row screen in 64-byte replay.
  A second full redraw took 986 → 1,292 ns.
* [Quick Open](#quick-open) took 72–75% less time for six single
  Unicode characters absent from the Git tree in a repeat test.
  Longer searches on multilingual paths gave mixed results.
* [Wide GIFs](#narrow-gif-patches-on-wide-canvases) took 36.95 → 8.94 ms
  to decode a moving column. Peak resident memory fell from 32.3 to
  9.7 MiB. All 16 frames still count against the full 32 MiB budget.
* [Chat windows](#api-chat-windows-and-draft-edits) needed 122 Rust
  allocations to load 100 short messages, down from 224. Loading larger
  messages showed no consistent speedup.

## Cell rows after a scroll

After a single-row edit, the [receiver](../../../crates/jterm_engine/src/frame.rs)
can keep its private row table through a full, ordered scroll. It
checks each surviving row's cell allocation and wrap bit before
rotating the table. The last two output rows come from the patches
because one packet can finish a line and start the next one. A held
snapshot prevents rotation. Validation still precedes mutation.

The [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
produced 15,380 packets at 64 bytes. The table measures receipt of the
last update in each sequence. “One” means one changed row and “full”
means every row changed. Sequences can overlap within a recording.
Each value is the median of the per-process wall-clock medians on CPU 2,
with one warm-up pair and 15 alternating pairs.

| Viewport | Sequence | Count | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| 40 × 120 | One → full | 3,754 | 1,143.5 | 868.5 | 15/15 |
| 40 × 120 | One → full → one | 2,247 | 487 | 135 | 15/15 |
| 40 × 120 | One → full → full | 1,422 | 986 | 1,292 | 0/15 |
| 128 × 256 | One → full | 3,604 | 3,297.5 | 2,315.5 | 15/15 |
| 128 × 256 | One → full → one | 2,159 | 1,340 | 143 | 15/15 |
| 128 × 256 | One → full → full | 1,363 | 2,846 | 3,837 | 0/15 |

The next single edit avoids copying the shared producer table. A
second full redraw pays to release the private rows instead. Across
all packets, median receipt time fell from 13.16 to 11.60 ms at
40 rows (13/15) and 52.59 to 43.38 ms at 128 rows (9/15).
At 4,096 bytes no matching sequences occurred. Receipt rose from
0.263 to 0.305 ms at 40 rows and stayed near 0.642 ms at 128 rows.

Three separate allocation runs counted only receipt. At 64 bytes,
requests fell from 5,456 to 3,202 at 40 rows and 5,323 to 3,155 at
128 rows. Requested bytes fell from 4,403,456 to 2,203,552 and from
13,498,544 to 6,803,760, respectively. Retaining the previous
snapshot on every update left counts and bytes unchanged.

Both builds agreed on 9,984 scrolling steps, 4,608 alternating
updates and 73,728 raw deltas, including 54,350 rejected updates
that left the previous frame intact. All 13 [frame budget tests](../../../crates/jterm_engine/tests/frame_budget.rs)
passed. The new following-edit check observed one allocation on the
baseline and zero after the change. Both builds also reproduced the
three published replay hashes covering 1,447 packets.

Extract the recordings as linked above, then run from the repository root.
The example checks reconstruction after every packet. CSV columns
six and seven give receipt time in nanoseconds and the changed row count.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 40 120 captures/*.bin > packets-40.csv
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 128 256 captures/*.bin > packets-128.csv
```

## Quick Open

The [project scorer](../../../src/picker_query.rs) now locates the first
possible match once per path. For a non-ASCII character, it looks for
the final UTF-8 byte and verifies the entire character. A different
character can end in the same byte, even when the two encodings have
different lengths. On a collision it searches the original string for
the first exact match. No string slice starts at an unverified offset.

The same probe now covers single characters, longer queries and scans
where suffix caching has stopped. A cache miss passes its verified
position directly to the scorer. The complete path still determines
whether Skim's linear fallback applies. Filename bonuses and both tie
breakers use the original files.

A local release harness ran both versions of the ranking code on CPU 0
and compared the returned path list in order, with a limit of 24. The
[full results](round-27-picker.csv) give median thread CPU nanoseconds
per ranking after one warm-up pair. Each of two series started with a
different build. The Git tree used 41 and 37 pairs, the other snapshots
25 and 21. A further series measured 31 pairs for selected queries,
averaging nine rankings per sample. Blank columns indicate an unmeasured
series. The table below shows this last series.

* `git` contains all 5,479 paths at `2e47571`. All are ASCII.
* `multi` repeats five multilingual paths under `工作区/模块_00000`.
  The number varies per file. In `unique` the directory is
  `工作区/模块/数00000`, so even a suffix beginning at `数` varies.
* `shared` and `prefix` use `workspace/module_00000` and
  `workspace_00000/module` with the same mixed set of filenames.
  Each synthetic snapshot has 20,000 entries.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| git | `文` | 174.9 | 48.3 | -72.4% | 31/31 |
| git | `数` | 187.3 | 49.3 | -73.7% | 31/31 |
| git | `😃` | 184.3 | 48.9 | -73.5% | 31/31 |
| git | `一` | 205.4 | 50.7 | -75.3% | 30/31 |
| git | `é` | 190.3 | 49.4 | -74.1% | 31/31 |
| git | `模` | 176.9 | 48.4 | -72.6% | 31/31 |
| git | `文档` | 46.9 | 46.0 | -1.8% | 17/31 |
| git | `frame.rs` | 194.0 | 176.9 | -8.8% | 24/31 |
| git | `workflow` | 125.6 | 102.0 | -18.8% | 24/31 |
| git | `rs` | 943.2 | 942.0 | -0.1% | 17/31 |
| multi | `工作区` | 573.6 | 582.7 | 1.6% | 10/31 |
| multi | `模块_` | 482.9 | 538.2 | 11.4% | 8/31 |
| multi | `模块_002` | 660.1 | 630.6 | -4.5% | 19/31 |
| multi | `工作区数表` | 3,017.4 | 2,654.7 | -12.0% | 24/31 |
| multi | `数据导出` | 289.9 | 293.6 | 1.3% | 14/31 |
| multi | `数据表` | 1,059.6 | 1,136.1 | 7.2% | 11/31 |
| multi | `数户` | 308.9 | 329.1 | 6.5% | 16/31 |
| multi | `据` | 2,287.3 | 2,224.2 | -2.8% | 18/31 |
| multi | `表` | 1,836.5 | 1,851.7 | 0.8% | 16/31 |
| multi | `模` | 711.4 | 718.3 | 1.0% | 17/31 |
| multi | `一` | 374.0 | 197.0 | -47.3% | 30/31 |
| multi | `😃` | 394.0 | 211.6 | -46.3% | 29/31 |
| unique | `模块数表` | 2,686.8 | 2,966.0 | 10.4% | 9/31 |
| unique | `工作区数表` | 2,854.6 | 3,167.3 | 11.0% | 7/31 |
| unique | `模块_002` | 1,160.7 | 1,017.5 | -12.3% | 25/31 |
| unique | `数不知道表` | 1,420.4 | 1,137.0 | -20.0% | 26/31 |
| unique | `数据Z表` | 1,321.3 | 1,128.5 | -14.6% | 29/31 |
| shared | `worker_19999` | 888.1 | 804.6 | -9.4% | 24/31 |
| shared | `ww` | 1,354.0 | 1,182.3 | -12.7% | 27/31 |
| prefix | `ww` | 1,313.1 | 1,186.3 | -9.7% | 25/31 |
| prefix | `worker_19999` | 901.8 | 811.5 | -10.0% | 25/31 |
| prefix | `worker` | 972.8 | 1,025.5 | 5.4% | 16/31 |

The biggest and most consistent reduction was for absent non-ASCII
single characters. On Git paths each of the six searches took 73–77%
less time in the first two series and 72–75% less in the batch.
`文档` already used the byte probe in the baseline. The multilingual
sample took 46–47% less time for the two absent single characters
in the batch. Present characters like `表` still require ranking.

On `multi`, `工作区` and `数据导出` cost 11–20% more in the first
two series. The differences shrank to 1–2% in the batch. The
`模块_` batch still cost 11% more. Even one query can move in
opposite directions across the two multilingual snapshots.
`工作区数表` took 12% less time under numbered modules but 11% more
with the number after `数`. The ASCII controls also vary. Neither
the byte probe nor suffix reuse applies to an ASCII query.

For six queries beginning with `é`, `天` or `🙂`, a local differential
test inserted every Unicode scalar into a candidate. All 6,672,384
scores and misses matched fresh Skim matchers. Another 93,312 checks
varied case policy, path width, byte collisions and whether the
shortlist was full. Independent full sorts agreed on 102,400 rankings
at limits 1, 3, 12, 24 and 256. Another 3,145,728 comparisons checked
the cutoff rules against Skim. After 16,384 workflow query edits, both
the visible list and the selected workflow agreed with fresh searches.
The
[regression test](../../../src/picker_query.rs) covers byte collisions
before and after 32 consecutive cache misses and at the linear fallback.

```sh
cargo test --locked --lib project_first_match
cargo test --locked --lib project_suffix
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 2e47571 | cargo run --locked --release --example project_picker -- 文 数 一 é 模 😃 文档 frame.rs workflow rs md
```

## Narrow GIF patches on wide canvases

A 32 × 128 patch can mark every row of a 4,096 × 128 canvas as
occupied. The [GIF decoder](../../../crates/jterm_media/src/gif_animation.rs)
now keeps two column bounds alongside the row flags. At widths of
2,048 pixels or more, if the kept patches span at most a quarter of the
width, it copies just that span of occupied rows and clips pending
clears to it. A full clear resets the bounds. Partial clears may leave
them wider than necessary. No extra allocation is needed.

All fixtures retain 16 frames and 32 MiB of RGBA. On a 4,096 × 128
canvas, `wide-column` keeps the full-height patch as it moves five
columns per frame. `wide-sprite` clears moving patches over a fixed
42 × 24 image. `wide-keep` retains the moving patches and eventually
exceeds the quarter-width cutoff. The other wide cases start with a
full frame. The remaining fixtures use 1,024 × 512 pixels.

Local optimized builds on CPU 1 used 13 alternating pairs of fresh
processes. Each hashed pixels and delays during warm-up and averaged
two in-memory decodes including release with `CLOCK_THREAD_CPUTIME_ID`.
Hashes matched. Peak RSS is Linux `VmHWM` from seven separate pairs
using `measure`. Both columns report medians.

| Fixture | Thread CPU, earlier → updated (ms) | Peak RSS, earlier → updated (KiB) | Faster pairs |
| --- | ---: | ---: | ---: |
| `wide-column` | 36.950 → 8.939 | 33,048 → 9,920 | 13/13 |
| `wide-sprite` | 7.527 → 4.035 | 8,756 → 4,540 | 12/13 |
| `wide-keep` | 32.408 → 16.613 | 29,872 → 13,284 | 13/13 |
| `wide-inset` | 19.299 → 19.683 | 21,472 → 21,420 | 7/13 |
| `wide-half-width` | 31.127 → 31.439 | 27,788 → 27,832 | 6/13 |
| `wide-clipped` | 18.127 → 19.147 | 13,416 → 13,328 | 5/13 |
| `sprite` | 3.205 → 3.824 | 4,736 → 4,736 | 2/13 |
| `keep` | 18.604 → 17.465 | 18,516 → 18,480 | 10/13 |
| `background` | 3.364 → 3.444 | 3,240 → 3,192 | 7/13 |
| `strip` | 37.833 → 37.632 | 34,596 → 34,636 | 9/13 |

The largest control slowdown was `sprite`. Over 23 more pairs with
32 decodes per process, it took 2.070 → 2.081 ms (13 faster pairs).
`background` still had a higher median at 2.067 → 2.180 ms (14 faster).
With six decodes per process, `wide-clipped` took 14.855 → 14.627 ms
(14 faster). These controls show no consistent speedup.

A separate 13-pair run at 2,048 × 256, the minimum width for this
path, measured 27.671 → 12.192 ms on the column and 3.032 → 2.373 ms
on the moving sprite. The retained patches crossed the cutoff earlier.
Their median rose from 24.937 to 26.800 ms despite ten faster pairs.

A local differential run against `2e47571` matched 14,336 generated
GIFs, including 2,048 cases around the width and span cutoffs.
All 114,688 frames agreed on pixels and delays at the exact budget.
Both builds rejected each input one byte under budget, truncated by
one byte or cut in half. The [regression test](../../../crates/jterm_media/tests/gif.rs)
also checks against `image` at widths 2,047, 2,048 and 4,096.

On a separate set of 4,096 wide GIFs, both builds matched a scalar
reference that composited the palette indices before encoding. All
32,768 frames agreed, including interlaced, clipped and transparent
patches. The `image` decoder agreed on 4,035 files and reported
`image truncated` on 61. Both jterm revisions accepted those 61 and
matched the reference.

Another independent full-canvas compositor matched both revisions
on 48 GIFs and 864 frames, including off-screen coordinates of
65,535, missing palette entries and consecutive restores.

The [example](../../../crates/jterm_media/examples/gif_disposal.rs) uses
the Linux scheduler counter for thread CPU time.

```sh
cd crates/jterm_media
cargo test --locked --test gif
cargo build --locked --release --example gif_disposal
for mode in wide-column wide-sprite wide-keep wide-inset wide-half-width wide-clipped sprite keep background strip
do
  target/release/examples/gif_disposal encode "$mode" "/tmp/$mode.gif"
  target/release/examples/gif_disposal time "/tmp/$mode.gif"
  target/release/examples/gif_disposal measure "/tmp/$mode.gif"
done
```

## API chat windows and draft edits

The [history reader](../../../src/agent_workspace/store.rs) now builds
chat turns directly from SQLite. Only history pages need owned role strings
and sequence numbers. An answer too large for the remaining window can be
skipped without copying its body. The reader still waits for the matching
question, since an orphan answer might be replaced. A single
[chat snapshot](../../../src/ai/conversation.rs) gets one validation pass
before encoding and needs no ID set when its active ID matches.

A local optimized harness compared the store methods with `2e47571`
on CPU 3 using thread CPU time. Both sides used in-memory SQLite 3.54.1,
the application indexes and triggers, a fixed clock, simplified workspace
facts and no active job. Each run loaded a fresh window, saved its snapshot,
edited the draft and reloaded with the template. For each operation the
harness alternated execution order, warmed up once and checked every reply.
The table gives medians of six run medians and total faster pairs.
The Rust allocator counts were stable over seven separate pairs and
exclude SQLite's own allocations.

| Operation and stored messages | CPU, earlier → updated (µs) | Faster pairs | Rust allocations, earlier → updated |
| --- | ---: | ---: | ---: |
| Load, 2 × 32 B | 24.4 → 24.7 | 214/606 | 19 → 15 |
| Load, 100 × 32 B | 127.8 → 113.4 | 465/606 | 224 → 122 |
| Save, 100 × 32 B | 362.7 → 330.6 | 401/606 | 558 → 355 |
| Edit draft, 100 × 32 B | 177.8 → 158.0 | 431/606 | 336 → 233 |
| Reload, 100 × 32 B | 169.0 → 153.1 | 444/606 | 335 → 232 |
| Load, 100 × 8 KiB | 2,507 → 2,598 | 92/186 | 227 → 125 |
| Edit draft, 100 × 8 KiB | 3,457 → 3,562 | 99/186 | 339 → 236 |
| Reload, 100 × 8 KiB | 3,227 → 3,981 | 90/186 | 338 → 235 |
| Load, 12 × 256 KiB | 3,049 → 3,074 | 92/186 | 29 → 19 |
| Edit draft, 12 × 256 KiB | 3,970 → 3,998 | 88/186 | 40 → 29 |

Short full windows benefited most. Larger bodies showed no consistent
speedup. With 12 × 256 KiB, four messages fit the 1 MiB window. Avoiding
copies of the next pair reduced requested Rust bytes per load from
3,410,655 to 2,886,128. A separate experiment reserving a JSON byte
buffer increased load time for 100 × 8,190 bytes of Chinese text from
4.55 to 5.86 ms over 31 pairs. That experiment was discarded. In a
separate 31-pair run the final code took 3.61 → 3.78 ms on that input
(10 faster pairs).

An independent comparison matched 5,632 page requests, 512 loads and
512 draft writes, including 698 exact page errors and 37 rollbacks.
Cases covered invalid UTF-8, wrong column types, repeated answers,
orphan turns and oversized pairs. Separate checks matched 2,160 saves,
1,152 restores, 32,238 decoder inputs, 30,064 histories and 352 snapshot
combinations. Escaped JSON also agreed at the 8 MiB boundary and one
byte on either side. The repository benchmark measures wall time.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --lib ai::conversation::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```
