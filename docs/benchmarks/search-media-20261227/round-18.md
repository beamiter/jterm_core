# Quick Open, APNG overlays, mixed-width input and log fields

The baseline is [Round 17](round-17.md) at `c85cbca`. The measurements
used Rust 1.101.0 on a shared Linux x86-64 host. Each pair ran on the
same logical CPU, alternating which version went first. The baseline
used the same fixtures as the candidate. Compare median thread CPU time
within a row. These measurements exclude rendering.

## Quick Open

A match starting in the first column gets eight extra points in Skim.
[Quick Open](../../../src/picker_query.rs) can now rule out this advantage
when a path starts like the query but the rest of the match is too far
away. For example, the letters of `worker` can match the beginning of
`workspace/module_00004/src/runtime/worker_4.rs` only by skipping many
characters. A later word starting with `worker` still gets its full
score. The picker retains the filename bonus and both path tie breakers.

For a query of n Unicode scalars, there are at most n − 1 gaps. A gap
of d scalars costs at least d − 1 points relative to a consecutive match.
Skipping n + 7 scalars uses up the entire starting bonus. The picker
therefore checks just the first 2n + 6 scalars when the extra points
could affect ranking. This check applies to indexed patterns of 3–16
scalars within the matrix limit.

For those patterns containing non-ASCII text, once a shortlist is full
the picker can also omit a preliminary forward scan on a suffix of at
most 128 bytes. The indexed scorer still verifies every matched scalar.
Early results and longer paths keep the probe to reject misses cheaply.

A local optimized harness used the same scoring and ranking code as
the library. It searched 5,469 Git paths and two [20,000-file
snapshots](../../../src/vim9_benchmarks.rs). After warming each query,
each process averaged three calls with a 24-result limit. The table
shows selected medians over 31 pairs on logical CPU 4 after one warm-up
pair. Result counts and order hashes agreed for all 63 queries.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Git tree | `src/t` | 830.8 | 760.6 | 21/31 |
| Git tree | `文档` | 128.3 | 150.6 | 6/31 |
| Git tree | `no-hit` | 409.4 | 414.5 | 15/31 |
| Large | `worker` | 3,131.1 | 724.3 | 31/31 |
| Large | `worke` | 2,421.0 | 2,628.5 | 5/31 |
| Large | `workspace` | 398.4 | 380.5 | 19/31 |
| Large | `src/cmd` | 763.5 | 741.3 | 13/31 |
| Large | `文档/数表` | 493.2 | 407.0 | 27/31 |
| Multilingual | `工作区模块数表` | 3,472.0 | 2,068.0 | 31/31 |
| Multilingual | `数据表` | 2,169.9 | 1,762.1 | 29/31 |
| Multilingual | `数表r` | 1,693.5 | 1,350.8 | 29/31 |
| Multilingual | `表.RS` | 1,684.4 | 1,395.6 | 25/31 |
| Multilingual | `数据` | 204.0 | 218.5 | 12/31 |
| Multilingual | `工作层数表` | 951.6 | 946.9 | 16/31 |

The shorter `worke` still fits early in `workspace`, so the probe
costs time without eliminating candidates. Its median rose by 8.6%.
The two-character controls do not use the new checks, and their
timings also varied. A separate comparison against fresh Skim matchers
checked 224,000 matches around the gap boundary, including 111,889
where the lower ceiling applied. Another run verified 589,824 scores
and 36,864 full sorts using nine result limits. A further 1,280 mixed
snapshots with near-misses, long prefixes and Unicode checked 286,720
scores with a full shortlist and 7,680 comparisons against full sorting.

The repository example reports wall time. The ignored benchmarks
exercise the generated snapshots in the complete library.

