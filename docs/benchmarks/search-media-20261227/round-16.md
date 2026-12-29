# Searching scoped documents and logs, CJK input and sparse APNG frames

Each comparison starts at `c65761a` with the corresponding new fixture
copied to the baseline. The builds used Rust 1.101.0 on a shared Linux
x86-64 machine with an Intel Xeon Platinum 8573C. Each pair ran on the
same logical CPU, alternating the first build. Compare within a row.
These exercises measure core operations and exclude GUI rendering.

## Sparse APNG frames

The [decoder](../../../crates/jterm_media/src/apng.rs) tracks rows that
might still contain pixels after disposal. When at least half the rows
are blank it copies the remaining runs into a zeroed buffer. The decoder
keeps RGB values under zero alpha. A temporary patch with `Previous`
disposal leaves both the row map and any pending clear intact.

The table reports medians across 13 pairs of processes using RGBA8.
Each process decoded the file once for a frame and delay digest and peak
RSS, then averaged thread CPU time over two in-memory decodes including
frame release. The digests agreed in every pair. Each animation still
costs 32 MiB against the retained byte limit. Peak RSS in KiB depends on
how the operating system and allocator handle zero pages.

| Clip | Earlier CPU (ms) | Updated CPU (ms) | Faster pairs | Earlier RSS | Updated RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Persistent sprite | 47.367 | 11.198 | 13/13 | 32,804 | 6,808 |
| Two separated bands | 41.737 | 8.708 | 13/13 | 32,844 | 6,828 |
| Wide clear and restore | 14.002 | 14.716 | 8/13 | 7,972 | 7,976 |
| Small overlays on retained background | 56.335 | 49.750 | 10/13 | 34,808 | 34,724 |
| Blank background | 11.809 | 11.093 | 9/13 | 5,416 | 5,456 |
| Narrow slice | 64.100 | 55.556 | 12/13 | 34,732 | 34,732 |
| Large replacement | 59.322 | 61.279 | 4/13 | 34,908 | 34,856 |
| Dense | 333.135 | 361.202 | 6/13 | 35,112 | 35,104 |

The first two clips leave many blank rows between patches. The wide
restore, large replacement and dense controls had higher median CPU
time. In a second run with 11 pairs, dense went from 319.627 to
303.040 ms and restore from 13.723 to 13.779 ms. The large replacement
went from 57.648 to 70.377 ms. With 21 pairs and five timed decodes
per process, that replacement took 63.056 and 63.820 ms respectively.
The data shows no consistent improvement on dense clips.

A separate differential run checked 4,096 generated RGBA8 and RGBA16
animations against an independent compositor. All 49,152 frames and
delays agreed. The repository example reports the frame hash and peak
RSS. Run each measurement in a new process.

```sh
cd crates/jterm_media
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for clip in sprite bands restore tiny blank slice source dense; do
  target/release/examples/apng_patch encode "$clip" rgba8 "/tmp/$clip.png"
  target/release/examples/apng_patch measure "/tmp/$clip.png"
done
```

## Log queries with a shared prefix

A history cursor builds a 32-byte set of the bytes in its query. A
window containing only ASCII can rule out a non-ASCII word anywhere
in that query. Windows with a stored set can also reject an absent ASCII
byte after the eighth byte. Soft wraps and shifted windows still require
the existing boundary checks. The cursor needs 32 more bytes and the
shared index size stays the same.

The benchmark searches 32,000 rows in two orders. It alternates the
initial long and short misses, then runs the same nine probes. The first
six probes have an absent byte after the common prefix. The three
controls use only present bytes and include two hits. The table reports
median sums of thread CPU time across 12 pairs. All 22 records per pair
agreed on every field apart from the clocks.

