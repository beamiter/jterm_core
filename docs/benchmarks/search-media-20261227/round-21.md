# Quick Open filenames, animation overlays and terminal performance

The baseline is [Round 20](round-20.md) at `abe58c5`. These tests
used Rust 1.101.0 on a shared Linux x86-64 machine. Each comparison
ran two optimized builds on the same logical CPU, alternating the
execution order. The tables show median thread CPU times. Faster
pairs count how often the updated build took less time. The timings
exclude rendering.

* [Quick Open](#quick-open-filenames) took 28% less time for
  `workspace` on paths with a shared prefix. The distinct-prefix
  `worker_19999` query took 6.5% more.
* [APNG decoding](#apng-overlays-after-a-clear) took 65% less time
  for RGBA8 overlays with repeated rows on a cleared rectangle.
  Moving the rectangle by one pixel removed the advantage.
* [History search](#history-search) took 14% less time across seven
  static inputs and 12% less with appends. Results for distinct
  trace IDs varied considerably between runs.
* [Styled labels](#styled-labels) took about 49% less time for
  `状态 200` and 11–12% more for `安装完成`.

## Quick Open filenames

[Quick Open](../../../src/vim9_project.rs) ranks exact filename matches
ahead of filename subsequences, then considers path scores, lengths
and lexical order. A file can match the path even when it earns no
filename bonus. For example, `workspace` matches every file below
`workspace/` but very few of the filenames.

The picker now prepares the filename check once per query. In an
ASCII search, every matched byte must leave room for the remaining
query. If the name has 12 bytes and the query has nine, the first
letter has only four possible positions. Skipped bytes reduce the
allowance for later letters.

For a query containing non-ASCII text, the picker first looks for its
last non-ASCII byte within the feasible range. ASCII case folding
preserves the number of bytes. A missing byte rules out the match
without having to decode the name. A byte hit still requires a
valid UTF-8 name and a complete character subsequence check. For
example, `é` and `©` share their last byte.

A local optimized harness measured the ranking code on CPU 4. The Git
tree contained 5,472 paths. The [synthetic snapshots](../../../src/vim9_benchmarks.rs)
each contained 20,000. Shared prefixes start with `workspace/module_`
and distinct prefixes with `workspace_00004/module/` or another module
number. The multilingual fixture repeats five paths below numbered
modules. The distinct suffix fixture moves the number after the first
`数`. Each series started with a warm-up pair. Each process warmed each
query, then averaged three calls returning at most 24 files. Result
counts and hashes of the ordered paths agreed in all 96 cases.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Git tree | `src` | 416.5 | 430.7 | 10/31 |
| Git tree | `bench` | 187.5 | 173.7 | 27/31 |
| Git tree | `terminal` | 312.7 | 293.1 | 25/31 |
| Git tree | `src/t` | 734.6 | 739.9 | 16/31 |
| Shared prefix | `commands` | 397.7 | 299.9 | 31/31 |
| Shared prefix | `module` | 366.6 | 278.6 | 28/31 |
| Shared prefix | `runtime` | 456.7 | 373.4 | 30/31 |
| Shared prefix | `worker` | 251.6 | 256.6 | 13/31 |
| Shared prefix | `workspace` | 409.1 | 293.7 | 29/31 |
| Shared prefix | `文档/数表` | 231.9 | 239.6 | 11/31 |
| Multilingual | `数据表` | 957.8 | 873.4 | 28/31 |
| Multilingual | `数据数据` | 691.7 | 585.6 | 27/31 |
| Multilingual | `工作区` | 669.6 | 371.7 | 31/31 |
| Multilingual | `工作区模块数表` | 1,831.2 | 1,910.0 | 8/31 |
| Multilingual | `数据Z表` | 375.2 | 365.8 | 17/31 |
| Multilingual | `模块_` | 684.3 | 313.1 | 31/31 |
| Multilingual | `模块_002` | 747.3 | 431.6 | 30/31 |
| Multilingual | `工作区/模块` | 106.2 | 114.4 | 14/31 |
| Distinct prefixes | `worker_19999` | 1,193.1 | 1,270.3 | 7/19 |
| Distinct prefixes | `workspace` | 342.5 | 302.4 | 15/19 |
| Distinct suffixes | `数据表` | 1,868.8 | 1,701.5 | 15/19 |
| Distinct suffixes | `数据Z表` | 1,020.0 | 978.2 | 15/19 |
| Distinct suffixes | `数据工` | 1,053.2 | 1,098.8 | 2/19 |

On shared prefixes, `workspace` took 28% less time. On the multilingual
fixture, `工作区` and `模块_` took 44% and 54% less. Other paths showed
smaller changes in both directions. For example, the distinct-prefix
`worker_19999` query cost 6.5% more, and `工作区/模块` cost about 8%
more on the multilingual fixture.

A separate local check compared 403,200 filenames against independent
classification using `SkimMatcherV2` for valid names. This included
46,200 invalid names, 33,506 exact matches, 185,610 subsequences and
137,884 other misses. Three further runs checked 1,153,024 scores
and 51,456 shortlists against a full sort. All comparisons agreed.

```sh
git ls-tree -rz --name-only abe58c5 | cargo run --locked --release --example project_picker -- bench terminal src/t
cargo test --locked --lib filename_bonus
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## APNG overlays after a clear

After a `Background` disposal, an `Over` patch can cover pixels that
the previous frame cleared. The [decoder](../../../crates/jterm_media/src/apng.rs)
now checks whether the entire patch lies in that rectangle. If so, the
backdrop is transparent black throughout the patch. For patches at
least 64 pixels wide and two rows high, the decoder blends each group
of identical rows once. It ignores the old pixels still present in
the retained frame. A patch crossing an edge by even one
pixel takes the ordinary per-pixel path.

The new [fixtures](../../../crates/jterm_media/examples/apng_patch.rs)
start with a 1,024 × 512 image, then apply 15 overlays measuring
960 × 448 pixels. Each clears its rectangle after display. The
`clear-strips` input changes rows every eight lines. `clear-varied`
changes every line. `clear-opaque` uses full alpha. `clear-shift`
alternates between two positions a column apart.

A local release harness on CPU 2 checked rejection at one byte below
the 32 MiB decoded budget, then decoded at the exact budget and hashed
RGBA pixels and delays. After dropping this warm-up result, it timed
two decode-and-release cycles from memory with `CLOCK_THREAD_CPUTIME_ID`.
Each process reported the mean of those two times. The table shows
medians of seven processes per build. All hashes matched.

| Fixture | Channels | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| `clear-strips` | RGBA8 | 223.992 | 77.800 | 7/7 |
| `clear-strips` | RGBA16 | 229.570 | 89.242 | 7/7 |
| `clear-opaque` | RGBA8 | 81.632 | 51.723 | 7/7 |
| `clear-shift` | RGBA8 | 213.782 | 216.393 | 3/7 |
| `clear-varied` | RGBA8 | 226.296 | 222.735 | 4/7 |
| `clear-varied` | RGBA16 | 242.923 | 251.139 | 2/7 |
| `patch-strips` | RGBA8 | 83.453 | 83.984 | 2/7 |
| `dense` | RGBA8 | 66.628 | 69.811 | 2/7 |

A second run reversed the initial order. Host load changed the
absolute times considerably. All nine pairs favored `clear-strips`
in RGBA8 (84.520 → 27.392 ms) and RGBA16 (152.859 → 59.544 ms).
The shifted rectangle remained slightly slower (83.548 → 85.585 ms).
Results for varying rows changed direction between runs. An additional
11-pair control on the shifted patch gave 133.234 → 120.250 ms,
with only 5 of 11 pairs faster. Neither control showed a consistent
improvement. All 11 pairs still favored RGBA8 `clear-strips`
(226.801 → 77.983 ms).

A local reference compositor using `image::Pixel::blend` checked 2,048
animations with 24,576 frames. Cases included consecutive `Previous`
disposals, nested rectangles and overhangs on each edge. Both builds
matched the reference pixels and delays. They rejected files cut in
half, files missing the 12-byte IEND chunk and budgets one byte short.
A separate check compared 168 pairs of Adam7 and sequential inputs
at both bit depths.

The `time` command shares its implementation with `gif_disposal`.
Its CPU column uses Linux scheduler statistics, which can update less
often than the clock in the table. `measure` retains the original
pixel-only hash and output format.

```sh
cd crates/jterm_media
cargo build --locked --release --example apng_patch
for mode in clear-strips clear-shift clear-varied clear-opaque
do
  target/release/examples/apng_patch encode "$mode" rgba8 "/tmp/$mode.png"
  target/release/examples/apng_patch time "/tmp/$mode.png"
done
```

## History search

On x86-64 with AVX2, the [history index](../../../crates/jterm_engine/src/history_search/window_hints.rs)
now collects letter runs and selected fields in a single pass over
dense, diverse ASCII windows. The eligibility rules from
[Round 20](round-20.md#history-search) still apply. A window must
have 64 equal-width rows, more than 64 distinct ASCII bytes and at
least half of its sampled filter bits set.

The [vector scan](../../../crates/jterm_engine/src/history_search/window_hints/byte_set_avx2.rs)
checks 26 complete seven-byte fields in each 32-byte block. It takes
a field only when the three bytes before `:` or `=` are uppercase
letters or all three are lowercase. This avoids indexing punctuation
in random text as if it belonged to a key. A query with a key such
as `a_3` skips this partial field check. Windows using the original
field scanner still cover all keys.

Five letters of one case still qualify as a run. Four followed by
`:` or `=` now qualify too, so the query `grep:` can use the filter.
The engine combines up to three runs into one 128-bit query mask.
A window must contain every required bit for an interior match.
Collisions leave a candidate for further checks. Overlaps at soft
wraps remain eligible, and changing the window to a full trigram
index discards the partial field set.

Repeated rows also benefit on CPUs without AVX2. In a window with
known row widths and a repeated suffix, the engine tests whether
the whole window repeats at the first row's byte length `p`. It
compares the bytes starting at `p` with the same number of bytes at
the start of the window. If they agree, the three-byte sequence at
any offset `i` is identical to the one at `i % p`. The first `p + 2`
bytes therefore cover all sequences across the joins and every
distinct byte, even if the last repeat is incomplete. A mismatch
keeps the existing suffix checks. Row positions and byte charges
are unchanged.

The [history example](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
retains 32,000 rows. Each mixed series runs 18 queries on seven
inputs. The random ASCII case adds 88 pseudorandom printable bytes
to each row ID. The append series feeds 1–65 lines before each
subsequent query, outside the timer. A warm-up pair on CPU 4
preceded each series. Each row is the median of per-process sums,
so subtotals need not add up.

| Input and queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Static, all seven | 22.108 | 19.011 | 14/18 |
| Static, random ASCII first query | 2.845 | 2.346 | 14/18 |
| Static, random ASCII next 17 | 2.194 | 0.753 | 17/18 |
| Static, random ASCII `grep:` alone | 0.730 | 0.114 | 18/18 |
| Static, other six inputs | 16.581 | 15.748 | 12/18 |
| Static, repeated messages alone | 1.637 | 1.271 | 16/18 |
| Appends, all seven | 27.466 | 24.303 | 13/18 |
| Appends, random ASCII first query | 2.724 | 2.326 | 15/18 |
| Appends, random ASCII next 17 | 3.102 | 1.188 | 18/18 |
| Appends, random ASCII `grep:` alone | 0.750 | 0.203 | 18/18 |
| Appends, other six inputs | 21.533 | 20.363 | 9/18 |
| Appends, repeated messages alone | 2.165 | 1.895 | 14/18 |
| Long shared prefixes | 6.902 | 7.120 | 9/18 |
| Distinct trace IDs | 8.108 | 9.477 | 4/18 |
| Rolling logs, fixed fields | 2.173 | 2.210 | 7/18 |
| Rolling logs, moving fields | 2.824 | 2.736 | 7/18 |

Across all seven inputs, static searches took 14% less time and the
append series took 12% less. In random ASCII, the first query took
18% and 15% less time respectively. The next 17 queries together took
66% and 62% less. The `grep:` row is part of those 17 queries.

On repeated messages the first query fell from 1.172 to 0.840 ms
for static history and from 1.221 to 0.906 ms with appends. Both
rolling log controls were within 4% of the earlier medians. The log
series with distinct IDs took 17% more time overall, with only four
of the 18 pairs faster. A further 12 pairs gave a smaller increase
of 1.4% (8.736 → 8.861 ms, five pairs faster). On long shared
prefixes the result reversed, from 3.2% more time in the table to
2.7% less in the follow-up (7.826 → 7.613 ms, seven pairs faster).

The vector and scalar masks agreed on 4,128 combinations of start
offset and length and 49,152 single-byte variations. A separate
local check searched 4,114,432 known substrings in 448 windows
spanning row widths of 32–255 bytes, with and without a prior
single-byte query. The combined index was active on 402 windows.
No true match was excluded. The periodic index matched a full
scan at all 255 nonzero row widths, including cases with a byte
changed in the first, second or last row. Further checks used
different row widths within the same periodic window. Under QEMU
Nehalem with AVX2 disabled, all 358 rows from six smoke series agreed
outside timing columns.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
for series in stable append log-prefix log rolling-log shifted-log
do
  cargo run --locked --release --example history_operation_baseline -- "--$series-series"
done
```

## Styled labels

A short label such as `状态 200` can finish with a digit that would
normally stay available for a keycap sequence. A complete following
SGR reset closes that possibility. After a short SGR, the
[Hosted terminal](../../../crates/jterm_engine/src/terminal.rs)
can now write up to 16 wide characters with a printable ASCII suffix
and consume the reset in the same step. The first character can be
an eligible emoticon. Any additional wide characters must be eligible
CJK characters with fixed widths. The total text limit is 128 bytes.

The initial SGR closes the active grapheme. The terminal validates
the UTF-8 prefix before writing and consumes the reset only after
the grid accepts the write. The label must fit before the right
margin. An incomplete reset, insert mode or command observation
keeps the ordinary path. The reset still clears the repeat source.

The [Unicode example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
wraps each label in bold red SGR and a reset. The visible UTF-8 text
fills up to 4 KiB on a 40 × 120 terminal. For each process we took the median
of 100 fresh feeds and the median of 100 feeds after clearing the
screen and resetting the cursor. Both builds used the same fixtures. All
174,000 non-timing rows agreed in the five example modes. The table
shows medians across 12 pairs on CPU 4.

| Input | Fresh, earlier → updated (µs) | After clear, earlier → updated (µs) | Faster pairs out of 12, fresh / cleared |
| --- | ---: | ---: | ---: |
| `状态 200` | 80.492 → 41.456 | 81.230 → 41.145 | 12 / 12 |
| `タスク ready` | 35.593 → 29.421 | 35.284 → 29.093 | 12 / 12 |
| `🙂 running` | 38.748 → 31.301 | 38.575 → 31.193 | 12 / 12 |
| `완료 32ms` | 43.682 → 35.173 | 43.694 → 35.279 | 12 / 12 |
| `界 ready.` | 42.652 → 35.221 | 42.915 → 35.064 | 12 / 12 |
| `安装完成` | 27.404 → 30.481 | 27.233 → 30.380 | 0 / 0 |
| Label with a keycap | 126.348 → 126.748 | 123.866 → 124.772 | 2 / 1 |
| `status 200` | 31.988 → 31.832 | 31.744 → 31.666 | 8 / 7 |
| Unstyled build labels | 16.526 → 16.873 | 15.964 → 16.336 | 0 / 0 |
| Chinese with spaces | 14.114 → 14.539 | 13.532 → 13.906 | 0 / 0 |
| Korean with spaces | 16.934 → 17.343 | 16.725 → 17.158 | 0 / 0 |
| Japanese | 10.412 → 10.773 | 9.844 → 10.146 | 0 / 0 |
| Unstyled single Han and ASCII | 12.607 → 12.950 | 12.492 → 12.838 | 0 / 0 |
| Precomposed accents | 15.701 → 15.088 | 15.194 → 14.464 | 12 / 12 |
| ASCII code | 2.823 → 2.870 | 2.814 → 2.871 | 2 / 1 |
| Mixed styles | 64.300 → 63.252 | 62.998 → 61.991 | 12 / 12 |

Both measurements of `状态 200` fell by about 49%. Labels starting
with kana, an emoticon or Hangul took 17–20% less time. Each of
these labels improved in all 12 pairs.

The label `安装完成` pays for the extra check and has no ASCII suffix
to combine. It took 11–12% more time. Unstyled build labels and
Chinese, Japanese and Korean prose took 2–4% more time, even though
they skip the combined write. Mixed styles took about 2% less time.

A separate experiment also processed pure wide labels after the
initial SGR, reusing the fixed-width writer. With a cleared screen,
`安装完成` still took 13% more time and unstyled Chinese took 4% more.
The final version leaves pure wide labels on the existing path.

The regression tests compare replies, parser state and terminal
contents with scalar dispatch at every split of a mixed stream.
They exercise both reset spellings, hyperlinks, underlines, protected
cells, malformed UTF-8, incomplete sequences, right margins,
the 128-byte limit and observed command output. A separate differential
run covered 2,000 generated inputs with varying styles and chunk
boundaries.

```sh
cd crates/jterm_engine
cargo test --locked --lib styled_wide
cargo run --locked --release --example unicode_operation_baseline -- --styled-wide
cargo run --locked --release --example unicode_operation_baseline -- --wide-ascii
cargo run --locked --release --example unicode_operation_baseline -- --cjk
cargo run --locked --release --example unicode_operation_baseline -- --marks
cargo run --locked --release --example unicode_operation_baseline
```
