# First searches, workspace updates, command correction and APNG blending

These comparisons use [Round 3](README.md) (`cd87647`) as the baseline.
They measure individual operations on a shared Linux x86-64 machine.
Compare the two columns within each table. CPU speed and system load
varied between rounds.

## First searches across 32,000 log rows

Building an index now marks hash slots in a temporary 1 KiB array on
the stack and packs those flags once. The 512 retained entries still
fit in 104 KiB. In 24 alternating pairs of release runs of the
[`--log-series` example](README.md#reproduction), every field other than
the clocks matched. The first long miss took less CPU time in 23 pairs.

| Operation | Earlier median thread CPU | Updated median thread CPU |
| --- | ---: | ---: |
| Cold long miss | 2.605 ms | 2.153 ms |
| Next short miss | 0.043 ms | 0.043 ms |
| Long first, all 18 queries | 6.538 ms | 6.108 ms |
| Cold short miss | 1.205 ms | 1.233 ms |
| Short first, all 18 queries | 7.225 ms | 6.765 ms |

Results depend on the corpus. For the 18 long queries with common bytes
from the [earlier control](README.md#equal-row-lengths-in-round-3), the
median fell from 15.709 to 15.042 ms, with wins in 10 of 16 pairs. The
mixed text query series took 0.9% longer across ten pairs, while mixed
styled text took 20.9% less time.

## Workspace revisions

Updating a document with identical stored text now omits the body column.
This keeps SQLite's `UPDATE OF body` trigger from replacing the FTS postings.
The table shows median changes to logical rows per transaction, including
FTS5 shadow tables. Physical disk writes depend on the storage configuration.

| Change to 32 records | Earlier `total_changes` delta | Updated delta |
| --- | ---: | ---: |
| Replay identical records | 0 | 0 |
| New revision only | 430 | 32 |
| New revision and changed source | 430 | 32 |
| New revision and changed text | 430 | 430 |

The isolated write harness used both versions of `put_document` with the
same in-memory SQLite 3.54.1 schema. Each transaction contained 32 external
documents in one conversation, each with 32 repetitions of
`32-character indexed phrase row\n` (1024 bytes). After loading revision 0,
we alternated execution order over nine batches. Every database passed
the FTS5 external-content integrity check. This change does not remove
the [index maintenance cost](README.md#scoped-document-search-and-coverage) for new records.

## Command correction

The ranker trims matching ends by Unicode scalar and handles single edits
without filling a distance matrix. Once the list fills, shorter and
equal-length names can use its worst distance as a cutoff. Longer names
keep their original scoring order because the Skim 0.3.7 scorer can
carry a bonus into the next match.

The first two rows below time 64 queries each. Sort and deduplicate the
local executable or package names, then sample ASCII names of at least
three characters at regular intervals. Rotate the middle edit among a
swap, deletion, duplication and replacement with `x`, skipping existing
names and duplicate queries. The last two rows time a single query over
50,000 synthetic names. The decimal suffixes run from 00000 to 49999.

| Corpus and query | Earlier median thread CPU | Updated median thread CPU |
| --- | ---: | ---: |
| 1,695 PATH names, 64 typos | 5.685 ms | 4.838 ms |
| 1,441 installed package names, 64 typos | 8.231 ms | 5.948 ms |
| `vendor-plugin-command-NNNNN`, query `vendor-plugin-command-00001` | 63.328 ms | 4.314 ms |
| `tooling-package-N` (unpadded), query `cargo` | 1.413 ms | 1.208 ms |

These are 25 alternating release pairs on one logical CPU after a warm-up.
The timer covers `rank_names` with the candidate list already in memory.
A separate comparison of 24,628 forward and reverse rankings over local
names, including 314 full lists, found identical suggestions and ordering.
The same held for 2,048 generated inputs with 96 mixed Unicode candidates
each. The long common prefix in the synthetic fixture magnifies the gain.

## APNG Over patches

Use the [two-frame Source fixture](README.md#peak-memory-for-apng-subframes)
with the patch blend mode set to Over. Noninterlaced RGBA8 rows now blend
directly from the decoder. Converting other color formats needs one RGBA
row. Interlaced images still use a full patch buffer.

| Input | Earlier peak RSS | Updated peak RSS |
| --- | ---: | ---: |
| RGBA8 | 51,136 KiB | 34,804 KiB |
| Grayscale and alpha, 16 bit | 51,104 KiB | 34,804 KiB |
| RGBA16 | 51,232 KiB | 34,920 KiB |

Each value is the median Linux process high-water mark from nine alternating
pairs. Decoded pixel hashes matched and both builds retained 32 MiB of frame
data. Generate the input once and measure it in a fresh process. Repeat
with `ga16` and `rgba16`, or replace `over` with `source` to test replacement.

```sh
fixture=$(mktemp)
cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
  --example apng_patch -- encode over rgba8 "$fixture"
cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
  --example apng_patch -- measure "$fixture"
rm "$fixture"
```

## Regression checks

```sh
cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml packed_samples_match
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml offset_patches_preserve
cargo test --locked --lib version_changes_preserve_postings
cargo test --locked --lib command_correction::ranking
```
