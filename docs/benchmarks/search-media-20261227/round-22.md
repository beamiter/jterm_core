# Workspace queues, numbered paths, overlays, log search and styled labels

The baseline is [Round 21](round-21.md) at `9cb2cda`. Each pair ran
two optimized builds on one logical CPU in alternating order. The
tables show median thread CPU times on a shared Linux x86-64 machine
with Rust 1.101.0. Faster pairs count how often the new build took
less time. These measurements exclude rendering.

* [Workspace control messages](#workspace-control-queue) shrank from
  288 to 88 bytes, saving 25 KiB per queue on this build.
* [Quick Open](#quick-open) took 49% less time for `worker_19999` and
  70% less for `worker_19999.rs` on 20,000 paths with distinct prefixes.
* [APNG decoding](#apng-overlays-across-cleared-edges) took 74% less
  time when an RGBA8 overlay moved by one column after a clear.
* [History search](#history-search) took 20% less time across both
  query orders on logs with distinct trace IDs. Most of the saving
  came from quickly ruling out `IO`.
* [Styled labels](#styled-labels) took 17% less time for `安装完成`
  and 11–12% less for `状态 200`. Mixed styles took about 5% more time.

## Workspace control queue

A new [host](../../../src/agent_workspace/host.rs) connection can reuse
the previous client name and runtime epoch. Queued commands now share
a reference to their original connection. The host checks this identity
against the current owner before input, resize or viewport operations.
A delayed detach can release only the original socket. The
[viewport](../../../src/agent_workspace/terminal_viewport.rs)
moves text and paste buffers directly into the queue. Only polls and
acknowledgements need a copy for a possible reply after process exit.

A project attachment now allocates its admission record separately.
Other operations need no such allocation. On this x86-64 build with
all features enabled, `std::mem::size_of::<Control>()` fell from 288
to 88 bytes. Across 128 slots that saves 25 KiB of message storage
per runtime. This calculation excludes channel metadata and any
separately allocated payloads.

```sh
cargo test --locked --lib agent_workspace::host::runtime_screen_tests
cargo test --locked --lib agent_workspace::terminal_viewport::tests
cargo test --locked --test agent_workspace_host browser_terminal_invalid_requests_and_unacknowledged_input_release_only_the_view -- --exact
```

## Quick Open

A path such as `src/runtime/worker_19998.rs` contains the first eight
bytes of `worker_19999`. Previously the [picker](../../../src/picker_query.rs)
could start computing a score at that point, even though the last
digit rules out the match. Indexed ASCII queries have at most 16
bytes. The picker now checks that all of them appear in order before
entering the scoring matrix. It stops when the path runs out. The
original path length still determines whether the picker uses the
matrix or linear scorer.

A local harness on CPU 4 measured [ranking](../../../src/vim9_project.rs)
on 5,474 paths from the baseline Git tree and four
[synthetic snapshots](../../../src/vim9_benchmarks.rs) of 20,000 files
each. Shared prefixes start with `workspace/module_00004/` and distinct
prefixes with `workspace_00004/module/`, varying the number in each.
The multilingual fixture repeats five paths below numbered modules.
The distinct suffix fixture moves the number after the first `数`.

Each series started with one warm-up pair. Each process warmed each
query once, then averaged three calls requesting up to 24 files.
Result counts and ordered path hashes matched across all 122 cases,
including queries repeated in a shorter batch.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Distinct prefixes | `worker_19999` | 1,210.6 | 620.1 | 24/25 |
| Distinct prefixes | `worker_99999` | 1,570.2 | 625.9 | 25/25 |
| Distinct prefixes | `worker_19999.rs` | 2,084.3 | 615.9 | 25/25 |
| Distinct prefixes | `worker_008` | 800.7 | 625.7 | 24/25 |
| Distinct prefixes | `workeR_0199` | 781.5 | 609.6 | 23/25 |
| Distinct prefixes | `workspace_1234` | 1,563.0 | 722.7 | 25/25 |
| Distinct prefixes | `workspace_00004/` | 3,307.8 | 437.1 | 25/25 |
| Distinct prefixes | `workspace_0000x` | 451.6 | 448.7 | 15/25 |
| Distinct prefixes | `workspace_0000400` | 3,095.7 | 3,280.8 | 6/25 |
| Distinct prefixes | `module/worker_` | 2,361.7 | 2,450.5 | 10/25 |
| Distinct prefixes | `runtime/worker_` | 225.0 | 239.3 | 7/25 |
| Distinct prefixes | `runtime/wo` | 223.8 | 240.4 | 3/25 |
| Distinct prefixes | `worker_0` | 926.3 | 934.6 | 11/25 |
| Distinct prefixes | `wk` | 1,262.9 | 1,277.9 | 10/25 |
| Distinct prefixes, shorter batch | `worker_19999` | 1,194.7 | 670.8 | 15/15 |
| Distinct prefixes, shorter batch | `wk` | 1,246.3 | 1,385.6 | 0/15 |
| Shared prefix | `worker_19999` | 1,198.2 | 619.5 | 25/25 |
| Shared prefix | `wk` | 1,291.8 | 1,274.1 | 14/25 |
| Shared prefix | `worker` | 262.6 | 250.4 | 16/25 |
| Shared prefix | `workspace/mod` | 112.0 | 121.7 | 12/25 |
| Shared prefix | `no-hit` | 457.4 | 495.2 | 3/25 |
| Git tree | `terminal` | 286.5 | 289.3 | 8/25 |
| Git tree | `Cargo.toml` | 267.9 | 267.2 | 9/25 |
| Git tree | `README.md` | 123.0 | 122.1 | 13/25 |
| Git tree | `src/t` | 736.9 | 730.0 | 14/25 |
| Multilingual | `数据表` | 883.1 | 915.5 | 10/25 |
| Multilingual | `工作区模块数表` | 1,898.6 | 1,916.4 | 11/25 |
| Distinct suffixes | `数据表` | 1,710.8 | 1,726.0 | 5/15 |
| Distinct suffixes | `rs` | 865.1 | 922.3 | 3/15 |

The distinct-prefix query `worker_19999` took 49% less time and
`workspace_00004/` took 87% less. The shared-prefix series also
improved by 48% for `worker_19999`. On the other hand,
`runtime/wo` took 7% more time and the 17-byte control
`workspace_0000400` took 6% more. A two-byte query such as `wk`
uses a separate scorer. It cost 1% more in the longer series and
11% more in the shorter one on the same paths. The multilingual
query `数据表` took 4% more time, dropping to 1% more on distinct
suffixes.

Three checks compared 1,353,728 scores against `SkimMatcherV2`
and 56,832 shortlists against a full sort. They included mixed
case, non-ASCII paths, filenames that differed from the end of the
relative path, and long paths near the linear scoring threshold.
Another 224,000 matches checked score bounds. All comparisons agreed.

```sh
git ls-tree -rz --name-only 9cb2cda | cargo run --locked --release --example project_picker -- bench terminal src/t
cargo test --locked --lib indexed_ascii_suffixes
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## APNG overlays across cleared edges

Moving an `Over` patch by one pixel after a `Background` disposal
used to prevent row reuse across the whole patch. The
[decoder](../../../crates/jterm_media/src/apng.rs) now splits the
patch into its intersection with the clear and up to four surrounding
strips. It can blend repeated rows once in each region, even if a
narrow edge changes every row. This applies to patches at least 64
pixels wide and two rows high.

The strips still need the retained frame. Inside the intersection,
the background is transparent black. The decoder can omit its terms
from the blend formula. It still multiplies and divides translucent
channels by the foreground alpha in the original order. Rounding
through `f32` can lower a channel by one after truncation.

The [fixtures](../../../crates/jterm_media/examples/apng_patch.rs)
use 15 overlays of 960 × 448 pixels on a 1,024 × 512 canvas.
`clear-shift` moves one column between frames with repeated rows.
The new `clear-pan` moves on both axes and changes every row.
`clear-varied` changes every row at a fixed position.
The `patch-` controls use `Previous`. The `dense` control uses
64 full frames of 512 × 256 pixels.

A local release harness on CPU 2 checked rejection at one byte below
the 32 MiB retained budget, then decoded at the exact budget and
hashed pixels and delays. After dropping the warm-up result, each
process averaged two in-memory decode and release cycles timed with
`CLOCK_THREAD_CPUTIME_ID`. The table shows medians from nine pairs.
All hashes agreed.

| Fixture | Channels | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| `clear-shift` | RGBA8 | 190.582 | 48.678 | 9/9 |
| `clear-shift` | RGBA16 | 217.573 | 61.604 | 9/9 |
| `clear-pan` | RGBA8 | 227.206 | 129.067 | 9/9 |
| `clear-pan` | RGBA16 | 242.566 | 144.033 | 9/9 |
| `clear-pan` | GA16 | 236.155 | 133.124 | 9/9 |
| `clear-varied` | RGBA8 | 218.228 | 137.227 | 8/9 |
| `clear-varied` | RGBA16 | 250.610 | 137.346 | 9/9 |
| `clear-strips` | RGBA8 | 72.755 | 59.081 | 8/9 |
| `clear-opaque` | RGBA8 | 44.725 | 47.430 | 2/9 |
| `patch-varied` | RGBA8 | 235.106 | 227.580 | 4/9 |
| `patch-strips` | RGBA8 | 77.713 | 74.505 | 7/9 |
| `dense` | RGBA8 | 56.597 | 57.920 | 4/9 |

The one-column shift took 74% less time in RGBA8 and 72% less
in RGBA16. The two-axis pan took 41–44% less across the three
formats. In 11 more RGBA8 pairs with the initial order reversed,
`clear-shift` improved in all 11 pairs and `clear-pan` in nine.
`clear-opaque` took 6% longer in the table and 2% longer in the
second run (six pairs faster). `dense` took 2% and 7% longer,
with only four pairs faster in each run.
With six decodes per process in 19 further pairs, their medians rose
10% and 3% respectively, despite 12 and 11 faster pairs.

A local reference compositor using `image::Pixel::blend` agreed on
all pixels and delays in 4,096 animations with 49,152 frames. Cases
included single-pixel clears, full-frame overlays, disjoint patches
and repeated `Previous` disposals. Both builds rejected files cut in
half, files without IEND and budgets one byte short. A separate check
compared 168 pairs of Adam7 and sequential inputs. A regression
test covers all 65,536 channel and alpha pairs over transparent black.

```sh
cd crates/jterm_media
cargo test --locked --lib cleared_background
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for mode in clear-shift clear-pan clear-varied clear-opaque
do
  target/release/examples/apng_patch encode "$mode" rgba8 "/tmp/$mode.png"
  target/release/examples/apng_patch time "/tmp/$mode.png"
done
```

## History search

Searching for `IO` in a log tagged `INFO` illustrates a limit of the
byte filter. Both letters occur in the tag, but never side by side.
On x86-64 with AVX2, the [field scan](../../../crates/jterm_engine/src/history_search/window_hints/byte_set_avx2.rs)
now checks for adjacent uppercase letters while comparing columns
across all 64 rows of a uniform window.

The bitwise OR and AND of a column agree exactly when all its bytes
match. Uppercase ASCII letters have bit 6 set and bit 5 clear. The
scan treats a column as a possible uppercase letter if some byte has
bit 6 set and some byte has bit 5 clear. These bytes may come from
different rows. If either column of a possible pair varies, or the
last column could be uppercase, the scan drops the entire pair
filter. Field checks remain available.

The [index](../../../crates/jterm_engine/src/history_search/window_hints.rs)
stores fixed pairs in 128 spare bits of a sampled ASCII window.
The dense letter-run index from [Round 21](round-21.md#history-search)
retains priority for those bits. A query tests its first uppercase
pair. Missing bits can exclude an interior match. Collisions still
require a scan, and a match may still cross a window boundary.
Refinement clears the pair mask and preserves the complete field set.

The AVX2 path also packs each group of 64 one-byte flags into a
64-bit word using two comparisons and two lane masks. CPUs without
AVX2 retain scalar packing. Neither change increases the 104 KiB
limit for the 512 history entries. A separate CPU 4 test packed 500
arrays of 1,024 flags in 29.710 → 10.549 µs. These are medians
across 31 alternating pairs averaging 41 passes each. Every pair
favored the update.

The [history example](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
uses 32,000 rows per input. Each series had a warm-up pair and 18
alternating pairs on CPU 4. We summed thread CPU times within each
process before taking medians. The distinct trace ID series runs
18 queries twice, starting with a long or a short miss. The `IO`
rows are part of those totals. Each mixed series runs 18 queries
on each of seven inputs.

| Input and queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Distinct trace IDs, both orders | 7.738 | 6.169 | 16/18 |
| Only `IO`, long query first | 0.744 | 0.031 | 18/18 |
| Only `IO`, short query first | 0.791 | 0.039 | 18/18 |
| First long query on fresh history | 2.145 | 2.083 | 9/18 |
| First long query after a short query | 1.614 | 1.574 | 12/18 |
| Long shared prefixes | 6.988 | 8.420 | 7/18 |
| Rolling logs, fixed fields | 2.021 | 2.329 | 10/18 |
| Rolling logs, moving fields | 2.402 | 2.472 | 9/18 |
| Static, all seven | 18.834 | 18.473 | 12/18 |
| Static, random ASCII | 2.981 | 2.979 | 9/18 |
| Static, repeated messages | 1.240 | 1.235 | 13/18 |
| Static, CJK | 3.784 | 3.677 | 11/18 |
| Appends, all seven | 23.498 | 23.447 | 10/18 |
| Appends, random ASCII | 3.730 | 3.384 | 13/18 |
| Appends, repeated messages | 1.658 | 1.687 | 11/18 |
| Appends, CJK | 4.206 | 4.169 | 11/18 |

The two `IO` misses explain most of the 20% reduction for distinct
trace IDs. Shared prefixes and rolling logs with fixed or moving
fields took 20.5%, 15.2% and 2.9% longer. Another 18 pairs on the
same CPU took 4.2%, 4.0% and 1.4% less time for those series, so no
consistent change emerged. Before the styled row template fix, CPU 4
also showed a 20% reduction for distinct IDs, but random ASCII with
appends took 4% longer. On CPU 3 that build cut distinct ID times
by 23%. Random ASCII rose 19% on static history and 9% with appends.

A local check covered 31,920 adjacent positions at row widths of
32–255 bytes. With changes on the last row and pairs at every
physical join there were 77,952 checks. No actual pair was excluded.
Further tests retained 4,114,432 known substrings in 448 windows.
Packing matched an independent bit-by-bit loop for 1,024 single-bit
arrays and 4,096 pseudorandom arrays, both natively and under QEMU.
All 358 records agreed outside the timing fields in each native run
and in the QEMU Nehalem smoke runs with AVX2 disabled.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in log log-prefix rolling-log shifted-log stable append
do
  cargo run --locked --release --example history_operation_baseline -- "--$series-series"
done
```

## Styled labels

In [Round 21](round-21.md#styled-labels), `安装完成` took 11–12% more
time. Without an ASCII suffix, the terminal had to scan the wide
prefix and then decode it again on the ordinary path.

The [Hosted terminal](../../../crates/jterm_engine/src/terminal.rs)
now decodes three-byte characters as it validates them. Four-byte
characters use the standard UTF-8 decoder. Without an ASCII suffix,
a label needs 2–16 eligible glyphs for the fixed-width writer.
A label with a printable ASCII suffix still needs only one
wide character. Both paths require a complete SGR reset in the same
input span, at most 128 bytes of text and space before the right margin.
When learning a row template the terminal still processes the SGR
and text separately to preserve the mapping from Han bytes to cells.

The [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
repeats each label in bold red followed by a reset, filling up to 4 KiB
of visible text on a 40 × 120 terminal. Each process measured 100
fresh feeds and 100 feeds after a clear and cursor reset. The table
shows medians of those per-process medians across 12 pairs on CPU 4.
All 174,000 rows agreed outside the timing columns.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 12, fresh / cleared |
| --- | ---: | ---: | ---: |
| `安装完成` | 30.642 → 25.470 | 30.625 → 25.383 | 12 / 12 |
| `状态 200` | 40.962 → 36.104 | 40.827 → 36.361 | 12 / 12 |
| `タスク ready` | 29.423 → 25.687 | 29.002 → 25.543 | 12 / 12 |
| `🙂 running` | 31.150 → 30.123 | 31.062 → 30.072 | 12 / 12 |
| `완료 32ms` | 35.344 → 31.402 | 35.249 → 31.545 | 12 / 12 |
| `界 ready.` | 35.132 → 31.515 | 35.126 → 31.449 | 12 / 12 |
| Label with a keycap | 126.866 → 130.548 | 124.938 → 128.200 | 0 / 0 |
| `status 200` | 32.044 → 33.771 | 31.919 → 33.475 | 0 / 0 |
| Unstyled build labels | 16.880 → 16.963 | 16.285 → 16.363 | 1 / 1 |
| Chinese with spaces | 14.514 → 14.350 | 13.883 → 13.720 | 12 / 12 |
| Chinese with punctuation | 10.434 → 10.299 | 10.098 → 10.001 | 10 / 9 |
| Korean with spaces | 17.334 → 17.118 | 17.137 → 16.983 | 12 / 12 |
| Japanese | 10.716 → 10.640 | 10.107 → 10.061 | 12 / 9 |
| Unstyled single Han and ASCII | 12.968 → 13.164 | 12.854 → 13.049 | 1 / 1 |
| Precomposed accents | 15.075 → 15.845 | 14.517 → 15.356 | 0 / 0 |
| ASCII code | 2.858 → 2.802 | 2.863 → 2.783 | 12 / 11 |
| Mixed styles | 63.410 → 66.260 | 61.966 → 65.130 | 0 / 0 |

`安装完成` took about 17% less time and `状态 200` took 11–12% less.
Kana, Hangul and emoticon labels improved in all 12 pairs. Unstyled
Chinese with spaces took about 1.2% less time. The keycap label took
about 3% more. Styled ASCII, precomposed accents and mixed styles
took 4.5–5.8% more time and were slower in every pair.

Eight additional pairs on CPU 4 compared this build directly against
Round 20 at `abe58c5`. The labels `安装完成` and `状态 200` took about 7%
and 55% less time respectively. Unstyled Chinese with spaces still
took 1.7–1.8% more. All 116,000 rows agreed outside the clocks.

Across 17,563,648 three- and four-byte combinations starting with
eligible lead bytes, the new decoder agreed with standard UTF-8
validation and fixed-width classification on all 104,460 accepted
sequences and every rejection. A separate local check compared 12,000
generated streams and 11,520 single-byte substitutions with byte-at-a-time
input. These included 9,439 malformed UTF-8 labels.

```sh
cd crates/jterm_engine
cargo test --locked --lib styled_wide
for mode in styled-wide wide-ascii cjk marks
do
  cargo run --locked --release --example unicode_operation_baseline -- "--$mode"
done
cargo run --locked --release --example unicode_operation_baseline
```
