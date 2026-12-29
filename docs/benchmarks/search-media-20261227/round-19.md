# Quick Open prefixes, PNG samples, log indexing and wide characters

The baseline is [Round 18](round-18.md) at `df1276a`. The measurements
used Rust 1.101.0 on a shared Linux x86-64 host. Each pair ran the same
fixture on one logical CPU, alternating the order of the two optimized
builds. Compare median thread CPU time within a row. These measurements
exclude rendering.

## Quick Open

[Quick Open](../../../src/picker_query.rs) now scores the first 2n + 6
Unicode scalars when a match starting in the first column might beat
the shortlist. For example, `worke` is a subsequence of `workspace`, but
skipping `spac` costs the starting bonus. A later word such as `worker`
can still earn the full word-head score.

For an indexed pattern of n scalars, any match ending beyond this
window has exhausted the starting bonus. The bound takes the larger
of the best score inside the window and the word-head score. A quick
subsequence test skips scoring impossible prefixes. One borrowed
prefix per query lets adjacent paths with the same window reuse the
bound. The picker still checks the full path of every survivor and
ranks by filename category, score, path length and lexical order.

A local optimized harness compared the library's scoring and ranking
code on 5,470 tracked paths and three [20,000-file snapshots](../../../src/vim9_benchmarks.rs).
The shared case uses `workspace/module_00004/…`. Moving the number to
`workspace_00004/module/…` gives each file a distinct prefix for
`worke` and `worker`. The multilingual paths start with `工作区/模块_`.

After a warm-up pair, 31 pairs ran on logical CPU 4. Each process warmed
each query and averaged three calls returning up to 24 paths. Result
counts and hashes of the ordered paths agreed for all 76 cases.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Git tree | `src/t` | 831.5 | 784.0 | 18/31 |
| Git tree | `bench` | 191.0 | 202.1 | 15/31 |
| Git tree | `文档` | 132.8 | 131.5 | 17/31 |
| Shared | `worke` | 2,579.1 | 282.3 | 31/31 |
| Shared | `worker` | 718.2 | 291.9 | 30/31 |
| Shared | `WoRkEr` | 3,121.4 | 3,144.8 | 15/31 |
| Shared | `workspace` | 386.5 | 384.0 | 14/31 |
| Shared | `src/cmd` | 748.3 | 787.5 | 12/31 |
| Distinct | `worke` | 2,652.0 | 1,521.1 | 31/31 |
| Distinct | `worker` | 765.8 | 764.3 | 19/31 |
| Distinct | `workspace/mod` | 3,247.8 | 3,344.2 | 18/31 |
| Multilingual | `工作区模块数表` | 2,162.6 | 2,046.0 | 21/31 |
| Multilingual | `数据表` | 1,795.7 | 1,804.2 | 16/31 |
| Multilingual | `数据Z表` | 871.6 | 1,011.2 | 5/31 |

The prefix bound recovered the previous round's loss on `worke`. A
preliminary version that scored every new window roughly doubled the
cost of `worker` on distinct prefixes. Retaining the subsequence check
brought that case back to baseline. Controls varied, including a 16%
increase for `数据Z表`, a miss that never fills the shortlist.

Local comparisons against fresh Skim matchers covered 224,000 matches
near the gap boundary. Three other runs checked 1,153,024 scores and
51,456 shortlists against full sorting, including long paths, differing
display names and filenames, UTF-8 boundaries and changed suffixes.
The shared-prefix run checked 1,234,475 bounds at several cutoffs.

The example reports wall time. The ignored tests report thread CPU time.

