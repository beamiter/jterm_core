# Immutable redraws, literal suffixes, GIF overlays and chat line endings

[Round 30](round-30.md) at `4fb2c8c` is the baseline. The experiments
used Rust 1.101.0 on a shared Linux x86-64 host. Each pair compared
optimized builds on the same logical CPU and the order alternated.
The tables show medians. A faster pair means the updated build took
less time. Each experiment measures the named operation, excluding
rendering and user input.

* [Immutable terminal snapshots](#immutable-snapshots-after-a-full-redraw)
  took 15.1% and 8.1% less wall time to apply the third of three full
  redraws at 40 and 128 rows. Two successive full redraws on the live
  receiver cost 1.3% and 3.1% more on the second update.
* [Quick Open](#scoring-literal-suffixes-in-quick-open) used 21.9–25.8%
  less thread CPU time for `.rs` and `.md` in batches on Git paths.
  The query `.vim` took 1.3–6.6% more time.
* [GIFs with temporary overlays](#sparse-gif-copies-during-temporary-overlays)
  used 69.8–73.9% less thread CPU time after a complete clear of the
  occupied strip. With one column left at a width of 512 pixels,
  CPU time barely changed.
* [API chat](#api-chat-with-trailing-line-endings) used 44.8% less
  thread CPU time to load 100 large messages ending in LF and 39.4%
  less with CRLF. Plain messages without line endings took 6.9% more
  time, with the updated version faster in 97 of 186 pairs.

## Immutable snapshots after a full redraw

[Round 30](round-30.md#single-row-terminal-updates) recorded a slowdown
on the third of three full updates to an immutable snapshot.
[`CellFrame::apply`](../../../crates/jterm_engine/src/frame.rs)
used to clone the old snapshot before replacing its rows and decorations.
It can now start with the producer's live row table when the first
row changes storage or wrap state, every public patch matches in order,
the capture has no link targets and both decoration tables can be
replaced or cleared in full.

Both paths check the stamp, limits, every row index and width, cursor,
underline colors and annotations before publishing. The direct path
also checks the cell allocation and wrap bit of every patch. If a
caller changes the patches, normal validation preserves error order.
An early version allocated two tables when sparse decorations stayed
unchanged. The [regression test](../../../crates/jterm_engine/tests/frame_budget.rs)
now checks that these edits still share the old decorations without
allocating.

The [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
produced 15,380 packets at 64 bytes. “One” changes one row and “full”
changes every row. Sequences may overlap within a recording. Each row
times the final update, excluding rendering. After one warmup per
build on CPU 2, 15 pairs of fresh processes alternated order. Values
are medians of the per-process wall-clock medians.

| Viewport | Sequence | Count | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| 40 × 120 | Full → full → full | 3,282 | 368.5 | 313 | 15/15 |
| 40 × 120 | Full → full | 4,910 | 393 | 337 | 15/15 |
| 40 × 120 | One → full → full | 1,422 | 727 | 662.5 | 14/15 |
| 40 × 120 | One | 5,035 | 900 | 883 | 12/15 |
| 128 × 256 | Full → full → full | 3,033 | 690 | 634 | 14/15 |
| 128 × 256 | Full → full | 4,614 | 747 | 683.5 | 14/15 |
| 128 × 256 | One → full → full | 1,363 | 1,925 | 1,815 | 15/15 |
| 128 × 256 | One | 5,140 | 2,489 | 2,490 | 9/15 |

Across all packets, snapshot application intervals summed to
18.14 → 17.59 ms at 40 rows (11/15) and 54.05 → 51.35 ms at
128 rows (10/15). The sum over all replay phases fell in 9/15 and
10/15 pairs. Wall-clock sums include interruptions on a shared host.

Nine additional pairs used the thread CPU clock, including the cost
of reading it per packet. The third full update took 587 → 544 ns
and 929 → 871 ns, both 9/9. At 128 rows, CPU time across all phases
rose from 274.62 to 310.08 ms (1/9). The feed and capture steps alone
rose from 166.83 to 197.34 ms. These runs show no reliable overall
speedup.

The live receiver showed different results in 15 separate pairs.
Single-row updates took 128 → 122 ns (12/15) and 137 → 128 ns (13/15).
The third full update took 356.5 → 348 ns (12/15) and 697 → 704 ns
(6/15). The second full update slowed at both heights, from 456 to
462 ns (5/15) and from 917 to 945 ns (4/15).

Three runs per configuration matched allocation counts and requested
bytes on all 96,621 snapshot packets and 188,901 receiver packets.
At 64 bytes, snapshot application used 9,837 allocations at 40 rows
and 10,423 at 128 rows. A full update immediately after a single-row
edit required no allocations on either build.

Both builds reproduced every recorded frame. A separate comparison
covered 2,816 full redraws at 11 heights from 1 to 128 rows. The
immutable snapshot and live receiver agreed on 11,264 accepted
updates including reordered patches, changed wrap bits and equal
cells in new allocations. They also agreed on all 13,824 rejections
for tighter limits, bad cursors, invalid geometry and duplicates.

Extract the recordings as linked above and run from the repository
root. CSV fields six and seven give application time in nanoseconds
and the number of changed rows. Add `--receiver` before `time` to
exercise the live receiver.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- time 64 40 120 captures/*.bin > snapshots-40.csv
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- time 64 128 256 captures/*.bin > snapshots-128.csv
```

## Scoring literal suffixes in Quick Open

In `lib.rs`, the first dot starts the only possible match for `.rs`.
When the text from that first possible position to the end equals
the query, the [scorer](../../../src/picker_query.rs) already knows
the alignment. It adjusts the precomputed word score for the actual
boundary before the first character. A match at column one still gets
its larger bonus.

The shortcut requires a byte-for-byte match and the original text
must fit the matrix. A case difference can change the score. An
earlier dot or extra trailing characters can allow a better alignment.
The existing scoring rules still apply in those cases.

The [filename bonus](../../../src/vim9_project.rs) has a separate
subsequence check after a suffix miss. It consumes an exact next byte
directly. For a gap it now uses the same byte search as the scorer,
looking for both cases of an ASCII letter or just the requested byte
for punctuation. Each step leaves room for the remaining query.
Invalid UTF-8 filenames still earn no bonus, and each display path
is scored independently.

The [measurements](round-31-picker.csv) compare ordered results for up
to 24 files. An optimized local harness ran both versions in one process
on CPU 0 and timed the ranking call with the thread CPU clock. Each
series discards a warm-up pair. Two series covered all 331 cases.
They started in opposite orders and timed one ranking at a time, with
41 and 37 pairs on Git paths and 25 and 21 elsewhere.
A third series averaged nine rankings per sample for 31 more pairs on
209 cases. A fourth series reversed the starting order of the batch
test for 131 cases on the Git, multilingual and two workspace
snapshots. CSV time columns use nanoseconds per ranking. Empty
fields denote an unmeasured series.

* `git` contains all 5,487 paths from `4fb2c8c`. Every path is ASCII.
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
| git | `文` | 41.3 | 41.6 | 0.7% | 15/31 |
| git | `frame.rs` | 193.7 | 201.0 | 3.7% | 11/31 |
| git | `workflow` | 121.2 | 113.7 | -6.1% | 19/31 |
| git | `rs` | 1,006.6 | 966.1 | -4.0% | 18/31 |
| git | `md` | 403.4 | 328.4 | -18.6% | 26/31 |
| git | `a` | 136.7 | 129.2 | -5.5% | 18/31 |
| git | `ww` | 193.8 | 153.8 | -20.6% | 25/31 |
| git | `aa` | 604.0 | 548.5 | -9.2% | 20/31 |
| git | `vm` | 337.0 | 270.6 | -19.7% | 24/31 |
| git | `RS` | 1,099.5 | 1,052.5 | -4.3% | 22/31 |
| git | `.rs` | 438.4 | 326.9 | -25.4% | 25/31 |
| git | `Rs` | 1,034.4 | 1,005.6 | -2.8% | 17/31 |
| git | `Md` | 417.9 | 330.2 | -21.0% | 24/31 |
| git | `.md` | 336.9 | 250.1 | -25.8% | 26/31 |
| git | `.toml` | 188.1 | 173.0 | -8.0% | 20/31 |
| git | `yml` | 268.5 | 201.2 | -25.1% | 22/31 |
| git | `.py` | 386.5 | 292.4 | -24.3% | 27/31 |
| git | `.txt` | 299.0 | 278.1 | -7.0% | 18/31 |
| git | `.json` | 417.6 | 296.5 | -29.0% | 31/31 |
| git | `.vim` | 172.1 | 174.3 | 1.3% | 16/31 |
| git | `.RS` | 422.9 | 334.7 | -20.9% | 26/31 |
| git | `.MD` | 337.2 | 287.9 | -14.6% | 27/31 |
| git | `.rS` | 493.3 | 394.2 | -20.1% | 25/31 |
| multi | `工作区` | 404.0 | 389.1 | -3.7% | 14/31 |
| multi | `模块_` | 400.7 | 368.8 | -8.0% | 20/31 |
| multi | `数据表` | 580.0 | 513.8 | -11.4% | 21/31 |
| multi | `数据.rs` | 554.4 | 531.0 | -4.2% | 16/31 |
| multi | `rs` | 1,133.5 | 721.8 | -36.3% | 31/31 |
| multi | `.rs` | 1,398.1 | 903.9 | -35.3% | 30/31 |
| multi | `表.rs` | 713.6 | 676.5 | -5.2% | 21/31 |
| unique | `模块数表` | 2,563.5 | 2,530.2 | -1.3% | 16/31 |
| unique | `rs` | 1,336.8 | 822.0 | -38.5% | 29/31 |
| unique | `.rs` | 1,676.2 | 969.0 | -42.2% | 29/31 |
| shared | `worker_19999` | 967.9 | 1,028.0 | 6.2% | 13/31 |
| shared | `wkr` | 3,065.6 | 2,998.2 | -2.2% | 17/31 |
| shared | `ww` | 1,187.8 | 1,125.4 | -5.3% | 24/31 |
| shared | `rs` | 2,504.3 | 2,402.9 | -4.0% | 17/31 |
| shared | `wk` | 1,627.4 | 1,547.1 | -4.9% | 17/31 |
| shared | `RS` | 2,379.8 | 2,330.6 | -2.1% | 17/31 |
| shared | `.rs` | 1,551.0 | 678.3 | -56.3% | 30/31 |
| shared | `.RS` | 1,701.1 | 1,670.8 | -1.8% | 21/31 |
| shared | `md` | 1,124.9 | 996.7 | -11.4% | 23/31 |
| shared | `.md` | 762.2 | 704.1 | -7.6% | 19/31 |
| shared | `py` | 733.4 | 617.0 | -15.9% | 23/31 |
| shared | `.py` | 855.1 | 764.8 | -10.6% | 19/31 |
| shared | `.rS` | 1,709.1 | 1,648.8 | -3.5% | 17/31 |
| prefix | `ww` | 1,329.7 | 1,220.4 | -8.2% | 17/31 |
| prefix | `worker_19999` | 912.9 | 870.9 | -4.6% | 20/31 |
| prefix | `wk` | 1,496.4 | 1,479.0 | -1.2% | 18/31 |
| prefix | `rs` | 2,286.3 | 2,004.2 | -12.3% | 20/31 |
| prefix | `md` | 953.0 | 982.4 | 3.1% | 17/31 |
| prefix | `wkr` | 3,119.0 | 2,920.3 | -6.4% | 19/31 |
| prefix | `RS` | 2,372.9 | 2,494.2 | 5.1% | 16/31 |
| prefix | `.rs` | 1,676.3 | 723.1 | -56.9% | 29/31 |
| prefix | `.RS` | 1,894.4 | 1,813.3 | -4.3% | 21/31 |
| prefix | `.md` | 806.4 | 694.1 | -13.9% | 23/31 |
| prefix | `py` | 775.2 | 809.9 | 4.5% | 15/31 |
| prefix | `.py` | 807.7 | 722.7 | -10.5% | 22/31 |
| prefix | `.rS` | 1,747.9 | 1,644.3 | -5.9% | 19/31 |
| names1 | `rs` | 2,088.5 | 1,468.1 | -29.7% | 29/31 |
| names1 | `.rs` | 3,247.5 | 1,717.8 | -47.1% | 28/31 |
| names20000 | `rs` | 2,617.8 | 1,368.8 | -47.7% | 28/31 |
| names20000 | `.rs` | 2,339.0 | 1,227.9 | -47.5% | 31/31 |

On the 5,487 Git paths, `.rs` took 25.4% and 21.9% less time in
batches and `.md` took 25.8% and 22.4% less. Both queries also cost
less in the single rankings, though the reduction for `.md` ranged
from 4.0% to 14.1%. Other queries improved without an exact suffix.
For instance, the two `ww` batches took 20.6% and 27.3% less time.
The `.vim` batches cost 1.3% and 6.6% more. For `a`, the changes went
in opposite directions at −5.5% and +5.6%.

On the two workspace layouts, single rankings for `.rs` took
44.9–54.4% less time and batches took 52.7–56.9% less. On `multi`
the `.md` batches took 46.5% and 51.0% less time. A mixed-case or
uppercase extension often needs the full scorer because of case
penalties. On `unique`, the first batches for `.rs` and `.RS` took
42.2% and 5.2% less time, respectively.

On `prefix`, `.RS` cost 7.8% and 1.1% more in single rankings and
4.3% and 12.0% less in batches. The longer query `worker_19999` took
3.2% and 19.1% more in single rankings on this layout. On `shared`,
it took 6.2% and 1.2% more in batches.

The harness checked ordered paths after each single ranking and
after the ninth ranking in each batch. All checks passed. Separate
tests checked 23,592,960 filename classifications, including 17,003,520
on invalid UTF-8, and 12,600 comparisons using independent file and
display paths. Another 102,400 rankings agreed with full sorts at five
result limits.

A test of literal suffixes compared the scorer with independent Skim
matchers in 6,488,064 cases. It used 8,192 patterns from one to sixteen
characters long, 132 preceding characters and both case modes. Inputs
included exact tails, lowercase variants and a second literal match
after a space. All agreed. Other tests covered all Unicode scalars in
6,672,384 project comparisons, 93,312 mixed-width, case and shortlist
cases and 3,145,728 score cutoffs.

After 16,384 edits, the [workflow picker](../../../src/workflows/picker.rs)
agreed at every step with a newly built picker on the selection and
filtered order. Local builds of the
[Quick Open](../../../examples/project_picker.rs) and
[workflow](../../../examples/workflow_picker.rs) example loops gave
the same counts and order hashes across revisions on 67 and 25
inputs respectively.

```sh
cargo test --locked --lib picker_query::tests
cargo test --locked --lib vim9::project::tests
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 4fb2c8c | cargo run --locked --release --example project_picker -- rs RS .rs .RS md .md .py .json ww frame.rs workflow 文
```

## Sparse GIF copies during temporary overlays

On canvases at least 512 pixels wide, the [GIF decoder](../../../crates/jterm_media/src/gif_animation.rs)
uses eight bands per row. When at most half of all bands are occupied,
it now copies only the parts outside a pending `Background` clear.
This avoids copying the same pixels and clearing them again for every
temporary `Previous` overlay. The dense path and memory budgets stay
unchanged.

The new [fixtures](../../../crates/jterm_media/examples/gif_disposal.rs)
keep the middle half of each row, clear a rectangle, then display 14
moving temporary patches. The `wipe` clear shifts one column right,
leaving one occupied column. The `erase` clear covers the entire strip.
The `wide-trim` clear leaves 16 columns on each side and four rows at
the top and bottom. Each clip retains 16 frames at exactly 32 MiB.
Unprefixed cases are 1,024 × 512. The `narrow-`, `medium-` and
`wide-` prefixes select 512 × 1,024, 2,048 × 256 and 4,096 × 128.

For each new fixture, summing the copied ranges from the patch
positions gives 15,728,640 bytes across 15 transfers
before the change. The `erase` cases now copy 1,048,576 bytes, all
for the second frame. The `wide-wipe` case copies 1,055,744 bytes
and `wide-trim` copies 2,181,120. These counts exclude zero
initialization and patch writes.

A local harness ran 13 alternating pairs of fresh processes on CPU 1.
Each process hashed pixels and delays during one warm-up, then
timed five in-memory decodes including release, or 16 for `sprite` and
`background`. The table gives median thread CPU time per decode and
median Linux `VmHWM` from seven separate pairs.

| Fixture | Earlier → updated (ms) | Faster pairs | Earlier → updated RSS (KiB) |
| --- | ---: | ---: | ---: |
| `narrow-wipe` | 29.568 → 29.596 | 8/13 | 34,508 → 34,468 |
| `wipe` | 30.640 → 29.002 | 9/13 | 34,468 → 34,500 |
| `medium-wipe` | 28.349 → 17.478 | 13/13 | 34,476 → 20,408 |
| `wide-wipe` | 22.834 → 12.738 | 13/13 | 27,208 → 12,908 |
| `narrow-erase` | 29.024 → 7.634 | 13/13 | 34,532 → 6,580 |
| `erase` | 29.353 → 7.661 | 13/13 | 34,508 → 7,200 |
| `medium-erase` | 27.489 → 7.953 | 13/13 | 34,508 → 7,148 |
| `wide-erase` | 23.306 → 7.034 | 13/13 | 27,232 → 5,968 |
| `wide-trim` | 22.737 → 17.309 | 12/13 | 27,232 → 27,224 |
| `half-width` | 29.150 → 35.855 | 2/13 | 34,556 → 34,540 |
| `wide-half-width` | 26.515 → 26.081 | 6/13 | 27,884 → 27,852 |
| `sprite` | 2.250 → 2.256 | 5/13 | 4,576 → 4,620 |
| `background` | 2.287 → 2.292 | 5/13 | 3,264 → 3,256 |
| `keep` | 9.718 → 9.154 | 8/13 | 14,596 → 14,676 |
| `wide-keep` | 9.174 → 9.741 | 6/13 | 9,980 → 9,984 |
| `wide-half-keep` | 25.890 → 24.067 | 7/13 | 27,416 → 27,384 |

All four `erase` cases took 69.8–73.9% less time. The one-column
`wipe` cases were more sensitive to width. At 512 pixels the change
left peak RSS and time nearly flat. At 4,096 pixels peak RSS fell by
14,300 KiB. The dense `half-width` control was 23.0% slower despite
taking the existing dense path in both builds.

A second 13 pairs per control timed 64 decodes for `sprite` and
`background` and eight for the remaining four.

| Control | Earlier → updated (ms) | Faster pairs |
| --- | ---: | ---: |
| `narrow-wipe` | 38.885 → 36.585 | 6/13 |
| `wipe` | 37.541 → 32.004 | 8/13 |
| `half-width` | 33.236 → 43.702 | 2/13 |
| `wide-half-width` | 34.395 → 32.708 | 8/13 |
| `sprite` | 2.705 → 2.768 | 5/13 |
| `background` | 2.531 → 2.460 | 7/13 |

The longer `half-width` runs were 31.5% slower. As a sensitivity
check, a separate binary linked both decoders and alternated them
in the same process for 21 pairs of five decodes each. Medians
were 29.085 → 29.304 ms, with 11 faster pairs. The large slowdown
appeared in both CPU 1 fresh-process trials. Its cause remains
unresolved.

A separate `half-width` check on CPU 3 started with the updated
build and alternated order, interleaving pairs of identical baseline
processes. With five decodes per process, median thread CPU time was
34.031 → 36.786 ms (7/13 faster). With eight it was 43.409 →
37.202 ms (9/17). Baseline-only pairs differed by 5.0% and 9.8%,
respectively. Both builds had the same median minor page fault
counts per process (49,479 and 73,954), with no major faults.
Neither run reproduced the size of the CPU 1 slowdown.

The [regression test](../../../crates/jterm_media/tests/gif.rs)
checks repeated restores, fully covered strips, two surviving sides
within a band, clipped rows and disjoint clears at seven widths from
511 to 4,096. Interlaced frames matched a full-canvas reference.
All 16 fixtures matched by pixel and delay hash, fit the exact
budget and failed one byte below it.

An external full-canvas compositor checked 256 occupancy masks
at each of 16 widths. All 4,096 GIFs and 122,880 frames matched in
both builds. A separate reference using raw palette indices matched
32,768 frames in 4,096 animations. Another comparison reproduced
the pixels and delays of `4fb2c8c` for 14,336 files and 114,688
frames. Both builds rejected every generated clip with one byte
less than its budget and with the last byte removed.

```sh
cd crates/jterm_media
cargo test --locked --test gif
cargo build --locked --release --example gif_disposal
samples=$(mktemp -d)
for mode in narrow-wipe wipe medium-wipe wide-wipe narrow-erase erase medium-erase wide-erase wide-trim half-width wide-half-width sprite background keep wide-keep wide-half-keep
do
  target/release/examples/gif_disposal encode "$mode" "$samples/$mode.gif"
  target/release/examples/gif_disposal time "$samples/$mode.gif"
  target/release/examples/gif_disposal measure "$samples/$mode.gif"
done
cd ../..
```

## API chat with trailing line endings

The [single-chat encoder](../../../src/ai/conversation.rs) can now
escape one final LF or CRLF after a plain body. Serde still encodes
the entire message if the body contains a character below U+0020,
a double quote or a backslash. Directly copied messages must total
at least 8 KiB. The draft, context and messages left to Serde must
together fit within one eighth of that size. Both checks use raw bytes.
The 8 MiB output limit includes the extra byte per escaped CR or LF.

An optimized external harness ran [store](../../../src/agent_workspace/store.rs)
operations with both encoders against in-memory SQLite 3.54.1 with
application indexes and triggers, a fixed clock, minimal workspace
facts and no active job. Each pair reset the rows before timing and
checked reply equality afterwards. Load started with an empty template.
Reload and draft started with a saved snapshot. Edits used `新草稿`
or 64 KiB with an LF every 128 bytes.

Each column shows thread CPU time in µs on CPU 3, `4fb2c8c` → candidate.
Six series alternated order within each series and reversed the starting
order between series. Each discarded one warm-up pair per case. Values
are medians of six medians from 31 measured pairs each, or 101 for the
two smaller cases.

Messages were 100 × 8,192 bytes of padded ASCII with the indicated endings,
except Han (2,730 copies of `中` and CRLF), padded JSON containing a `text`
field and LF, shell commands and output (100 × 128 bytes), and short plain
text (2 × 32 bytes).

| Message window | Load | Reload | Draft |
| --- | ---: | ---: | ---: |
| LF on last 12 | 1,492.5 → 800.5 (-46.4%) | 2,465.7 → 1,996.2 (-19.0%) | 2,937.3 → 2,195.1 (-25.3%) |
| LF on even rows | 1,426.8 → 848.5 (-40.5%) | 1,932.9 → 1,447.9 (-25.1%) | 2,829.9 → 2,446.3 (-13.6%) |
| LF on all | 1,308.1 → 721.7 (-44.8%) | 2,053.5 → 1,471.8 (-28.3%) | 3,135.8 → 2,622.2 (-16.4%) |
| CRLF on all | 1,258.3 → 762.1 (-39.4%) | 2,023.2 → 1,518.8 (-24.9%) | 3,223.2 → 2,604.6 (-19.2%) |
| Han with CRLF | 1,645.6 → 1,015.1 (-38.3%) | 2,301.1 → 1,869.9 (-18.7%) | 3,505.2 → 3,230.8 (-7.8%) |
| LF with 64 KiB edit | — | — | 2,963.2 → 2,506.3 (-15.4%) |
| LF on last 11 | 912.2 → 749.7 (-17.8%) | 2,324.5 → 2,079.7 (-10.5%) | 3,027.4 → 2,420.7 (-20.0%) |
| LF on last row | 805.1 → 786.2 (-2.4%) | 2,014.2 → 1,972.8 (-2.1%) | 3,103.8 → 2,664.9 (-14.1%) |
| Tab on last 11 | 799.3 → 747.8 (-6.4%) | 1,690.7 → 1,547.9 (-8.4%) | 2,743.0 → 2,869.4 (+4.6%) |
| Tab on last 12 | 1,559.1 → 1,489.8 (-4.4%) | 2,489.0 → 2,384.3 (-4.2%) | 3,557.2 → 3,392.0 (-4.6%) |
| LF every 128 bytes | 1,379.2 → 1,369.3 (-0.7%) | 1,980.8 → 1,941.1 (-2.0%) | 3,487.6 → 3,519.3 (+0.9%) |
| Two final LFs | 1,341.9 → 1,366.3 (+1.8%) | 2,191.3 → 2,177.0 (-0.7%) | 3,231.4 → 3,411.7 (+5.6%) |
| JSON with LF | 1,389.3 → 1,366.6 (-1.6%) | 2,043.2 → 2,034.0 (-0.5%) | 3,111.6 → 3,145.5 (+1.1%) |
| Plain | 950.7 → 1,016.0 (+6.9%) | 1,369.4 → 1,264.3 (-7.7%) | 2,083.1 → 2,112.0 (+1.4%) |
| Shell with CRLF | 187.1 → 177.4 (-5.2%) | 256.4 → 248.9 (-2.9%) | 258.2 → 253.4 (-1.9%) |
| Short | 30.5 → 31.0 (+1.6%) | 33.5 → 33.4 (-0.5%) | 39.7 → 40.0 (+0.6%) |

With LF on every row, the candidate was faster in 179/186 loads,
151/186 reloads and 150/186 draft edits. With CRLF on every row it
was faster in 171/186 loads. A tab on each of the last twelve rows still
crosses the one-eighth cutoff. Internal newlines, repeated
line endings and quoted JSON still use ordinary serialization. Plain load time rose
6.9% despite the candidate winning 97/186 pairs. Two final LFs slowed
draft edits by 5.6% with 84/186 wins. A separate exploratory
build handling interior LFs was faster on only 5 of 21 loads with a newline
every 128 bytes, so the change covers only one final line ending.

Seven separate allocation pairs measured Rust allocation requests, counting
each reallocation at its new size. An LF load used 2,953,849 → 1,661,058 bytes (125 → 123 requests).
A plain load used 1,660,958 → 1,660,958 bytes (123 → 123 requests). The counts
exclude SQLite's native allocations.

Local differential checks covered all 16,384 two-byte ASCII suffixes after
Unicode text, 8,192 generated snapshots, and all 4,096 combinations of
escaped and plain inner messages at two widths. A 4 MiB LF/CRLF history
matched the baseline with 524,288 and 524,289 bytes of context and draft.
Mixed escaped snapshots of 8,388,607 and 8,388,608 bytes kept all 16
messages. At 8,388,609 bytes both versions dropped the oldest pair and
returned the same 7,864,260 bytes. A synthetic envelope checked the same
three sizes directly against the field insertion helper.

The [repository benchmark](../../../src/agent_workspace/store.rs) uses
a file-backed database and measures elapsed time. Each timed `load`
comes after a save. The `escaped_tail` messages at the end of the
window use the indicated `suffix` with no change in message size.
The large ASCII windows include cases with LF or CRLF on all 100
messages and controls with a tab on each of the last 11 or 12 messages.

```sh
cargo test --locked --lib ai::conversation::tests
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```
