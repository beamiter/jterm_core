# Final viewport polls, Quick Open, APNG, history search and styled labels

This round compares with [Round 22](round-22.md) at `e7adad8`.
Timing pairs ran two optimized builds on the same logical CPU of a
shared Linux x86-64 machine with Rust 1.101.0, alternating which
build ran first. Tables give median thread CPU times for each build.
Faster pairs count individual wins. The allocation counts below
come from a separate debug build.

Run each command block from the repository root to exercise the
fixtures and regression tests. The paired timings and allocation
counts used separate local harnesses.

* [Final viewport polls](#workspace-viewport-polls) needed one
  allocation instead of 5,790 for a status reply on a 24 × 80 grid.
  Constructing a reply with the frame used the same number of
  allocations and bytes.
* [Quick Open](#quick-open) took 15–17% less time for `wk` and `rs`
  in two runs of a 12-query batch on 20,000 paths. Some longer and
  multilingual queries took more time.
* [APNG decoding](#apng-overlays-on-changing-backgrounds) took 24–39% less
  time for a repeated opaque overlay on a changing background.
* [History search](#history-search) took 12–16% less time on trace
  logs with long shared prefixes. Searching one worker log after
  appends took more time.
* [Styled labels](#styled-labels) took 6–16% less time for
  `status 200` in bold red. Mixed styles varied across runs.

## Workspace viewport polls

When a provider exits, its [host](../../../src/agent_workspace/host.rs)
retains one immutable terminal frame. A poll can arrive while an
earlier frame is in flight or after the client has already accepted
the final revision. Previously both cases converted all the cells
to wire values and discarded the result.

The [viewport](../../../src/agent_workspace/terminal_viewport.rs)
now checks the [grid and stamp](../../../crates/jterm_protocol/src/engine_projection.rs)
before deciding whether it owes the client a snapshot. A pending
acknowledgement keeps the poll unfinished. If a frame is due, the
host retains a shared reference and releases the output lock before
converting cells. Attaching to a completed runtime also projects
the frame outside the lock.

A local harness extracted the earlier and updated poll logic and
used the engine and protocol libraries from the all-features debug
build. It fed `安装完成 test` to a fresh terminal and set the exit
status to 7. After one warm-up, a counting allocator recorded calls
and requested bytes while constructing one reply. These counts
exclude serialization and socket I/O. Both builds returned the
same frame contents, status, completion and write permissions.

| Grid (rows × columns) | Poll | Allocations, earlier → updated | Requested bytes, earlier → updated |
| --- | --- | ---: | ---: |
| 4 × 10 | Snapshot due | 130 → 130 | 4,070 → 4,070 |
| 4 × 10 | Waiting for an ack or already accepted | 130 → 1 | 4,070 → 78 |
| 24 × 80 | Snapshot due | 5,790 → 5,790 | 183,150 → 183,150 |
| 24 × 80 | Waiting for an ack or already accepted | 5,790 → 1 | 183,150 → 78 |
| 120 × 256 | Snapshot due | 92,286 → 92,286 | 2,921,454 → 2,921,454 |
| 120 × 256 | Waiting for an ack or already accepted | 92,286 → 1 | 2,921,454 → 78 |

```sh
cargo test --locked --lib completed_pty_accepts_in_flight_ack
cargo test --locked --manifest-path crates/jterm_protocol/Cargo.toml --all-features snapshot_stamp
cargo test --locked --test agent_workspace_host browser_terminal_invalid_requests_and_unacknowledged_input_release_only_the_view -- --exact
```

## Quick Open

For case-insensitive two-letter queries on an ASCII window, the
[scorer](../../../src/picker_query.rs) walks bytes. It folds only for
comparison. The original characters determine case penalties and
word boundaries. A skipped character can still change the next
letter's bonus. Punctuation in the query, case-sensitive matching
and non-ASCII windows keep the character iterator.

When probing the existing per-scan UTF-8 suffix cache, the picker
can locate a non-ASCII first character by its last encoded byte.
It checks the complete encoding before using the offset. An earlier
collision, such as `乀` before `一`, triggers a full character search.
The cache still compares the entire suffix and preceding character.

A local harness on CPU 4 measured [ranking](../../../src/vim9_project.rs)
on 5,475 paths from the baseline Git tree and four 20,000-file
[fixtures](../../../src/vim9_benchmarks.rs). Distinct prefixes look
like `workspace_00004/module/`. Shared prefixes start with
`workspace/module_00004/`. Both vary the number. The multilingual
fixture repeats five paths under numbered modules. The distinct
suffix fixture puts the number after the first `数`.

Each series discarded a warm-up pair. Each process warmed each query
once, then averaged three calls requesting up to 24 results. Counts
and ordered path hashes matched across all 156 cases, including
queries repeated in multiple batches. The table shows selected rows.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Distinct prefixes, 12 queries | `wk` | 1,271.0 | 1,065.7 | 24/25 |
| Distinct prefixes, 12 queries | `wK` | 1,287.3 | 1,074.1 | 25/25 |
| Distinct prefixes, 12 queries | `WK` | 1,325.3 | 1,033.2 | 25/25 |
| Distinct prefixes, 12 queries | `ww` | 1,082.9 | 933.0 | 24/25 |
| Distinct prefixes, 12 queries | `rs` | 2,067.3 | 1,717.2 | 25/25 |
| Distinct prefixes, 12 queries | `sc` | 1,407.2 | 1,252.4 | 22/25 |
| Distinct prefixes, 12 queries | `er` | 1,492.5 | 1,349.2 | 24/25 |
| Distinct prefixes, 12 queries | `数表` | 383.6 | 402.3 | 9/25 |
| Distinct prefixes, 12 queries | `worker_19999` | 670.9 | 692.4 | 5/25 |
| Distinct prefixes, 35 queries | `wk` | 1,438.6 | 1,055.7 | 19/19 |
| Distinct prefixes, 35 queries | `rs` | 2,230.5 | 1,704.7 | 19/19 |
| Distinct prefixes, 35 queries | `wa` | 1,264.6 | 1,058.3 | 15/19 |
| Distinct prefixes, 35 queries | `md` | 629.1 | 610.6 | 13/19 |
| Distinct prefixes, 35 queries | `w/` | 1,841.8 | 1,694.9 | 17/19 |
| Distinct prefixes, 35 queries | `00` | 472.1 | 475.9 | 9/19 |
| Distinct prefixes, 35 queries | `xq` | 185.1 | 192.8 | 5/19 |
| Distinct prefixes, 26 queries | `wk` | 1,288.0 | 1,096.8 | 13/13 |
| Distinct prefixes, 26 queries | `worker_19999` | 641.1 | 662.4 | 5/13 |
| Distinct prefixes, 26 queries | `worker_99999` | 638.4 | 679.6 | 4/13 |
| Distinct prefixes, 26 queries | `workspace_0000400` | 3,430.9 | 3,077.4 | 13/13 |
| Distinct prefixes, 26 queries | `runtime/wo` | 260.7 | 232.3 | 11/13 |
| Shared prefix | `wk` | 1,318.8 | 1,107.6 | 18/19 |
| Shared prefix | `rs` | 2,070.7 | 1,893.6 | 15/19 |
| Shared prefix | `ww` | 1,042.0 | 975.2 | 16/19 |
| Shared prefix | `worker_19999` | 642.9 | 647.4 | 8/19 |
| Shared prefix | `workspace/mod` | 112.2 | 119.4 | 8/19 |
| Shared prefix | `文档/数表` | 235.9 | 181.1 | 17/19 |
| Git tree | `rs` | 776.0 | 780.9 | 9/19 |
| Git tree | `md` | 303.4 | 310.0 | 9/19 |
| Git tree | `test` | 494.4 | 519.2 | 8/19 |
| Git tree | `terminal` | 296.1 | 298.4 | 11/19 |
| Git tree | `README.md` | 126.3 | 123.3 | 8/19 |
| Multilingual | `数据表` | 906.8 | 897.7 | 10/19 |
| Multilingual | `数据数据` | 617.2 | 506.1 | 17/19 |
| Multilingual | `导出数表` | 692.6 | 786.6 | 2/19 |
| Multilingual | `工作区` | 388.1 | 422.3 | 5/19 |
| Multilingual | `表.RS` | 1,274.2 | 1,478.3 | 1/19 |
| Multilingual | `数出报表` | 554.6 | 419.4 | 17/19 |
| Multilingual | `数据Z表` | 386.8 | 245.9 | 17/19 |
| Multilingual | `数户` | 627.4 | 702.1 | 3/19 |
| Distinct suffixes | `数据表` | 1,761.0 | 1,838.5 | 2/13 |
| Distinct suffixes | `数据数据` | 1,908.0 | 1,900.8 | 8/13 |
| Distinct suffixes | `导出数表` | 710.4 | 841.0 | 1/13 |
| Distinct suffixes | `工作区` | 382.7 | 415.1 | 3/13 |
| Distinct suffixes | `数户` | 898.7 | 831.1 | 11/13 |

The short batch took 16% less time for `wk` and 17% less for `rs`.
On the same paths `worker_19999` cost 3% more. In 25 additional
pairs with the starting order reversed, `wk` and `rs` took 15% and
17% less time. The longer query took 10% more. The Git tree showed
little change for `rs`.

A trial with only the two-letter change had slowed `数据表` on
repeating suffixes by 16–17%. With the UTF-8 probe the difference
was small, at 1% less time in the table and 2% less in another 25
pairs with the starting order reversed. On the same two runs
`数据数据` took 18% less time and `表.RS` took 10–16% more. Distinct
suffixes gave fewer cache hits. There, `导出数表` took about 18%
more time in the original 13 pairs and in 19 reversed pairs.

A local check compared all 16,384 two-byte ASCII queries, including
NUL and punctuation, with `SkimMatcherV2`. All 1,310,720 scores
or misses agreed under ignore-case and smart-case matching.
Another 1,777,428 comparisons covered UTF-8 collisions, short
paths, full and partial shortlists, cache reuse and fallback.
These exercised all 64 possible final bytes of two-, three-
and four-byte characters.

On generated project snapshots, 2,099,200 scores and 76,800 sorted
shortlists agreed with independent scoring and a full sort. These
included filenames differing from the displayed path and lengths
near the linear scoring threshold. Another 224,000 matches satisfied
the score bounds.

```sh
git ls-tree -rz --name-only e7adad8 | cargo run --locked --release --example project_picker -- wk rs terminal src/t
cargo test --locked --lib short_pairs_preserve
cargo test --locked --lib unicode_masks_verify
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## APNG overlays on changing backgrounds

The [compositor](../../../crates/jterm_media/src/apng.rs) can leave
an opaque foreground row where the decoder wrote it. When the same
row repeats, its result is independent of changes in the background.
The decoder skips both the background comparison and the copy back
into the foreground. A change in even one alpha byte ends the run.

Inside a pending clear, the background is transparent black.
[Round 22](round-22.md#apng-overlays-across-cleared-edges)
multiplied each translucent color channel by its alpha and divided
the result by that alpha. Floating-point rounding followed by
truncation can lower the channel by one. The new build evaluates
all those cases at compile time. One bit per alpha and channel
stores the correction in an 8 KiB read-only table. A fully
transparent foreground still produces transparent black here.

The new [fixtures](../../../crates/jterm_media/examples/apng_patch.rs)
both start with a 1,024 × 512 background that changes every row. Each
of 15 opaque overlays covers 960 × 448 pixels and restores the original
background with `Previous`. In `patch-cover` the foreground rows match.
In `patch-scroll` each row shifts by one pixel. The `clear-` fixtures
use `Background` disposal. The full-frame `opaque` and `dense` controls
each contain 64 frames of 512 × 256 pixels.

An optimized local harness on CPU 2 checked rejection one byte below
the 32 MiB retained budget and hashed all pixels and delays at the
exact budget. Each process then averaged two in-memory decodes and
releases. All hashes matched. The medians cover 11 alternating pairs.

| Fixture | Format | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| `patch-cover` | RGBA8 | 68.852 | 52.505 | 11/11 |
| `patch-scroll` | RGBA8 | 50.984 | 44.961 | 9/11 |
| `patch-opaque` | RGBA8 | 72.944 | 49.171 | 10/11 |
| `patch-varied` | RGBA8 | 190.516 | 207.569 | 8/11 |
| `patch-strips` | RGBA8 | 53.233 | 55.216 | 5/11 |
| `clear-opaque` | RGBA8 | 51.117 | 52.077 | 4/11 |
| `clear-varied` | RGBA8 | 100.246 | 91.889 | 11/11 |
| `clear-varied` | RGBA16 | 142.826 | 123.747 | 7/11 |
| `clear-pan` | RGBA8 | 90.889 | 76.127 | 8/11 |
| `clear-pan` | RGBA16 | 171.941 | 151.043 | 7/11 |
| `clear-pan` | GA16 | 155.203 | 130.256 | 8/11 |
| `clear-shift` | RGBA8 | 58.542 | 59.505 | 6/11 |
| `opaque` | RGBA8 | 60.373 | 52.788 | 9/11 |
| `dense` | RGBA8 | 58.763 | 40.300 | 3/11 |

The new `patch-cover` fixture took 24% less time in the updated
build and improved in all 11 pairs. The two-axis `clear-pan`
fixture took 12–16% less time across the three formats. The
`clear-opaque` and `clear-shift` controls took about 2% longer.

Another 15 pairs of RGBA8 runs reversed the starting order.
`patch-cover` took 39% less time (12 faster pairs), `patch-opaque`
16% less (10), `clear-varied` 20% less (13) and `clear-pan` 24% less (10).
`patch-scroll` took 12% longer after a 12% reduction in the first series.
`clear-opaque` took 3% less time in the second series.

Some medians moved in the opposite direction to most pairs. For
`dense` the median time fell 31%, yet the updated build won only
three of the first 11 pairs. The second series took 10% longer
with six faster pairs. For `patch-varied` the first median rose
9%, yet eight pairs were faster. These controls showed no
consistent benefit.

A separate local harness timed only the compositor on a 960 × 448
patch. It restored the input before starting the clock, warmed up
once and took the median of nine calls per process. Across 17 pairs
on CPU 2 after a warm-up pair, all output hashes agreed.

| Foreground and background | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | ---: | ---: | ---: |
| Opaque repeated row, changing background | 280.638 | 51.582 | 17/17 |
| Opaque changing rows, changing background | 229.031 | 202.787 | 14/17 |
| Opaque repeated row, cleared | 95.463 | 52.019 | 17/17 |
| Mixed alpha changing rows, cleared | 2,483.457 | 687.401 | 16/17 |
| Mixed alpha changing rows, changing background | 6,618.854 | 6,841.393 | 5/17 |
| Mixed alpha repeated row, repeated background | 183.708 | 184.046 | 7/17 |

An independent compositor using `image::Pixel::blend` agreed on
4,096 animations with 49,152 frames, including opaque runs broken by
one changed alpha byte. Both decoders rejected files cut in half, missing
IEND chunks and budgets one byte short. All 168 pairs of Adam7 and
sequential inputs matched. The unit tests compare all 65,536 channel
and alpha combinations over transparent black against the reference.

```sh
cd crates/jterm_media
cargo test --locked --lib apng::tests
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for mode in patch-cover patch-scroll clear-varied clear-pan clear-opaque dense
do
  target/release/examples/apng_patch encode "$mode" rgba8 "/tmp/$mode.png"
  target/release/examples/apng_patch time "/tmp/$mode.png"
done
```

## History search

When a window might contain a match, the
[reverse search](../../../crates/jterm_engine/src/history_search.rs)
now checks 32 candidate positions at once on AVX2. It compares the
first, middle and last bytes of the query. This can rule out many
similar identifiers that share both endpoints. The middle byte may
be inside a UTF-8 character. A candidate must still match the entire
query, and the newest matching position wins.

SSE2 checks 16 positions and the two endpoints. Both implementations
leave the initial partial block to the standard library. After eight
false candidates they resume the same library search at the next
older position, accounting for overlapping matches and UTF-8
boundaries. Single-byte queries and windows with fewer than 32
possible starts keep their existing library searches. No extra
memory is reserved in the archive.

The [history benchmark](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
uses 32,000 rows per input. Each series ran one warm-up pair and
18 alternating pairs on CPU 4. The table shows medians of the
thread CPU times summed within each process. Individual probes
are included in their respective totals. Rolling logs append one
row between searches. Each mixed series runs 18 queries on each
of seven inputs.

| Input and queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Long shared prefixes, both orders | 6.529 | 5.494 | 17/18 |
| Long prefix and absent trace ID, long query first | 0.383 | 0.296 | 15/18 |
| Long prefix and old row, long query first | 0.311 | 0.299 | 14/18 |
| Distinct trace IDs, both orders | 5.787 | 4.964 | 18/18 |
| First search for `request failed` | 1.965 | 1.506 | 17/18 |
| First long query after a short miss | 1.482 | 1.349 | 14/18 |
| Old row `row=0000033`, long query first | 0.297 | 0.179 | 18/18 |
| Old row `row=0000033`, short query first | 0.321 | 0.211 | 16/18 |
| Rolling logs, fixed fields | 1.918 | 1.645 | 13/18 |
| Old row only, fixed fields | 0.282 | 0.186 | 18/18 |
| Rolling logs, moving fields | 3.358 | 2.800 | 14/18 |
| Old row only, moving fields | 0.342 | 0.235 | 15/18 |
| Static, all seven | 17.408 | 17.013 | 11/18 |
| Static, short lines | 0.892 | 0.901 | 8/18 |
| Static, worker log | 1.681 | 1.652 | 9/18 |
| Static, clusters | 5.145 | 5.053 | 11/18 |
| Static, random ASCII | 2.852 | 2.636 | 14/18 |
| Static, repeated messages | 1.142 | 1.067 | 13/18 |
| Static, CJK | 3.683 | 3.559 | 9/18 |
| Static, wrapped lines | 1.777 | 1.704 | 13/18 |
| Appends, all seven | 22.213 | 21.806 | 13/18 |
| Appends, short lines | 1.343 | 1.363 | 8/18 |
| Appends, worker log | 2.159 | 2.278 | 4/18 |
| Appends, clusters | 5.767 | 5.851 | 9/18 |
| Appends, random ASCII | 3.510 | 2.975 | 13/18 |
| Appends, repeated messages | 1.632 | 1.506 | 16/18 |
| Appends, CJK | 4.160 | 4.000 | 14/18 |
| Appends, wrapped lines | 3.492 | 3.216 | 16/18 |

Shared prefixes and distinct trace IDs took 16% and 14% less time,
respectively. On rolling logs, searching for an old row took 31–34%
less time. The seven mixed inputs together took about 2% less time.
Short lines cost 1–1.5% more, and the worker log with appends cost
5.5% more. The latest matching row among moving fields took 2.76 →
2.84 µs.

We repeated all six series with the initial order of both the builds
and the series reversed. Across another 18 pairs the time reductions
were 12% for shared prefixes, 14% for distinct IDs, 12% for rolling
logs with fixed fields and 10% with moving fields. The static and
append totals fell 4% and 3%, respectively. The worker log with
appends still took 1.8% more time. Times for short lines fell by
less than 1% in that run.

A separate local harness measured the matcher alone on 500 windows
of 64 trace log rows each. Each process took the median of 15 passes.
In 19 alternating pairs, `row=0000033` took 664 → 279 µs and
`request failed` took 647 → 252 µs. Both were faster in all 19 pairs.
Adding ` INFO response=200` to the row query reduced the gain to
703 → 655 µs (17 of 19 pairs faster).

The matcher agreed with `str::rfind` on 204,800 generated cases with
queries of 1–128 bytes and 16,128 additional cases with many false
candidates. The same checks passed under QEMU Nehalem with AVX2
disabled. In the six history series, all 358 records agreed outside
the timing columns on the host and in the shorter QEMU smoke runs.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in log-prefix log rolling-log shifted-log stable append
do
  cargo run --locked --release --example history_operation_baseline -- "--$series-series"
done
```

## Styled labels

[Round 22](round-22.md#styled-labels) reduced the cost of writing
styled CJK labels. A bold red ASCII label, however, took about 5%
longer. This round focuses on the short SGR sequence before the
text. The [parser](../../../crates/jterm_engine/src/parser.rs) reads
a digit, a semicolon and two more digits together when an `m`
immediately follows. In `ESC[1;31m`, for example, these fields select
bold text and a red foreground.

The [Hosted terminal](../../../crates/jterm_engine/src/semantics.rs)
can apply bold, dim or italic followed by one of the 16 named
foreground colors directly. Other SGR paths still process
underlines and extended colors, including incomplete color groups.
The changes leave row template matching and the handling of split
input intact.

The [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
fills a 40 × 120 terminal with up to 4 KiB of visible text. Styled
labels repeat with a bold red prefix and a reset after each label.
Each process measured 100 fresh feeds and 100 feeds after clearing
the screen and resetting the cursor. The table shows medians of
those per-process medians across 14 alternating pairs on CPU 3.
All 203,000 rows agreed outside the timing columns.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 14, fresh / cleared |
| --- | ---: | ---: | ---: |
| `安装完成` | 46.310 → 42.721 | 45.889 → 42.484 | 14 / 13 |
| `状态 200` | 66.197 → 62.043 | 65.129 → 61.572 | 12 / 12 |
| `タスク ready` | 46.996 → 44.574 | 46.562 → 44.005 | 13 / 13 |
| `🙂 running` | 53.538 → 50.653 | 53.127 → 50.187 | 14 / 14 |
| `완료 32ms` | 55.526 → 52.649 | 55.538 → 52.052 | 12 / 12 |
| `界 ready.` | 56.211 → 52.248 | 55.402 → 51.893 | 14 / 14 |
| Label with a keycap | 255.707 → 256.587 | 251.308 → 251.482 | 9 / 8 |
| `status 200` | 55.014 → 51.647 | 54.955 → 51.548 | 13 / 13 |
| Unstyled build labels | 32.242 → 31.501 | 31.020 → 30.320 | 11 / 10 |
| Chinese with spaces | 26.697 → 26.512 | 25.433 → 25.140 | 9 / 9 |
| Chinese with punctuation | 19.248 → 19.160 | 18.533 → 18.297 | 9 / 10 |
| Korean with spaces | 32.184 → 31.749 | 31.745 → 31.073 | 12 / 12 |
| Japanese | 19.541 → 19.631 | 18.328 → 18.527 | 6 / 6 |
| Unstyled single Han and ASCII | 22.697 → 22.420 | 22.459 → 22.173 | 12 / 11 |
| Precomposed accents | 28.415 → 28.420 | 27.435 → 27.739 | 6 / 6 |
| ASCII code | 4.376 → 4.399 | 4.370 → 4.409 | 5 / 5 |
| Mixed styles | 129.489 → 132.135 | 126.040 → 130.709 | 3 / 2 |

The ASCII label `status 200` took about 6% less time in both cases,
with 13 faster pairs out of 14. The label `安装完成` took 7–8% less
time. The keycap example changed by less than 0.4%. Mixed styles
took 2–4% more time, and precomposed accents took 1.1% more after
a clear.

A second run on CPU 4 used the same binaries and reversed the
starting order. All 174,000 non-timing rows matched across 12 pairs.
The ASCII label took 15–16% less time and `安装完成` took 9–10% less.
Mixed styles took 3.1–3.2% less time and accents took 0.5–0.8% less.
These two controls changed direction between runs, so the results
support a speedup only for the short styled labels.

Ten more pairs compared this build directly against Round 21 at
`9cb2cda`. The ASCII label took 4.6–5.2% less time and `安装完成` took
21% less. Mixed styles took 10–11% more time, and precomposed accents
took 1.8–2.7% more. All 145,000 non-timing records agreed.

A local test of the short SGR parser alone measured 31 pairs on
CPU 3 after one warm-up pair. Each result was the median of 101
samples of 4,000 calls, with execution order alternating. The two-field
forms `1;31m`, `2;93m`, `3;37m` and `1;99m` took 11.32 → 9.10 ns
per call. Probing for that shape added overhead elsewhere. Single
fields took 10.04 → 10.42 ns, a mix of RGB and indexed colors took
14.76 → 15.67 ns, and other multi-field controls took 13.46 → 14.31 ns.

A [regression test](../../../crates/jterm_engine/src/terminal/tests.rs)
compares all 1,000 decimal spellings against ordinary dispatch,
including leading zeroes and incomplete color groups. A separate
check compared 3,858,000 parser results with the previous build,
varying input length, output capacity and one byte at a time.
All 74,000 accepted results and every rejection matched. Another
18,000 generated streams containing 207,213 labels agreed with
byte-at-a-time input on replies, frames, history, links, clusters
and wrapping.

```sh
cd crates/jterm_engine
cargo test --locked --lib short_sgr_
for mode in styled-wide wide-ascii cjk marks
do
  cargo run --locked --release --example unicode_operation_baseline -- "--$mode"
done
cargo run --locked --release --example unicode_operation_baseline
```