```sh
git ls-tree -rz --name-only df1276a | cargo run --release --locked --example project_picker -- src/t bench 文档
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## PNG and APNG samples

The [row decoder](../../../crates/jterm_media/src/apng.rs) rounds
16-bit samples to the nearest byte by adding 128 and dividing by 257.
Saturating the addition at 65,535 keeps this operation in 16-bit lanes.
Every sum from 65,535 through 65,663 has the same integer quotient, 255.
The unit test checks all 65,536 inputs against the wider formula.

The static PNGs use balanced compression and row bytes
`(17 * i + 43) mod 256`. The largest image repeats the same row. For
the two smaller sizes the row rotates left one more pixel every 12 rows.
Only the 1920 × 1080 image uses adaptive filtering. The `dense` APNG
contains 64 full 512 × 256 frames and retains 32 MiB.

A local harness called `decode` on in-memory data and checked exact
retention, rejection one byte below budget and hashes of the decoded
pixels and frame delays. Each process then averaged two more decodes
including release, or twelve for 1023 × 747. The table covers 11 pairs
on logical CPU 2.

| Input | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| 4096 × 2048 RGBA16 | 49.035 | 37.364 | 11/11 |
| 4096 × 2048 RGB16 | 46.238 | 35.786 | 10/11 |
| 4096 × 2048 grayscale16 | 22.171 | 18.903 | 10/11 |
| 1920 × 1080 RGB16 | 9.570 | 7.568 | 11/11 |
| 1920 × 1080 grayscale + alpha16 | 6.932 | 5.748 | 10/11 |
| 1023 × 747 RGBA16 | 3.349 | 2.077 | 10/11 |
| Dense APNG RGBA16 | 47.377 | 34.566 | 10/11 |
| Dense APNG grayscale + alpha16 | 31.768 | 26.069 | 10/11 |
| 4096 × 2048 RGBA8 | 22.774 | 21.156 | 8/11 |
| 1920 × 1080 RGB8 | 5.660 | 6.304 | 5/11 |
| Dense APNG RGBA8 | 21.629 | 22.033 | 3/11 |

Eight-bit inputs bypass the conversion. In a second run of 17 pairs
the RGB8 median moved from 4.880 to 4.598 ms, while the RGBA8 animation
rose from 22.936 to 25.100 ms (8/17 faster). RGB16 at 1920 × 1080 fell
from 10.272 to 8.523 ms (13/17 faster).

A separate test passed all channel values through the ordinary and
Kitty PNG entry points for grayscale, grayscale with alpha, RGB and
RGBA. Another 168 pairs of Adam7 and ordinary animations agreed on
pixels and delays. The checks also covered truncated inputs.

```sh
cd crates/jterm_media
cargo test --locked --lib narrow_rounds_every_16_bit_sample
cargo build --locked --release --example apng_patch
for format in rgba8 rgba16; do
  target/release/examples/apng_patch encode dense "$format" "/tmp/dense-$format.png"
  target/release/examples/apng_patch measure "/tmp/dense-$format.png"
done
```

## Log indexing

On AVX2 machines the [field scanner](../../../crates/jterm_engine/src/history_search/window_hints/byte_set_avx2.rs)
can now hash a seven-byte field once for all 64 rows if the bytes
are identical. For changing fields, a temporary 32-bit mask per row
identifies the actual positions of `=` and `:`. The masks use 256 bytes
of stack space. The persistent index stays the same size. A word at a
row edge can still cross a soft wrap.

The [log example](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
keeps 32,000 timestamped rows and runs twelve queries. The rolling case
appends one line and evicts one between queries. A new variant adds a
21-byte field with a colon that cycles through twelve positions. Row
width stays constant.

In an early implementation, twelve different colon positions across a
window could disable the field index despite each row having only a
few separators in that block. This raised the rolling total by 46% over twelve pairs.
For these windows the final version abandons the field index only when
a single 32-byte row block has more than eight separators.

The table uses the complete engine on logical CPU 4 after one warm-up
pair. Fixed and moving refer to separator positions. Each timing is the
median of per-run sums for the indicated queries. All non-timing fields
agreed with the baseline. The last two rows combine seven corpora,
including wrapped text, CJK, combining marks and random printable bytes.

| Queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Fixed, rolling first miss | 1.704 | 1.371 | 20/24 |
| Fixed, rolling nine later misses | 0.325 | 0.336 | 11/24 |
| Fixed, rolling `status=202` | 0.0299 | 0.0304 | 8/24 |
| Fixed, rolling two hits | 0.297 | 0.307 | 9/24 |
| Fixed, rolling total | 2.360 | 2.035 | 19/24 |
| Fixed, static first miss | 1.862 | 1.416 | 19/24 |
| Fixed, static total | 2.770 | 2.303 | 20/24 |
| Moving, rolling first miss | 2.175 | 1.836 | 18/24 |
| Moving, rolling nine later misses | 0.364 | 0.351 | 14/24 |
| Moving, rolling `status=202` | 0.0330 | 0.0318 | 22/24 |
| Moving, rolling two hits | 0.306 | 0.314 | 9/24 |
| Moving, rolling total | 2.837 | 2.484 | 17/24 |
| Moving, static first miss | 2.223 | 1.826 | 22/24 |
| Moving, static total | 3.203 | 2.813 | 21/24 |
| Long shared prefixes | 6.781 | 6.542 | 8/12 |
| Distinct trace IDs | 8.656 | 8.219 | 7/12 |
| Seven static corpora | 26.277 | 27.096 | 3/12 |
| Seven corpora during appends | 30.846 | 33.176 | 2/12 |

The biggest savings came from the first miss. The nine later misses
on fixed fields cost 3.2% more, but the 12-query rolling total fell
13.7%. With a moving colon the rolling total fell 12.4%. A first run
during concurrent builds on logical CPU 3 also reduced both rolling
totals, by 35.6% and 15.1% over 18 pairs. Its baseline times were four
to five times higher.

The seven-corpus totals rose 3.1% on a static archive and 7.6% during
appends. In 16 more pairs they rose 1.6% and 12.3%, with the updated
build faster in 7 and 8 pairs respectively. After the other builds and
tests finished, a final 20 pairs showed 25.528 → 26.300 ms (+3.0%) and
31.152 → 32.261 ms (+3.6%), with 7 faster pairs in each case. The gains
on timestamped logs did not extend to these mixed workloads.

The AVX2 tests compare widths 32 through 255 with a scalar reference,
including soft wraps, moving separators and changes confined to the
last row. In a separate randomized run, 15,940 of 16,384 windows
matched the scalar bit set exactly and 444 conservatively allowed every
probe. No field was incorrectly ruled out. With AVX and AVX2 disabled
on QEMU's Nehalem model, all six example series produced the same
358 non-timing records as the baseline in smoke mode.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in rolling-log-series shifted-log-series log-prefix-series log-series stable-series append-series; do
  cargo run --locked --release --example history_operation_baseline -- "--$series"
done
```

