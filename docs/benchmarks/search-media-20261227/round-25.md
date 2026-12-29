# Unicode path ranking, SSH frames, APNG masks, log search and styled text

[Round 24](round-24.md) at `9dfa560` is the baseline. Tests ran
on a shared x86-64 Linux host with Rust 1.101.0. Each timing series
compared optimized builds on the same logical CPU, alternating
which ran first. The tables show medians and count the pairs in
which the updated build finished faster. A negative change means
less CPU time. The commands below run regression tests and example
workloads from the repository root. Separate local harnesses measured
paired timings and compared results.

* [Quick Open](#quick-open) needed one full score for 20,000 paths
  with 32 different characters before a common suffix. Ranking took
  about half the time. Paths with distinct suffixes saw mixed results.
* [SSH decoding](#ssh-frames-and-read-only-previews) took 10–11%
  less time for 48 poll requests in one read. The single-request
  result varied. Read-only previews also mask concealed text in a
  custom wide character's continuation cell.
* [Binary APNG masks](#binary-apng-masks) cut RGBA8 dissolve
  decode time by 25–42% across two series. Images with translucent
  edges saw smaller changes in both directions.
* [History search](#history-search) found an older numeric ID in
  rolling logs in 65–68% less time. Building the index cost more,
  so the complete rolling sequences took 6–10% longer.
* [Styled ASCII](#short-sgr-and-styled-text) took 12–25% less time
  with RGB colors. Single named foregrounds cost 2–6% more. The
  results for Git captures varied across runs.

## Quick Open

The [project scorer](../../../src/picker_query.rs) can reuse a score
or a miss when the path suffix and the boundary bonus are identical.
Skim treats every non-ASCII scalar before the first possible match
the same way. For example, the search for `表.RS` can now share one
entry for `报表.rs` and `据表.rs`. The scorer keeps the preceding
ASCII byte when present because separators, punctuation and capital
letters can change the score. A retained byte cannot itself match
the first query character, so the two kinds of key stay distinct.

The original path still determines the matrix size, filename bonus
and tiebreakers. Each query still has 16 borrowed entries, up to
four probes per lookup and a cutoff after 32 consecutive misses.

The [new fixture](../../../src/vim9_benchmarks.rs) ranks 20,000
paths like `项目/代码_00000/清单A/一文.rs` for `文.RS`. The five-digit
directory changes on every path. The character before `文` cycles
through consecutive code points starting at U+4E00. Last round,
five or more competing keys could evict one another. All eight
cases now need one full score and reuse it 19,999 times.

| Characters in cycle | Earlier full scores | Earlier (µs) | Updated (µs) | Faster pairs | Reverse order change |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 930.8 | 914.0 | 20/25 | -2.4% |
| 2 | 2 | 952.8 | 919.5 | 18/25 | -3.0% |
| 3 | 3 | 973.4 | 910.2 | 20/25 | -6.9% |
| 4 | 4 | 995.9 | 913.0 | 22/25 | -6.5% |
| 5 | 8,003 | 1,559.3 | 919.3 | 24/25 | -41.1% |
| 8 | 12,503 | 1,874.6 | 961.9 | 24/25 | -48.6% |
| 12 | 15,002 | 1,945.4 | 947.6 | 25/25 | -52.1% |
| 32 | 20,000 | 1,800.4 | 908.0 | 25/25 | -50.6% |

The reverse series started with the opposite build and used 21 pairs.
With 32 predecessors the earlier build stopped probing after the first
32 paths, scoring every path in full. Both series cut ranking time by
about half. The one-character control already shared all its scores.

The other fixtures cover a wider range of reuse. One puts a number
before the filename in a multilingual project, another puts it after
the first `数`. Two more put the number in `workspace/module_00004/`
or `workspace_00004/module/`. The Git sample used all 5,477 paths
from `9dfa560`. Each series ran on CPU 4 and discarded a warm-up
pair. Each process warmed each query once and averaged three
[rankings](../../../src/vim9_project.rs) with a 24-file limit.
Counts and ordered path hashes agreed across all 156 controls and
the eight cases above. Selected controls follow.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Multilingual | `表.RS` | 1,058.8 | 1,035.1 | 16/25 |
| Multilingual | `导出数表` | 646.1 | 672.1 | 6/25 |
| Multilingual | `数据表` | 790.1 | 797.9 | 8/25 |
| Multilingual | `数表r` | 813.5 | 815.2 | 15/25 |
| Multilingual | `数据数据` | 414.4 | 424.6 | 7/25 |
| Multilingual | `数出报表` | 360.5 | 347.2 | 14/25 |
| Multilingual | `工作区` | 377.7 | 382.9 | 14/25 |
| Multilingual | `工作区模块数表` | 1,905.3 | 1,877.6 | 17/25 |
| Multilingual | `数户` | 628.2 | 632.1 | 13/25 |
| Multilingual | `工作区/模块` | 115.4 | 109.0 | 13/25 |
| Distinct suffixes | `表.RS` | 1,077.8 | 1,010.2 | 16/19 |
| Distinct suffixes | `导出数表` | 731.6 | 718.4 | 13/19 |
| Distinct suffixes | `数据表` | 1,803.3 | 1,794.3 | 9/19 |
| Distinct suffixes | `数表r` | 1,480.9 | 1,481.4 | 11/19 |
| Distinct suffixes | `数出报表` | 1,440.5 | 1,483.0 | 5/19 |
| Distinct suffixes | `工作区` | 423.1 | 385.0 | 16/19 |
| Distinct suffixes | `工作区数表` | 2,060.5 | 2,122.9 | 5/19 |
| Distinct suffixes | `数户` | 860.9 | 888.2 | 8/19 |
| Distinct suffixes | `工作区/模块` | 126.2 | 126.6 | 6/19 |
| Distinct suffixes | `rs` | 877.0 | 906.1 | 6/19 |
| Shared prefix | `wk` | 1,069.7 | 1,078.3 | 14/25 |
| Shared prefix | `rs` | 1,893.7 | 1,845.5 | 9/25 |
| Shared prefix | `runtime` | 381.1 | 363.7 | 15/25 |
| Shared prefix | `worker_19999` | 634.2 | 624.3 | 12/25 |
| Shared prefix | `文档/数表` | 180.8 | 181.4 | 12/25 |
| Distinct prefixes, 12 queries | `wk` | 1,018.4 | 1,046.5 | 8/25 |
| Distinct prefixes, 12 queries | `rs` | 1,640.5 | 1,646.4 | 13/25 |
| Distinct prefixes, 12 queries | `数表` | 372.0 | 377.0 | 8/25 |
| Distinct prefixes, 12 queries | `worker_19999` | 624.2 | 631.1 | 8/25 |
| Distinct prefixes, 35 queries | `wk` | 1,009.2 | 1,016.4 | 6/13 |
| Distinct prefixes, 35 queries | `rs` | 1,660.8 | 1,660.0 | 6/13 |
| Distinct prefixes, 35 queries | `数表` | 359.6 | 383.8 | 1/13 |
| Distinct prefixes, 35 queries | `ke` | 1,127.2 | 1,140.7 | 5/13 |
| Distinct prefixes, 26 queries | `worker_19999` | 653.9 | 623.0 | 13/13 |
| Distinct prefixes, 26 queries | `worker_008` | 657.5 | 619.1 | 12/13 |
| Git tree | `rs` | 776.5 | 761.8 | 13/25 |
| Git tree | `md` | 294.6 | 291.9 | 11/25 |
| Git tree | `terminal` | 285.5 | 285.7 | 11/25 |

On the multilingual fixture, instrumentation for `表.RS` counted
8,024 unequal key comparisons before the change and 24 after it.
Full evaluations fell from three to two. Timing fell about 2% in
both orders. For `导出数表` both builds scored four paths in full.
The 4% increase in the first series shrank to 0.2% when reversing
the starting order.

A number inside the suffix limits reuse. On that fixture `表.RS`
still improved by 6–9%, but `数出报表` cost 3% more in both orders.
Other controls moved too. The two-character `数表` bypasses this
cache and cost 1–7% more across two batches on distinct prefixes.

Generated inputs agreed with `SkimMatcherV2` on 2,099,200 path
scores and with a full sort on 76,800 shortlists. Other probes
checked 1,777,428 UTF-8 lookups, 1,310,720 two-byte scores or
misses and 224,000 score bounds. The regression tests cover mixed
case, ASCII separators, two- to four-byte predecessors, cached misses
and replacement across the end of the table.

One further check put each of the 1,112,064 Unicode scalar values
between `0` and each of four suffixes. The pattern and suffix
pairs were `a数B` with `A数B`, `表.RS` with `表.rs`, `🙂Ab` with
`🙂Ax` and `Aa数` with `Aa数/Aa数`. In batches of 1,024 code
points, the harness tested both case modes and both shortlist
states, then repeated each lookup with the opposite state. All
35,586,048 results matched a fresh Skim matcher.

```sh
cargo test --locked --lib project_suffix
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 9dfa560 | cargo run --locked --release --example project_picker -- rs md terminal
```

## SSH frames and read-only previews

A [project terminal](../../../src/agent_workspace/ssh/terminal.rs)
can receive several requests in one read. Previously, the
[SSH decoder](../../../src/agent_workspace/ssh.rs) shifted every
remaining byte to the front after every message. It now advances
two offsets, one for the next frame and another for the first byte
that still needs a delimiter check. A partial tail moves once before
reading more. The next frame gets its own byte limit, including the
newline. Clients still detect data sent before the next request.

The local release harness compared the two decoders on CPU 4.
Each pair decoded 65,536 JSON integers per build or about 16,384
serialized workspace poll requests per build. The integer cases
use seven decimal digits and a newline, optionally padded to 128
bytes with leading spaces. Poll requests use the actual operation
type, a fixed host and UUID, and increasing sequence numbers.
Times include filling the pending buffer, parsing and consuming
each frame. They exclude SSH, system calls and operation handling.

| Message | Frames per read | Earlier ns/frame | Updated ns/frame | Faster pairs | Reverse order change |
| --- | ---: | ---: | ---: | ---: | ---: |
| 8-byte integer | 1 | 23.98 | 24.53 | 5/21 | +3.9% |
| 8-byte integer | 8 | 25.44 | 21.94 | 21/21 | -13.7% |
| 8-byte integer | 1,024 | 44.37 | 21.65 | 21/21 | -58.3% |
| 8-byte integer | 2,048 | 67.05 | 21.84 | 21/21 | -66.9% |
| Padded integer | 1 | 78.02 | 77.55 | 11/21 | +0.7% |
| Padded integer | 8 | 94.67 | 79.83 | 21/21 | +14.7% |
| Padded integer | 64 | 124.63 | 75.61 | 20/21 | -32.6% |
| Padded integer | 128 | 149.19 | 75.92 | 21/21 | -41.9% |
| Viewport poll | 1 | 346.88 | 326.15 | 11/21 | +0.7% |
| Viewport poll | 8 | 284.02 | 275.07 | 14/21 | -2.9% |
| Viewport poll | 32 | 311.77 | 283.07 | 18/21 | -9.5% |
| Viewport poll | 48 | 318.16 | 283.08 | 20/21 | -10.4% |

Each series discarded the warm-up pair. With 48 polls in a
7,047-byte read, the median fell 10–11%. The single-poll result
varied from a 6% saving to a 1% increase. The smallest single
integer cost 2–4% more. Eight padded integers were sensitive to
the run order. The two series gave opposite results. Large batches
show the cost of copying the unread tail. A 16 KiB read of 128-byte
integers previously moved 1,040,384 bytes, now zero. These are
synthetic batches. A client that waits for each reply normally sends
only one poll at a time.

Across 231,200 comparisons the two decoders returned the same values,
errors and pending-data flags. Inputs included complete and partial
frames, invalid JSON, UTF-8, CRLF and escaped newlines. The harness
split each stream at every byte and varied the limit from 0 to 16.

The [read-only projection](../../../crates/jterm_protocol/src/engine_projection.rs)
now masks every cell marked concealed. The engine normally stores
a space in the second column of a wide glyph, but a custom
`CellFrame` can put a character there. The regression test verifies
that this character disappears from the serialized preview, the cell
keeps its zero width and the next visible character stays in place.
The attached renderer still receives the original text.

```sh
cargo test --locked --lib agent_workspace::ssh
cargo test --locked --manifest-path crates/jterm_protocol/Cargo.toml --all-features observation_
```

## Binary APNG masks

[Round 24](round-24.md#translucent-apng-overlays) grouped eight
translucent pixels at a time. A single transparent or opaque pixel
sent the whole block through individual alpha checks. For a dissolve,
the decision to keep or replace each pixel changes unpredictably.

When compositing over a retained background, the
[decoder](../../../crates/jterm_media/src/apng.rs) now copies the
background directly if all eight foreground pixels are transparent.
If each foreground alpha is 0 or 255, it repeats that byte across a 32-bit mask
to select all four bytes of the background or foreground. The mask
preserves hidden RGB under zero alpha on either byte order. Other blocks
and short tails keep their previous blend rules. The change adds no
allocation. In the optimized x86-64 timing binary, `nm -S` showed that
`over_pixels` grew from 2,845 to 3,421 bytes.

The [example](../../../crates/jterm_media/examples/apng_patch.rs)
generates three new patterns. The `dissolve` overlay reveals more of a
fixed pseudorandom pattern on each frame. The `mask` overlay moves
alternating diagonal bands of 16 opaque and 16 transparent pixels.
The `fringe` overlay gives one pixel at each edge alpha 128. Full
animations have 64 frames of 512 × 256 pixels. In the `patch-` cases,
the decoder restores the first 1,024 × 512 frame after displaying
each of 15 overlays of 960 × 448 pixels. Each animation retains 32 MiB.

A local harness on CPU 2 checked that decoding failed one byte below
the budget and retained exactly 32 MiB at the limit. It then hashed
all pixels and frame delays before timing.
All hashes matched. Each fresh process averaged the thread CPU time
of two in-memory decodes and releases. These are medians of nine
alternating pairs.

| Fixture | Format | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| `dissolve` | RGBA8 | 167.629 | 126.160 | 9/9 |
| `dissolve` | RGBA16 | 223.544 | 162.950 | 9/9 |
| `dissolve` | GA16 | 181.066 | 151.296 | 7/9 |
| `mask` | RGBA8 | 87.625 | 77.888 | 7/9 |
| `fringe` | RGBA8 | 92.237 | 89.299 | 6/9 |
| `patch-mask` | RGBA8 | 79.559 | 63.447 | 6/9 |
| `patch-fringe` | RGBA8 | 82.475 | 83.004 | 6/9 |
| `dense` | RGBA8 | 67.589 | 64.149 | 6/9 |
| `patch-varied` | RGBA8 | 182.987 | 182.087 | 5/9 |
| `varied` | RGBA8 | 232.102 | 235.552 | 5/9 |
| `opaque` | RGBA8 | 59.755 | 55.505 | 5/9 |

The dissolve took 25% less time for RGBA8 and 27% less for RGBA16,
with all 18 pairs faster. Grayscale with 16-bit alpha took 16% less
time and improved in seven pairs. For hard edges the median fell by
11% for full frames and 20% for patches. Partially transparent edges
gave smaller changes, down 3% for full frames and up 1% for patches.
The opaque control bypasses the mask path and still took 7% less time.

We reversed the starting order for seven more RGBA8 pairs.
The dissolve improved in all seven, with median time falling
from 204.937 to 118.909 ms, a 42% reduction. The median for
`mask` fell 3% with five faster pairs. The median for `fringe`
rose 2% with three faster pairs.
The `dense` control took 5% less time in the first series and 3%
less in the second. It improved in six of nine and five of seven
pairs. The `varied` control took 1% more time in the first series
and 3% less in the second. Neither control shows a clear change
in the cost of blending repeated or translucent rows.

A separate test on CPU 4 used the four 128 × 128
[identity icons](../../../assets/identities/anvil.png). Each contains 4,343
transparent, 185 partially transparent and 11,856 opaque pixels.
A local encoder cycled through the icons in a four-column, two-row grid
over 64 RGBA8 frames, shifting by one icon per frame and restoring
the first frame after each overlay. Median decode time fell from 36.713 to
34.961 ms in nine pairs, then rose from 37.417 to 37.764 ms in
seven pairs with the starting order reversed. Six pairs improved
in each series. The mixed result leaves the gain on icons uncertain.

A second harness on CPU 2 timed the compositor alone on a 960 × 448
patch. Each process restored the input outside the timer, verified an
output hash, then took the median of nine calls after one warm-up.
The table gives medians for 17 alternating pairs following a warm-up
pair.

| Foreground and background | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | ---: | ---: | ---: |
| Pseudorandom binary mask, 50% opaque | 5,129.676 | 660.610 | 17/17 |
| Diagonal bands, hard edges | 395.180 | 363.622 | 12/17 |
| Alternating opaque and transparent pixels | 416.203 | 375.196 | 12/17 |
| Transparent, changing background | 256.658 | 218.502 | 14/17 |
| One varying alpha in every 64 pixels, others transparent | 366.649 | 310.132 | 12/17 |
| One partial pixel at each edge of a narrow stripe | 801.345 | 837.322 | 7/17 |
| One opaque pixel per block, others varying | 9,510.042 | 9,233.876 | 7/17 |
| Mixed alpha, both layers changing | 6,509.222 | 7,134.430 | 4/17 |
| Alpha 128, both layers changing | 6,532.617 | 6,359.095 | 9/17 |
| Mixed alpha, cleared background | 1,490.850 | 1,891.027 | 8/17 |
| Opaque repeated row, changing background | 68.622 | 67.560 | 11/17 |
| Mixed alpha, both layers repeating | 220.723 | 218.999 | 11/17 |

With a pseudorandom 50% mask, compositing took 87% less time in
the median and improved in every pair. Transparent blocks took
15% less time. Narrow stripes with partially transparent
edges took 4% more time. Changing both layers with varying alpha took 10%
more time. The cleared background control, which bypasses the new
code, took 27% longer and improved in only eight pairs. These figures
include variability from other work on the host. Repeating both
layers changed the median by less than 1%.

The regression test compares all 256 binary masks with
`image::Pixel::blend`. It also places a translucent pixel in each
of the eight positions in turn. A separate optimized sweep checked
every mask, background alpha and channel value for 134,217,728 pixels.
A second sweep of all alpha pairs and channel values covered another
16,777,216 pixels. Both matched the reference.

An independent reference compositor agreed on 8,192 animations with
98,304 frames. Half used binary alpha on every overlay. The decoder
rejected files cut in half, missing IEND chunks and budgets one byte short.
All 168 pairs of sequential and Adam7 inputs also agreed.

```sh
cd crates/jterm_media
cargo test --locked --lib apng::tests
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for mode in dissolve mask fringe patch-mask patch-fringe varied patch-varied dense opaque
do
  target/release/examples/apng_patch encode "$mode" rgba8 "/tmp/$mode.png"
  target/release/examples/apng_patch time "/tmp/$mode.png"
done
```

## History search

The [window hints](../../../crates/jterm_engine/src/history_search/window_hints.rs)
now distinguish five leading decimal digits after an indexed separator.
For example, `row=0000132` and `row=0008231` share the previous
three-digit prefix. The longer prefix shares a 128-bit mask with
uppercase pairs in uniform, sampled ASCII windows. This keeps the
512-entry limit at 104 KiB of entry storage. A collision can still
require a normal search.

The [AVX2 field pass](../../../crates/jterm_engine/src/history_search/window_hints/byte_set_avx2.rs)
can hash a column just once when all nine bytes agree across the
64 rows. It visits other separators in their actual rows, including
fields split over a soft wrap. Queries need three bytes before the
separator to use this proof. Dense punctuation, saturated masks,
variable row widths and hosts without AVX2 still have their previous
fallbacks. Search allowances and UTF-8 overlap handling are unchanged.

### Validation

The [regressions](../../../crates/jterm_engine/src/history_search/window_hints/tests.rs)
cover each byte value in all five positions, moving separators at
row widths 32–255, soft joins, a fifth digit changing in the final
row, and both query orders through index refinement. The native
`history_search` filter passed 62 tests. QEMU Nehalem reported AVX
and AVX2 unavailable and passed all 61 tests selected by
`history_search::`. The narrower filter omits a terminal integration
test. AVX2-specific cases return early on this CPU.

An independent scalar pass over 1,792 windows used eight inputs per
width from 32 to 255. It compared 976,012 fields and 418,016 decimal
prefixes across 1,716 windows. All masks agreed. The remaining 76
dense windows fell back. The generator used xorshift64 with seed
`0x5a1723d7` and shifts left 13, right 7 and left 17. The low five
bits selected `=`, `:`, space, period or LF for 0–4 and a decimal
digit from the next draw modulo 10 otherwise.

A separate test fed a one-line, 64-column terminal with 512 retained
rows. It split `job=NNNNNNN` at offsets 0–10 over soft wraps and
advanced the archive one row at a time through all shifts 0–64.
Each shift probed row IDs 1, 2, 64, 65, 325, 512 and 513 relative to
that shift, plus missing ID 17342. An 8,192-byte window and 128-row,
8,192-byte allowance required 31,472 renewals including initial
misses. All 5,720 probes agreed with a flat-text search, with 3,640
hits and 2,080 misses. Every match sliced to the requested literal.

### Measurement

The [history benchmark](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
ran against `9dfa560` and the combined engine changes with 32,000
rows per input on CPU 4. Each run discarded one warm-up pair, then
alternated the build order for 12 pairs per series. The second run
began with the other build and reordered the series. The table
reports medians of per-process sums of
`thread_cpu_ns`, converted to milliseconds. The counts show how often
the updated build used less CPU time. Feed time falls outside the
measurement. All 358 records per pair agreed outside the two clock
columns. QEMU Nehalem also returned the same non-clock fields on
358 smoke records.

In the rolling logs, a single row is appended before each subsequent
query. The moving-field variant also shifts a separator through 12
columns. The older hit is `row=0000132`. The distinct-trace and
shared-prefix series search for row 33. They start with either
a long or a one-byte query. The seven mixed inputs exercise cold
searches and a broader set of warm queries. The append variant
adds bursts of 1–65 rows.

| Input and query set | CPU 4 first order, earlier → updated (ms) | CPU 4 second order, earlier → updated (ms) | Faster pairs out of 12, first / second |
| --- | ---: | ---: | ---: |
| Moving fields, all rolling queries | 2.344 → 2.569 | 2.320 → 2.496 | 3 / 4 |
| Moving fields, cold search | 1.716 → 2.012 | 1.639 → 1.984 | 2 / 1 |
| Moving fields, nine warm misses | 0.368 → 0.395 | 0.415 → 0.408 | 3 / 7 |
| Moving fields, older hit | 0.232 → 0.079 | 0.234 → 0.074 | 12 / 12 |
| Moving fields, newest hit | 0.002 → 0.002 | 0.002 → 0.002 | 10 / 11 |
| Moving fields, all queries without appends | 2.692 → 2.505 | 2.646 → 2.489 | 8 / 8 |
| Moving fields, older hit without appends | 0.556 → 0.081 | 0.578 → 0.086 | 12 / 12 |
| Fixed fields, all rolling queries | 1.783 → 1.930 | 1.974 → 2.098 | 4 / 8 |
| Fixed fields, cold search | 1.210 → 1.415 | 1.308 → 1.526 | 1 / 2 |
| Fixed fields, nine warm misses | 0.350 → 0.366 | 0.401 → 0.399 | 3 / 6 |
| Fixed fields, older hit | 0.208 → 0.074 | 0.233 → 0.081 | 12 / 12 |
| Fixed fields, newest hit | 0.002 → 0.002 | 0.002 → 0.002 | 10 / 8 |
| Fixed fields, all queries without appends | 2.050 → 1.786 | 2.255 → 1.908 | 10 / 8 |
| Fixed fields, older hit without appends | 0.443 → 0.070 | 0.499 → 0.074 | 12 / 12 |
| Trace IDs, both orders | 5.315 → 5.730 | 5.113 → 5.638 | 3 / 2 |
| Trace IDs, cold long query | 1.680 → 1.953 | 1.636 → 1.920 | 1 / 2 |
| Trace IDs, first long query after a short one | 1.468 → 1.747 | 1.408 → 1.760 | 0 / 0 |
| Trace IDs, long first, all queries | 2.297 → 2.416 | 2.230 → 2.387 | 3 / 2 |
| Trace IDs, long first, older hit | 0.215 → 0.055 | 0.206 → 0.056 | 12 / 12 |
| Trace IDs, short first, all queries | 2.962 → 3.130 | 2.853 → 3.270 | 3 / 1 |
| Trace IDs, short first, older hit | 0.220 → 0.058 | 0.203 → 0.056 | 12 / 12 |
| Shared prefix, both orders | 6.002 → 5.580 | 6.242 → 5.642 | 10 / 9 |
| Shared prefix, cold long query | 1.707 → 1.990 | 1.734 → 2.063 | 3 / 3 |
| Shared prefix, first long query after a short one | 1.463 → 1.765 | 1.481 → 1.759 | 1 / 1 |
| Shared prefix, long first, all queries | 2.664 → 2.379 | 2.708 → 2.459 | 9 / 9 |
| Shared prefix, long first, older hit | 0.351 → 0.081 | 0.325 → 0.081 | 12 / 12 |
| Shared prefix, long first, absent trace | 0.347 → 0.070 | 0.344 → 0.071 | 11 / 12 |
| Shared prefix, short first, all queries | 3.312 → 3.194 | 3.397 → 3.207 | 9 / 9 |
| Shared prefix, short first, older hit | 0.325 → 0.083 | 0.350 → 0.082 | 12 / 12 |
| Shared prefix, short first, absent trace | 0.353 → 0.067 | 0.329 → 0.069 | 12 / 12 |
| Appends, all queries | 22.220 → 22.175 | 21.881 → 23.274 | 6 / 4 |
| Appends, first queries | 13.223 → 13.649 | 13.504 → 13.809 | 5 / 5 |
| Appends, all warm misses | 7.893 → 7.960 | 7.264 → 7.731 | 5 / 4 |
| Appends, worker log, warm misses | 0.813 → 0.777 | 0.711 → 0.695 | 7 / 7 |
| Static, all queries | 17.405 → 19.025 | 17.113 → 16.955 | 3 / 6 |
| Static, first queries | 13.327 → 14.618 | 12.834 → 12.834 | 2 / 6 |
| Static, all warm misses | 3.765 → 3.966 | 3.743 → 3.758 | 4 / 6 |
| Static, worker log, warm misses | 0.361 → 0.359 | 0.362 → 0.377 | 5 / 8 |

On CPU 4, older hits used 65–68% less CPU time with appends and
84–86% less without appends. In both runs those hits were faster in
every pair for both fixed and moving fields. On the shared-prefix
log, the absent trace took 79–81% less time. The whole shared-prefix
series took 7–10% less time across the two query orders.

Building the mask costs time on the first full search. That search
took 17–21% longer on the rolling logs. Across all queries the
rolling totals rose 6–10%, and the distinct-trace total rose 8–10%.
Without appends the moving-field total fell 6–7% and the fixed-field
total fell 13–15%. The rolling warm misses changed direction between
runs. Across the seven mixed inputs the totals changed direction
between runs on both the appended and static archives.

A further 12 pairs on CPU 1 showed more variation. The rolling older
hit with moving fields took 0.427 → 0.144 ms (10 faster pairs), and
the fixed-field case took 0.406 → 0.153 ms (12 faster pairs).
The shared-prefix total rose 3% on this CPU and the distinct-trace
total rose 5%. These measurements support the improvement for
specific older hits. They do not establish a general reduction in
search latency.

To reproduce, build the engine at each revision in its standalone
crate directory and save each executable separately. Run both
executables in pairs with each flag below, alternating their order.
Use the `corpus` and `query_index` columns to group the measurements.
For the rolling logs the first query is cold, indices 1–9 are warm
misses and indices 10–11 are the older and newest hits. Compare all
CSV columns except `thread_cpu_ns` and `wall_ns`. For the second run,
use the series order `log-prefix log shifted-log rolling-log stable append`.

```sh
cd crates/jterm_engine
cargo test --locked --offline --lib history_search
cargo build --locked --offline --release --example history_operation_baseline
for mode in shifted-log rolling-log log log-prefix append stable
do
  taskset -c 4 target/release/examples/history_operation_baseline "--$mode-series"
done
```

## Short SGR and styled text

The [Hosted dispatcher](../../../crates/jterm_engine/src/terminal.rs)
can now draw a fitting ASCII label and consume its reset in the
same step as a short SGR. Previously only a single named foreground
could take this path. It now also covers indexed colors, paired RGB
colors, underline colors and combinations of styles. The color
parser and the rules for applying its parameters are unchanged.

A complete `ESC[m` or `ESC[0m` closes the last graphic, including a
digit that could otherwise start a keycap. The label must have at
least two printable ASCII bytes and fit in the remaining columns.
The scan stops at the row limit. An incomplete reset, a different
control or a non-ASCII byte leaves the text for regular dispatch.
Command observers that need the text, pending wraps, insert mode,
character mapping, single shifts and rows with checkpoint metadata
also keep the regular path. Named foregrounds retain their existing
grid writer. Other styles use the ordinary row writer.

We built the same [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
against the earlier engine and the combined update. Its `--sgr`
fixtures each repeat a styled `test ` and reset 819 times. Each
process timed 100 feeds on fresh 40 × 120 grids and 100 after
clearing and homing the cursor. It checked the exact copied text
after both feeds. We included the default and `--styled-wide`
fixtures as controls. The table reports the median of per-process
median thread CPU times for 14 alternating pairs on CPU 3.
All 154,000 rows matched outside the two clocks.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 14, fresh / cleared |
| --- | ---: | ---: | ---: |
| Named foreground | 87.701 → 89.630 | 87.516 → 90.007 | 1 / 2 |
| Indexed foreground | 93.144 → 78.204 | 92.418 → 78.230 | 14 / 14 |
| Bold and indexed foreground | 94.757 → 79.629 | 95.023 → 79.656 | 14 / 14 |
| Indexed background | 92.038 → 78.578 | 92.201 → 78.329 | 14 / 14 |
| Indexed underline | 102.879 → 87.511 | 102.966 → 88.199 | 14 / 14 |
| RGB foreground | 98.225 → 84.239 | 98.210 → 84.627 | 14 / 14 |
| Bold with paired RGB colors | 111.398 → 96.394 | 110.748 → 96.912 | 14 / 14 |
| Six style and color fields | 108.071 → 98.315 | 108.326 → 98.117 | 13 / 11 |
| `状态 200` | 61.834 → 61.349 | 61.062 → 60.841 | 10 / 9 |
| `タスク ready` | 43.968 → 44.394 | 43.102 → 43.706 | 7 / 6 |
| `🙂 running` | 50.493 → 49.242 | 49.963 → 48.778 | 9 / 9 |
| `완료 32ms` | 51.617 → 51.407 | 50.941 → 50.867 | 7 / 8 |
| `安装完成` | 43.399 → 43.132 | 42.831 → 42.724 | 7 / 8 |
| Styled keycap | 258.188 → 254.608 | 252.454 → 252.326 | 8 / 6 |
| `status 200` | 49.046 → 43.457 | 49.143 → 43.630 | 13 / 13 |
| Unstyled ASCII | 4.329 → 4.400 | 4.337 → 4.395 | 4 / 5 |
| Emoji variants | 251.946 → 254.690 | 248.935 → 253.997 | 8 / 4 |
| Emoji with joiners | 36.239 → 35.450 | 33.927 → 33.492 | 9 / 8 |
| Flags | 47.319 → 46.810 | 45.550 → 45.078 | 11 / 11 |
| Mixed styles | 124.512 → 127.564 | 120.769 → 123.986 | 4 / 5 |

On CPU 3, the indexed colors took 14–16% less time, the single RGB
foreground about 14% less and paired RGB colors 12–14% less.
Every pair improved on both fresh and cleared screens. The
six-field style took about 9% less time and bold red `status 200`
about 11% less. The single named foreground and mixed label took
2–3% more time.

On CPU 4, we reversed the starting binary and fixture group order
for another 12 pairs. All 132,000 rows agreed outside the clocks.
Indexed colors took 19–28% less time, single and paired RGB 24–25%
less, and bold red `status 200` 20% less. Every pair improved in
these cases on both fresh and cleared screens. The single named
foreground took 5.5–6.1% longer in this run and lost all 12 pairs.
The mixed label took about 4% longer, styled Han and emoji labels
about 2–3% longer, and unstyled ASCII 2.5–3% less.

A preliminary version also consumed the reset when learning a
template for similar rows. That version slowed down the archived
Git word diff. It hid the offsets of changing digits inside an
SGR dispatch. The final version preserves separate text spans on
that path, as the [column mapper](../../../crates/jterm_engine/src/terminal/similar_rows.rs)
needs each changing graphic’s position.

We replayed the [three PTY captures](../palette-ascii-reset-20261212/README.md)
with the same adapter on both builds. Each process fed at least
8 MiB in 4,096-byte chunks to a 40 × 120 grid. Each CPU ran 12
alternating pairs. We reversed the starting binary and capture
order on CPU 4. The table shows medians of process CPU time in
the feed loop and the medians of paired time changes. The
cursor, row, style and background projections matched for the
visible grid and retained history.

| Capture | History limit | CPU 3, earlier → updated (ms) | CPU 3 change | CPU 4, earlier → updated (ms) | CPU 4 change |
| --- | ---: | ---: | ---: | ---: | ---: |
| ripgrep | 0 | 51.510 → 51.984 | -0.6% | 15.762 → 15.494 | -4.9% |
| ripgrep | 360 | 110.489 → 111.582 | +3.6% | 32.328 → 32.349 | +0.9% |
| Git | 0 | 57.476 → 62.459 | +9.4% | 16.639 → 16.432 | -1.9% |
| Git | 360 | 131.858 → 154.840 | +15.3% | 36.853 → 35.602 | +0.2% |
| Git word diff | 0 | 58.107 → 69.333 | +10.9% | 15.460 → 14.785 | -5.3% |
| Git word diff | 360 | 99.342 → 113.426 | +14.7% | 27.375 → 25.334 | -7.3% |

The Git captures took 9–15% longer in the first CPU 3 run.
Individual timings varied widely. For example, the updated
Git run with 360 history rows ranged from 121 to 442 ms.
On CPU 4, the same capture changed by less than 1% and the
word diff took 5–7% less time.

We repeated all six cases on CPU 3 with the reversed order
for 12 more pairs. The median paired changes at history limits
of 0 and 360 were +1.5% and +1.6% for ripgrep, −4.7% and +0.5%
for Git, and +3.8% and −0.4% for the word diff. All projections
still matched. The synthetic label gains did not carry over
consistently to these mixed workloads.

The [terminal tests](../../../crates/jterm_engine/src/terminal/tests.rs)
cover exact fits, overflow, incomplete and non-reset commands,
combining marks, repeat, and command output annotations at every
byte split. A separate local check compared 20,000 generated streams
with 228,779 labels against byte-at-a-time input. Replies, frames,
history, clusters, hyperlinks, underline colors and wrapping agreed.

An additional 1,680 cases checked the next printable character after
a label filled the last available column. Bulk and bytewise feeds
agreed on the frame, cursor reports, history bounds and transcript
position. On a three-row, four-column grid with wrapping enabled,
a character after a full bottom row landed in the first column of
the new bottom row. The cursor moved to the second column and the
history grew by one row.

```sh
cd crates/jterm_engine
cargo test --locked --lib styled_ascii_
cargo test --locked --lib hosted_short_sgr_
cargo run --locked --release --example unicode_operation_baseline -- --sgr
cargo run --locked --release --example unicode_operation_baseline -- --styled-wide
cargo run --locked --release --example unicode_operation_baseline
```
