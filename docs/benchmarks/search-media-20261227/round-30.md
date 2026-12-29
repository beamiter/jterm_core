# Single-row updates, filename suffixes, GIF clears and mixed chat text

[Round 29](round-29.md) at `10e3c24` is the baseline. The experiments
used Rust 1.101.0 on a shared Linux x86-64 host. Each pair timed both
optimized builds on the same logical CPU, alternating which ran first.
The tables report medians and count pairs in which the updated build
took less time. These measurements exclude rendering and user input.

* [Receiving one changed row](#single-row-terminal-updates) took
  about 16% less wall time at both viewport sizes in the 64-byte
  packet replay. Overall replay times showed no consistent change.
* [Quick Open](#filename-suffixes-and-word-boundaries) used 16–22%
  less thread CPU time for `.rs` in batches on two 20,000-path
  workspace layouts. On the Git snapshot the same query cost 6–11% more.
* [Decoding GIFs](#gif-bands-after-partial-background-clears) took
  23.5–48.7% less thread CPU time when a 4,096-pixel canvas retained
  moving patches after a large clear. A longer run of the `sprite`
  control took 8.0% more time.
* [Loading an API chat](#api-chat-with-mixed-escaping) used 48.3%
  less thread CPU time for 100 large ASCII messages with one final
  newline. With 12 messages ending in a newline, loads cost 5.7% more.

## Single-row terminal updates

The [receiver](../../../crates/jterm_engine/src/frame.rs) can now install
one edited row directly when it owns a multi-row table exclusively and
the captured update has no hyperlink targets. It checks the row, cursor,
underline colors and annotations first. It then clears old link targets
and publishes the captured properties. Raw edits, held snapshots and
one-row viewports still follow the general path. Both paths skip an
absent decoration table when there are no patches for it.

A preliminary version limited the shortcut to undecorated rows.
In seven alternating pairs on 64-byte packets it reduced the median
for single-row updates by 4 ns at 40 rows and 11 ns at 128 rows.
About 45% of these updates introduced an underline color or a
multi-scalar grapheme on a previously undecorated row. The final
version also handles those updates.

The [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
produced 15,380 packets at 64 bytes. “One” changes one row and “full”
changes every row. Each sequence times receipt of its final update
and may overlap other sequences within a recording. After one warmup
per build on CPU 2, 15 pairs of fresh processes alternated order.
Values are medians of the per-process wall-clock medians, excluding
rendering.

| Viewport | Sequence | Count | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| 40 × 120 | One | 5,035 | 152 | 128 | 14/15 |
| 40 × 120 | One → one | 1,041 | 157 | 133 | 14/15 |
| 40 × 120 | One → full → one | 2,247 | 139 | 111 | 15/15 |
| 40 × 120 | One → full → full | 1,422 | 817 | 812.5 | 11/15 |
| 40 × 120 | Full → full → full | 3,282 | 349 | 348 | 7/15 |
| 128 × 256 | One | 5,140 | 162 | 136 | 15/15 |
| 128 × 256 | One → one | 1,187 | 162 | 136 | 15/15 |
| 128 × 256 | One → full → one | 2,159 | 146 | 118 | 15/15 |
| 128 × 256 | One → full → full | 1,363 | 2,167 | 2,142 | 13/15 |
| 128 × 256 | Full → full → full | 3,033 | 675 | 680 | 7/15 |

The 95th percentile for one → full → one fell from 265 to 213 ns
and from 354 to 264 ns, both 15/15. Across all packets, receive
intervals summed to 11.14 → 11.81 ms at 40 rows (8/15) and
29.27 → 27.68 ms at 128 rows (7/15). Total replay time showed
no consistent improvement. With 4,096-byte packets, receipt took
0.208 → 0.210 ms and 0.581 → 0.558 ms.

Nine more pairs at 64 bytes used the thread CPU clock, including
the cost of reading it per packet. Single-row updates took 395 → 353 ns
and 400 → 361 ns, both 9/9. The last of three full updates took
601 → 591 ns (7/9) and 957 → 907 ns (9/9).

In nine separate pairs applying each delta to an immutable snapshot,
single-row medians barely changed at 945 → 941 ns and 2,583 → 2,556 ns.
The third full update cost more at 390 → 395 ns (2/9) and 684 → 718 ns
(1/9). At 128 rows the median sum of snapshot application times rose
from 52.29 to 73.97 ms. The longest individual interval reached 28 ms.
As a sensitivity check, removing the 15 longest of 15,380 intervals
from each run gave 45.14 → 44.78 ms. All other results include the
long intervals.

Allocation counts and requested bytes matched in three runs per
configuration, including 64-byte packets with a retained snapshot
and larger packets. Without an extra snapshot, the 64-byte runs
used 1,081 allocations (769,616 bytes) at 40 rows and 1,090
(2,421,792 bytes) at 128 rows.

A separate comparison matched 16,384 steps across eight viewport
heights, including 16,365 single-row changes and 966 single-row
changes with a retained snapshot. Receiver state matched immutable
application after every step. The receiver rejected 9,831 malformed
updates without advancing. Both builds also agreed on 27,904 mixed
updates and 73,728 raw deltas.

[Regression tests](../../../crates/jterm_engine/tests/frame_budget.rs)
check rejection order, link removal, screen reversal, unrelated
decorations and shared one-row captures. A preliminary version that
updated private one-row viewports in place failed the sharing check.

Extract the recordings as linked above and run from the repository
root. CSV fields six and seven give receipt time in nanoseconds and
the number of changed rows. Omit `--receiver` to apply each update
to an immutable snapshot.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 40 120 captures/*.bin > packets-40.csv
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 128 256 captures/*.bin > packets-128.csv
```

## Filename suffixes and word boundaries

An ASCII query such as `rs`, `.RS` or `md` often matches the end of a
[filename](../../../src/vim9_project.rs). The picker now checks that
suffix first, comparing ASCII letters without regard to case. A filename
bonus still requires a valid UTF-8 name. A miss falls back to the
bounded subsequence check. A full filename match keeps its higher
rank, and the picker scores each display path independently.

The [shared scorer](../../../src/picker_query.rs) classifies the
character before a match with a 128-entry table computed at compile
time. The table distinguishes word separators, other punctuation,
ASCII capitals and remaining bytes. A non-ASCII predecessor uses the
last class. The first column retains its separate bonus. The scoring
configuration still supplies the points.

The [measurements](round-30-picker.csv) compare ordered results for up
to 24 files. An optimized local harness ran both versions in one process
on CPU 0 and timed the ranking call with the thread CPU clock. Each
series discards a warm-up pair. Two series each covered 298 of the
299 cases. They started in opposite orders and timed one ranking at
a time, with 41 and 37 pairs on Git paths and 25 and 21 elsewhere.
A third series averaged nine rankings per sample for 31 more pairs on
177 cases. A fourth series reversed the starting order of the batch
test for 109 cases on the Git, multilingual and two workspace
snapshots. CSV time columns use nanoseconds per ranking. Empty
fields denote an unmeasured series.

* `git` contains all 5,485 paths from `10e3c24`. Every path is ASCII.
* `multi` repeats five multilingual files in numbered modules.
  `unique` puts the number **after** the first possible match for
  `数`, so an unchanged basename can have a different scoring suffix.
* `shared` and `prefix` put numbers in `workspace/module_00000` and
  `workspace_00000/module`, respectively.
* `names1`, `names8`, `names32` and `names20000` cycle through that
  many filenames of the form `数据_00000_报表.rs` under different
  modules. Each synthetic snapshot has 20,000 paths.

The table shows selected results from the first batch series.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| git | `文` | 37.9 | 38.5 | 1.5% | 14/31 |
| git | `frame.rs` | 196.7 | 198.5 | 0.9% | 16/31 |
| git | `workflow` | 122.6 | 102.1 | -16.7% | 21/31 |
| git | `rs` | 1,052.1 | 972.9 | -7.5% | 23/31 |
| git | `md` | 413.5 | 416.2 | 0.7% | 14/31 |
| git | `a` | 139.4 | 154.6 | 10.9% | 12/31 |
| git | `ww` | 216.4 | 200.9 | -7.2% | 17/31 |
| git | `RS` | 1,034.6 | 979.8 | -5.3% | 22/31 |
| git | `.rs` | 385.8 | 408.5 | 5.9% | 12/31 |
| git | `Rs` | 1,056.0 | 1,000.6 | -5.2% | 18/31 |
| git | `Md` | 441.0 | 417.7 | -5.3% | 15/31 |
| git | `.md` | 308.6 | 339.4 | 10.0% | 11/31 |
| git | `toml` | 452.0 | 464.1 | 2.7% | 11/31 |
| git | `.toml` | 154.3 | 163.2 | 5.8% | 16/31 |
| git | `vim` | 267.8 | 283.7 | 5.9% | 15/31 |
| git | `yml` | 233.6 | 280.8 | 20.2% | 9/31 |
| git | `py` | 441.2 | 420.2 | -4.8% | 18/31 |
| git | `js` | 554.2 | 507.0 | -8.5% | 19/31 |
| git | `json` | 590.2 | 543.7 | -7.9% | 22/31 |
| git | `txt` | 407.5 | 419.8 | 3.0% | 12/31 |
| multi | `工作区` | 388.9 | 376.4 | -3.2% | 13/31 |
| multi | `模块_` | 374.3 | 355.4 | -5.0% | 17/31 |
| multi | `数据表` | 526.5 | 528.0 | 0.3% | 14/31 |
| multi | `数据.rs` | 512.2 | 502.8 | -1.8% | 19/31 |
| multi | `rs` | 1,370.3 | 1,141.3 | -16.7% | 25/31 |
| multi | `.rs` | 1,687.0 | 1,417.6 | -16.0% | 26/31 |
| unique | `模块数表` | 2,487.8 | 2,380.3 | -4.3% | 20/31 |
| unique | `rs` | 1,584.4 | 1,307.8 | -17.5% | 23/31 |
| unique | `.rs` | 1,798.3 | 1,471.7 | -18.2% | 27/31 |
| shared | `worker_19999` | 972.4 | 1,000.4 | 2.9% | 16/31 |
| shared | `wkr` | 2,753.1 | 2,821.2 | 2.5% | 12/31 |
| shared | `ww` | 1,225.4 | 1,214.6 | -0.9% | 17/31 |
| shared | `rs` | 2,615.8 | 2,191.4 | -16.2% | 25/31 |
| shared | `wk` | 1,522.3 | 1,629.6 | 7.1% | 11/31 |
| shared | `RS` | 2,653.7 | 2,238.6 | -15.6% | 26/31 |
| shared | `.rs` | 1,842.2 | 1,483.8 | -19.5% | 23/31 |
| shared | `.RS` | 2,022.7 | 1,656.5 | -18.1% | 26/31 |
| shared | `md` | 1,009.3 | 887.8 | -12.0% | 24/31 |
| shared | `.md` | 725.3 | 753.6 | 3.9% | 15/31 |
| shared | `py` | 717.7 | 736.0 | 2.5% | 14/31 |
| prefix | `ww` | 1,285.9 | 1,266.4 | -1.5% | 16/31 |
| prefix | `worker_19999` | 997.3 | 1,046.5 | 4.9% | 15/31 |
| prefix | `wk` | 1,488.8 | 1,539.6 | 3.4% | 12/31 |
| prefix | `rs` | 2,738.0 | 2,219.1 | -19.0% | 28/31 |
| prefix | `md` | 982.0 | 892.0 | -9.2% | 21/31 |
| prefix | `wkr` | 2,756.6 | 2,982.6 | 8.2% | 12/31 |
| prefix | `RS` | 2,557.1 | 2,201.8 | -13.9% | 27/31 |
| prefix | `.rs` | 1,876.8 | 1,545.8 | -17.6% | 25/31 |
| prefix | `.RS` | 1,912.0 | 1,651.7 | -13.6% | 22/31 |
| prefix | `.md` | 717.2 | 725.8 | 1.2% | 15/31 |
| prefix | `py` | 675.1 | 648.0 | -4.0% | 18/31 |
| names1 | `rs` | 2,405.8 | 1,908.0 | -20.7% | 29/31 |
| names1 | `.rs` | 2,907.2 | 2,255.5 | -22.4% | 24/31 |
| names20000 | `rs` | 2,397.2 | 1,950.0 | -18.7% | 26/31 |
| names20000 | `.rs` | 2,748.4 | 2,151.0 | -21.7% | 28/31 |

For `.rs`, the first batches on `shared` and `prefix` took 19.5% and
17.6% less time. In the reverse batches they took 16.1% and 21.7% less.
For `rs` the savings ranged from 12.2% to 19.0% across the same four
runs. The subsequence `wkr` took 2.5–8.2% more time.

The Git snapshot has a wider mix of file extensions. In batches, `rs`
took 7.5% and 4.0% less time, while `.rs` took 5.9% and 11.1% more.
The cost of `.md` rose by 10.0% and 16.9%, and `a` by 10.9% and
10.4%. The size and even the direction of the change can depend on
the timing method. In single rankings, `rs` cost 3.3% and 3.9% more
on Git paths, while `a` cost 6.5% and 1.3% less.

The harness checked ordered results after each single ranking and
at the end of each nine-ranking batch. All checks passed. A separate
comparison checked filename bonuses in 23,592,960 cases, including
17,003,520 names with invalid UTF-8. Another 12,600 comparisons
used independent file and display paths, duplicate names, invalid
bytes, dots and trailing slashes. All matched. Full sorts with
independent Skim matchers also agreed on 102,400 project rankings
at five result limits.

Additional checks covered all Unicode scalar values in 6,672,384
project comparisons, 93,312 cases mixing character widths, case and
shortlist limits, and 3,145,728 score cutoffs. The
[workflow picker](../../../src/workflows/picker.rs) kept the same
selection and filtered order as a fresh picker after each of 16,384
edits with command search enabled or disabled. The repository tests
compare both case modes against Skim for every ASCII predecessor and
a sample of non-ASCII characters.

```sh
cargo test --locked --lib picker_query::tests
cargo test --locked --lib vim9::project::tests
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 10e3c24 | cargo run --locked --release --example project_picker -- rs RS .rs md .md py frame.rs workflow 文
```

## GIF bands after partial background clears

After a partial `Background` clear, the [GIF decoder](../../../crates/jterm_media/src/gif_animation.rs)
used to mark the cleared region as occupied even after the next
retained update. On canvases at least 512 pixels wide, it now drops
fully cleared bands from the existing row masks as the next frame
replaces the base. It then marks the bands touched by new kept
pixels. Edge pixels survive partial clears, including in the shorter
last band when the width does not divide by eight.

The timing of the update matters. While temporary `Previous` frames
reuse the same base, a dense copy can skip the exact clear rectangle.
Removing the bands immediately in a pilot made `wide-inset` slower
in all five pairs, from 14.09 to 19.25 ms.

The [fixtures](../../../crates/jterm_media/examples/gif_disposal.rs)
retain 16 frames for exactly 32 MiB. The `inset-keep` clips leave a
16-pixel border on either side and four rows above and below, then
keep 14 moving 32 × 24 patches. The `half-keep` clips clear the middle
half of every row, then move the patches within the left quarter.
Unprefixed cases are 1,024 × 512. The `narrow-`, `medium-` and
`wide-` prefixes select 512 × 1,024, 2,048 × 256 and 4,096 × 128.

A local harness ran 13 alternating pairs of fresh processes on CPU 1.
After checking the pixel and delay hash during warm-up, each process
timed five in-memory decodes including release, or 16 for `sprite` and
`background`. The table gives median thread CPU time per decode and
median Linux `VmHWM` from seven separate pairs.

| Fixture | Earlier → updated (ms) | Faster pairs | Earlier → updated RSS (KiB) |
| --- | ---: | ---: | ---: |
| `narrow-inset-keep` | 27.545 → 26.260 | 9/13 | 34,624 → 34,596 |
| `inset-keep` | 32.432 → 23.421 | 10/13 | 34,572 → 34,680 |
| `medium-inset-keep` | 27.737 → 23.245 | 10/13 | 34,568 → 34,572 |
| `wide-inset-keep` | 31.087 → 15.949 | 12/13 | 33,668 → 23,876 |
| `half-keep` | 27.639 → 26.355 | 10/13 | 34,560 → 34,608 |
| `wide-half-keep` | 26.550 → 20.312 | 13/13 | 34,100 → 27,484 |
| `inset` | 24.381 → 22.300 | 9/13 | 34,628 → 34,676 |
| `wide-inset` | 13.380 → 11.084 | 10/13 | 21,452 → 21,476 |
| `half-width` | 22.473 → 24.433 | 6/13 | 34,660 → 34,652 |
| `wide-half-width` | 21.174 → 20.415 | 8/13 | 27,836 → 27,840 |
| `wide-clipped` | 10.916 → 11.023 | 8/13 | 13,352 → 13,328 |
| `sprite` | 1.550 → 1.922 | 6/13 | 4,584 → 4,652 |
| `background` | 1.548 → 1.607 | 6/13 | 3,268 → 3,200 |
| `keep` | 6.513 → 7.308 | 6/13 | 14,696 → 14,700 |
| `wide-keep` | 6.723 → 7.407 | 6/13 | 10,132 → 10,060 |
| `wide-sides` | 8.737 → 9.152 | 6/13 | 17,584 → 17,532 |

Summing the transfer ranges from patch positions gives 29,506,560 →
11,885,568 copied bytes for `wide-inset-keep` and 30,408,704 →
16,777,216 for `wide-half-keep`, excluding zero initialization and
patch writes. The last 13 transfers in both cases use the sparse path.
For `wide-half-keep` exactly half of the bands remain occupied.
The `half-width` control clears all but eight rows in the middle half
and uses temporary overlays. It took 8.7% longer in this run.

All six controls below were faster in six of the first 13 pairs.
A separate 13 pairs per control increased the decodes per process
to 64 for `sprite` and `background`, eight for `half-width` and
16 for the remaining three.

| Control | Earlier → updated (ms) | Faster pairs |
| --- | ---: | ---: |
| `sprite` | 2.334 → 2.521 | 5/13 |
| `background` | 2.443 → 2.570 | 5/13 |
| `keep` | 9.862 → 10.756 | 7/13 |
| `wide-keep` | 11.297 → 10.539 | 5/13 |
| `wide-sides` | 13.666 → 14.211 | 7/13 |
| `half-width` | 30.072 → 31.664 | 6/13 |

The longer samples still showed a 5.3% slowdown on `half-width`.
The `sprite` slowdown fell from 24.0% to 8.0%. With five to seven
faster pairs on each control, these runs do not establish a stable
change across all GIFs.

An external full-canvas compositor checked all 256 occupancy masks
at 16 widths, matching both builds on 4,096 GIFs and 94,208 frames.
A separate compositor using raw palette indices matched 4,096 GIFs
and 32,768 frames. A comparison against `10e3c24` reproduced pixels
and delays across 14,336 generated GIFs and 114,688 frames. Both
builds rejected each generated file one byte below budget and with
its last byte removed.

The [regression tests](../../../crates/jterm_media/tests/gif.rs) check
repainting after temporary overlays, one surviving edge pixel, clipped
clears and consecutive disposals. All 16 fixtures matched by pixel and
delay hash, fit the exact budget and failed one byte below it.

```sh
cd crates/jterm_media
cargo test --locked --test gif
cargo build --locked --release --example gif_disposal
samples=$(mktemp -d)
for mode in narrow-inset-keep inset-keep medium-inset-keep wide-inset-keep half-keep wide-half-keep inset wide-inset half-width wide-half-width wide-clipped sprite background keep wide-keep wide-sides
do
  target/release/examples/gif_disposal encode "$mode" "$samples/$mode.gif"
  target/release/examples/gif_disposal time "$samples/$mode.gif"
  target/release/examples/gif_disposal measure "$samples/$mode.gif"
done
cd ../..
```

## API chat with mixed escaping

In [Round 29](round-29.md#large-api-chat-replies), one newline at
the end of a message could cause the whole window to go through the
ordinary serializer. The [single-chat encoder](../../../src/ai/conversation.rs) now leaves
each message that needs JSON escaping in the envelope. It copies the
other messages into their empty fields. It checks the number of fields
and which ones are empty against the ordered turns. A mismatch
restores the original snapshot and uses ordinary serialization.

The plain messages must still total at least 8 KiB. The draft, context
and **entire messages requiring escapes** must together fit in one
eighth of that plain text size. All lengths use bytes before escaping.
The check runs before any string moves. The final 8 MiB encoded limit
and compaction order are unchanged.

A local optimized harness compared [store](../../../src/agent_workspace/store.rs)
operations with `10e3c24` on CPU 3. It used in-memory SQLite 3.54.1 with
the application indexes and triggers, a fixed clock, simplified workspace
facts and no active job. A load started with an empty template. A reload
or draft edit started with a saved snapshot. Each pair reset the rows
before timing and compared the replies afterwards. Six series alternated
build order between pairs and switched starting builds between series.
Each discarded a warm-up pair. The table gives medians of the six
series medians of thread CPU time.

Each large window held 100 messages of 8,192 ASCII bytes or 8,190 bytes
of repeated `中`. **Final** and **First** replace the last byte of the
indicated message with a newline. For Han text the last character
becomes three newlines to preserve its byte length. **Mixed** replaces
messages 1, 20, 51, 88 and 100 with padded strings ending in a newline,
tab, backslash, double quote or nested JSON respectively. **Last 11**
and **Last 12** put a newline at the end of each of the last 11 or 12
messages. Only the first of those windows fits the one-eighth rule.
**Alternating** does the same on every even message. **Lines** puts
a newline every 128 bytes in every message.

| Window | Operation | Earlier → updated (µs) | Change | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Final | Load | 1,286.5 → 665.6 | -48.3% | 181/186 |
| Final | Reload | 1,948.3 → 1,365.4 | -29.9% | 169/186 |
| Final | Edit draft | 2,671.1 → 1,989.2 | -25.5% | 164/186 |
| First | Load | 1,139.9 → 646.7 | -43.3% | 181/186 |
| Final, Han | Load | 1,439.2 → 804.6 | -44.1% | 177/186 |
| Final, Han | Reload | 2,165.2 → 1,723.1 | -20.4% | 155/186 |
| Final, Han | Edit draft | 2,850.5 → 2,146.0 | -24.7% | 170/186 |
| Mixed | Load | 1,169.3 → 743.3 | -36.4% | 162/186 |
| Mixed | Reload | 1,638.2 → 1,285.7 | -21.5% | 156/186 |
| Mixed | Edit draft | 2,671.2 → 2,310.7 | -13.5% | 133/186 |
| Last 11 | Load | 1,288.6 → 732.0 | -43.2% | 180/186 |
| Last 11 | Reload | 1,935.6 → 1,297.4 | -33.0% | 182/186 |
| Last 11 | Edit draft | 2,748.4 → 2,125.6 | -22.7% | 167/186 |
| Last 12 | Load | 1,274.4 → 1,346.5 | +5.7% | 90/186 |
| Last 12 | Reload | 1,843.4 → 1,924.1 | +4.4% | 83/186 |
| Last 12 | Edit draft | 2,762.2 → 2,703.7 | -2.1% | 95/186 |
| Alternating | Load | 1,210.3 → 1,226.2 | +1.3% | 88/186 |
| Alternating | Reload | 1,665.4 → 1,729.4 | +3.8% | 87/186 |
| Alternating | Edit draft | 2,644.4 → 2,701.2 | +2.1% | 86/186 |
| Lines | Load | 1,148.4 → 1,181.7 | +2.9% | 79/186 |
| Lines | Reload | 1,786.8 → 1,847.0 | +3.4% | 86/186 |
| Lines | Edit draft | 2,629.1 → 2,777.6 | +5.6% | 84/186 |
| Plain ASCII | Load | 822.7 → 834.2 | +1.4% | 96/186 |
| Plain ASCII | Reload | 1,164.7 → 1,107.2 | -4.9% | 98/186 |
| Plain ASCII | Edit draft | 1,536.4 → 1,633.0 | +6.3% | 86/186 |
| Plain Han | Load | 785.7 → 717.6 | -8.7% | 96/186 |
| Plain Han | Reload | 1,496.1 → 1,512.3 | +1.1% | 92/186 |
| Plain Han | Edit draft | 1,918.0 → 2,037.9 | +6.3% | 87/186 |
| Final, 100 × 96 bytes | Load | 119.7 → 117.8 | -1.7% | 374/606 |
| Plain, 2 × 32 bytes | Load | 30.7 → 30.5 | -0.7% | 304/606 |

When the last message ended in a newline, loading took 48.3% less
time across the six series. After the twelfth message requiring
escapes, the encoder had to fall back and loading cost 5.7% more.
The plain ASCII and Han draft edits both cost 6.3% more, with fewer
than half of the pairs faster on the updated build.

Seven separate pairs counted Rust allocation requests outside SQLite.
Loading the window with one final newline still used 125 requests.
Requested bytes fell from 2,954,104 to 1,694,433. Load allocations were
unchanged on plain ASCII and on all three over-budget controls.

A separate test timed the encoder alone for one plain 8 KiB message
and a second message requiring escapes. Four alternating series
counted allocations while timing, excluding input construction.
The second message either ends with one newline or consists entirely
of NUL bytes, which each expand to six bytes. One byte over the limit
restores the original allocation profile.

| Second message | Earlier → updated (µs) | Change | Faster pairs | Requested bytes |
| --- | ---: | ---: | ---: | ---: |
| 1,024 bytes, newline | 8.7 → 5.8 | -33.3% | 1153/1204 | 25,217 → 13,502 |
| 1,025 bytes, newline | 8.7 → 8.7 | 0.0% | 626/1204 | 25,217 → 25,217 |
| 1,024 bytes, NUL | 11.7 → 8.2 | -29.9% | 1175/1204 | 25,217 → 30,986 |
| 1,025 bytes, NUL | 11.7 → 11.7 | +0.1% | 594/1204 | 25,217 → 25,217 |

At the limit, a message of NUL bytes cost 5,769 additional requested
bytes despite taking 29.9% less time. In a 100-message control with
8,192 bytes per message, filling the last 11 with NUL bytes reduced
encoding time from 2,612.2 to 2,001.9 µs (68/84). With 12 such
messages it rose from 2,561.3 to 2,708.8 µs (45/84).

The two revisions produced byte-identical snapshots for 8,192 generated
chats. Another test placed twelve messages between two plain 4 KiB
messages. It checked all 4,096 ways to distribute escapes across the
inner messages at both 48 and 100 bytes each. All matched and decoded
successfully. Of these, 8,179 used the new path and 13 fell back.

The repository benchmark below uses elapsed time and a file-backed
store. Its `load` samples follow a save, corresponding to a reload
in the table. The `escaped_tail` field counts the final messages that end in
a newline. The 100-message ASCII window at 8,192 bytes per message
covers 0, 1, 11 and 12 such messages.

```sh
cargo test --locked --lib ai::conversation::tests
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```
