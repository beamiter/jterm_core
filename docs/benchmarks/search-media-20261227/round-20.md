# History search, CJK words, GIF disposal and Quick Open

[Round 19](round-19.md) at `088fb7e` is the baseline. Both builds used
Rust 1.101.0 on a shared Linux x86-64 host. Each pair ran the same
input on one logical CPU. The optimized builds took turns running
first. The tables compare median thread CPU time. Faster pairs count
how often the updated build took less time. These measurements exclude
UI rendering.

## Quick Open

When many directories contain the same few filenames, paths can have
identical text from the first possible match onward. For example,
`工作区/模块_00000/数据导出/数据报表.rs` and
`工作区/模块_00005/数据导出/数据报表.rs` have the same suffix for
`数据表`. The [picker](../../../src/picker_query.rs) now remembers
up to 16 borrowed suffixes per search, including misses. Each key
also includes the previous character because `/` and `x` can give
different word-boundary bonuses. A hit requires an exact comparison.
The filename bonus, length and lexical tie breakers use the original
file.

The cache applies to indexed patterns of 3–16 characters with at
least one non-ASCII character. The first possible match must start
after column one. The suffix must fit in 128 bytes and the original
path must be shorter than 2,048 bytes. The picker stops probing after
32 consecutive candidates without reuse. Matches at column one and
suffixes longer than the limit count toward this total.

A local optimized harness compared 5,471 Git paths and the
[20,000-file fixtures](../../../src/vim9_benchmarks.rs) on CPU 4.
The multilingual fixture repeats five paths below numbered modules.
The control moves the number after the first `数`, making those suffixes
unique. Two other fixtures vary the position of the module number in
`workspace/module_00004/` and `workspace_00004/module/`.

After a warm-up pair, each process warmed each query and averaged three
calls returning up to 24 files. Counts and hashes of ordered results
agreed in all 96 cases. The table includes both hits and misses.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Git tree | `bench` | 186.4 | 189.2 | 15/31 |
| Git tree | `readme` | 336.8 | 342.6 | 8/31 |
| Git tree | `src/t` | 723.3 | 729.9 | 13/31 |
| Shared prefix | `commands` | 393.9 | 408.0 | 10/31 |
| Shared prefix | `worker` | 268.2 | 259.9 | 19/31 |
| Shared prefix | `worke` | 257.9 | 259.0 | 15/31 |
| Shared prefix | `workspace` | 347.0 | 419.7 | 3/31 |
| Shared prefix | `文档/数表` | 389.0 | 232.7 | 29/31 |
| Multilingual | `数据表` | 1,610.6 | 991.8 | 29/31 |
| Multilingual | `数表r` | 1,246.5 | 924.1 | 28/31 |
| Multilingual | `数据数据` | 1,630.1 | 733.4 | 29/31 |
| Multilingual | `工作区` | 616.7 | 702.2 | 2/31 |
| Multilingual | `数出报表` | 1,246.7 | 542.9 | 30/31 |
| Multilingual | `数据Z表` | 931.6 | 374.9 | 31/31 |
| Multilingual | `工作层数表` | 959.4 | 940.1 | 19/31 |
| Multilingual | `数据工` | 1,018.9 | 396.7 | 30/31 |
| Multilingual | `模块_` | 622.6 | 696.4 | 8/31 |
| Distinct prefixes | `worke` | 1,389.9 | 1,514.1 | 4/19 |
| Distinct prefixes | `workspace` | 398.3 | 346.9 | 17/19 |
| Distinct prefixes | `文档/数表` | 382.5 | 245.1 | 19/19 |
| Distinct suffixes | `数据表` | 1,791.7 | 1,842.3 | 8/19 |
| Distinct suffixes | `数据数据` | 2,069.2 | 2,005.9 | 8/19 |
| Distinct suffixes | `数出报表` | 1,483.5 | 1,516.0 | 8/19 |
| Distinct suffixes | `数据Z表` | 1,115.3 | 1,062.9 | 11/19 |
| Distinct suffixes | `工作层数表` | 982.6 | 880.3 | 15/19 |
| Distinct suffixes | `数据工` | 1,180.3 | 1,137.2 | 13/19 |

Repeated suffixes reduced the time for `数据表` by 38% and for the
miss `数据Z表` by 60%. On distinct suffixes the corresponding changes
were +3% and −5%. Paths starting with the first query character
cannot share a suffix score. Counting these cases toward the probe
limit brought `工作层数表` back near baseline. Other queries still
regressed. The shared-prefix `workspace` query took 21% more time,
while the distinct-prefix version took 13% less. ASCII queries
bypass the suffix table.

