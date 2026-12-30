# Searching logs and checking media budgets

The baseline is `5f88e232`. Round 1 ends at `12df061`, Round 2 at `f9da278`
and Round 3 at `cd87647`. [Round 4](round-4.md) covers first searches,
workspace revisions, command correction and APNG blending.
[Round 5](round-5.md) compares viewport scrolling, workflow searches,
catalog loading and GIF decoding against `755a3dc`.
[Round 6](round-6.md) measures indexed catalog refreshes, workflow scoring,
history page size and GIF disposal against `5e5a997`.
[Round 7](round-7.md) covers idle workspace checks, Quick Open ranking,
history export with combining marks and Adam7 animation patches.
[Round 8](round-8.md) measures short picker queries, frame capture,
lossless WebP decoding and search index backfill against `77e54d8`.
[Round 9](round-9.md) covers picker ranking, long API chats, partial
scrolls and APNG canvas restoration against `7323022`.
[Round 10](round-10.md) covers draft and chat saves, short queries on
project paths, frame delta application and indexed PNG decoding
against `4c81285`.
[Round 11](round-11.md) compares repeated chat saves, full-height
scrolling, picker scoring and APNG blending with `223b4a1`.
[Round 12](round-12.md) covers one-row terminal updates, draft saves,
multilingual searches and GIF background disposal against `1892f42`.
[Round 13](round-13.md) measures Quick Open filename ranking, chat
decoding, decorated redraws and sparse GIFs against `028e306`.
[Round 14](round-14.md) compares repeated picker characters, chat history
retention, alternating redraws and GIF background clears with `38f52a9`.
[Round 15](round-15.md) measures bounded workflow ranking, chat writes,
terminal scrolling and GIF row tracking against `673f27e`.
[Round 16](round-16.md) covers scoped document search, log queries with
long shared prefixes, CJK text feeds and sparse APNG frames against `c65761a`.
[Round 17](round-17.md) covers search during live output, full-frame APNG
blending, Quick Open ranking and combining marks against `2a5997f`.
[Round 18](round-18.md) compares Quick Open on multilingual paths,
APNG overlays, mixed-width input and log field searches against `c85cbca`.
[Round 19](round-19.md) compares Quick Open prefixes, 16-bit PNG samples,
log indexing and single wide characters with ASCII against `df1276a`.
[Round 20](round-20.md) compares multilingual Quick Open suffixes,
searches in random ASCII, GIF background disposal and CJK words
interleaved with ASCII against `088fb7e`.
[Round 21](round-21.md) compares Quick Open filename checks, APNG overlays
after a clear, ASCII history search and styled labels against `abe58c5`.
[Round 22](round-22.md) compares workspace queue sizes, numbered Quick
Open paths, moving APNG overlays, uppercase log pairs and styled CJK
labels against `9cb2cda`.
[Round 23](round-23.md) measures allocations for final viewport polls
and compares short picker queries, opaque APNG overlays, reverse
history search and two-field SGRs against `e7adad8`.
[Round 24](round-24.md) compares live preview allocations, Unicode
suffix collisions, translucent APNG overlays, history window boundaries
and indexed colors against `2f2afe4`.
[Round 25](round-25.md) compares Unicode path ranking, batched SSH
messages, binary APNG masks, numeric log fields and styled ASCII
against `9dfa560`. It also covers concealed continuation cells.
[Round 26](round-26.md) compares browser viewport serialization,
two-character file searches, APNG overlays on cleared backgrounds,
repeated log keys and named foregrounds against `88bbb74`.
[Round 27](round-27.md) compares terminal scroll updates, Unicode
file searches, narrow GIF patches on wide canvases and SQLite chat
windows against `2e47571`.
[Round 28](round-28.md) measures consecutive terminal scrolls, repeated
Unicode filenames, separated GIF patches and long chat messages against
`3dd9283`.
[Round 29](round-29.md) compares shared row validation, short picker
queries, sparse GIF copies at 512 pixels and above, and JSON encoding
for large single-chat replies against `0e09884`.
[Round 30](round-30.md) measures single-row updates, filename suffixes,
GIFs with partially cleared backgrounds and chat messages with mixed
JSON escaping against `10e3c24`.
[Round 31](round-31.md) compares immutable frame updates, literal query
suffixes, temporary GIF overlays and LF or CRLF endings in chat messages
against `4fb2c8c`.
[Round 32](round-32.md) measures annotation reuse during scrolling,
mixed-case file searches, partial GIF clears and repeated chat restores
against `46ef105`.