## Wide characters

The [Hosted writer](../../../crates/jterm_engine/src/terminal.rs)
can now group up to 16 single wide characters interleaved with
printable ASCII. A line such as `年 2026 月 12 日 31` needs fewer grid
updates. The writer stops before the right margin and leaves a possible
keycap base for the next read. A style change ends the group.

The [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
repeats each sample up to 4 KiB of visible UTF-8 on a 40 × 120 terminal.
Each process took the median of 100 feeds on a fresh terminal and
another 100 after clearing and resetting the cursor. It also checked
exact text copies and frame reuse. The table shows medians across
12 pairs on logical CPU 4. The last column counts wins out of twelve
for each feed. All non-timing fields agreed.

| Input | Cold, earlier → updated (µs) | Warm, earlier → updated (µs) | Faster pairs, cold / warm |
| --- | ---: | ---: | ---: |
| Single Han character and ASCII | 16.764 → 12.970 | 16.698 → 12.882 | 12 / 12 |
| Single emoji and ASCII | 15.958 → 13.158 | 15.850 → 13.140 | 12 / 12 |
| Mixed date and status labels | 23.109 → 18.305 | 22.872 → 18.066 | 12 / 12 |
| Style changes between labels | 42.034 → 42.190 | 42.202 → 42.423 | 6 / 4 |
| Build labels | 18.564 → 19.025 | 18.054 → 18.471 | 0 / 0 |
| Text with keycaps | 78.045 → 78.686 | 77.523 → 78.248 | 1 / 1 |
| Chinese with spaces | 16.053 → 16.514 | 15.371 → 15.778 | 0 / 0 |
| Chinese with punctuation | 10.354 → 10.394 | 10.028 → 10.125 | 2 / 1 |
| Japanese | 10.605 → 10.716 | 9.987 → 10.144 | 1 / 0 |
| Korean with spaces | 19.722 → 19.973 | 19.542 → 19.775 | 0 / 0 |
| Spaced accents | 29.264 → 29.010 | 28.677 → 28.866 | 8 / 4 |
| Precomposed accents | 14.926 → 15.288 | 14.374 → 14.673 | 0 / 0 |
| ASCII code | 2.870 → 2.837 | 2.902 → 2.826 | 10 / 11 |
| Mixed styles | 63.863 → 64.546 | 62.508 → 63.320 | 0 / 0 |

The three samples with repeated single wide characters and ASCII
took 17–23% less time. With style changes separating the groups, the
difference was under 1%. The build labels, Chinese with spaces and
precomposed accents cost 2–3% more. An earlier run on logical CPU 2
during other builds also favored the three grouped samples in every
pair, with absolute times around twice as high.

The regression tests compare ordinary dispatch with grouped writes
at every split of a mixed input, including splits inside UTF-8, links,
protected cells, underlines, combining marks and keycaps. A separate
randomized check covered 600 mixed runs with variable chunk sizes
and overwrites.

```sh
cd crates/jterm_engine
cargo test --locked --lib wide_ascii_groups
cargo run --locked --release --example unicode_operation_baseline -- --wide-ascii
cargo run --locked --release --example unicode_operation_baseline -- --cjk
cargo run --locked --release --example unicode_operation_baseline -- --marks
cargo run --locked --release --example unicode_operation_baseline
```