```sh
git ls-tree -rz --name-only c85cbca | cargo run --release --locked --example project_picker -- src/t 文档 no-hit
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## APNG overlays

The [decoder](../../../crates/jterm_media/src/apng.rs) now writes large
`Over` patches into their destination rectangle and blends against the
retained background. It can skip copying old pixels inside that rectangle.
When adjacent foreground and background rows both match within the
rectangle, one blend serves the entire run. The surrounding pixels may
differ. Patches narrower than 64 pixels, single rows and patches after
a pending clear keep the earlier path.

Each `patch-` clip starts with a full 1024 × 512 image and adds fifteen
960 × 448 patches at (32, 32) with `Previous` disposal. All clips retain
32 MiB. A local harness compared pixel and frame delay hashes, then
averaged two in-memory decodes per process including frame release.
The table gives medians across nine pairs of processes.

| RGBA8 clip | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| 2044 × 2044 repeated rows (`over`) | 102.316 | 38.618 | 9/9 |
| Eight-row bands (`patch-strips`) | 208.565 | 45.249 | 9/9 |
| Changing rows (`patch-varied`) | 117.111 | 95.925 | 9/9 |
| Changing background (`patch-backdrop`) | 120.333 | 116.989 | 5/9 |
| Opaque (`patch-opaque`) | 38.979 | 29.209 | 8/9 |
| Full canvas (`dense`) | 27.701 | 27.749 | 5/9 |
| Replacement (`source`) | 35.786 | 30.440 | 4/9 |
| Small overlay (`sprite`) | 7.444 | 8.393 | 4/9 |

The largest gains came from large repeated rows. A second run with
13 pairs gave 10.499 → 10.508 ms for `sprite`, 65.615 → 67.782 ms for
`dense`, 57.319 → 57.802 ms for `source` and 277.354 → 258.042 ms for
`patch-varied`. Host load varied between runs.

An independent compositor checked 49,152 frames and delays across 4,096
generated RGBA8 and RGBA16 animations. Both decoders rejected truncated
data and a byte budget one byte below the required amount. Another 168
pairs of Adam7 and ordinary encodings produced identical pixels and
delays. The example below reports the pixel hash and peak RSS.

```sh
cd crates/jterm_media
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for clip in over patch-strips patch-varied patch-backdrop patch-opaque dense source sprite; do
  target/release/examples/apng_patch encode "$clip" rgba8 "/tmp/$clip.png"
  target/release/examples/apng_patch measure "/tmp/$clip.png"
done
```

## Log fields

A four-byte sample can miss the final digit that distinguishes
`status=202` from `status=200`. On x86-64 with AVX2, the
[history index](../../../crates/jterm_engine/src/history_search/window_hints.rs)
now uses 30 spare bytes in the row width table to check fields in
uniform windows of at least 4,096 bytes. The index still fits in
104 KiB for 512 windows.

The [scanner](../../../crates/jterm_engine/src/history_search/window_hints/byte_set_avx2.rs)
uses three bytes on each side of `=` or `:`. The key selects one of
15 buckets, and the value selects a bit in that bucket. A missing bit
can rule out a literal inside the window. Possible hits, including
collisions, still require a normal scan. Matches spanning windows
retain the existing boundary checks. Windows without separators skip
the scan. If a full 32-byte block contains more than eight separators,
the scanner discards the partial result. Other CPUs retain the
existing search path.

The [log example](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
keeps 32,000 timestamped rows. Between queries the rolling case appends
a line and evicts one. The static archive stays unchanged. Each row
shows the median of the indicated per-run sums from 24 pairs on
logical CPU 4 after a warm-up pair. These runs isolate the search
change. All fields except the two clocks agreed between builds.

| Queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Rolling, first miss | 1.351 | 1.952 | 0/24 |
| Rolling, nine later misses | 2.456 | 0.362 | 23/24 |
| Rolling, `status=202` alone | 0.679 | 0.032 | 24/24 |
| Rolling, two hits | 0.903 | 0.329 | 23/24 |
| Rolling, all 12 searches | 4.851 | 2.751 | 23/24 |
| Static, first miss | 1.425 | 2.174 | 0/24 |
| Static, nine later misses | 2.909 | 0.280 | 24/24 |
| Static, two hits | 0.478 | 0.617 | 5/24 |
| Static, all 12 searches | 4.920 | 3.104 | 24/24 |
| Long shared prefixes, both query orders | 8.131 | 8.134 | 12/24 |
| Distinct trace IDs, both query orders | 11.754 | 8.914 | 22/24 |

Building the extra index cost 0.601–0.749 ms on the first search
(44–53%). Two hits in the static archive also cost 0.139 ms more.
The benefit depends on later queries ruling out windows. Across the
12 searches the medians fell 43.3% during appends and 36.9% on the
static archive.

A repeat with the complete engine and 18 pairs showed similar results.
The 12 searches went from 4.713 to 2.756 ms while appending (16/18 faster)
and from 4.706 to 3.082 ms on a static archive (18/18). The first
rolling search went from 1.305 to 1.960 ms, the nine later misses from
2.392 to 0.354 ms, and the two hits from 0.970 to 0.351 ms. Static
hits rose from 0.487 to 0.592 ms.

Two runs totaling 24 pairs across seven other corpora gave a 0.7%
decrease for `--stable-series` and an 11.0% increase for
`--append-series`. The latter included a 24.2% increase on random
printable characters. Times varied substantially during concurrent
builds. With the complete engine in 12 more pairs, the stable series
went from 28.089 to 28.648 ms (2/12 faster) and the append series
from 36.404 to 35.378 ms (7/12 faster). The random printable case
during appends went from 12.476 to 12.351 ms (5/12 faster). These
controls do not show a general speedup.

On the AVX2 host, a scalar reference checked every starting alignment
and all lengths from 0 to 128 bytes. A separate run under QEMU's
Nehalem model verified the fallback with AVX and AVX2 unavailable.
The `history_search::` filter reported 48 passes including the AVX2
test that returns early on this CPU.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in rolling-log-series log-prefix-series log-series stable-series append-series; do
  cargo run --locked --release --example history_operation_baseline -- "--$series"
done
```