All measurements used Linux x86-64, Rust 1.101.0 and an Intel Xeon Platinum
8573C. Paired timing runs used the same fixture and one logical CPU,
alternating which binary ran first.
The machine was shared. The timings cover individual core operations and
exclude native UI work.

## Literal search across 32,000 log rows

Each row contains a distinct trace ID. Two sequences start with a long
and a short miss in opposite orders, followed by the same 16 searches.
Round 1 (`12df061`) retains each window's byte set across query lengths.
This lets later searches skip windows that lack a required byte. Round 2
checks 32 bytes at a time when collecting the set on x86-64 with AVX2.
Windows under 4096 bytes and other CPUs keep the scalar collector.

Each column reports an independent comparison of median thread CPU time
in milliseconds over 24 paired release runs. The baseline is `5f88e232`.
Each run starts with fresh history and excludes setup. All 36 CSV rows
per pair agreed on every field except the two clocks.

| Queries | Baseline → Round 1 | Round 1 → Round 2 | Baseline → Round 2 |
| --- | ---: | ---: | ---: |
| Long first, all 18 | 18.762 → 14.706 (−21.6%) | 14.790 → 13.662 (−7.6%) | 19.328 → 14.554 (−24.7%) |
| First short miss after a long query | 1.498 → 2.640 (+76.2%) | 2.646 → 1.868 (−29.4%) | 1.507 → 1.827 (+21.2%) |
| Long first, last 16 | 13.456 → 8.279 (−38.5%) | 8.064 → 8.043 (−0.3%) | 14.004 → 8.232 (−41.2%) |
| Short first, all 18 | 20.638 → 14.835 (−28.1%) | 14.594 → 13.357 (−8.5%) | 21.903 → 15.425 (−29.6%) |
| Short first, last 16 | 14.246 → 8.569 (−39.9%) | 8.310 → 8.060 (−3.0%) | 14.884 → 9.456 (−36.5%) |

In Round 2 the first short miss after a long query cost more than the baseline
because it built the byte set. Results vary with the text and host load.
For styled Unicode rows in eight pairs of `--short-series`, Round 2 took
8.3% longer than Round 1 in one comparison and 9.3% less time than the
baseline in another.

To repeat the comparisons, use the same `--log-series` fixture below for
each build. Pin each binary to one logical CPU and alternate run
order. Within each corpus, `query_index` 1 is the second search and
indices 2 through 17 are the final 16 searches.

### Equal row lengths in Round 3

When the byte length of each row is known and uniform, a single length
replaces the 64 individual widths. A sampled window of at least 4096 bytes
can now store a byte set on its first long miss without losing any sample
bits. The 512 entries still fit in 104 KiB. Unknown or varying widths keep
their existing representation.

The table compares `f9da278` with Round 3 in a fresh set of 24 paired
release runs of `--log-series`. Each value is a median thread CPU time in
milliseconds. Combined times use the median of the per-run sums.

| Queries | Round 2 | Round 3 | Change |
| --- | ---: | ---: | ---: |
| Cold long miss | 3.958 | 4.371 | +10.4% |
| First short miss immediately afterward | 1.937 | 0.054 | −97.2% |
| Both misses combined | 6.068 | 4.424 | −27.1% |
| Long first, all 18 | 15.729 | 11.000 | −30.1% |
| Short first, all 18 | 15.678 | 12.312 | −21.5% |

The second miss was faster in all 24 pairs. The first search incurs the
extra work even if the user never issues a short query. In 16 pairs using
18 long misses with common bytes (including `trace=deadbeefdeadbeef` and
`span=abcdef0123456789`) on the same logs, the full series took 23.358 ms
before and 24.018 ms afterward (+2.8%). Both versions needed 5408 window
scans across these queries.

