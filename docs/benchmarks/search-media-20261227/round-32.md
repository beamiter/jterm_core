# Scrolling, mixed-case file searches, GIF clears and chat restores

This round compares against `46ef105`, which includes [round 31](round-31.md).
The measurements used optimized builds with Rust 1.101.0 on a shared
Linux x86-64 host. The two builds ran on the same logical CPU for
each comparison and alternated order. The tables give medians. A
faster pair means the updated build took less time.

* [Terminal frames](#reusing-annotation-checks-during-scrolls) took
  21.8% and 27.1% less receiver time at 40 and 128 rows with 64-byte
  packets. Larger packets did not consistently benefit.
* [Quick Open](#mixed-case-suffixes-in-quick-open) used 19.7–25.2% less
  CPU time for `.JSON` in batches on Git paths. Lowercase `.json` cost
  0.4–6.8% more.
* [GIF decoding](#dense-gif-clears-around-the-quarter-width-boundary)
  used 13.0–30.4% less CPU time when the cleared rectangle was one
  column short of half the canvas width. At exactly half the
  width the gains were inconsistent.
* [Chat restores](#reusing-validated-chat-templates) used 34.2% less
  CPU time on a repeated load of 100 plain 8 KiB messages. With a
  64 KiB block context, the first read cost 17.4% more.

## Reusing annotation checks during scrolls

When a full annotation table arrives, [frame validation](../../../crates/jterm_engine/src/frame.rs)
still looks up every annotated row in the public patches. A row moving
up one line can reuse the previous check if its annotation and cell
slice are both the same immutable allocations. Every other row gets
the normal grapheme and image checks. Stamp, budget, geometry, cursor
and underline checks are unchanged.

On the [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility),
each viewport received 15,380 packets of up to 64 bytes. We compared
`46ef105` with the change on CPU 2. After one warmup per build, 15
pairs of fresh processes alternated order. Each entry is the median
of the per-process wall-clock medians for the last receiver update in
the sequence. “One” changes one row and “full” changes every row.
Sequences can overlap within a recording.

| Viewport | Sequence | Count | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| 40 × 120 | One → full | 3,754 | 589 | 329 | 15/15 |
| 40 × 120 | One → full → full | 1,422 | 578 | 321 | 15/15 |
| 40 × 120 | Full → full | 4,910 | 311 | 274 | 15/15 |
| 40 × 120 | Full → full → full | 3,282 | 222 | 229 | 0/15 |
| 40 × 120 | One | 5,035 | 91 | 91 | 3/15 |
| 128 × 256 | One → full | 3,604 | 2,281 | 1,126.5 | 15/15 |
| 128 × 256 | One → full → full | 1,363 | 2,243 | 1,098 | 15/15 |
| 128 × 256 | Full → full | 4,614 | 933 | 807 | 15/15 |
| 128 × 256 | Full → full → full | 3,033 | 695 | 670 | 9/15 |
| 128 × 256 | One | 5,140 | 135 | 125 | 8/15 |

Summed receiver time fell from 7.05 to 5.51 ms at 40 rows and
25.46 to 18.55 ms at 128 rows, both 15/15. Nine more pairs using
the thread CPU clock gave 12.83 → 10.27 ms (8/9) and 25.07 → 18.57 ms
(9/9), including clock reads. The wall-clock sum over all replay
phases excluding rendering was 64.46 → 64.00 ms (11/15) and
184.42 → 175.96 ms (14/15). With 4,096-byte packets, neither
viewport had a one → full transition. Receiver time rose from
0.198 to 0.225 ms (2/15) and 0.586 to 0.734 ms (5/15). Across
all phases the same 4,096-byte runs took 15.55 → 15.52 ms (7/15)
and 26.86 → 24.67 ms (9/15).

A separate sweep summed parsing, frame capture, delta creation and
live application per run. The table gives medians and faster pairs.
The shared host had higher concurrent load during this sweep. Thread
CPU readings include clock overhead and exclude time off the CPU.

| Bytes | Packets | 40 rows, wall (ms) | 128 rows, wall (ms) | 40 rows, CPU (ms) | 128 rows, CPU (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 7,692 | 128.55 → 118.91 (8/15) | 191.15 → 203.39 (8/15) | 85.14 → 81.28 (7/9) | 152.44 → 155.97 (4/9) |
| 512 | 1,925 | 49.10 → 55.36 (5/15) | 83.84 → 83.43 (9/15) | 35.50 → 36.31 (3/9) | 55.40 → 55.18 (6/9) |
| 1,024 | 963 | 92.37 → 76.53 (6/15) | 146.22 → 173.13 (7/15) | 25.67 → 25.52 (6/9) | 41.19 → 40.37 (6/9) |
| 4,096 | 242 | 24.42 → 21.03 (6/15) | 28.72 → 28.37 (6/15) | 17.48 → 17.13 (5/9) | 25.52 → 25.11 (3/9) |

At 128 bytes the 305 and 253 one → full updates still improved in
all 15 wall-clock pairs. No such transitions occurred from 512 bytes
upward. Larger packets showed no consistent overall gain.

Immutable snapshot application fell from 11.83 to 10.41 ms and
32.64 to 27.19 ms across the 64-byte replay, both 15/15. Within
that replay the third consecutive full update slowed at both heights,
217 → 229 ns and 428 → 460 ns, both 0/15.

Three runs per configuration matched allocation counts and requested
bytes for 188,901 receiver and 96,621 snapshot packets. In a separate
comparison of 2,304 annotated scrolls at nine heights, both builds
and both application paths agreed on 6,912 accepts and 6,912
rejections. This included reordered patches, copied cells, missing
rows and mismatched graphemes. The [regression test](../../../crates/jterm_engine/tests/frame_budget.rs)
caught an invalid edit slipping through when we removed either
identity check in isolation.

Extract the recordings as linked above. From the repository root,
run the commands below on each revision. CSV fields six and seven give
application time in nanoseconds and changed rows. Omit `--receiver`
for immutable snapshots. To repeat the wall-clock sweep, substitute
`128`, `512`, `1024` and `4096` for `64` and sum CSV fields three to six.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 40 120 captures/*.bin > receiver-40.csv
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 128 256 captures/*.bin > receiver-128.csv
```

## Mixed-case suffixes in Quick Open

For the query `.RS` in `src/main.rs`, the first possible match is the
dot. The remaining text has the same byte length as the query. Skim
folds only ASCII letters, which preserves byte length. A gap would
leave too few bytes for a match.

The [scorer](../../../src/picker_query.rs) checks that single alignment
directly. It uses the spelling in the path for camel-case bonuses and
counts each letter that differs in case for the penalty. The first
character still gets its actual boundary bonus, including the doubled
bonus in column one. A case-sensitive query still requires an exact
match. The shortcut only applies to patterns of up to 16 characters
when the original text fits the scoring matrix. If an earlier dot
leaves more than one possible alignment, the existing search still
chooses the best one.

The [measurements](round-32-picker.csv) compare ordered results for up
to 24 files. An optimized local harness ran both versions in one process
on CPU 0 and timed the ranking call with the thread CPU clock. Each
series discards a warm-up pair. Two series covered all 347 cases.
They started in opposite orders and timed one ranking at a time, with
41 and 37 pairs on Git paths and 25 and 21 elsewhere.
A third series averaged nine rankings per sample for 31 more pairs on
225 cases. A fourth series reversed the starting order of the batch
test for 147 cases on the Git, multilingual and two workspace
snapshots. Each batch includes releasing the first eight results.
The last result, or the only result for a single ranking, is checked
and released after timing. The CSV reports nanoseconds per ranking
across 29,798 pairs. Empty fields denote an unmeasured series.

* `git` contains all 5,489 paths from `46ef105`. Every path is ASCII.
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
| git | `文` | 44.9 | 43.7 | -2.5% | 20/31 |
| git | `frame.rs` | 175.8 | 175.7 | -0.0% | 18/31 |
| git | `workflow` | 119.9 | 122.2 | 1.9% | 15/31 |
| git | `rs` | 1,091.3 | 1,007.8 | -7.7% | 15/31 |
| git | `md` | 338.6 | 328.6 | -2.9% | 13/31 |
| git | `a` | 117.1 | 127.0 | 8.4% | 12/31 |
| git | `ww` | 139.2 | 128.3 | -7.8% | 18/31 |
| git | `aa` | 508.7 | 512.2 | 0.7% | 15/31 |
| git | `vm` | 227.3 | 236.2 | 3.9% | 15/31 |
| git | `RS` | 1,094.4 | 995.5 | -9.0% | 22/31 |
| git | `.rs` | 286.2 | 274.0 | -4.2% | 18/31 |
| git | `Rs` | 966.3 | 947.8 | -1.9% | 16/31 |
| git | `.md` | 242.2 | 227.6 | -6.0% | 19/31 |
| git | `.toml` | 174.9 | 154.4 | -11.7% | 25/31 |
| git | `yml` | 188.7 | 190.9 | 1.2% | 19/31 |
| git | `.py` | 318.9 | 296.7 | -6.9% | 17/31 |
| git | `.json` | 295.5 | 315.4 | 6.8% | 12/31 |
| git | `.vim` | 200.1 | 174.5 | -12.8% | 19/31 |
| git | `.RS` | 378.0 | 322.7 | -14.6% | 21/31 |
| git | `.MD` | 276.2 | 258.3 | -6.5% | 21/31 |
| git | `.rS` | 410.7 | 349.0 | -15.0% | 20/31 |
| git | `.JSON` | 442.6 | 331.1 | -25.2% | 28/31 |
| git | `.Json` | 398.8 | 331.0 | -17.0% | 27/31 |
| git | `.Py` | 329.3 | 320.0 | -2.8% | 18/31 |
| git | `.Rs` | 366.5 | 351.9 | -4.0% | 17/31 |
| git | `.Md` | 281.8 | 271.6 | -3.6% | 18/31 |
| multi | `工作区` | 396.3 | 350.5 | -11.6% | 18/31 |
| multi | `模块_` | 385.1 | 418.2 | 8.6% | 15/31 |
| multi | `数据表` | 477.4 | 453.6 | -5.0% | 18/31 |
| multi | `数据.rs` | 448.1 | 421.2 | -6.0% | 19/31 |
| multi | `表.RS` | 730.4 | 658.5 | -9.8% | 20/31 |
| multi | `导出数表` | 363.1 | 433.9 | 19.5% | 11/31 |
| multi | `rs` | 758.3 | 779.4 | 2.8% | 13/31 |
| multi | `.rs` | 864.1 | 814.4 | -5.7% | 17/31 |
| multi | `.RS` | 1,608.4 | 1,054.6 | -34.4% | 31/31 |
| multi | `.md` | 825.7 | 732.3 | -11.3% | 21/31 |
| multi | `.rS` | 1,406.2 | 1,049.5 | -25.4% | 31/31 |
| multi | `表.rs` | 740.0 | 673.8 | -8.9% | 23/31 |
| multi | `.MD` | 1,324.4 | 933.1 | -29.5% | 29/31 |
| multi | `.Rs` | 1,412.2 | 1,086.0 | -23.1% | 30/31 |
| multi | `表.Rs` | 682.0 | 693.4 | 1.7% | 17/31 |
| unique | `模块数表` | 2,321.6 | 2,436.7 | 5.0% | 10/31 |
| unique | `rs` | 746.7 | 728.5 | -2.4% | 17/31 |
| unique | `.rs` | 868.4 | 811.9 | -6.5% | 17/31 |
| unique | `.RS` | 1,508.3 | 1,068.2 | -29.2% | 28/31 |
| unique | `.rS` | 1,531.5 | 1,058.2 | -30.9% | 30/31 |
| shared | `worker_19999` | 1,126.7 | 996.0 | -11.6% | 20/31 |
| shared | `wkr` | 2,883.1 | 2,798.3 | -2.9% | 17/31 |
| shared | `ww` | 1,133.1 | 1,093.2 | -3.5% | 13/31 |
| shared | `rs` | 2,013.0 | 1,843.2 | -8.4% | 19/31 |
| shared | `wk` | 1,540.0 | 1,582.9 | 2.8% | 16/31 |
| shared | `RS` | 2,113.7 | 2,121.1 | 0.3% | 18/31 |
| shared | `.rs` | 770.1 | 689.2 | -10.5% | 23/31 |
| shared | `.RS` | 1,654.0 | 987.6 | -40.3% | 28/31 |
| shared | `md` | 843.3 | 829.3 | -1.7% | 14/31 |
| shared | `.md` | 680.7 | 674.1 | -1.0% | 17/31 |
| shared | `py` | 657.7 | 617.6 | -6.1% | 18/31 |
| shared | `.py` | 744.4 | 721.6 | -3.1% | 21/31 |
| shared | `.rS` | 1,490.2 | 1,015.9 | -31.8% | 28/31 |
| shared | `.MD` | 856.0 | 772.2 | -9.8% | 24/31 |
| shared | `.Md` | 812.5 | 734.4 | -9.6% | 22/31 |
| shared | `.Rs` | 1,424.6 | 1,050.0 | -26.3% | 31/31 |
| shared | `.Py` | 793.3 | 752.7 | -5.1% | 20/31 |
| prefix | `ww` | 1,138.1 | 1,101.2 | -3.2% | 21/31 |
| prefix | `worker_19999` | 1,027.3 | 951.2 | -7.4% | 22/31 |
| prefix | `wk` | 1,449.0 | 1,376.8 | -5.0% | 17/31 |
| prefix | `rs` | 1,966.5 | 1,931.8 | -1.8% | 16/31 |
| prefix | `md` | 825.7 | 844.6 | 2.3% | 17/31 |
| prefix | `wkr` | 2,801.6 | 2,870.2 | 2.4% | 16/31 |
| prefix | `RS` | 2,056.9 | 2,063.3 | 0.3% | 17/31 |
| prefix | `.rs` | 711.5 | 635.6 | -10.7% | 25/31 |
| prefix | `.RS` | 1,599.4 | 972.4 | -39.2% | 31/31 |
| prefix | `.md` | 1,509.5 | 842.5 | -44.2% | 16/31 |
| prefix | `py` | 656.2 | 645.5 | -1.6% | 18/31 |
| prefix | `.py` | 751.7 | 682.8 | -9.2% | 22/31 |
| prefix | `.rS` | 1,563.6 | 1,026.0 | -34.4% | 30/31 |
| prefix | `.MD` | 965.6 | 805.2 | -16.6% | 23/31 |
| prefix | `.Md` | 813.5 | 760.7 | -6.5% | 21/31 |
| prefix | `.Rs` | 1,333.8 | 910.1 | -31.8% | 30/31 |
| prefix | `.Py` | 889.9 | 758.0 | -14.8% | 26/31 |
| names1 | `rs` | 1,370.5 | 1,374.9 | 0.3% | 15/31 |
| names1 | `.rs` | 1,380.7 | 1,352.8 | -2.0% | 14/31 |
| names1 | `.rS` | 2,308.7 | 1,823.7 | -21.0% | 28/31 |
| names20000 | `rs` | 1,367.9 | 1,294.5 | -5.4% | 20/31 |
| names20000 | `.rs` | 1,399.4 | 1,367.7 | -2.3% | 16/31 |
| names20000 | `.rS` | 2,302.5 | 1,821.4 | -20.9% | 28/31 |

On the 5,489 Git paths, `.JSON` took 14.0% and 19.6% less CPU time
in the two single-ranking runs and 25.2% and 19.7% less in batches.
For `.RS` the reductions were 1.7% and 3.8% in single rankings and
14.6% and 11.1% in batches. The batch change for `.rS` ranged from
−15.0% to +0.6%.

Several controls moved the other way. For lowercase `.json` on Git
paths both single-ranking runs took longer, by 3.4% and 10.3%.
Its batches took 6.8% and 0.4% more time. The two single-ranking
runs for `vim9` cost 12.6% and 12.5% more. For `.rs` the batch
changes had opposite signs at −4.2% and +6.4%.

On the two workspace layouts, batches for `.RS` took 31.0–40.3%
less time, and those for `.rS` took 30.6–34.5% less. On the
multilingual layout, `.RS` batches took 34.4% and 27.5% less time,
and `.MD` batches took 29.5% and 35.6% less.

On the same multilingual layout, `导出数表` cost 26.1% and 16.7%
more in single rankings and 19.5% and 11.2% more in batches. This
query never reaches the new case-folding branch on these five path
shapes. Four additional batch runs on CPUs 0 and 4 reproduced a
13.8–19.4% slowdown. In a separate check we built the example loop
as two executables and ran 15 alternating pairs of fresh processes
after a warm-up pair on each CPU. Median wall time for this query fell
by 18.4% on CPU 0 and 11.1% on CPU 4. The reason for the discrepancy
is unresolved. For `.RS`, the updated executable took less time in
all 30 pairs, with median reductions of 26.9% and 26.1%.

The `unique` layout also showed slower single rankings for `工具数据`
(+29.3% and +22.0%). Two further batch runs on CPU 4 gave smaller
increases of 3.7% and 2.7%. These extra checks are outside the CSV.

The harness checked ordered paths after each single ranking and
after the ninth ranking in each batch. All checks passed. Separate
tests checked 23,592,960 filename classifications, including 17,003,520
on invalid UTF-8, and 12,600 comparisons using independent file and
display paths. Another 102,400 rankings agreed with full sorts at five
result limits.

A separate comparison randomized ASCII case inside 16,384 patterns
one to sixteen characters long. Each pattern ran with 132 different
preceding characters and also at column one, in both case modes.
All 8,650,752 scores agreed with independent Skim matchers, both with
and without a cutoff one point below the expected score on a hit.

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
the same counts and order hashes across revisions on 72 and 25
inputs respectively.

The repository commands below run independent checks on each build.
The [ignored benchmarks](../../../src/vim9_benchmarks.rs) average four
rankings per CPU sample. The example prints an order hash and median
wall time over 41 rankings. The paired CSV used the local comparison
harness described above.

```sh
cargo test --locked --lib picker_query::tests
cargo test --locked --lib vim9::project::tests
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 46ef105 | cargo run --locked --release --example project_picker -- rs RS .rs .RS .rS .Rs .md .MD .py .Py .json .JSON ww frame.rs workflow 文
```

## Dense GIF clears around the quarter-width boundary

The [GIF decoder](../../../crates/jterm_media/src/gif_animation.rs)
now skips copying a pending `Background` clear on dense canvases when
the visible rectangle spans at least a quarter of each dimension.
Previously the width had to reach half the canvas. Disposal walks
only visible rows in canvas order. Decoding still consumes every encoded
row in file order, including clipped and interlaced rows.

The new [fixtures](../../../crates/jterm_media/examples/gif_disposal.rs)
keep a full frame, clear a rectangle leaving four rows at each end,
then display 14 temporary `Previous` overlays. The `near-half` clear
is one column short of half the width. On a 1,024 × 512 canvas it
saves 14 × 511 × 504 × 4 = 14,422,464 bytes of copying per animation,
excluding initialization and patch writes. All 16 frames still count
toward the 32 MiB budget. The `narrow-`, `medium-` and `wide-`
prefixes select 512 × 1,024, 2,048 × 256 and 4,096 × 128 canvases.

A local harness compared `46ef105` and the update on CPU 1 in 13
alternating pairs of fresh processes. Each process hashed pixels and
delays during a warm-up, then timed five in-memory decodes including
release, or 16 for `sprite`. The table gives median thread CPU time
per decode and median Linux `VmHWM` from seven separate pairs.

| Fixture | Earlier → updated (ms) | Faster pairs | Earlier → updated RSS (KiB) |
| --- | ---: | ---: | ---: |
| `narrow-near-half` | 29.071 → 24.599 | 12/13 | 34,664 → 34,548 |
| `near-half` | 28.851 → 22.880 | 13/13 | 34,556 → 34,544 |
| `medium-near-half` | 28.633 → 24.922 | 12/13 | 34,552 → 34,576 |
| `wide-near-half` | 29.258 → 20.362 | 13/13 | 34,584 → 27,884 |
| `narrow-quarter-width` | 28.572 → 22.855 | 13/13 | 34,656 → 34,580 |
| `quarter-width` | 27.004 → 27.577 | 6/13 | 34,512 → 34,660 |
| `medium-quarter-width` | 27.198 → 25.609 | 12/13 | 34,664 → 34,548 |
| `wide-quarter-width` | 28.049 → 24.100 | 8/13 | 34,508 → 34,572 |
| `wide-third-width` | 27.611 → 20.193 | 13/13 | 34,608 → 34,500 |
| `wide-below-quarter` | 28.208 → 27.600 | 5/13 | 34,576 → 34,536 |
| `half-width` | 23.239 → 22.892 | 6/13 | 34,608 → 34,580 |
| `wide-half-width` | 21.315 → 21.201 | 7/13 | 27,840 → 27,884 |
| `inset` | 25.590 → 24.885 | 7/13 | 34,624 → 34,560 |
| `wide-inset` | 13.515 → 12.875 | 7/13 | 21,532 → 21,412 |
| `sprite` | 1.956 → 1.897 | 8/13 | 4,656 → 4,620 |
| `wide-wipe` | 9.378 → 8.871 | 8/13 | 12,924 → 12,828 |

The four `near-half` cases took 13.0–30.4% less CPU time, with
50 faster pairs out of 52. Only the widest case showed a substantial
RSS reduction, 6,700 KiB. The 1,365-column `wide-third-width`
case took 26.9% less time. At exactly a quarter of the width, the
1,024-pixel canvas took 2.1% longer. The 1,023-column
`wide-below-quarter` control still copies the entire canvas.

A second trial used 13 pairs with eight decodes per process.

| Control | Earlier → updated (ms) | Faster pairs |
| --- | ---: | ---: |
| `half-width` | 27.398 → 24.436 | 8/13 |
| `wide-half-width` | 22.081 → 23.198 | 6/13 |
| `quarter-width` | 29.039 → 28.458 | 6/13 |
| `wide-below-quarter` | 29.442 → 29.475 | 6/13 |

The `quarter-width` median changed direction, with six faster pairs
in both runs. The longer `wide-half-width` run was 5.1% slower.
For `half-width`, a separate binary linking both decoders alternated
21 pairs of five decodes in the same process. Medians were
23.278 → 23.308 ms, with 11 faster pairs. The half-width controls
show no consistent improvement across these trials.

The [regression test](../../../crates/jterm_media/tests/gif.rs)
checks 42 clipped clears at seven widths from 511 to 4,096 against
a full-canvas reference and the `image` decoder. Both builds matched
pixel and delay hashes on every timed fixture. An independent
compositor matched 143,360 frames across 4,096 GIFs with all 256
occupancy masks at 16 widths, including clears just above and below
the cutoffs. A raw palette reference matched another 32,768 frames
in 4,096 animations. A separate differential check matched 114,688
frames across 14,336 GIFs. Both builds rejected all generated cases
one byte under budget and with the final byte removed.

To check the fixtures locally, the example's `time` command runs
two timed decodes after warm-up. Use `measure` for peak RSS.

```sh
cd crates/jterm_media
cargo test --locked --test gif
cargo build --locked --release --example gif_disposal
samples=$(mktemp -d)
for mode in narrow-near-half near-half medium-near-half wide-near-half narrow-quarter-width quarter-width medium-quarter-width wide-quarter-width wide-third-width wide-below-quarter half-width wide-half-width inset wide-inset sprite wide-wipe
do
  target/release/examples/gif_disposal encode "$mode" "$samples/$mode.gif"
  target/release/examples/gif_disposal time "$samples/$mode.gif"
  target/release/examples/gif_disposal measure "$samples/$mode.gif"
done
cd ../..
```

## Reusing validated chat templates

The [store](../../../src/agent_workspace/store.rs) reads the saved template
for its active block context. The conversation row, current messages,
draft and job state still come from SQLite on each call. A repeated
template can now skip decoding when its SQLite type is TEXT and every
byte matches a validated string. A save still checks the supplied JSON
and can reuse that input directly.

Each open store retains at most one template between 8 KiB and 1 MiB
inclusive, plus up to 512 KiB of decoded context. The first read copies
the template. Replacing it also costs time, especially with context.
An invalid replacement cannot supply a context. The only production
change after measurement drops the cache on a successful workspace
`Delete`. The timed code is unchanged.

A local optimized harness ran both versions on CPU 3 with in-memory
SQLite 3.54.1, application indexes and triggers, a fixed clock and
owner check, minimal workspace facts and no active job. It reset the
rows before timing and compared replies afterwards. Six series alternated
order between pairs and reversed the starting order between series.
Each discarded a warm-up pair. Times are medians of six thread CPU
medians, each from 31 pairs or 101 for messages up to 128 bytes.

Reload, draft and submit reused a saved template. **First** cleared
the cache before each timed load. **Alternating** switched between two
equal-length templates differing in the last message. The plain draft
edit used `新草稿` or 64 KiB with LF every 128 bytes.

Windows held 100 × 8,192 bytes of padded ASCII unless marked otherwise.
**Han** used 2,730 copies of `中` and CRLF per message. **Multiline**
used an LF every 128 bytes. **Context** added a 64 KiB block to the
plain template. The 32-byte cases fell below the cache threshold and
four 256 KiB messages put the JSON over the upper limit.

| Operation | 46ef105 → updated (µs) | Change | Faster pairs |
| --- | ---: | ---: | ---: |
| Plain reload | 1,186.5 → 780.6 | -34.2% | 177/186 |
| Plain draft edit | 1,616.9 → 1,199.9 | -25.8% | 153/186 |
| Plain 64 KiB draft edit | 2,349.8 → 1,853.6 | -21.1% | 165/186 |
| Plain submit | 1,294.3 → 1,046.7 | -19.1% | 161/186 |
| Save exact plain template | 2,448.4 → 2,458.4 | +0.4% | 96/186 |
| No template | 745.7 → 708.4 | -5.0% | 97/186 |
| First plain load | 1,379.3 → 1,245.5 | -9.7% | 121/186 |
| Alternating plain templates | 1,183.7 → 1,257.7 | +6.3% | 91/186 |
| Trailing LF reload | 980.2 → 698.0 | -28.8% | 173/186 |
| Trailing LF draft edit | 1,599.4 → 1,198.5 | -25.1% | 157/186 |
| Han reload | 1,165.4 → 806.8 | -30.8% | 175/186 |
| Han draft edit | 1,674.6 → 1,272.1 | -24.0% | 166/186 |
| Alternating Han templates | 1,172.0 → 1,243.9 | +6.1% | 54/186 |
| Multiline reload | 1,760.1 → 1,348.1 | -23.4% | 174/186 |
| Multiline draft edit | 2,537.1 → 1,828.3 | -27.9% | 177/186 |
| Alternating multiline templates | 1,757.4 → 1,824.1 | +3.8% | 74/186 |
| Context reload | 1,298.4 → 1,024.7 | -21.1% | 159/186 |
| Context draft edit | 2,104.5 → 1,584.3 | -24.7% | 168/186 |
| First context load | 1,557.8 → 1,829.4 | +17.4% | 49/186 |
| Alternating context templates | 1,356.2 → 1,584.0 | +16.8% | 40/186 |
| 2 × 32 reload | 32.6 → 32.7 | +0.1% | 267/606 |
| 2 × 32 draft edit | 37.9 → 38.1 | +0.6% | 264/606 |
| 100 × 32 reload | 141.1 → 137.8 | -2.3% | 314/606 |
| 100 × 32 draft edit | 142.7 → 143.1 | +0.3% | 290/606 |
| 100 × 128 reload | 151.3 → 118.0 | -22.0% | 484/606 |
| 100 × 128 draft edit | 163.4 → 133.9 | -18.1% | 471/606 |
| 4 × 262,144 reload | 1,181.5 → 1,204.9 | +2.0% | 90/186 |
| 4 × 262,144 draft edit | 2,312.0 → 2,254.3 | -2.5% | 95/186 |

All six series favored repeated plain loads and draft edits. First and
alternating plain loads were faster in the three series where the baseline
started the warm-up pair and slower in the other three. With context,
first and alternating loads took longer in all six series.

Seven separate allocation pairs counted Rust requests, charging the full
new size on reallocation and excluding native SQLite allocations. A
plain reload used 2,488,900 → 1,660,958 bytes (231 → 123 requests).
The first plain load used 2,488,900 → 3,311,099 bytes (231 → 232 requests).
The 822,199 extra bytes held the saved template.
These counts exclude the existing cache on a hit.

Additional local checks compared loads, edits and persisted state in 270
cases at the two byte limits and one byte on either side. They included
legacy and multi-chat templates, switching the active chat, identical
BLOB bytes, invalid UTF-8, duplicate fields and invalid roles. Both
versions accepted 120 cases and rejected 150. All 2,160 save cases
also matched, including conflicts, trigger rewrites and rollbacks.

The repository benchmark below uses a file-backed database and elapsed
time. Its measured loads follow saves, and its draft edits alternate
between two strings.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --lib ai::conversation::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```