| Series | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Long first, six misses | 10.782 | 0.319 | 12/12 |
| Short first, six misses | 12.003 | 0.281 | 12/12 |
| Long first, three controls | 4.743 | 4.903 | 5/12 |
| Short first, three controls | 4.840 | 4.718 | 6/12 |
| Long first, all 11 | 21.597 | 13.545 | 11/12 |
| Short first, all 11 | 27.587 | 14.736 | 10/12 |
| Original 18 probes, long first | 29.171 | 20.351 | 7/12 |
| Original 18 probes, short first | 23.343 | 26.187 | 7/12 |

The original series varied substantially across runs. The reliable
improvement here is specific to misses with a late absent byte.

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
cargo run --release --locked --example history_operation_baseline -- --log-prefix-series
cargo run --release --locked --example history_operation_baseline -- --log-series
```

## CJK input

Hosted can batch two-column runs that mix Han with selected punctuation,
kana and precomposed Hangul. The first character still needs a proven
grapheme boundary. Combining kana marks and Hangul jamo can attach to a
preceding character even across a read boundary.

Each run fed approximately 4 KiB of UTF-8 to a 40 × 120 terminal with
grapheme clustering enabled and checked exact text copying. The table
shows median thread CPU time in microseconds across eight pairs, using
the median of 100 samples within each run.

| Corpus | Cold earlier | Cold updated | Warm earlier | Warm updated |
| --- | ---: | ---: | ---: | ---: |
| Chinese with fullwidth punctuation | 71.18 | 18.98 | 67.75 | 18.19 |
| Japanese | 98.21 | 19.28 | 95.83 | 18.04 |
| Korean | 100.02 | 44.96 | 94.13 | 44.03 |
| Chinese without punctuation | 40.25 | 41.35 | 38.90 | 39.19 |
| ASCII code | 4.45 | 4.54 | 4.45 | 4.60 |
| Mixed styles | 143.47 | 143.48 | 136.75 | 142.58 |

The first three corpora improved in all eight pairs. Control medians
ranged from 2% faster for cold flag input to 4.3% slower for warm mixed
styles. The split-input test compares the batched and ordinary writers
at every byte boundary, including command output offsets and annotations.

```sh
cd crates/jterm_engine
cargo test --locked --lib hosted_cjk
cargo run --release --locked --example unicode_operation_baseline -- --cjk
cargo run --release --locked --example unicode_operation_baseline
```

## Search within one conversation

The [store](../../../src/agent_workspace/store/search.rs) evaluates
conversation filters once per page. For a conversation titled
`orchard graphics compiler`, the query `title:missing body:build`
can return an empty page without reading any message rows. An excluded
word in the title has the same effect. The page still includes index
coverage. For eligible conversations SQLite returns the document
columns without repeating the conversation JSON. The original query
continues to set snippet priorities.

The fixture creates one conversation with 4,096 short log entries plus
its metadata record. Each run performs one warm-up and 21 timed searches
per query, checking the hit count each time. The table reports medians
of the per-run wall time medians over nine pairs in release mode. Only
the workspace changes differ between builds. The 100-hit query exercises
snippet creation and the final miss uses the trigram index.

| Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | ---: | ---: | ---: |
| `orchard graphics compiler kind:api zz` | 2,378.2 | 1,423.6 | 9/9 |
| `title:missing body:build` | 3,089.2 | 107.5 | 9/9 |
| `-orchard` | 1,830.5 | 106.6 | 9/9 |
| `body:zz` | 1,853.5 | 1,431.3 | 9/9 |
| `body:package` | 511.0 | 463.2 | 8/9 |
| `body:missing` | 185.5 | 168.4 | 7/9 |

The two metadata rejections avoided scanning a full page. A miss on
the two-letter body term still read the entire page. A differential
test compared the scoped predicate with ordinary document matching on
2,000 combinations of query clauses and bodies. Additional tests check
coverage, continuation cursors, snippet ordering and mismatched row IDs.

```sh
cargo test --locked --lib agent_workspace::query::tests
cargo test --locked --lib agent_workspace::store::search::tests
cargo test --locked --release --lib scoped_search_benchmark -- --ignored --nocapture
```