<details>
<summary>Reproduce the long-query control</summary>

Use the same 32,000 rows as `--log-series` with fresh history for each
run. Replace the two initial searches and the 16 probes with the following
case-sensitive literals, one query per line.

```text
trace=deadbeefdeadbeef
trace=abcdef0123456789
trace=0011223344556677
trace=1234567890abcdef
span=deadbeefdeadbeef
span=abcdef0123456789
parent=deadbeefdeadbeef
parent=abcdef0123456789
response=201 trace=
response=200 span=
response=200 parent=
INFO span=000000
INFO parent=000000
INFO trace=000000
row=0000000 INFO
row=9999999 INFO
trace=ffeeccdd
trace=00000000
```

</details>

Host load varied during this round. In a separate comparison against
`5f88e232`, the first short miss after a long miss fell from 1.618 to
0.054 ms. The complete long-first series took 44.6% less time and the
short-first series took 1.4% more. Comparisons from different runs should
not be combined.

## GIF budget

This compares the baseline to Round 1. The two-color GIF contains 32 full 512 × 256 frames. Its 123,316 compressed
bytes require 16,777,216 bytes of retained RGBA. With one byte less than
that budget both versions rejected the whole animation. The median time per
rejection fell from 41.621 ms to 0.019 ms because the new decoder checks
the compressed blocks before allocating the frames.

Each of seven paired runs timed ten calls after a warm-up, using wall time.
The earlier rejection samples ranged from 28.052 to 63.272 ms and the new
ones from 0.017 to 0.033 ms. With the exact budget, both versions returned
all the frames. Those timings varied too much to infer a speedup on valid
clips.

## APNG frame disposal

This comparison starts at `12df061`. The updated decoder composites full
overlays in place after a full clear or restore. The table shows median
thread CPU time in milliseconds to decode and drop one animation.

| Disposal after each overlay | Earlier | Updated | Change |
| --- | ---: | ---: | ---: |
| Background (clear) | 27.375 | 18.327 | −33.1% |
| Previous (restore) | 27.307 | 21.306 | −22.0% |
| None (keep) | 21.684 | 19.105 | −11.9% |

Clear and restore were faster in all seven pairs. The keep control was
faster in only three pairs, so its median change is inconclusive. The
decoded RGBA checksums matched between revisions for all three fixtures.

Each fixture has 32 full 512 × 256 RGBA8 frames and a 16 MiB budget. The
first frame uses Source and None. The remaining frames use Over with one
non-opaque pixel each. Each fresh process checksums one warm-up decode
and times ten decodes including drops.

## Filtering finished output

The case-sensitive literal filter searches 2048 log rows (90,112 bytes,
including a trailing newline). Five rows contain `目标`. Every row contains
`INFO`. When matches are far apart the filter can jump to them and inspect
the neighboring newlines without first collecting all line offsets.

| Query | Context lines per side | Round 1 (µs) | Round 2 (µs) |
| --- | ---: | ---: | ---: |
| 目标 | 0 | 28.48 | 3.80 |
| 目标 | 3 | 38.43 | 4.07 |
| INFO | 0 | 31.35 | 30.29 |
| INFO | 3 | 41.58 | 28.33 |
| 01 | 2 | 40.54 | 18.15 |
| x (absent) | 1 | 1.15 | 1.16 |

The timings are medians of 12 paired release runs with the filter compiled
in isolation. Each run reports median wall time per call over seven batches
of 40 calls. The example below exercises the same fixture through the public
API. Small differences such as the absent query are within normal variation.

Separately, a 2048-byte OSC 8 target spans 1700 alternating pairs of
`keep` and `other` lines. Filtering for `keep` previously copied the target
1700 times (3,481,600 bytes), exceeding the 128-link history limit. Round 2
stores the target once and joins only fragments of that original link.
An overlapping file reference restriction likewise needs one range.

## Aligning repeated lines