Three independent local runs compared 1,153,024 scores against
`SkimMatcherV2` and 51,456 shortlists against sorting the full result.
All agreed. The [regression tests](../../../src/picker_query.rs)
exercise different boundary characters, mixed case, similar Unicode
scalars, misses, cache eviction and the fallback for long paths.

```sh
git ls-tree -rz --name-only 088fb7e | cargo run --locked --release --example project_picker -- src/t bench readme
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## History search

A window with a busy four-byte filter can be hard to rule out, even
for a missing query like `timeout waiting for response`. On x86-64 with
AVX2, the [window index](../../../crates/jterm_engine/src/history_search/window_hints.rs)
now records five consecutive lowercase or five consecutive uppercase
ASCII letters at every alignment. It uses the spare 128 bits of the
byte set in a uniform 64-row window known to contain only ASCII.
The query tests its first qualifying run. An absent bit excludes an
interior match. A collision leaves the candidate for further checks.
Matches across window boundaries still require the overlap checks.

The extra pass requires at least half of the sampled filter bits to be
set and more than 64 distinct bytes. Without the second condition,
indexing repeated log fields made the long-prefix series about 29%
slower in an exploratory run. The final version skipped the pass on
all 500 windows of each of two log samples, with 30 and 34 distinct
bytes. It ran on all 500 windows of a 96-byte alphabet sample.

The [history example](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
keeps 32,000 rows and starts a fresh cursor per query. Each mixed
series runs 18 queries on each of seven inputs. The random ASCII
sample appends 88 pseudorandom printable characters to each row ID.
The append series adds bursts of 1–65 lines between queries, outside
the timer. One warm-up pair preceded each series on CPU 4. Times
are medians of sums per process, so subtotals need not add up.

| Input and queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Static, all seven | 25.433 | 19.856 | 16/18 |
| Static, random ASCII first query | 2.279 | 2.639 | 2/18 |
| Static, random ASCII next 17 | 7.466 | 2.078 | 18/18 |
| Static, other six inputs | 15.393 | 14.998 | 11/18 |
| Appends, all seven | 32.707 | 27.817 | 15/18 |
| Appends, random ASCII first query | 2.450 | 2.627 | 3/18 |
| Appends, random ASCII next 17 | 8.805 | 3.075 | 18/18 |
| Appends, other six inputs | 21.282 | 21.025 | 8/18 |
| Appends, worker logs alone | 2.327 | 2.562 | 8/18 |
| Long shared prefixes | 6.755 | 6.743 | 11/18 |
| Distinct trace IDs | 7.897 | 7.858 | 9/18 |
| Rolling logs, fixed fields | 1.985 | 1.977 | 7/12 |
| Rolling logs, moving fields | 2.353 | 2.461 | 6/12 |

Most of the improvement came from repeated searches of random ASCII.
The first query on that input cost an extra 0.18–0.36 ms. The six
other inputs together showed little change. All non-timing columns
agreed, including 358 rows across the six smoke runs under QEMU
Nehalem without AVX2.

The vector and scalar masks agreed on 4,128 start and length
combinations. A separate local check varied every byte at 96 positions
in both uppercase and lowercase text. The committed regression checks
all 7,669 twelve-byte substrings in a seeded window across six visits,
including upgrades from single-byte queries.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in stable append log-prefix log rolling-log shifted-log
do
  cargo run --locked --release --example history_operation_baseline -- "--$series-series"
done
```

## GIF background disposal

The [GIF compositor](../../../crates/jterm_media/src/gif_animation.rs)
now skips a large rectangle when copying a dense canvas after
`Background` disposal. It first clips the rectangle to the canvas.
The visible part must cover at least half the width and a quarter of
the height. GIF and APNG share the routine that leaves the skipped
rows or parts of rows zeroed.

Each performance fixture contains 16 frames and retains 32 MiB of RGBA.
The wide fixtures use 4,096 × 128 pixels. On `wide-inset` the cleared
region covers 4,064 × 120 pixels. On `wide-clipped` only the first
column survives. The other fixtures use 1,024 × 512 pixels.

A local release harness on CPU 2 rejected a budget one byte short,
decoded once at the exact budget, checked the hash of the pixels
and delays, and recorded Linux `VmHWM`. Each fresh process then
averaged two in-memory decodes including deallocation, timed with
`CLOCK_THREAD_CPUTIME_ID`. The table gives medians across
11 processes per build. Peak RSS includes the budget probe and warm-up
and excludes the two timed decodes. The retained-byte accounting did
not change.

| Fixture | Earlier (ms) | Updated (ms) | Peak RSS through warm-up, earlier → updated (KiB) | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| `wide-inset` | 51.084 | 21.690 | 34,600 → 21,408 | 10/11 |
| `wide-clipped` | 49.383 | 20.507 | 34,568 → 13,392 | 11/11 |
| `wide-half-width` | 35.434 | 27.345 | 34,552 → 27,864 | 11/11 |
| `quarter` | 43.373 | 37.090 | 34,576 → 27,716 | 9/11 |
| `strip` | 40.588 | 41.582 | 34,572 → 34,560 | 3/11 |
| `sprite` | 2.620 | 2.904 | 4,704 → 4,720 | 4/11 |
| `restore` | 13.959 | 14.411 | 7,740 → 7,744 | 5/11 |

