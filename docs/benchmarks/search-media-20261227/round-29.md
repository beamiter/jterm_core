# Consecutive redraws, short queries, sparse GIFs and chat replies

[Round 28](round-28.md) at `0e09884` is the baseline. Each experiment
alternated the two optimized builds on the same logical CPU of a
shared Linux x86-64 host, using Rust 1.101.0. The tables give medians.
A faster pair means the current build took less time. Times refer to
the operations listed, excluding rendering and user input.

* [Terminal frames](#shared-rows-in-consecutive-full-updates) took
  10–17% less wall time to receive the last of three consecutive full
  updates on 64-byte packets. Single-row updates took 3–4 ns longer.
  The overall replay time showed no consistent change.
* [Quick Open](#short-quick-open-queries) took 10–16% less thread CPU
  time for `ww` on two 20,000-path workspace layouts across two batch
  orders. On the Git tree, `rs` cost 5–7% more in batches.
* [GIF decoding](#sparse-gif-copies-at-ordinary-widths) took 38.5%
  less thread CPU time on a 1,024-pixel canvas with moving patches.
  Clearing half the width in a separate test took 2.6% longer.
* [API chat](#large-api-chat-replies) used 40.9% less thread CPU time to
  load 100 plain ASCII messages of 8,192 bytes each, and 24.4% less
  to reload them. With a newline at the very end, loads cost 6.9% more.

## Shared rows in consecutive full updates

In [Round 28](round-28.md#consecutive-terminal-scrolls), the third of
three full updates became slower. A separate replay checked whether the
receiver still shared the producer's previous row table before that
third update. It did in 2,288 of 3,282 cases at 40 rows and 2,127 of
3,033 at 128 rows. Checking the reference count alone before trying
to rotate the table showed no consistent gain in five pairs.

The [receiver](../../../crates/jterm_engine/src/frame.rs) now checks
patch order, row width, cell allocation identity and wrap bits in one
pass when the old table is shared and the producer's new table is
available. A mismatch falls back to normal validation. Cursor and
decoration checks still precede publication. A private table can still
rotate on a verified scroll. Only exclusive access permits mutation.

The [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
produced 15,380 packets at 64 bytes. “One” changes one row and “full”
changes every row. Sequences may overlap within a recording. Each
value times receipt of the last update, excluding rendering. After one
warmup per build, 15 pairs of fresh processes alternated order on
CPU 2. Values are medians of the per-process wall-clock medians.

| Viewport | Sequence | Count | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| 40 × 120 | Full → full → full | 3,282 | 385 | 346 | 14/15 |
| 40 × 120 | Full → full | 4,910 | 446 | 445 | 9/15 |
| 40 × 120 | One → full → full | 1,422 | 799 | 802 | 5/15 |
| 40 × 120 | One | 5,035 | 148 | 152 | 1/15 |
| 128 × 256 | Full → full → full | 3,033 | 787 | 654 | 15/15 |
| 128 × 256 | Full → full | 4,614 | 896 | 866.5 | 12/15 |
| 128 × 256 | One → full → full | 1,363 | 2,154 | 2,182 | 4/15 |
| 128 × 256 | One | 5,140 | 156 | 159 | 5/15 |

Among triples that still shared the previous table, the final update
took 356 → 314 ns and 749 → 593 ns, both 15/15. Single-row edits
cost slightly more. Across all packets, receive intervals summed to
9.94 → 9.66 ms and 23.35 → 23.50 ms, both 8/15. Total replay time
showed no consistent improvement.

Nine further pairs using the thread CPU clock, including the cost of
reading it per packet, showed less change at 40 rows. Across all
triples of full updates, the last step took 607 → 604 ns (6/9)
and 998 → 934 ns (9/9). For one → full → full the corresponding
figures were 1,018.5 → 1,047 ns and 2,476 → 2,483 ns, both 2/9.

Three runs per configuration matched allocation counts and bytes on
every packet, including retained snapshots and larger packets. With
64-byte packets and no extra snapshot, the receiver still allocated
1,081 times (769,616 bytes) at 40 rows and 1,090 times (2,421,792
bytes) at 128 rows. Both builds reconstructed every frame and agreed
on 27,904 mixed updates and 73,728 raw deltas.

The [regression test](../../../crates/jterm_engine/tests/frame_budget.rs)
covers a narrower base with the same stamp, duplicate indices, a bad
cursor and a replacement with equal cells in a different allocation.
All three valid scrolls shared the destination without allocating.
Extract the recordings as linked above and run from the repository
root. CSV fields six and seven give receipt time in nanoseconds and
the number of changed rows.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 40 120 captures/*.bin > packets-40.csv
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 128 256 captures/*.bin > packets-128.csv
```

## Short Quick Open queries

The [shared scorer](../../../src/picker_query.rs) can now return the
maximum score for a literal of one or two characters at the first
possible word head, as it already did for indexed patterns. A final
byte equal to the last ASCII letter skips the reverse scan.
Otherwise the reverse scan for a multi-character pattern covers
only the suffix strictly after the first match. One occurrence of
`w` cannot satisfy `ww`.

For one ASCII letter or two identical letters, a case-insensitive
search on an ASCII window visits only hits of the upper- and lowercase
bytes. Each hit keeps its original column and immediate predecessor.
The scorer still charges the actual gap and case penalties. A pattern
such as `wW` needs two different case rewards. Unicode windows keep
scalar positions. The original width still selects the linear fallback.

The [measurements](round-29-picker.csv) compare ordered results for up
to 24 files. An optimized local harness ran both versions in one process
on CPU 0 and timed the ranking call with the thread CPU clock. Each
series discards a warm-up pair. Two series started in opposite orders
and timed one ranking at a time, with 41 and 37 pairs on Git paths,
25 and 21 elsewhere. A third series averaged nine rankings per sample
for 31 more pairs on 131 cases. A fourth series reversed the starting
order of the batch test for 76 cases on the Git, multilingual and
two workspace snapshots. CSV time columns use nanoseconds per ranking. Empty fields
denote an unmeasured series.

* `git` contains all 5,483 paths from `0e09884`. Every path is ASCII.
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
| git | `文` | 40.1 | 39.2 | -2.2% | 17/31 |
| git | `frame.rs` | 177.9 | 189.4 | 6.4% | 13/31 |
| git | `workflow` | 112.2 | 108.6 | -3.2% | 20/31 |
| git | `rs` | 1,043.0 | 1,092.7 | 4.8% | 15/31 |
| git | `md` | 406.8 | 381.5 | -6.2% | 22/31 |
| git | `a` | 126.4 | 144.5 | 14.3% | 12/31 |
| git | `ww` | 212.1 | 183.3 | -13.6% | 21/31 |
| git | `aa` | 670.5 | 607.5 | -9.4% | 18/31 |
| git | `ss` | 726.8 | 732.3 | 0.8% | 16/31 |
| git | `rr` | 815.9 | 749.1 | -8.2% | 22/31 |
| git | `wW` | 230.4 | 205.1 | -10.9% | 17/31 |
| git | `fr` | 317.0 | 333.9 | 5.3% | 12/31 |
| multi | `工作区` | 476.8 | 451.1 | -5.4% | 21/31 |
| multi | `模块_` | 503.5 | 450.6 | -10.5% | 19/31 |
| multi | `数据表` | 547.7 | 532.8 | -2.7% | 15/31 |
| multi | `数据` | 333.9 | 283.2 | -15.2% | 21/31 |
| multi | `数户` | 339.2 | 345.6 | 1.9% | 16/31 |
| multi | `rs` | 1,549.3 | 1,448.7 | -6.5% | 20/31 |
| multi | `ww` | 201.3 | 172.7 | -14.2% | 19/31 |
| unique | `ww` | 262.0 | 219.1 | -16.4% | 21/31 |
| unique | `rr` | 605.2 | 427.6 | -29.3% | 25/31 |
| unique | `ss` | 272.4 | 240.5 | -11.7% | 16/31 |
| unique | `a` | 216.8 | 198.2 | -8.6% | 19/31 |
| unique | `rs` | 1,380.9 | 1,468.6 | 6.3% | 15/31 |
| shared | `worker_19999` | 939.8 | 895.9 | -4.7% | 19/31 |
| shared | `wkr` | 2,811.1 | 2,791.8 | -0.7% | 15/31 |
| shared | `ww` | 1,307.7 | 1,115.7 | -14.7% | 25/31 |
| shared | `rs` | 2,635.4 | 2,550.3 | -3.2% | 18/31 |
| shared | `a` | 828.6 | 890.2 | 7.4% | 12/31 |
| shared | `R` | 2,266.6 | 1,811.6 | -20.1% | 23/31 |
| shared | `ss` | 2,173.1 | 1,863.9 | -14.2% | 23/31 |
| shared | `rr` | 1,589.3 | 1,545.3 | -2.8% | 16/31 |
| shared | `wW` | 1,531.4 | 1,510.2 | -1.4% | 15/31 |
| shared | `WW` | 1,388.7 | 1,169.6 | -15.8% | 21/31 |
| shared | `wk` | 1,379.3 | 1,527.3 | 10.7% | 9/31 |
| prefix | `ww` | 1,302.5 | 1,090.6 | -16.3% | 27/31 |
| prefix | `worker_19999` | 883.0 | 866.5 | -1.9% | 13/31 |
| prefix | `wk` | 1,406.3 | 1,430.3 | 1.7% | 15/31 |
| prefix | `rs` | 2,469.1 | 2,461.9 | -0.3% | 12/31 |
| prefix | `a` | 718.5 | 644.0 | -10.4% | 16/31 |
| prefix | `R` | 2,597.9 | 2,213.0 | -14.8% | 22/31 |
| prefix | `ss` | 1,963.9 | 1,712.2 | -12.8% | 24/31 |
| prefix | `rr` | 1,557.2 | 1,563.1 | 0.4% | 16/31 |
| prefix | `wW` | 1,507.1 | 1,396.3 | -7.3% | 17/31 |
| prefix | `WW` | 1,533.4 | 1,148.1 | -25.1% | 25/31 |
| prefix | `wkr` | 2,676.9 | 2,640.4 | -1.4% | 15/31 |
| names1 | `数据表` | 686.4 | 603.8 | -12.0% | 18/31 |
| names1 | `rs` | 2,513.3 | 2,358.7 | -6.2% | 17/31 |
| names8 | `数据表` | 2,215.2 | 2,163.4 | -2.3% | 14/31 |
| names8 | `rs` | 2,317.7 | 2,239.8 | -3.4% | 18/31 |
| names32 | `数据表` | 3,959.5 | 3,747.2 | -5.4% | 20/31 |
| names32 | `rs` | 2,495.7 | 2,245.8 | -10.0% | 22/31 |
| names20000 | `数据表` | 3,897.8 | 3,705.6 | -4.9% | 15/31 |
| names20000 | `rs` | 2,322.8 | 2,255.3 | -2.9% | 13/31 |

On `shared` and `prefix`, `ww` took 14.7% and 16.3% less time in the
first batch. With the order reversed it took 13.4% and 10.3% less.
For `ss`, the reductions on these two snapshots ranged from 11.6%
to 14.2% across both orders.

Gains varied by letter. The time for `rr` barely changed on `prefix`.
On Git paths, `ww` took 13.6% less time
in the first batch and 3.0% less in the reverse batch. The query `rs`
cost 4.8% and 7.1% more on Git paths. On the two workspace layouts
the batch changes ranged from −3.2% to +2.8%. When measuring a single
ranking at a time, `rs` took 5–9% less
time on Git paths and 5–10% more on the workspace layouts.

On Git paths, `a` was 14.3% slower in the first batch and 3.9% slower
in the reverse batch, with 16 of 31 pairs faster in the latter. Other
processes on the shared host may also affect the timings.

Every measured query returned the same ordered set of paths. Separate
tests compared the results of 102,400 project rankings at five limits
with full sorts using fresh Skim matchers. A scan over all Unicode
scalars checked 6,672,384 matches and misses, plus 93,312 mixed-width,
case and shortlist cases. Another 3,145,728 checks compared the
cutoff behavior with Skim. All agreed.

The [workflow picker](../../../src/workflows/picker.rs) uses the same
scorer. Another check compared 16,384 edits against fresh picker
instances. Typing, replacing a query and backspacing all preserved the
filtered order and selected workflow, with command search both on and
off. The [short-pattern tests](../../../src/picker_query.rs) compare
Vim and smart-case scoring against Skim across gaps, mixed case, word
boundaries, Unicode and the original matrix size limit.

```sh
cargo test --locked --lib picker_query::tests
cargo test --locked --lib vim9::project::tests
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 0e09884 | cargo run --locked --release --example project_picker -- a ww rr ss rs md frame.rs workflow 文
```

## Sparse GIF copies at ordinary widths

The [GIF decoder](../../../crates/jterm_media/src/gif_animation.rs)
now uses the existing eight bands per row from 512 pixels wide.
This extends the previous 2,048-pixel cutoff without increasing the
one-byte-per-row scratch space. The pilot compared five pairs per
width on moving `keep` patches. The banded copy won all five at 512,
768, 1,024, 1,536 and 2,047 pixels, four at 256 and three at 128.
The cutoff keeps the nominal band size at 256 RGBA bytes or more.

The [fixtures](../../../crates/jterm_media/examples/gif_disposal.rs)
retain 16 frames for exactly 32 MiB. The `keep` patch moves 89 columns
and 91 rows per frame, clipping its 32 × 24 pixels at the edges. The
`column` patch spans the full height and moves five columns per frame.
Unprefixed cases use 1,024 × 512. The `narrow-`, `medium-` and
`wide-` prefixes select 512 × 1,024, 2,048 × 256 and 4,096 × 128.

A local harness ran 13 alternating pairs of fresh processes on CPU 1.
Each process checked a pixel and delay hash during warm-up, then
timed five in-memory decodes including release, or 16 for `sprite`,
`background` and `wide-sprite`. The table shows median thread CPU
time per decode and median Linux `VmHWM` from seven separate pairs.

| Fixture | Earlier → updated (ms) | Faster pairs | Earlier → updated RSS (KiB) |
| --- | ---: | ---: | ---: |
| `narrow-keep` | 5.041 → 4.542 | 11/13 | 8,664 → 8,408 |
| `narrow-column` | 27.676 → 23.820 | 13/13 | 34,564 → 34,432 |
| `keep` | 12.340 → 7.590 | 13/13 | 18,480 → 14,596 |
| `column` | 26.216 → 21.904 | 11/13 | 34,516 → 34,560 |
| `lines` | 1.794 → 1.566 | 12/13 | 2,724 → 2,288 |
| `bands` | 2.580 → 2.282 | 12/13 | 4,852 → 4,636 |
| `sprite` | 1.843 → 1.821 | 6/13 | 4,708 → 4,724 |
| `background` | 1.858 → 1.828 | 9/13 | 3,196 → 3,240 |
| `restore` | 8.888 → 8.872 | 6/13 | 7,752 → 7,776 |
| `half` | 17.058 → 15.900 | 10/13 | 21,064 → 21,064 |
| `half-width` | 24.076 → 24.692 | 3/13 | 34,612 → 34,556 |
| `medium-keep` | 8.463 → 8.002 | 8/13 | 12,940 → 12,904 |
| `wide-keep` | 7.745 → 7.725 | 8/13 | 10,088 → 10,056 |
| `wide-sides` | 9.812 → 9.853 | 5/13 | 17,588 → 17,556 |
| `wide-column` | 5.622 → 5.730 | 6/13 | 9,872 → 9,872 |
| `wide-sprite` | 2.177 → 2.172 | 7/13 | 4,404 → 4,472 |

For `keep`, summing the copy ranges from patch positions gives
15,892,480 → 1,674,928 bytes over 15 transfers, excluding patch
writes and zero initialization. Thread time fell 38.5%. For `sprite`
the same calculation gives 1,474,560 → 60,480 bytes, but only six
pairs ran faster. The `background` case starts each patch on a blank
canvas and skips those copies in both builds. The earlier slowdowns
on those two cases did not recur consistently. The `half-width`
clear cost 2.6% more. The four 4,096-pixel controls still use the
same copy path, with median time changes from −0.3% to +1.9%.

All 16 fixtures matched pixels and delays by hash, accepted the exact
budget and rejected one byte less. The [regression tests](../../../crates/jterm_media/tests/gif.rs)
add widths 511, 512, 513 and 1,024 to the clipped clear, restore and
occupancy checks. The interlaced solid patches also match a direct
full-canvas reference.

Two external checks compared both builds with independent full
canvases. All 256 masks at 16 widths matched across 4,096 GIFs and
53,248 frames. A second set of 4,096 animations from palette indices
matched across 32,768 frames. A separate 14,336-file comparison
against `0e09884` matched 114,688 frames and their delays. Both builds
rejected every file one byte below budget and one byte short.

```sh
cd crates/jterm_media
cargo test --locked --test gif
cargo build --locked --release --example gif_disposal
samples=$(mktemp -d)
for mode in narrow-keep narrow-column keep column lines bands sprite background restore half half-width medium-keep wide-keep wide-sides wide-column wide-sprite
do
  target/release/examples/gif_disposal encode "$mode" "$samples/$mode.gif"
  target/release/examples/gif_disposal time "$samples/$mode.gif"
  target/release/examples/gif_disposal measure "$samples/$mode.gif"
done
cd ../..
```

## Large API chat replies

The [single-chat encoder](../../../src/ai/conversation.rs) checks
validated turn text in 32-byte blocks when it totals at least 8 KiB.
The combined draft and context must also be at most one eighth as
large as the turn text. This bounds the cost of copying the envelope,
even when JSON escaping expands every control byte to six characters.
If no turn contains an ASCII control, double quote or backslash, Serde
encodes the envelope with empty text fields. The encoder restores
the original strings, checks the combined size against the 8 MiB
limit and copies each body into its slot. The number and shape of
the slots must match the turns. Any mismatch or escape goes through
the ordinary serializer. Titles, drafts and context always use Serde.
The public snapshot encoder and SQLite queries are unchanged.

A local release harness compared thread CPU time on CPU 3 with
`0e09884`. The [store](../../../src/agent_workspace/store.rs) used
in-memory SQLite 3.54.1 with the application indexes and triggers,
simplified workspace facts, a fixed clock and no active job. Loads
started with an empty template. Reloads and draft edits used a saved
snapshot. Each pair reset both rows before timing and compared replies
afterwards. Six series alternated build order between pairs and
switched starting builds between series. Each discarded a warm-up
pair. Times are medians of the six series medians.

ASCII messages were zero-padded numbers. The other messages repeated
`中` or `💬`. Four of the twelve 256 KiB messages fit in the 1 MiB
history window.

| Operation | Messages × bytes | Earlier → updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Load | 2 × 32 ASCII | 30.1 → 31.1 | +3.1% | 195/606 |
| Reload | 100 × 32 ASCII | 139.3 → 143.5 | +3.0% | 276/606 |
| Edit draft | 100 × 32 ASCII | 157.5 → 158.2 | +0.5% | 273/606 |
| Load | 100 × 8,192 ASCII | 1,447.7 → 855.3 | -40.9% | 179/186 |
| Reload | 100 × 8,192 ASCII | 1,912.8 → 1,446.1 | -24.4% | 163/186 |
| Edit draft | 100 × 8,192 ASCII | 2,612.9 → 2,097.8 | -19.7% | 154/186 |
| Load | 100 × 8,190 Han | 1,286.4 → 756.6 | -41.2% | 179/186 |
| Reload | 100 × 8,190 Han | 2,040.6 → 1,451.1 | -28.9% | 169/186 |
| Edit draft | 100 × 8,190 Han | 3,063.2 → 2,632.6 | -14.1% | 137/186 |
| Load | 100 × 8,192 emoji | 1,267.9 → 724.9 | -42.8% | 170/186 |
| Reload | 100 × 8,192 emoji | 2,250.5 → 1,422.7 | -36.8% | 169/186 |
| Edit draft | 100 × 8,192 emoji | 3,126.7 → 2,568.1 | -17.9% | 147/186 |
| Load | 12 × 262,144 ASCII | 1,911.5 → 963.4 | -49.6% | 177/186 |
| Reload | 12 × 262,144 ASCII | 3,559.3 → 2,932.1 | -17.6% | 156/186 |
| Edit draft | 12 × 262,144 ASCII | 3,209.2 → 2,569.3 | -19.9% | 156/186 |

Seven separate pairs counted Rust allocation requests outside SQLite.
Loading 100 ASCII messages of 8,192 bytes fell from 125 requests for
2,954,104 bytes to 123 for 1,660,958. Reloads fell from 3,782,046 to
2,488,900 requested bytes and draft edits from 3,782,223 to 2,489,097.
Short messages of 32 bytes showed no allocation change.

A separate run of six series checked the 8 KiB threshold and the
fallback cost. **Final newline** replaces only the last byte of the
last message. The encoder checks the entire window before discovering
the escape and invoking Serde. **Lines** places a newline every 128
bytes in each message. **JSON** puts a quoted key and string in every
message. Both trigger fallback early.

| Operation | Messages × bytes | Earlier → updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Load | 2 × 4,095 ASCII | 44.4 → 44.9 | +1.2% | 285/606 |
| Load | 2 × 4,096 ASCII | 43.3 → 36.5 | -15.8% | 523/606 |
| Load | 100 × 96 ASCII | 124.1 → 119.6 | -3.6% | 386/606 |
| Load | 100 × 8,192 final newline | 1,749.0 → 1,869.3 | +6.9% | 91/186 |
| Reload | 100 × 8,192 final newline | 2,521.5 → 2,606.0 | +3.3% | 70/186 |
| Edit draft | 100 × 8,192 final newline | 3,167.0 → 3,208.7 | +1.3% | 88/186 |
| Load | 100 × 8,192 lines | 1,854.8 → 1,883.9 | +1.6% | 92/186 |
| Reload | 100 × 8,192 lines | 2,802.2 → 2,833.8 | +1.1% | 96/186 |
| Edit draft | 100 × 8,192 lines | 3,747.8 → 3,681.7 | -1.8% | 95/186 |
| Load | 100 × 8,192 JSON | 1,759.9 → 1,753.2 | -0.4% | 96/186 |
| Reload | 100 × 8,192 JSON | 2,425.8 → 2,373.4 | -2.2% | 88/186 |
| Edit draft | 100 × 8,192 JSON | 3,186.9 → 3,310.7 | +3.9% | 86/186 |

The one-eighth rule came from a separate test of the encoder alone.
With 8 KiB of plain turns, 512 KiB of context and a 64 KiB draft,
an earlier prototype spent 2,500.8 µs on plain metadata against
942.0 µs on the baseline. It requested 2,172,309 bytes against
1,610,927. The extra scan and copy of the envelope outweighed the
saving on message text.

Four alternating series compared the final encoder with the baseline
on two 4 KiB messages. The thread CPU clock and allocation counters
covered the call, excluding input construction. Context includes a
one-byte command. The remaining context and draft bytes repeat
`x`, newline or NUL. NUL expands to six bytes in JSON. The first three
rows sit exactly at the one-eighth limit. One extra draft byte sends
the fourth row through the ordinary serializer.

| Context + draft (bytes) | Input | Earlier → updated (µs) | Change | Faster pairs | Requested bytes |
| --- | --- | ---: | ---: | ---: | ---: |
| 512 + 512 | Plain | 7.8 → 5.8 | -25.0% | 309/324 | 29,773 → 12,181 |
| 512 + 512 | Newline | 10.2 → 6.9 | -32.4% | 321/324 | 29,773 → 18,790 |
| 512 + 512 | NUL | 10.2 → 7.6 | -24.8% | 317/324 | 29,773 → 31,074 |
| 512 + 513 | NUL | 9.9 → 10.1 | +1.7% | 139/324 | 29,773 → 29,773 |
| 524,288 + 65,536 | Plain | 940.9 → 922.0 | -2.0% | 55/100 | 1,610,927 → 1,610,927 |
| 524,288 + 65,536 | Newline | 3,355.0 → 3,523.4 | +5.0% | 44/100 | 4,308,149 → 4,308,149 |
| 524,288 + 65,536 | NUL | 6,503.0 → 6,256.3 | -3.8% | 22/44 | 8,620,213 → 8,620,213 |

At the boundary, NUL still cost 1,301 additional requested bytes.
Above the limit, all four controls matched the baseline's allocation
counts and requested bytes.

Both builds produced byte-identical replies for 8,192 generated chats,
including 3,583 using the new path. The checks covered mixed escapes,
quoted field names inside metadata, Unicode and inputs near the size
threshold. Separate checks compared every non-ASCII Unicode scalar
in a single string and 16,512 individual ASCII cases against Serde.
A SQLite differential test also matched 5,632 page requests, 512
loads, 512 draft edits and 2,160 saves, including rollback cases.

The repository benchmark uses elapsed time and a file-backed store.

```sh
cargo test --locked --lib ai::conversation::tests
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```