For a 4096-line log with the four lines `foo`, `bar`, `baz`, `界` repeated
1024 times, compare against repetitions of `bar`, `界`, `foo`, `baz`.
Each full 64-column strip needs four distinct match masks. At `f9da278`
each pass expanded all 64 masks individually. Round 3 expands four, reuses
them for the other columns and skips consumed high words on replay.
The [comparison guide](../../output-compare.md) describes the work limits
and reconstruction tests.

## Scoped document search and coverage

These measurements compare `f9da278` with Round 3 using bundled SQLite
3.54.1 in memory. A conversation titled `orchard` has 4098 documents
including its metadata, one `needle phrase` record and 4096 later
`common phrase` records. A second conversation has 32,768 newer documents
containing `needle common orchard phrase`. We count SQLite virtual machine
steps in the candidate statement alone, stopping at 100 hits. This excludes
work internal to the FTS5 virtual table, the metadata projection and the
separate coverage queries. Step counts measure SQL work. Elapsed time also
depends on those other operations.

| Scoped query | Hits | Earlier steps | Updated steps |
| --- | ---: | ---: | ---: |
| `orchard needle` | 1 | 938,147 | 124 |
| `common phrase` | 100 | 519,880 | 3,121 |

A separate fixture with 36,866 documents measures the cost of counting
external history on every search page. A partial index stores one entry per
external record. The first open builds it for existing workspaces.

| External documents | Earlier steps | Updated steps | Additional index space |
| ---: | ---: | ---: | ---: |
| 0 | 147,475 | 10 | 4 KiB |
| 3689 | 151,164 | 11,077 | 36 KiB |
| 36,866 | 184,341 | 110,608 | 296 KiB |

The index trades write work for faster counts. Inserting 1024 rows with
FTS triggers took 6.3% more VM steps at 10% external history and 11.3% more
when every row was external. The coverage total still counts all conversations.

## Peak memory for APNG subframes

For a noninterlaced Source patch the decoder can write each row directly
into the retained canvas. The same two-frame animation used 51,096 KiB
of peak resident memory at `f9da278` and 34,808 KiB in Round 3 (−31.9%).
These are median Linux `VmHWM` values from nine alternating pairs of
fresh optimized processes. All decoded RGBA hashes matched. Both builds
retained the same 32 MiB of frames.

The pre-encoded RGBA8 fixture is 135,611 bytes. Use the locked PNG encoder
with balanced compression, no filtering and infinite looping. Frame zero
is 2048 × 2048 with Source and None. Frame one is 2044 × 2044 at (2, 2)
with Source and Background. Repeat one row throughout each frame, setting
byte *i* in frame *n* to (31 × *i* + 7 × *n*) modulo 256, starting at zero.
Read `/proc/self/status` after decoding and hashing the frames once.

## Reproduction

Run these commands at the repository root. For an earlier revision copy
any missing example files into the corresponding crate directories before
building. Use the same corpus and toolchain on each side. For history sum
`thread_cpu_ns` per corpus in each run, then take the median. For GIF divide
`wall_ns` by the iteration count. For APNG divide Linux `thread_cpu_ns` by
the iteration count and compare the RGBA hashes across builds.

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example history_operation_baseline -- --log-series
cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
  --example gif_budget
for mode in background previous none; do
  cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
    --example apng_disposal -- "$mode"
done
cargo run --locked --release --example archive_filter
```

## Search and comparison correctness

The workspace test places two matching records behind 4096 newer partial
matches. Both records must appear on consecutive pages of size one, even
when some phrases can match conversation metadata. Rust checks at most
4096 candidates per page. SQLite can still do more work building temporary
sets for common words.

The comparison test swaps two runs of 2048 repeated lines. A shortest edit
script retains one run, with 2048 insertions and 2048 deletions.

```sh
cargo test --locked --lib body_and_free_phrases_narrow_before_the_scan_limit
cargo test --locked --lib reopening_backfills_external_coverage_and_tracks_source_changes
cargo test --locked --lib reordered_repetitions_use_exact_alignment_at_the_full_limit
```
