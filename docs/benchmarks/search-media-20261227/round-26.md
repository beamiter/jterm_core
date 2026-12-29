# Browser terminal frames, Quick Open, animation, history and named colors

[Round 25](round-25.md) at `88bbb74` is the baseline. Paired
measurements used optimized builds and the same logical CPU on a
shared x86-64 Linux host with Rust 1.101.0. The order alternated.
Tables report medians. A faster pair means the updated build took
less time. A negative time change indicates a reduction. Run the
command blocks from the repository root to exercise the tests and
fixtures. Separate local harnesses collected the comparisons.

* [Browser terminal](#browser-terminal-and-native-pipes)
  serialization took 55–57% less time for a 24 × 80 mixed grid.
  A full request buffer without a newline now closes the view
  promptly, even if the writer keeps the pipe open.
* [Quick Open](#quick-open) reused one score for 20,000 paths
  when looking up `文r`. Ranking took 43–49% less time. Several
  longer queries on a multilingual project cost more.
* [APNG overlays](#apng-masks-over-cleared-backgrounds) decoded
  19–20% faster for RGBA8 dissolves on a clear background. The
  hard-edged stripe example took 19–22% longer in full decodes.
* [History search](#history-search) reused the hash of repeated
  field keys. Across two CPUs the moving-field rolling sequence
  took 7–21% less time. Repository samples gave mixed results.
* [Named foregrounds](#short-sgr-and-styled-text) took 6–8% less
  time in the short-label benchmark. The main Git PTY capture
  took 2–9% longer.

## Browser terminal and native pipes

A terminal request can use up to 32 KiB including its newline.
Previously the reader could block with 32 KiB of input and no
newline, even though the next byte would put it over budget. That
kept a live view attached until the writer sent more data or closed
the pipe. The [terminal relay](../../../src/agent_workspace/browser_terminal.rs)
now rejects that request as soon as the budget is full. The
[native task relay](../../../src/agent_workspace/native_browser.rs)
uses the same check at its 32 KiB project selection and 128 KiB
operation limits.

The [shared reader](../../../src/agent_workspace/protocol.rs)
parses a complete frame from the input buffer. A fragmented frame
accumulates only the received bytes and resumes after an interrupted
read. Later messages in the same buffer remain available. A clean
EOF still detaches the view. The [host test](../../../tests/agent_workspace_host.rs)
leaves stdin open after exactly 32 KiB with no newline and checks that
the relay exits, the view detaches, and the original PTY survives.

An external check exercised both project selection entry points
of the built `jterm-sessiond`. Each pipe received a padded empty
JSON object and remained open. The relay waited at 32,767 bytes,
then rejected the invalid selection with either a space or newline
as byte 32,768. All 24 cases across six write sizes exited with
status 1, empty stdout and no state directory created.

The bounded writer stages the whole JSON line before sending it.
It stops serialization if the next write would leave no room for the
newline. The output limits remain 16 MiB for the terminal and 512 KiB
for native tasks. The terminal now serializes a borrowed frame or
reply directly. Previously it built a temporary JSON object with
owned strings for each cell. This changes JSON key order. The
schema, values and line delimiters stay the same.

### Serialization measurements

A release harness on CPU 4 compared the previous and updated writers
with the repository's wire types. Each input was already projected
before timing. Output went to a reusable byte vector. The harness
checked equal parsed JSON, equal lengths and one final newline.
These measurements exclude terminal capture, transport and painting.

The mixed grid repeats an accented grapheme, a wide Han character,
an emoji with a joiner, their continuations, a quote, a backslash
and an ASCII letter. Deltas update rows of an 80-column mixed
grid. The full poll carries a 24 × 80 mixed snapshot.

One build counted allocator calls including reallocations. Counts
exclude the preallocated destination. The two timing series used
a separate build without counters. Each discarded a warm-up pair,
then alternated the two writers for 15 pairs in one process. The
second series began with the opposite writer. A sample averaged
4,000 receipts, 2,000 status messages, 1–75 attachments, three
full polls or 3–64 deltas depending on size.

| Reply | JSON line bytes | Allocator calls, earlier → updated | Earlier (µs) | Updated (µs) | Faster pairs | Reverse order change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Receipt | 85 | 9 → 1 | 0.253 | 0.168 | 11/15 | -28.4% |
| Status only | 166 | 17 → 2 | 0.630 | 0.389 | 14/15 | -38.0% |
| 1 × 80 ASCII | 6,642 | 756 → 7 | 42.883 | 16.379 | 15/15 | -60.2% |
| 24 × 80 ASCII | 152,048 | 17,344 → 12 | 907.104 | 391.243 | 15/15 | -49.8% |
| 24 × 80 mixed | 167,168 | 18,544 → 12 | 1,026.235 | 437.233 | 15/15 | -54.8% |
| 48 × 160 mixed | 667,617 | 74,010 → 14 | 4,164.514 | 1,823.117 | 15/15 | -41.1% |
| 120 × 256 mixed | 2,669,361 | 295,844 → 16 | 22,568.471 | 8,590.352 | 15/15 | -47.2% |
| Full poll | 167,290 | 18,557 → 12 | 1,011.768 | 481.051 | 15/15 | -52.4% |
| One changed row | 7,419 | 822 → 7 | 47.445 | 19.002 | 15/15 | -58.1% |
| Three changed rows | 21,363 | 2,372 → 9 | 136.806 | 57.482 | 15/15 | -56.9% |
| 20 changed rows | 139,897 | 15,533 → 12 | 883.078 | 406.924 | 15/15 | -53.4% |

The 24 × 80 mixed attachment took 55–57% less time. The largest
attachment needed 16 allocations and reallocations, down from
295,844. Cumulative requested bytes fell from 30,467,482 to
8,388,480 for that frame, counting each requested capacity in full.
Peak memory was not measured. The one-row delta took 58–60% less
time, and both series reduced the full poll by about 52%.

```sh
cargo test --locked --lib agent_workspace::browser_terminal
cargo test --locked --lib agent_workspace::protocol
cargo test --locked --test agent_workspace_host browser_terminal_
```

## Quick Open

The [scorer](../../../src/picker_query.rs) now reuses both hits and
misses for two-character queries containing a non-ASCII scalar.
The pair scorer and the existing indexed scorer retain one preceding
character for the boundary bonus. They can use the same borrowed
suffix keys. At the first possible match, one entry can represent
all non-ASCII predecessors. ASCII punctuation, case differences and
separators still keep separate keys. The 16-entry cache stops probing
after 32 consecutive misses. A path long enough to require the linear
scorer still bypasses the cache.

For an ASCII query, [filename ranking](../../../src/vim9_project.rs)
now checks whether all the bytes of a matched basename are ASCII
before requesting a UTF-8 conversion. Invalid names still earn no
bonus. The path used to compute the bonus can differ from the
display text used for fuzzy scoring.

A [fixture](../../../src/vim9_benchmarks.rs) uses 20,000 paths like
`项目/代码_00000/清单A/一文.rs`. The number changes on each path and
the character before `文` cycles from U+4E00 through a range of the
given size. For `文r`, full scoring calls fell from 20,000 to one,
with 19,999 cache hits at every cycle size. The four-character
control `文.RS` already needed only one full score.

Each series on CPU 4 discarded a warm-up pair. Each process warmed
each query once, then averaged three rankings requesting up to 24
files. An additional 21 pairs started in the opposite order.
Counts and ordered path hashes matched for all 16 cases below
and all 156 controls.

| Characters in cycle | Query | Earlier (µs) | Updated (µs) | Faster pairs | Reverse order change |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | `文.RS` | 963.6 | 889.9 | 22/25 | -5.4% |
| 1 | `文r` | 1,649.6 | 848.6 | 24/25 | -48.0% |
| 2 | `文.RS` | 964.8 | 889.6 | 25/25 | -8.8% |
| 2 | `文r` | 1,605.6 | 834.9 | 24/25 | -47.7% |
| 3 | `文.RS` | 974.5 | 888.3 | 23/25 | -7.5% |
| 3 | `文r` | 1,610.6 | 853.5 | 25/25 | -45.0% |
| 4 | `文.RS` | 963.4 | 891.0 | 19/25 | -8.5% |
| 4 | `文r` | 1,618.7 | 844.8 | 25/25 | -47.3% |
| 5 | `文.RS` | 966.0 | 887.2 | 20/25 | -9.3% |
| 5 | `文r` | 1,587.2 | 838.3 | 25/25 | -48.6% |
| 8 | `文.RS` | 997.0 | 927.7 | 20/25 | -3.4% |
| 8 | `文r` | 1,542.3 | 874.6 | 25/25 | -43.6% |
| 12 | `文.RS` | 956.6 | 904.2 | 22/25 | -8.3% |
| 12 | `文r` | 1,516.0 | 843.0 | 25/25 | -47.1% |
| 32 | `文.RS` | 942.2 | 871.0 | 19/25 | -8.2% |
| 32 | `文r` | 1,525.5 | 812.1 | 24/25 | -44.6% |

The Git sample used all 5,478 paths in `88bbb74`. The other
snapshots contain 20,000 files each. One repeats five multilingual
filenames below numbered modules. The distinct suffix sample puts
the number after the first `数`. The shared and distinct prefix
fixtures place the number in `workspace/module_00004/` and
`workspace_00004/module/` respectively. Selected results follow.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Git tree | `文档` | 135.9 | 36.6 | 25/25 |
| Git tree | `rs` | 756.1 | 727.2 | 19/25 |
| Git tree | `md` | 291.6 | 278.6 | 20/25 |
| Git tree | `src` | 408.8 | 408.6 | 13/25 |
| Git tree | `terminal` | 293.1 | 284.8 | 14/25 |
| Git tree | `src/t` | 737.4 | 747.6 | 13/25 |
| Shared prefix | `wk` | 1,091.6 | 924.9 | 23/25 |
| Shared prefix | `rs` | 1,852.9 | 1,609.1 | 20/25 |
| Shared prefix | `wkr` | 1,865.4 | 1,721.1 | 18/25 |
| Shared prefix | `runtime` | 368.9 | 367.6 | 11/25 |
| Shared prefix | `worker_19999` | 628.5 | 673.7 | 4/25 |
| Shared prefix | `文档/数表` | 180.8 | 181.2 | 11/25 |
| Distinct prefixes, 12 queries | `wk` | 1,052.1 | 919.8 | 23/25 |
| Distinct prefixes, 12 queries | `rs` | 1,658.8 | 1,566.8 | 23/25 |
| Distinct prefixes, 12 queries | `数表` | 380.0 | 293.9 | 24/25 |
| Distinct prefixes, 12 queries | `ww` | 899.8 | 974.2 | 1/25 |
| Distinct prefixes, 35 queries | `wk` | 1,059.7 | 934.5 | 11/13 |
| Distinct prefixes, 35 queries | `rs` | 1,665.3 | 1,541.3 | 12/13 |
| Distinct prefixes, 35 queries | `数表` | 394.0 | 309.0 | 13/13 |
| Distinct prefixes, 35 queries | `文r` | 271.9 | 154.9 | 13/13 |
| Distinct prefixes, 35 queries | `ww` | 906.0 | 929.1 | 5/13 |
| Distinct prefixes, 35 queries | `w1` | 1,023.5 | 866.1 | 13/13 |
| Distinct prefixes, 35 queries | `w_` | 1,333.5 | 1,101.4 | 11/13 |
| Distinct prefixes, 26 queries | `worker_19999` | 629.1 | 643.8 | 4/13 |
| Distinct prefixes, 26 queries | `worker_008` | 618.4 | 641.9 | 3/13 |
| Distinct prefixes, 26 queries | `wk` | 1,064.4 | 908.1 | 13/13 |
| Multilingual | `数户` | 641.0 | 228.6 | 25/25 |
| Multilingual | `数据` | 207.2 | 205.0 | 15/25 |
| Multilingual | `数据表` | 820.9 | 894.0 | 3/25 |
| Multilingual | `数表r` | 812.3 | 892.8 | 4/25 |
| Multilingual | `导出数表` | 686.9 | 741.9 | 8/25 |
| Multilingual | `表.RS` | 1,053.2 | 1,098.7 | 6/25 |
| Multilingual | `工作区` | 372.7 | 451.7 | 1/25 |
| Multilingual | `模块_` | 313.8 | 376.4 | 4/25 |
| Multilingual | `模块_002` | 440.5 | 496.5 | 4/25 |
| Multilingual | `rs` | 890.6 | 945.5 | 6/25 |
| Distinct suffixes | `数户` | 911.1 | 845.8 | 14/19 |
| Distinct suffixes | `数据` | 215.1 | 213.9 | 10/19 |
| Distinct suffixes | `数据表` | 1,865.5 | 1,694.4 | 15/19 |
| Distinct suffixes | `数表r` | 1,461.6 | 1,359.0 | 16/19 |
| Distinct suffixes | `导出数表` | 722.9 | 691.5 | 15/19 |
| Distinct suffixes | `表.RS` | 1,065.2 | 997.6 | 14/19 |
| Distinct suffixes | `工作区` | 391.7 | 390.8 | 8/19 |
| Distinct suffixes | `模块_` | 853.5 | 884.2 | 5/19 |
| Distinct suffixes | `模块_002` | 837.8 | 871.8 | 5/19 |
| Distinct suffixes | `rs` | 924.0 | 888.6 | 15/19 |

On the multilingual snapshot, `数户` reused 19,995 misses from
five full evaluations. Both run orders showed 63–64% less time.
The early byte probe also helped when a file lacked the first
character, as in `文档` on the Git tree. On shared prefixes, `wk`
took 14–15% less time and `rs` took 13–17% less over two series
of 25 pairs. Both ASCII pairs bypass the suffix cache.

Some longer multilingual queries slowed down despite identical
full-score counts. In the two orders `工作区` cost 15–21% more,
`模块_` cost 17–20% more and `数据表` cost 9–10% more. On distinct
suffixes, `数据表` instead took 9% less time in each of two 19-pair
series. A shorter pattern alone does not predict a gain. For
example, `ww` took 3–8% more time on distinct prefixes.

### Differential checks

For six query and suffix pairs, a local harness put every Unicode
scalar between `0` and the suffix. It checked ignore-case and
smart-case scoring with both empty and full shortlists, then
repeated each lookup with the opposite shortlist state. The pairs
covered `数表` and `数户` against `数-x-表`, `éA` against `éa`,
`a数` against `A数`, `🙂🙂` against `🙂.🙂` and `文r` against
`文.rs`. All 53,379,072 results agreed with fresh Skim matchers.

A separate Unix filename check inserted every possible byte pair
in six layouts for 16 queries. All 6,291,456 bonus classifications
matched UTF-8 validation followed by a scalar subsequence check.
Other generated inputs agreed on 2,099,200 project scores,
76,800 full-sort comparisons, 1,777,428 UTF-8 lookups, 1,310,720
two-byte scores and 224,000 bounds.

```sh
cargo test --locked --lib project_suffix
cargo test --locked --lib filename_bonus
cargo test --locked --lib undecodable_basename
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
git ls-tree -rz --name-only 88bbb74 | cargo run --locked --release --example project_picker -- 文档 rs terminal
```

## APNG masks over cleared backgrounds

A frame with `Background` disposal clears its rectangle to transparent
black before the next frame. [Round 25](round-25.md#binary-apng-masks)
used masks for `Over` on retained backgrounds. The
[compositor](../../../crates/jterm_media/src/apng.rs) now also checks
blocks of eight pixels when the background is clear. If every foreground
alpha is 0 or 255, it repeats each alpha byte across a 32-bit mask and
applies it to all four channels. This preserves an opaque pixel and
zeros a transparent pixel, including any hidden RGB.

Blocks containing a partial alpha and short tails keep the individual
pixel rules. Their 8 KiB table still corrects floating-point truncation
in the color channels. The change needs no extra buffer. In the optimized
x86-64 harness, `nm -S` measured 5,042 bytes of machine code for
`over_pixels`, up from 3,421 bytes.

The [APNG example](../../../crates/jterm_media/examples/apng_patch.rs)
now generates three patterns with `Background` disposal. All three start
with a 1,024 × 512 frame and add 15 overlays of 960 × 448 pixels.
The first overlay blends over the initial image. The other 14 blend
over the cleared area. In `clear-dissolve`, more of a fixed pseudorandom
mask becomes opaque on each frame. In `clear-mask`, diagonal bands
alternate between opaque and transparent. In `clear-fringe`, one pixel
at each edge has alpha 128.

A local fixture labeled `clear-icons` cycles through the four 128 × 128
icons in `assets/identities`. Each icon has 4,343 transparent,
185 partially transparent and 11,856 opaque pixels. The fixture shifts
a four-column, two-row grid by one icon per frame and clears the full
canvas after each overlay. Like `dissolve` and `varied`, it has 64 frames
of 512 × 256 pixels. The three controls without `clear-` use retained
backgrounds.

A local harness on CPU 2 checked rejection one byte below 32 MiB and
retention of exactly 32 MiB at the limit. All pixel and frame delay
hashes matched. Each fresh process averaged thread CPU time for two
in-memory decodes and releases after warm-up. The table gives medians
for nine alternating pairs.

| Fixture | Format | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| `clear-dissolve` | RGBA8 | 135.279 | 107.563 | 9/9 |
| `clear-dissolve` | RGBA16 | 171.416 | 141.188 | 8/9 |
| `clear-dissolve` | GA16 | 149.325 | 123.803 | 8/9 |
| `clear-mask` | RGBA8 | 60.944 | 72.640 | 2/9 |
| `clear-fringe` | RGBA8 | 73.675 | 82.127 | 3/9 |
| `clear-varied` | RGBA8 | 166.821 | 122.060 | 8/9 |
| `clear-strips` | RGBA8 | 60.323 | 63.932 | 3/9 |
| `clear-pan` | RGBA8 | 99.113 | 114.171 | 1/9 |
| `dissolve` | RGBA8 | 133.534 | 119.857 | 7/9 |
| `patch-fringe` | RGBA8 | 78.024 | 80.403 | 6/9 |
| `varied` | RGBA8 | 204.686 | 204.088 | 5/9 |
| `clear-icons` | RGBA8 | 99.265 | 106.476 | 3/9 |

The dissolve on a cleared background took 17–20% less time across
the three formats. We repeated six RGBA8 inputs in seven more pairs
with the starting order reversed. For `clear-dissolve`, median time
fell from 122.671 to 100.004 ms, down 18.5% with five faster pairs.
The `clear-varied` median fell 27% in the first series and 7% in
the second, with four faster pairs in the repeat.

Hard-edged diagonal bands regressed in both series. The `clear-mask`
median rose 19% in the first series and 22% in the repeat, from
44.504 to 54.320 ms, with three faster pairs in the repeat.
The `clear-fringe` median rose 11% then fell 2%, with three faster
pairs in each series. The icon fixture moved from a 7% increase to a
32% decrease with only four of seven pairs faster in the second
series. The retained-background `dissolve` control moved from a 10%
decrease to a 5% increase. Those changes were inconsistent.

To check the hard-edge regression, a separate harness decoded the
14 RGBA8 overlays that actually followed a clear in each fixture and
compared both outputs byte for byte. It timed only the compositor
in one process on CPU 2. The harness restored each input outside
the timer, averaged the 14 calls and took the median of five such
averages per sample. Each series had a warm-up pair and 15 measured
pairs. The second series reversed the starting order.

| Input | Series | Earlier (µs per overlay) | Updated (µs per overlay) | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| `clear-dissolve` | 1 | 3,030.837 | 587.432 | 15/15 |
| `clear-dissolve` | 2 | 2,846.536 | 575.418 | 15/15 |
| `clear-mask` | 1 | 449.771 | 449.126 | 6/15 |
| `clear-mask` | 2 | 519.062 | 563.057 | 8/15 |
| `clear-fringe` | 1 | 659.520 | 647.908 | 9/15 |
| `clear-fringe` | 2 | 572.762 | 494.899 | 6/15 |

The dissolve improved in all 30 pairs. For `clear-mask` the compositor
alone changed by less than 1% in the first series and took 8% longer
in the second. For `clear-fringe` its median fell by 2% and 14%,
with fewer than half of the second series faster. These measurements
do not establish the cause of the full-decode regression.

A further test on CPU 2 measured compositing over transparent black
on a 960 × 448 patch. Each process restored its input outside the timer,
checked the output hash and measured nine calls after one warm-up.
The table gives medians of those per-process medians for 17 alternating
pairs after a warm-up pair.

| Foreground | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | ---: | ---: | ---: |
| Pseudorandom mask, 50% opaque | 5,067.130 | 300.630 | 17/17 |
| Diagonal bands, hard edges | 344.623 | 297.091 | 15/17 |
| Alternating opaque and transparent pixels | 341.870 | 305.932 | 14/17 |
| Transparent, varying hidden RGB | 437.803 | 295.160 | 17/17 |
| One varying alpha per 64 pixels, others transparent | 440.189 | 304.202 | 17/17 |
| One varying alpha per eight pixels, others transparent | 549.799 | 398.779 | 17/17 |
| Narrow stripes with partial alpha at the edges | 345.891 | 322.930 | 14/17 |
| Two adjacent partial pixels per 16 pixels | 461.500 | 410.796 | 11/17 |
| One opaque pixel per block, others varying | 2,125.967 | 1,909.251 | 9/17 |
| Varying alpha | 1,832.959 | 1,234.662 | 13/17 |
| Alpha 128 | 2,319.010 | 1,220.043 | 13/17 |

The pseudorandom mask took 94% less time in the compositor and improved
in all 17 pairs. Hard diagonal edges took 14% less time. Narrow stripes
with partially transparent edges took 7% less. Varying alpha and constant
alpha 128 also had lower medians, although they still use the correction
table. Those cases were faster in 13 of 17 pairs each, and their timings
varied widely in earlier trials on the shared host. The full-decode
measurements include PNG decompression, conversion and disposal costs.

The regression test checks all 6,561 eight-pixel patterns of alpha 0,
127 and 255. It appends zero to seven pixels to each pattern and checks
that bytes outside the slice stay intact. An optimized sweep varied one
alpha in each binary mask while cycling through channel values.
All 134,217,728 pixels matched `image::Pixel::blend`. A separate check
of all alpha pairs over retained backgrounds matched for another
16,777,216 pixels.

An independent reference compositor agreed on 12,288 animations and
147,456 frames. One group of 4,096 cases cleared consecutive overlapping
patches with binary masks and occasional partial alpha. The decoder
rejected files cut in half, files missing IEND and budgets one byte
short. All 168 pairs of Adam7 and sequential inputs agreed.

```sh
cd crates/jterm_media
cargo test --locked --lib apng::tests
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
out=$(mktemp -d)
for mode in clear-dissolve clear-mask clear-fringe clear-varied clear-pan dissolve
do
  target/release/examples/apng_patch encode "$mode" rgba8 "$out/$mode.png"
  target/release/examples/apng_patch time "$out/$mode.png"
done
```

## History search

The [AVX2 field pass](../../../crates/jterm_engine/src/history_search/window_hints/byte_set_avx2.rs)
now computes the key hash once per column when all 64 rows have
the same three key bytes and separator. For example, in `job=0000999`
the four shared bytes are `job=`. The pass combines the three-byte
value signatures in a local 16-bit set and merges them with any
fields already assigned to the same bucket. It also collects the
five-digit prefixes used to distinguish older numeric IDs.

Two consecutive values can share both signatures when their first
five bytes agree. The comparison includes the nonzero separator, so
the first row always contributes. Each optimized column must fit inside
the 32-byte block. Moving keys, block edges and fields crossing a
soft wrap retain the row-by-row path. The index format, memory cap,
search budget and UTF-8 overlap rules stay the same.

### Validation

The [regressions](../../../crates/jterm_engine/src/history_search/window_hints/tests.rs)
compare changing values with a scalar scan at every eligible column
in nine widths from 32 through 255. Two fields share a bucket, with
changes to the final digit, transitions to a nonnumeric value and
a final-row update. A second test appends rows to a live archive and
compares each search step, budget charge, offset and following prefix
with an ordinary scan. That reference holds the hint lock to force
the fallback.

The native `history_search` filter passed 64 tests. With AVX and AVX2
unavailable under QEMU Nehalem, the narrower `history_search::` filter
passed 63 tests, excluding one terminal integration test. AVX2-specific
tests return early there. The two builds agreed on all non-clock
fields in 358 smoke records and the 14 repository records under emulation.

A separate check compared all output bits with a scalar implementation
on 7,168 windows, 32 per width from 32 to 255. It covered 5,120,997
fields, 3,824,707 five-digit prefixes and 104 saturated masks. A second
pass with random separator positions checked 976,012 fields and
418,016 prefixes in 1,716 windows. Another 76 windows used the existing
dense-punctuation fallback. All masks agreed.

A direct comparison with the previous field pass on 16,384 buffers
also returned identical masks. It used all widths from 0 through
255, alternating arbitrary bytes with decimal rows containing the
same uppercase key. Both versions fell back on 2,944 buffers.

The 5,720 soft-wrap searches from [round 25](round-25.md#history-search)
again returned 3,640 hits and 2,080 misses, with 31,472 allowance renewals including
the initial searches. All results agreed with a flat string.

### Search measurements

The [history benchmark](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
used 32,000 rows per input. On CPU 1, each series discarded a warm-up
pair, then alternated builds for 12 pairs. The second run reversed
the starting build and changed the series order. Times are medians
of per-process sums of thread CPU time, excluding input and result
serialization. All 358 records per pair matched outside the two
timing columns.

The fixed and moving field logs append a line before each query
after the first. The moving variant shifts a separator through 12
columns. Both search for the older ID `row=0000132`. The trace and
shared-prefix series search for `row=0000033` and use both long-first
and short-first query orders. The mixed cases cover seven input
types, with the append variant adding bursts of 1–65 rows.

| Input | First run, earlier → updated (ms) | Second run, earlier → updated (ms) | Faster pairs out of 12, first / second |
| --- | ---: | ---: | ---: |
| Moving fields, all rolling queries | 11.294 → 8.887 | 11.050 → 8.903 | 10 / 6 |
| Moving fields, cold search | 7.643 → 6.897 | 9.944 → 7.302 | 8 / 8 |
| Moving fields, nine warm misses | 3.171 → 1.369 | 0.758 → 1.153 | 7 / 7 |
| Moving fields, older hit | 0.149 → 0.138 | 0.150 → 0.130 | 7 / 7 |
| Moving fields, newest hit | 0.003 → 0.004 | 0.004 → 0.004 | 3 / 7 |
| Moving fields, all queries without appends | 10.096 → 7.436 | 8.976 → 6.343 | 8 / 9 |
| Moving fields, cold search without appends | 9.544 → 6.319 | 7.034 → 5.173 | 8 / 10 |
| Moving fields, older hit without appends | 0.129 → 0.130 | 0.138 → 0.151 | 5 / 5 |
| Fixed fields, all rolling queries | 6.576 → 6.117 | 8.390 → 6.392 | 6 / 9 |
| Fixed fields, cold search | 4.693 → 4.456 | 7.101 → 4.970 | 6 / 8 |
| Fixed fields, nine warm misses | 0.794 → 0.730 | 0.740 → 0.725 | 7 / 8 |
| Fixed fields, older hit | 0.149 → 0.153 | 0.136 → 0.149 | 5 / 6 |
| Fixed fields, newest hit | 0.003 → 0.003 | 0.003 → 0.003 | 3 / 5 |
| Fixed fields, all queries without appends | 6.149 → 5.929 | 8.943 → 6.017 | 7 / 10 |
| Fixed fields, cold search without appends | 5.485 → 5.160 | 6.595 → 5.008 | 8 / 11 |
| Fixed fields, older hit without appends | 0.112 → 0.119 | 0.121 → 0.111 | 3 / 8 |
| Trace IDs, both query orders | 21.296 → 20.438 | 26.028 → 21.198 | 6 / 9 |
| Trace IDs, cold long query | 7.686 → 6.075 | 7.761 → 6.123 | 6 / 9 |
| Trace IDs, first long query after a short one | 6.102 → 7.275 | 6.788 → 5.441 | 6 / 9 |
| Trace IDs, long first, older hit | 0.086 → 0.089 | 0.095 → 0.095 | 6 / 7 |
| Trace IDs, short first, older hit | 0.094 → 0.099 | 0.097 → 0.101 | 3 / 4 |
| Shared prefix, both query orders | 20.668 → 17.537 | 22.938 → 20.644 | 9 / 9 |
| Shared prefix, cold long query | 7.781 → 6.101 | 8.050 → 5.877 | 8 / 9 |
| Shared prefix, first long query after a short one | 5.547 → 5.453 | 6.716 → 5.335 | 8 / 8 |
| Shared prefix, long first, older hit | 0.116 → 0.120 | 0.132 → 0.140 | 4 / 4 |
| Shared prefix, short first, older hit | 0.123 → 0.126 | 0.155 → 0.138 | 5 / 7 |
| Mixed with appends, all queries | 83.475 → 82.120 | 76.389 → 75.999 | 5 / 7 |
| Mixed with appends, cold searches | 49.094 → 47.826 | 46.927 → 45.981 | 5 / 6 |
| Mixed with appends, warm misses | 29.386 → 28.631 | 28.801 → 24.537 | 7 / 8 |
| Mixed without appends, all queries | 65.358 → 66.575 | 64.791 → 62.367 | 6 / 9 |
| Mixed without appends, cold searches | 46.635 → 47.491 | 49.517 → 46.979 | 7 / 10 |
| Mixed without appends, warm misses | 14.932 → 15.905 | 12.342 → 11.095 | 5 / 7 |

We repeated the four log series on CPU 4 with the same sample counts
and both starting orders. All 106 records per pair agreed outside
the clock columns. The table keeps the CPU 4 measurements separate
because the two CPUs showed different timing variation.

| Input | First run, earlier → updated (ms) | Second run, earlier → updated (ms) | Faster pairs out of 12, first / second |
| --- | ---: | ---: | ---: |
| Moving fields, all rolling queries | 2.785 → 2.583 | 2.706 → 2.482 | 9 / 9 |
| Moving fields, cold search | 2.164 → 1.977 | 2.087 → 1.863 | 9 / 8 |
| Moving fields, older hit | 0.088 → 0.090 | 0.088 → 0.088 | 6 / 6 |
| Fixed fields, all rolling queries | 2.059 → 1.952 | 1.962 → 1.882 | 8 / 8 |
| Fixed fields, cold search | 1.555 → 1.460 | 1.476 → 1.422 | 10 / 10 |
| Fixed fields, older hit | 0.084 → 0.079 | 0.080 → 0.075 | 8 / 6 |
| Trace IDs, both query orders | 6.353 → 6.321 | 5.873 → 5.630 | 6 / 9 |
| Trace IDs, cold long query | 2.176 → 1.972 | 1.998 → 1.891 | 10 / 8 |
| Trace IDs, first long query after a short one | 1.817 → 1.721 | 1.865 → 1.533 | 9 / 11 |
| Shared prefix, both query orders | 6.087 → 5.279 | 5.861 → 5.429 | 11 / 10 |
| Shared prefix, cold long query | 2.056 → 1.806 | 2.130 → 1.814 | 10 / 9 |
| Shared prefix, first long query after a short one | 1.862 → 1.512 | 1.750 → 1.513 | 9 / 10 |

On CPU 4 the first rolling search used 9–11% less CPU time on the
moving-field log and 4–6% less with fixed fields. The corresponding
12-query totals fell by 7–8% and 4–5%. The moving-field total
improved in 18 of 24 pairs and the fixed-field total in 16 of 24.
Older hits stayed close to the previous results, at 0.088–0.090 ms
with moving fields and 0.075–0.079 ms with fixed fields.

On CPU 1 both rolling totals also fell, but the size of the change
varied. Older hits with fixed fields took 3–9% longer, and the
newest hit took about 0.5 µs longer in both runs. For moving fields
the nine warm misses ranged from 57% faster to 52% slower. The
shared-prefix total fell in both runs on both CPUs. Results on
mixed inputs without appends changed direction. These timings
support a reduction in building the field index on structured logs.
They give little evidence for a change in the cost of a warm search.

### Repository inputs

A separate release harness built the same query loop around two
inputs from `88bbb74`. It used a one-line, 160-column terminal with
room for six appends. Before each search after the first, it replayed
one of the final six rows, starting with the last and working backward.
Each CPU ran two series of 20 measured pairs with the same warm-up
and order reversal. All 14 records per pair agreed apart from timing.

* The first input used all 5,478 blobs in Git tree order, formatted as
  `mode=100644 bytes=00000940 oid=…` with the actual mode, eight-digit
  size and full object ID. The queries were `missing record`, `mode=170000`,
  `bytes=00000000`, `oid=0000000000000000`, `bytes=00000940 oid=44103bbeb`,
  `oid=ae574e9e767d10fa` and `mode=100644`.
* The second input used all 1,535 successful test lines from the
  [archived test output](../retained-row-charge-20261212/combined-tests.log).
  It kept their original widths. The queries were `missing record`,
  `FAILED`, `panicked`, `unexpected response`,
  `hostile_golden_cases_preserve_the_four_way_contract`,
  `read_tokens_are_fifo_bounded` and `... ok`.

| Input | First run, earlier → updated (ms) | Second run, earlier → updated (ms) | Faster pairs out of 20, first / second |
| --- | ---: | ---: | ---: |
| CPU 1, Git metadata, all queries | 1.5191 → 0.8827 | 0.9001 → 1.5567 | 12 / 8 |
| CPU 1, Git metadata, cold search | 0.4997 → 0.4208 | 0.4188 → 0.4212 | 13 / 12 |
| CPU 1, Git metadata, older hit | 0.0653 → 0.0625 | 0.0615 → 0.0605 | 13 / 8 |
| CPU 1, Test output, all queries | 0.3030 → 0.2891 | 0.2879 → 0.2751 | 12 / 9 |
| CPU 1, Test output, cold search | 0.0926 → 0.0976 | 0.0779 → 0.0864 | 11 / 6 |
| CPU 1, Test output, older hit | 0.0233 → 0.0197 | 0.0206 → 0.0211 | 13 / 7 |
| CPU 4, Git metadata, all queries | 0.5060 → 0.4780 | 0.5150 → 0.5182 | 13 / 12 |
| CPU 4, Git metadata, cold search | 0.2810 → 0.2532 | 0.2806 → 0.2799 | 15 / 13 |
| CPU 4, Git metadata, older hit | 0.0382 → 0.0378 | 0.0375 → 0.0380 | 9 / 7 |
| CPU 4, Test output, all queries | 0.1847 → 0.1851 | 0.1759 → 0.1750 | 8 / 11 |
| CPU 4, Test output, cold search | 0.0681 → 0.0603 | 0.0565 → 0.0469 | 9 / 13 |
| CPU 4, Test output, older hit | 0.0148 → 0.0157 | 0.0141 → 0.0136 | 10 / 11 |

On CPU 1 the Git total varied from 42% faster to 73% slower, with
20 faster pairs out of 40. On CPU 4 it varied from 5.5% faster to
0.6% slower. The variable-width test output changed by less than
1% in either direction on CPU 4. Neither repository input showed
a consistent improvement across both CPUs and starting orders.

### Isolated field pass

A separate harness called the field pass directly on 500 windows
per input on CPU 1. Each process reported the median of 31 passes.
After one warm-up pair the harness alternated builds for 15 pairs.
These times exclude the rest of the search. The first three cases
use the moving, fixed and trace row formats from the history example.
The other cases vary the number of stable keys and the value type.

| Field pass on 500 windows | Earlier (ms) | Updated (ms) | Faster pairs out of 15 |
| --- | ---: | ---: | ---: |
| Moving separator | 2.143 | 0.900 | 14 |
| Fixed separators | 0.673 | 0.422 | 15 |
| Three hexadecimal IDs | 2.270 | 0.839 | 15 |
| Three decimal IDs | 2.544 | 0.925 | 15 |
| Moving key and fixed numeric field | 2.120 | 1.723 | 12 |
| Static fields and one hexadecimal ID | 0.500 | 0.369 | 15 |
| Two changing keys and one moving key | 1.575 | 1.741 | 7 |
| Three changing keys | 2.089 | 1.931 | 10 |

The column pass helped most when multiple fixed keys had changing
values. With two changing keys and another separator that moved
between columns, there was little to share. That input cost 11%
more time in the median and ran faster in 7 of 15 pairs.

The commands below exercise the regressions, the main input series
and the source data for the two repository inputs. Build each revision
in the standalone engine crate, save the two executables separately,
and alternate them for each series. Compare every CSV column except
`thread_cpu_ns` and `wall_ns`.

```sh
git ls-tree -r -l 88bbb74 | awk '{printf "mode=%s bytes=%08d oid=%s\n", $1, $4, $3}'
git show 88bbb74:docs/benchmarks/retained-row-charge-20261212/combined-tests.log | grep '^test .* \.\.\. ok$'
cd crates/jterm_engine
cargo test --locked --offline --lib history_search
cargo build --locked --offline --release --example history_operation_baseline
for mode in shifted-log rolling-log log log-prefix append stable
do
  taskset -c 1 target/release/examples/history_operation_baseline "--$mode-series"
done
```

## Short SGR and styled text

The [Hosted parser](../../../crates/jterm_engine/src/parser.rs)
already inspects the first eight bytes of a CSI body to reject
other commands early. If that scan finds `m` after exactly two
digits, the parser can now read the field without scanning it
again. It still checks both digits because the scan admits colons
and semicolons. Shorter input and other field widths retain their
existing paths. A [named foreground](../../../crates/jterm_engine/src/semantics.rs)
such as `ESC[32m` now uses the same direct color update as a
named foreground preceded by bold, dim or italic.

We ran the [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
against the earlier engine and the combined update. In `--sgr`
mode each fixture repeats a styled `test ` and a reset 819 times.
The default and `--styled-wide` modes include Unicode and plain
text controls. Each process timed 100 feeds on fresh 40 × 120
grids and 100 after clearing and homing the cursor. It checked
the exact copied text after each feed. We alternated the two
binaries for 14 pairs on CPU 3. The table shows the median of
per-process median thread CPU times. All 154,000 rows agreed
outside the two clocks.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 14, fresh / cleared |
| --- | ---: | ---: | ---: |
| Named foreground | 92.691 → 86.000 | 92.416 → 84.775 | 10 / 12 |
| Indexed foreground | 79.952 → 78.326 | 81.081 → 77.484 | 10 / 10 |
| Bold and indexed foreground | 82.691 → 81.477 | 81.913 → 81.543 | 8 / 7 |
| Indexed background | 81.154 → 77.295 | 80.559 → 77.287 | 10 / 10 |
| Indexed underline | 91.400 → 90.401 | 92.442 → 90.640 | 8 / 7 |
| RGB foreground | 83.883 → 84.489 | 84.597 → 85.097 | 7 / 8 |
| Bold with paired RGB colors | 99.978 → 98.262 | 99.878 → 97.590 | 7 / 8 |
| Six style and color fields | 101.932 → 97.200 | 103.132 → 96.701 | 12 / 12 |
| `状态 200` | 62.529 → 63.012 | 61.999 → 62.813 | 4 / 4 |
| `タスク ready` | 44.575 → 45.569 | 43.849 → 44.720 | 5 / 5 |
| `🙂 running` | 49.914 → 50.694 | 49.132 → 50.355 | 6 / 5 |
| `완료 32ms` | 51.931 → 52.412 | 51.559 → 52.342 | 6 / 5 |
| `安装完成` | 43.647 → 44.557 | 43.191 → 44.272 | 2 / 4 |
| Styled keycap | 249.960 → 249.054 | 243.751 → 246.228 | 6 / 5 |
| `status 200` | 44.854 → 43.919 | 44.213 → 44.321 | 9 / 7 |
| Unstyled ASCII | 4.264 → 4.338 | 4.295 → 4.340 | 4 / 4 |
| Emoji variants | 254.840 → 248.835 | 250.483 → 247.068 | 10 / 9 |
| Emoji with joiners | 35.836 → 35.611 | 33.557 → 33.441 | 10 / 7 |
| Flags | 46.860 → 47.395 | 44.416 → 45.509 | 4 / 4 |
| Mixed styles | 126.416 → 120.064 | 124.682 → 118.591 | 13 / 14 |

On CPU 3, the named foreground took 7.2% less time on fresh
grids and 8.3% less after a clear. The mixed label, `public 中文 é `,
took about 5% less time in both cases. The six-field style took
4.6–6.2% less time. The single RGB foreground took 0.6–0.7%
longer, and several styled wide labels took 1–2.5% longer.

On CPU 4, we reversed the initial binary order and fixture group
order for another 12 pairs. All 132,000 rows matched outside the
clocks. The named foreground took 6.4% less time on fresh grids
and 7.4% less after a clear. The mixed label took 2.9% less time
in both cases. These inputs improved in all 12 pairs. Indexed
colors took 0.9–4.0% less time and RGB colors 3.7–4.3% less.
The styled Hangul label and the all-Han label took 1.1–1.8%
longer.

We replayed the [three PTY captures](../palette-ascii-reset-20261212/README.md)
using the same adapter with both engines. Each process fed at
least 8 MiB in 4,096-byte chunks to a 40 × 120 grid. Each CPU
ran two sets of 12 alternating pairs per configuration. CPU 3
started with the earlier binary and CPU 4 with the updated one.
We reversed the starting binary and capture order in the second
set. The cursor, row, style and background projections matched
for the visible grid and retained history in all 288 pairs.

The table gives median process CPU times for the feed loop across
both sets. The percentages are medians of the paired time changes
within each set. A positive change means the update took longer.

| Capture | History limit | CPU 3, earlier → updated (ms) | CPU 3, first / second | CPU 4, earlier → updated (ms) | CPU 4, first / second |
| --- | ---: | ---: | ---: | ---: | ---: |
| ripgrep | 0 | 52.543 → 52.584 | +3.4% / -3.8% | 14.448 → 14.648 | +6.0% / +0.2% |
| ripgrep | 360 | 113.383 → 113.576 | +7.9% / -0.3% | 32.530 → 32.031 | +0.1% / -0.1% |
| Git | 0 | 62.694 → 67.450 | +5.5% / +11.0% | 16.982 → 17.348 | +3.0% / +1.9% |
| Git | 360 | 137.225 → 134.768 | +1.7% / +4.3% | 36.200 → 37.747 | +0.8% / +7.7% |
| Git word diff | 0 | 50.978 → 54.492 | +12.3% / +0.4% | 14.783 → 15.074 | +1.4% / -1.4% |
| Git word diff | 360 | 96.717 → 93.646 | +9.3% / -3.2% | 25.167 → 25.531 | -2.3% / -0.2% |

The Git capture showed a positive median paired change in both
sets on each CPU. Across all 24 pairs per CPU, time rose 8.7% on
CPU 3 and 1.9% on CPU 4 without history. With 360 history rows,
the corresponding increases were 1.7% and 4.9%. The word diff
also took 9.2% longer on CPU 3 without history, with a large
difference between the two sets. With history it took 0.6% less
time on both CPUs. The ripgrep changes ranged from nearly zero
to 2.7% longer across the same 24 pairs per configuration.

The [parser test](../../../crates/jterm_engine/src/parser.rs)
compares all 65,536 byte pairs before `m` to the ordinary short
decoder and varies the next byte after `31` across all 256 values.
It checks consumed offsets, including a call with no room for
the result. The [pen test](../../../crates/jterm_engine/src/terminal/tests.rs)
compares all 100 two-digit fields alone and after each one-digit
field against ordinary dispatch.

A separate local comparison varied buffer capacity, truncation,
individual bytes and random input. Both decoders agreed on
43,791,579 decisions, including the offsets and parameters of
all 15,817,879 accepted commands. Another 20,000 generated
streams with 228,779 labels agreed with byte-at-a-time input on
replies, frames, history, clusters, links, underline colors and
wrapping.

```sh
cd crates/jterm_engine
cargo test --locked --lib hosted_sgr_two_byte_fields_
cargo test --locked --lib short_sgr_single_fields_
cargo run --locked --release --example unicode_operation_baseline -- --sgr
cargo run --locked --release --example unicode_operation_baseline -- --styled-wide
cargo run --locked --release --example unicode_operation_baseline
```
