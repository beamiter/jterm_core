# Live previews, Unicode file search, translucent overlays, history and colors

[Round 23](round-23.md) at `2f2afe4` is the baseline. Timing pairs ran
optimized builds on the same logical CPU of a shared x86-64 Linux host
with Rust 1.101.0. The order alternated within each series. Tables
show the median thread CPU time for each build and the number of
individual pairs in which the new one finished faster.

* [Live previews](#live-viewport-observations) avoid one allocation
  per concealed head. A fully concealed 24 × 80 grid of single-column
  characters needed 5,786 allocations instead of 7,706.
* [Quick Open](#quick-open) reused 8,021 scores or misses for `表.RS`
  on a multilingual project. Ranking took 25–26% less time. Paths with
  many distinct suffixes saw smaller gains or some regressions.
* [Translucent APNG overlays](#translucent-apng-overlays) took 21–38%
  less time to decode on changing backgrounds in two RGBA8 series.
  A repeated-row control took 7–9% more time.
* [History search](#history-search) took 17–18% less time on a worker
  log with appends. Those runs included the first search, matches and
  misses. A rolling log with moving fields took 3–7% more time.
* [Indexed colors](#short-sgr-and-styled-text) took 6–11% less time
  on short labels. The cost of paired RGB colors varied from little
  change to a 9% increase.

Run each command block from the repository root. The commands exercise
fixtures and regression tests. Separate local harnesses collected the
paired timings, allocation counts and differential checks.

## Live viewport observations

The [Workspace observer](../../../src/agent_workspace/terminal_viewport.rs)
used to materialize every cell, then scan the entire frame a second
time to replace concealed text with spaces. Its
[projection](../../../crates/jterm_protocol/src/engine_projection.rs)
now writes a space directly for each concealed head, without copying the
original text into a wire cell. It advances the grapheme iterator at
the same column, so the next visible cluster stays intact. Width,
continuation cells, color and rendition are preserved. Ordinary
terminal snapshots and deltas still carry the original text.

A counting allocator compared the earlier two-step observation and
the direct projection on the same immutable frame. Both used the
all-features debug libraries. Each operation ran once before
measurement. Counts cover allocation calls and requested bytes while
building a single wire frame. They exclude terminal input, process
checks, serialization and I/O. The mixed case hides only the first
row. The wide and joined examples use two columns per head.

| Grid | Content | Concealed heads | Allocations, earlier → updated | Requested bytes, earlier → updated |
| --- | --- | ---: | ---: | ---: |
| 24 × 80 | Visible ASCII | 0 | 5,786 → 5,786 | 183,008 → 183,008 |
| 24 × 80 | First row hidden | 80 | 5,866 → 5,786 | 183,088 → 183,008 |
| 24 × 80 | Hidden ASCII | 1,920 | 7,706 → 5,786 | 184,928 → 183,008 |
| 24 × 80 | Hidden combining accents | 1,920 | 7,706 → 5,786 | 188,768 → 183,008 |
| 24 × 80 | Hidden `界` | 960 | 6,746 → 5,786 | 185,888 → 183,008 |
| 24 × 80 | Hidden `👩‍💻` | 960 | 6,746 → 5,786 | 193,568 → 183,008 |
| 120 × 256 | Visible ASCII | 0 | 92,282 → 92,282 | 2,921,312 → 2,921,312 |
| 120 × 256 | First row hidden | 256 | 92,538 → 92,282 | 2,921,568 → 2,921,312 |
| 120 × 256 | Hidden ASCII | 30,720 | 123,002 → 92,282 | 2,952,032 → 2,921,312 |
| 120 × 256 | Hidden combining accents | 30,720 | 123,002 → 92,282 | 3,013,472 → 2,921,312 |
| 120 × 256 | Hidden `界` | 15,360 | 107,642 → 92,282 | 2,967,392 → 2,921,312 |
| 120 × 256 | Hidden `👩‍💻` | 15,360 | 107,642 → 92,282 | 3,090,272 → 2,921,312 |

A separate run compared the complete frames and serialized JSON after
4,096 batches of split input with grapheme handling on and off. All
results agreed, including 29,629 concealed heads. The streams varied
grid width, wrapping, erasure, cursor movement, combining marks, emoji,
color and concealment. Tests also check that status-only polls reject
a missing final frame or an oversized grid, even when a revision is
already accepted or awaiting acknowledgement.

```sh
cargo test --locked --lib agent_workspace::terminal_viewport::tests
cargo test --locked --manifest-path crates/jterm_protocol/Cargo.toml --all-features observation_skips_concealed_clusters
```

## Quick Open

The [project scorer](../../../src/picker_query.rs) keeps up to 16
borrowed suffixes for one query on one snapshot. A suffix starts
one character before the first possible match, preserving the word
boundary bonus. Keys such as `报表.rs`, `据表.rs` and `据表.md` have
equal byte lengths and identical middle bytes. They map to the same
slot. Replacing the previous entry on every miss could disable the
cache after 32 consecutive misses.

A lookup now checks up to four consecutive slots, wrapping around
the table. Only a complete key match allows reuse, including reuse
of a miss. The first empty slot takes a new entry. If all four are
occupied the scorer replaces the original slot. This keeps the same
capacity and the same cutoff for queries with no reuse.

A local harness on CPU 4 measured [ranking](../../../src/vim9_project.rs)
on 5,476 paths from the baseline Git tree and four
[20,000-file fixtures](../../../src/vim9_benchmarks.rs).
The multilingual fixture repeats five paths below numbered modules.
The distinct suffix fixture moves the number after the first `数`.
The other two fixtures put it in `workspace/module_00004/` or
`workspace_00004/module/`.

Each series discarded a warm-up pair. Each process warmed each query
once, then averaged three rankings requesting up to 24 files. The
result counts and ordered path hashes agreed in all 156 cases,
including queries repeated in several batches. Selected results follow.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Multilingual | `表.RS` | 1,418.5 | 1,065.2 | 23/25 |
| Multilingual | `导出数表` | 764.6 | 677.5 | 21/25 |
| Multilingual | `数据表` | 893.3 | 818.3 | 21/25 |
| Multilingual | `数表r` | 892.8 | 816.1 | 24/25 |
| Multilingual | `数据数据` | 474.0 | 426.1 | 22/25 |
| Multilingual | `数出报表` | 402.4 | 362.5 | 22/25 |
| Multilingual | `工作区` | 396.8 | 390.6 | 14/25 |
| Multilingual | `工作区模块数表` | 1,977.9 | 1,929.9 | 15/25 |
| Multilingual | `数户` | 681.2 | 644.5 | 19/25 |
| Multilingual | `工作区/模块` | 106.7 | 115.5 | 10/25 |
| Distinct suffixes | `表.RS` | 1,366.2 | 1,125.4 | 18/19 |
| Distinct suffixes | `导出数表` | 850.8 | 762.1 | 17/19 |
| Distinct suffixes | `数据表` | 1,842.8 | 1,861.7 | 10/19 |
| Distinct suffixes | `数表r` | 1,565.8 | 1,504.6 | 11/19 |
| Distinct suffixes | `工作区` | 429.1 | 435.0 | 7/19 |
| Distinct suffixes | `数户` | 863.0 | 878.5 | 8/19 |
| Distinct suffixes | `工作区/模块` | 119.7 | 129.1 | 7/19 |
| Shared prefix | `wk` | 1,073.3 | 1,068.7 | 12/25 |
| Shared prefix | `rs` | 1,843.8 | 1,892.0 | 12/25 |
| Shared prefix | `runtime` | 359.3 | 372.8 | 6/25 |
| Shared prefix | `worker_19999` | 621.3 | 630.7 | 9/25 |
| Shared prefix | `文档/数表` | 180.8 | 183.2 | 6/25 |
| Distinct prefixes, 12 queries | `wk` | 1,055.1 | 1,048.2 | 12/25 |
| Distinct prefixes, 12 queries | `rs` | 1,653.8 | 1,659.4 | 12/25 |
| Distinct prefixes, 12 queries | `worker_19999` | 679.1 | 643.2 | 18/25 |
| Distinct prefixes, 35 queries | `wk` | 1,096.2 | 1,039.8 | 9/13 |
| Distinct prefixes, 35 queries | `rs` | 1,807.5 | 2,081.2 | 6/13 |
| Distinct prefixes, 35 queries | `ke` | 1,174.2 | 1,412.2 | 5/13 |
| Distinct prefixes, 26 queries | `worker_19999` | 646.1 | 665.9 | 3/13 |
| Distinct prefixes, 26 queries | `worker_008` | 649.6 | 691.4 | 3/13 |
| Git tree | `rs` | 789.0 | 792.6 | 13/25 |
| Git tree | `md` | 295.4 | 288.5 | 16/25 |
| Git tree | `terminal` | 291.0 | 285.0 | 12/25 |

In a separate instrumented run for `表.RS`, the ranker sent 8,070
paths to the project scorer. Calls into the full scoring function
fell from 8,050 to 3. The new build reused 8,021 results and rejected
the other 46 paths before scoring. For `导出数表` full evaluations
fell from 49 to 4. An additional 25 pairs starting in the opposite
order showed reductions of 26% and 12% respectively on the
multilingual fixture. On the distinct suffix fixture, where the
number comes before `表`, a further 19 reversed pairs showed
reductions of 17% and 9%.

The pattern matters. For `数据表` the elapsed CPU time fell 8–11%
on the multilingual fixture, but both builds already used just five
full evaluations. The same query cost 1–3% more on distinct suffixes.
For the path query `工作区/模块` the first median rose 8% but changed
by less than 1% in the reverse run. ASCII queries bypass the cache.
For example, the `rs` timing varied between batches on the same paths.
The larger increase in the 35-query batch occurred with six wins
out of 13 pairs.

A separate stress test used 20,000 paths like
`项目/代码_00000/清单A/一文.rs` and the query `文.RS`. The module
number varied with the path index. The character before `文` cycled
through consecutive code points starting at U+4E00. All suffixes
therefore competed for the same starting slot. With two to four
different suffixes, ranking took 44–47% less time in every series.
With eight or more, the median rose 2.5–6.1%. Once the four slots
fill up, checking other keys can add work even on a miss.

| Distinct keys in cycle | Earlier (µs) | Updated (µs) | Faster pairs |
| ---: | ---: | ---: | ---: |
| 1 | 1,014.2 | 957.1 | 11/15 |
| 2 | 1,874.3 | 997.5 | 15/15 |
| 3 | 1,870.9 | 1,040.4 | 15/15 |
| 4 | 1,904.7 | 1,030.7 | 15/15 |
| 5 | 1,867.3 | 1,625.2 | 15/15 |
| 8 | 1,926.0 | 1,990.8 | 6/15 |
| 12 | 1,943.5 | 2,062.2 | 2/15 |
| 32 | 1,871.8 | 1,918.8 | 7/15 |

Generated inputs matched `SkimMatcherV2` on 2,099,200 project scores
and a full sort on 76,800 shortlists. Further checks covered
1,777,428 UTF-8 lookups, 1,310,720 two-byte scores or misses and
224,000 score bounds. The new regression test exercises wraparound
at the end of the table, eviction, negative entries and mixed case.

```sh
cargo test --locked --lib project_suffix
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 2f2afe4 | cargo run --locked --release --example project_picker -- rs md terminal
```

## Translucent APNG overlays

[Round 23](round-23.md#apng-overlays-on-changing-backgrounds)
reduced work for opaque rows and transparent backgrounds. When
both foreground and background change, the decoder still needs
to blend each translucent pixel. This case took 3.4% more time
in the previous compositor measurement.

The [compositor](../../../crates/jterm_media/src/apng.rs) now
checks eight foreground pixels at a time when a background row
is present. If all eight alpha values fall between 1 and 254,
it normalizes channels by dividing by 255. This lets the compiler
vectorize the work without gathering values from a table. A block
that contains a transparent or opaque pixel uses the individual
pixel rules, as does a short final block. Both paths preserve the
floating-point operation order of `image::Pixel::blend`, including
the division before truncation. No new buffers are needed.

In the optimized x86-64 harness, `over_pixels` used packed conversion
and division instructions (`cvtdq2ps` and `divps`). Its machine code
grew from 314 to 2,845 bytes as measured with `nm -S`.

The [APNG example](../../../crates/jterm_media/examples/apng_patch.rs)
uses 64 full frames of 512 × 256 pixels or 16 frames of 1,024 × 512
pixels with a 960 × 448 patch. In `varied`, both layers change every
row. In `backdrop`, a foreground row repeats over a background that
changes every row. The `patch-` versions restore the first frame
after each overlay. `patch-strips` changes rows every eight lines.
In `clear-varied`, the background under the patch is cleared after
each overlay.

A local harness on CPU 2 checked rejection one byte below 32 MiB,
decoded at the exact budget and hashed all pixels and frame delays.
Every hash matched. Each process then averaged two in-memory decodes
and releases. The table gives medians over 11 alternating pairs.

| Fixture | Format | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| `patch-varied` | RGBA8 | 232.671 | 173.322 | 11/11 |
| `patch-backdrop` | RGBA8 | 243.174 | 180.426 | 11/11 |
| `varied` | RGBA8 | 325.169 | 247.699 | 10/11 |
| `varied` | RGBA16 | 336.776 | 234.526 | 11/11 |
| `varied` | GA16 | 325.918 | 237.869 | 10/11 |
| `backdrop` | RGBA8 | 222.321 | 145.811 | 11/11 |
| `patch-strips` | RGBA8 | 66.818 | 58.683 | 11/11 |
| `clear-varied` | RGBA8 | 97.832 | 88.101 | 9/11 |
| `patch-cover` | RGBA8 | 47.273 | 44.436 | 7/11 |
| `patch-scroll` | RGBA8 | 93.319 | 67.465 | 8/11 |
| `dense` | RGBA8 | 57.613 | 62.810 | 2/11 |
| `opaque` | RGBA8 | 64.896 | 58.342 | 9/11 |

The RGBA8 fixtures took 26% less time for `patch-varied` and
`patch-backdrop`, 24% less for `varied` and 34% less for `backdrop`.
All four were faster in at least 10 of 11 pairs.
For `varied`, RGBA16 and grayscale with 16-bit alpha took 30%
and 27% less time, respectively. In `dense` the same row repeats
throughout each frame and the decoder only blends it once. This
control took 9% longer. Opaque rows bypass the new blend path,
so timing differences there also reflect variability in full decodes.

We repeated six RGBA8 fixtures with the starting order reversed.
In nine more pairs, `patch-varied` took 21% less time and
`patch-backdrop` took 23% less. They improved in eight and seven
pairs, respectively. `varied` and `backdrop` were faster in all
nine pairs and took 27% and 38% less time.
`clear-varied` changed by less than 1%. The `dense` control again
took more time, up 7% with only three faster pairs.

A second harness on CPU 0 timed only the compositor on a 960 × 448
patch. It restored the input before timing each call and checked
the output hash. After one warm-up call each process took the
median of nine calls. The table covers 17 alternating pairs after
one warm-up pair.

| Foreground and background | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | ---: | ---: | ---: |
| Mixed alpha, both layers changing | 12,589.839 | 7,367.331 | 17/17 |
| Alpha 128, both layers changing | 12,543.866 | 7,988.021 | 17/17 |
| One opaque pixel per block, others varying | 10,908.719 | 10,227.162 | 14/17 |
| Alternating transparent and opaque pixels | 568.383 | 435.102 | 15/17 |
| Transparent, changing background | 391.600 | 295.899 | 15/17 |
| Mixed alpha, cleared rectangle | 2,850.349 | 2,486.936 | 8/17 |
| Opaque repeated row, changing background | 61.850 | 63.319 | 6/17 |
| Mixed alpha, both layers repeating | 210.592 | 216.778 | 8/17 |

Changing both layers took 41% less time. With foreground alpha fixed
at 128 the saving was 36%. Both improvements held in all 17 pairs.
Mixed alpha over a cleared rectangle had a lower median but improved
in only eight pairs. Repeating both layers took 3% longer.

The regression test covers all 65,536 pairs of alpha bytes in full
blocks and moves transparent and opaque pixels through each position.
A separate optimized check swept all 256 foreground channel values
for every pair of alpha bytes, with equal, complementary and varying
background colors. All 16,777,216 pixels matched `image::Pixel::blend`.

An independent reference compositor also agreed on 8,192 animations
with 98,304 frames. Half used varying partial alpha throughout the
overlays. The decoder rejected inputs cut in half,
files missing IEND and budgets one byte short. All 168 pairs of
Adam7 and sequential inputs also matched.

```sh
cd crates/jterm_media
cargo test --locked --lib apng::tests
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for mode in varied backdrop patch-varied patch-backdrop patch-strips clear-varied dense
do
  target/release/examples/apng_patch encode "$mode" rgba8 "/tmp/$mode.png"
  target/release/examples/apng_patch time "/tmp/$mode.png"
done
```

## History search

After an append, a 64-row search window can span two windows from
an earlier visit. Even when both [hints](../../../crates/jterm_engine/src/history_search/window_hints.rs)
rule out the query, the search must account for a match that starts
here and ends in newer output. For each possible overlap length,
the search now checks the first byte of the query suffix before
comparing the entire suffix with the newer prefix. A mismatch rules
out just that length. A longer overlap may still match.

The [cursor](../../../crates/jterm_engine/src/history_search.rs)
charges the previous prefix before replacing it. On a confirmed
miss the [archive reader](../../../crates/jterm_engine/src/terminal/history_view.rs)
writes the next prefix directly into the reusable buffer. It copies
at most the query length minus one byte, stopping before an incomplete
UTF-8 character. Spaces at a soft wrap still count only when committed
by following text or included at the end of the window. The index
and search limits are unchanged.

Two runs of the [history benchmark](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
used 32,000 rows per input on CPU 4. Each discarded a warm-up pair, then
alternated the two builds for 12 pairs per series. We reversed both
the starting build and the order of the series between runs. The
table gives medians of per-process sums of thread CPU times. Both
builds agreed on all 358 records per pair outside timing columns. The shorter
smoke inputs also agreed under QEMU Nehalem without AVX2.

The seven mixed inputs use 18 queries each. Warm misses exclude the
first query on each input and any query that finds a match. In the
append series, bursts of 1–65 lines precede each subsequent query.
The fixed and moving field logs append one line at a time. Feed time
is outside the measurement.

| Input and query set | Original order, earlier → updated (ms) | Reversed order, earlier → updated (ms) | Faster pairs out of 12, original / reversed |
| --- | ---: | ---: | ---: |
| Appends, all queries | 21.864 → 20.550 | 22.724 → 21.309 | 12 / 6 |
| Appends, first queries | 12.747 → 12.837 | 13.005 → 13.496 | 5 / 6 |
| Appends, all warm misses | 8.499 → 6.993 | 8.913 → 7.046 | 11 / 10 |
| Appends, worker log, all queries | 2.423 → 2.005 | 2.357 → 1.934 | 11 / 11 |
| Appends, worker log, warm misses | 0.982 → 0.647 | 1.016 → 0.600 | 12 / 12 |
| Appends, worker log, `timeout waiting for response` | 0.094 → 0.054 | 0.094 → 0.056 | 12 / 10 |
| Appends, worker log, `missing artifact` | 0.056 → 0.034 | 0.054 → 0.033 | 10 / 10 |
| Appends, short lines, warm misses | 0.908 → 0.610 | 0.859 → 0.644 | 11 / 12 |
| Appends, clusters, warm misses | 1.663 → 1.544 | 1.712 → 1.564 | 10 / 8 |
| Appends, random ASCII, warm misses | 0.938 → 0.736 | 0.979 → 0.749 | 12 / 12 |
| Appends, repeated messages, warm misses | 0.895 → 0.629 | 0.878 → 0.689 | 12 / 11 |
| Appends, CJK, warm misses | 1.125 → 1.046 | 1.132 → 1.070 | 7 / 9 |
| Appends, wrapped lines, warm misses | 1.841 → 1.567 | 1.897 → 1.633 | 10 / 10 |
| Static, all queries | 17.207 → 16.926 | 17.013 → 17.372 | 6 / 5 |
| Static, first queries | 12.860 → 12.770 | 12.689 → 13.121 | 6 / 3 |
| Static, all warm misses | 3.968 → 3.768 | 3.955 → 3.799 | 10 / 9 |
| Static, worker log, all queries | 1.668 → 1.787 | 1.655 → 1.636 | 6 / 7 |
| Static, worker log, warm misses | 0.396 → 0.364 | 0.393 → 0.353 | 8 / 9 |
| Rolling logs, fixed fields | 1.716 → 1.766 | 1.910 → 1.745 | 5 / 8 |
| Warm misses, fixed fields | 0.336 → 0.293 | 0.358 → 0.310 | 10 / 9 |
| Rolling logs, moving fields | 2.132 → 2.187 | 2.164 → 2.308 | 4 / 5 |
| Warm misses, moving fields | 0.325 → 0.295 | 0.354 → 0.308 | 9 / 10 |
| Long shared prefixes, both orders | 5.975 → 5.996 | 5.859 → 6.098 | 6 / 2 |
| Distinct trace IDs, both orders | 5.004 → 5.001 | 5.122 → 5.157 | 6 / 7 |

On the worker log with appends, warm misses took 34–41% less time.
They were faster in all 24 pairs. Including the first search and
successful matches, the 18 queries took 17–18% less time. Across
all seven inputs with appends, warm misses took 18–21% less time.
The total fell about 6% in each run, with only six faster pairs
in the reversed order.

On static inputs the reduction for warm misses was 4–5%, and the
total changed direction between runs. On rolling logs with moving
fields, warm misses took 9–13% less time but the total rose 3–7%.
Long shared prefixes also took slightly longer, by 0.3–4%. Distinct
trace IDs changed by less than 1%.

A further 12 pairs on CPU 1 showed greater timing variation. The
worker log with appends took 9.059 → 7.376 ms (8 faster pairs).
Its warm misses took 5.175 → 2.069 ms (10 faster pairs), and warm
misses across all seven inputs with appends took 39.106 → 30.506 ms
(8 faster pairs).

A separate harness isolated the overlap test on CPU 1. It used
500 prefixes per query and took the median of 33 passes per process,
with one warm-up pair followed by 19 alternating pairs. The updated
test returned the same answers on all inputs.

| Probe | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | ---: | ---: | ---: |
| 14 misses on worker logs | 63.14 | 21.71 | 19/19 |
| 12 short queries | 9.50 | 6.50 | 19/19 |
| Eight possible overlaps with a row number | 22.75 | 12.25 | 19/19 |
| Repeated zeros | 8.67 | 8.00 | 12/19 |
| Repeated initial letter, different last letter | 55.33 | 63.33 | 0/19 |

When many suffixes start with the same byte, the extra check can
add work. The last case took 14.5% longer.

Local differential checks compared 1,040,000 prefixes against the
corresponding complete windows cut at a character boundary. They
also compared 1,032,000 overlap decisions with the previous test.
All agreed. The [regression tests](../../../crates/jterm_engine/src/history_search/window_hints/tests.rs)
cover wrapped rows with padding and a crossing match where the
three-byte suffix fails but the seven-byte suffix succeeds.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in append stable rolling-log shifted-log log log-prefix
do
  cargo run --locked --release --example history_operation_baseline -- "--$series-series"
done
```

## Short SGR and styled text

The [short SGR parser](../../../crates/jterm_engine/src/parser.rs)
now reads a decimal field of one to three digits and consumes its
delimiter in one step. It can handle a run of RGB colors without
first trying a particular sequence of foreground and background
fields. The common two-field style and foreground form still has a
direct path. Longer numbers, omitted fields, colon groups and split
commands stay with the general scanner.

For an explicit indexed color such as `ESC[38;5;143m`, the
[Hosted terminal](../../../crates/jterm_engine/src/semantics.rs)
can now update the pen directly. This applies to the foreground,
background and underline, with or without a leading bold command.
The existing policy still handles missing or out-of-range operands.

We built the same [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
against both engine versions. Its new `--sgr` mode repeats `test `
819 times, each time with an SGR prefix and a reset. Each process
measured 100 fresh feeds on a 40 × 120 grid and 100 feeds after
clearing and homing the cursor. It checked the exact copied text
after each feed. We also ran the default and `--styled-wide`
examples, including the mixed label `public 中文 é ` with a
combining acute accent.

The table gives medians of the per-process medians over 14 pairs
on CPU 3. All 154,000 output rows agreed outside the two clocks.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 14, fresh / cleared |
| --- | ---: | ---: | ---: |
| Named foreground | 101.486 → 97.159 | 101.454 → 97.231 | 12 / 12 |
| Indexed foreground | 114.213 → 104.712 | 114.669 → 104.938 | 14 / 14 |
| Bold and indexed foreground | 120.259 → 106.597 | 121.576 → 107.891 | 14 / 14 |
| Indexed background | 113.125 → 104.175 | 113.827 → 105.064 | 13 / 13 |
| Indexed underline | 129.599 → 121.433 | 130.001 → 121.106 | 14 / 14 |
| RGB foreground | 111.965 → 112.784 | 110.959 → 113.037 | 6 / 4 |
| Bold with paired RGB colors | 126.106 → 126.640 | 127.800 → 126.852 | 5 / 4 |
| Six style and color fields | 128.524 → 125.613 | 129.038 → 125.721 | 12 / 12 |
| `状态 200` | 70.529 → 68.241 | 68.710 → 68.085 | 8 / 9 |
| `タスク ready` | 50.378 → 49.228 | 49.889 → 48.890 | 10 / 10 |
| `🙂 running` | 57.842 → 57.898 | 57.775 → 56.559 | 10 / 10 |
| `완료 32ms` | 58.812 → 57.751 | 58.213 → 57.445 | 11 / 12 |
| `安装完成` | 48.631 → 48.822 | 48.579 → 47.440 | 7 / 7 |
| Styled keycap | 265.645 → 265.117 | 263.275 → 260.560 | 8 / 11 |
| `status 200` | 57.075 → 57.793 | 57.163 → 57.232 | 7 / 8 |
| Unstyled ASCII | 4.439 → 4.510 | 4.500 → 4.561 | 6 / 3 |
| Emoji variants | 257.765 → 258.240 | 254.758 → 254.847 | 6 / 4 |
| Emoji with joiners | 37.297 → 37.286 | 35.150 → 35.136 | 7 / 6 |
| Flags | 49.014 → 48.755 | 46.974 → 46.834 | 5 / 4 |
| Mixed styles | 130.095 → 128.473 | 128.067 → 125.393 | 13 / 11 |

Indexed colors took 6–11% less time on CPU 3. The bold indexed
foreground improved in all 14 pairs on both fresh and cleared
screens. The named foreground took 4% less time, the mixed label
1–2% less. The RGB foreground took 0.7–1.9% more time. The paired
RGB medians changed by less than 1%, with only four or five faster
pairs. Unstyled ASCII took 1–2% more time.

Another 12 pairs ran on CPU 4 with the initial build order and
fixture group order reversed. All 132,000 rows matched outside
the clocks. Indexed colors took 8–10% less time and the named
foreground 10% less. Every one of these cases improved in all
12 pairs. The mixed label took 0.4–0.8% less time.

The tradeoff was clearer on CPU 4. The single RGB foreground took
6–7% more time and the bold RGB pair 9% more. Both were slower
in every pair. The six-field example took 2% more time, and bold
red `status 200` took 4–5% more. Neither of these two examples
showed a consistent change in the same direction on CPU 3.

A separate local harness timed only the short parser on CPU 3.
After a warm-up pair it alternated the order for 31 pairs,
each using the median of 101 samples of 4,000 calls. The table
gives median nanoseconds per call.

| Fields | Earlier (ns) | Updated (ns) | Faster pairs |
| --- | ---: | ---: | ---: |
| One digit then two digits | 10.38 | 9.37 | 31/31 |
| Single | 11.16 | 10.33 | 31/31 |
| RGB and indexed mix | 16.24 | 16.43 | 17/31 |
| Other multi-field commands | 15.11 | 13.37 | 31/31 |
| Indexed colors | 17.05 | 14.73 | 31/31 |
| Paired RGB colors | 33.07 | 32.71 | 11/31 |
| Single RGB colors | 19.69 | 18.96 | 21/31 |

The [indexed color test](../../../crates/jterm_engine/src/terminal/tests.rs)
compares 120 combinations with ordinary dispatch. These include
leading zeroes, invalid indices and terminals that discard underline
colors. A separate check varied the input, output capacity, truncation
point and one byte at a time. The old and new parsers agreed on
18,392,179 decisions, including the offsets and parameters of all
1,814,279 accepted commands. Another 20,000 generated streams with
228,779 labels matched byte-at-a-time input on replies, frames,
history, clusters, links and wrapping.

```sh
cd crates/jterm_engine
cargo test --locked --lib short_sgr_
cargo run --locked --release --example unicode_operation_baseline -- --sgr
cargo run --locked --release --example unicode_operation_baseline -- --styled-wide
cargo run --locked --release --example unicode_operation_baseline
```