## Mixed-width input

The [Hosted writer](../../../crates/jterm_engine/src/terminal.rs)
can now write two or more wide CJK characters and the following
printable ASCII in one grid update. This covers terminal labels such
as `构建完成 ok`. It leaves a possible keycap base for the next read.
The combined write requires room before the right margin and skips
cases requiring command observation, inserted cells, a different
character set or partial horizontal margins.

The [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
repeats each sample up to 4 KiB of visible UTF-8 on a 40 × 120 terminal.
Each process took the median of 100 feeds on a fresh terminal and
another 100 after clearing and resetting the cursor. Each pair also
checked exact copy output and frame reuse.

The table shows medians across 12 pairs using the combined engine on
logical CPU 4. All non-timing fields agreed. The last column counts
how often the updated build was faster, out of 12 for each feed.

| Input | Cold, earlier → updated (µs) | Warm, earlier → updated (µs) | Faster pairs, cold / warm |
| --- | ---: | ---: | ---: |
| Build labels | 22.674 → 19.001 | 22.015 → 18.538 | 12 / 12 |
| Text with keycaps | 92.129 → 78.794 | 91.623 → 78.484 | 12 / 12 |
| Single Han character and ASCII | 16.352 → 17.575 | 16.145 → 17.567 | 0 / 0 |
| Single emoji and ASCII | 15.666 → 16.213 | 15.489 → 16.256 | 0 / 0 |
| Spaced accents | 28.535 → 28.742 | 28.339 → 28.528 | 3 / 3 |
| Decomposed accents in prose | 32.306 → 32.388 | 31.682 → 31.673 | 4 / 6 |
| Precomposed accents in prose | 15.578 → 16.021 | 15.060 → 15.524 | 0 / 0 |
| Chinese with spaces | 19.885 → 16.311 | 19.255 → 15.610 | 12 / 12 |
| Chinese with punctuation | 10.595 → 10.768 | 10.280 → 10.487 | 1 / 1 |
| Japanese | 10.946 → 11.110 | 10.320 → 10.565 | 1 / 1 |
| Korean with spaces | 23.698 → 20.245 | 23.419 → 20.080 | 12 / 12 |
| ASCII code | 2.901 → 2.859 | 2.915 → 2.890 | 10 / 8 |
| Mixed styles | 70.464 → 65.762 | 69.355 → 64.448 | 12 / 12 |

Chinese with spaces used 18–19% less CPU time, and the mixed style
sample used 6.7–7.1% less. The single Han character and emoji controls
cost 7.5–8.8% and 3.5–5.0% more respectively. In an earlier 12-pair
run with the text change alone, those two controls rose 1.8–2.2%.
The size of the difference depends on the build.

```sh
cd crates/jterm_engine
cargo test --locked --lib cjk_ascii
cargo run --locked --release --example unicode_operation_baseline -- --wide-ascii
cargo run --locked --release --example unicode_operation_baseline -- --cjk
cargo run --locked --release --example unicode_operation_baseline -- --marks
cargo run --locked --release --example unicode_operation_baseline
```