Longer runs confirmed the `wide-inset` result in all 23 pairs
(57.111 → 22.520 ms, six decodes per process). The `strip` and
`sprite` results changed direction with four and 32 decodes per
process, respectively. `restore` took 16.219 → 16.987 ms in the
longer run, with 10 of 23 pairs faster. The APNG patch and dense
controls had matching frame hashes with no consistent timing change.

A local reference compositor checked 4,096 generated GIFs containing
32,844 frames. These files were 1–34 pixels wide, 1–21 pixels high
and 5–11 frames long. Interlacing, transparency, clipping and consecutive
restores were included. Pixels and delays agreed at the exact decoded
budget for each file. The decoder rejected files cut in half and
budgets one byte short.

The [example](../../../crates/jterm_media/examples/gif_disposal.rs)
uses the Linux scheduler counter for thread CPU time. The counter
can update less often than the clock used for the table. Use `measure`
for the original pixel-only hash and `time` to include frame delays.

```sh
cd crates/jterm_media
cargo build --locked --release --example gif_disposal
for mode in wide-inset wide-clipped wide-half-width quarter strip sprite restore
do
  target/release/examples/gif_disposal encode "$mode" "/tmp/$mode.gif"
  target/release/examples/gif_disposal time "/tmp/$mode.gif"
done
```

## CJK words with ASCII

The [Hosted terminal](../../../crates/jterm_engine/src/terminal.rs)
can now write several CJK words and their trailing ASCII in one
operation, as in `构建 ok 所用时间 33ms 退出码 success`. It reuses a
43-character buffer for up to 16 groups, keeping UTF-8 byte counts
separate from column counts. The batch ends before the right margin
and leaves a possible keycap base for the next read.

The [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
feeds up to 4 KiB of visible UTF-8 into a 40 × 120 terminal. Each
process took the medians of 100 fresh feeds and 100 feeds after a
clear and cursor reset. The table compares medians across 12 pairs
on CPU 4. All 132,000 rows agreed outside the timing columns.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 12, fresh / cleared |
| --- | ---: | ---: | ---: |
| Build labels | 19.143 → 16.848 | 18.533 → 16.288 | 12 / 12 |
| Text with keycaps | 78.938 → 76.040 | 78.339 → 75.492 | 12 / 12 |
| Chinese with spaces | 16.513 → 14.351 | 15.779 → 13.782 | 12 / 12 |
| Chinese with punctuation | 10.385 → 10.278 | 10.118 → 10.022 | 12 / 11 |
| Korean with spaces | 19.915 → 17.067 | 19.740 → 16.941 | 12 / 12 |
| Japanese | 10.676 → 10.557 | 10.123 → 10.011 | 9 / 10 |
| Single Han character and ASCII | 12.981 → 12.954 | 12.896 → 12.821 | 7 / 10 |
| Single emoji and ASCII | 13.215 → 12.976 | 13.135 → 12.874 | 12 / 12 |
| Style changes between labels | 42.261 → 43.116 | 42.504 → 43.147 | 0 / 0 |
| Sparse accents | 14.360 → 14.425 | 13.960 → 14.060 | 5 / 3 |
| Precomposed accents | 15.325 → 15.348 | 14.698 → 14.777 | 5 / 1 |
| ASCII code | 2.851 → 2.864 | 2.845 → 2.854 | 5 / 4 |
| Mixed styles | 65.017 → 63.552 | 63.459 → 61.966 | 11 / 11 |

Chinese and Korean with spaces, mixed build labels and text with
keycaps improved in every pair. Style changes between single wide
characters prevent grouping. That sample was slower in all 12 pairs.
Median CPU time rose by 2.0% on fresh feeds and 1.5% after a clear.
The ASCII and precomposed accent controls moved by less than 1%.

Regression tests compare ordinary character dispatch with batching at
every input split, including UTF-8 fragments, combining marks, keycaps,
hyperlinks, protected cells and underlines. Capacity tests cover both
the group and character limits. A separate differential run checked
2,000 mixed inputs.

```sh
cd crates/jterm_engine
cargo test --locked --lib cjk_ascii
cargo run --locked --release --example unicode_operation_baseline -- --wide-ascii
cargo run --locked --release --example unicode_operation_baseline -- --cjk
cargo run --locked --release --example unicode_operation_baseline -- --marks
cargo run --locked --release --example unicode_operation_baseline
```
