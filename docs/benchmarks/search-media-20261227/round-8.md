# Short searches, frame capture, lossless WebP and queued conversations

These measurements compare [Round 7](round-7.md) (`77e54d8`) and this
revision on the same shared Linux x86-64 machine. We alternated the two
versions and used Rust 1.101.0 for both.

## Short picker queries

The first few characters of a query often match thousands of entries.
For two characters the picker only needs two scores as it scans the
text. One represents a first character immediately before the current
position. The other represents the best earlier match followed by a gap.
A match for the second character completes a candidate. The picker keeps
the best score across all candidates. A one-character search can stop as
soon as a later position cannot improve the score.

These paths use Skim's scoring weights and count Unicode scalars for gap
costs. Vim still ignores ASCII case and workflows still use smart case.
The original text length selects Skim's linear fallback before trimming
or applying either shortcut.

| Quick Open query over 20,000 paths | Earlier | Updated |
| --- | ---: | ---: |
| `a` | 1.897 ms | 1.158 ms |
| `rs` | 14.700 ms | 4.504 ms |
| `ww` | 7.565 ms | 2.600 ms |
| `数据` | 1.306 ms | 1.196 ms |
| `main.rs` | 2.143 ms | 2.229 ms |
| `no-hit` | 0.542 ms | 0.544 ms |

The isolated release harness used the [Quick Open fixture](../../../src/vim9_benchmarks.rs)
and a 24-result cap. The table shows median thread CPU times for
15 pairs after warm-up. The repeated-letter query `ww` supplements the
standard set. All 15 pairs were faster for `rs`. Longer patterns such
as `main.rs` still go through the regular scorer.

| Workflow query over 1,024 entries | Earlier | Updated |
| --- | ---: | ---: |
| Metadata only, `a` | 228 µs | 37 µs |
| Metadata only, `aa` | 251 µs | 90 µs |
| 1 KiB padding, `a` | 13,786 µs | 69 µs |
| 1 KiB padding, `aa` | 17,183 µs | 5,781 µs |
| 1 KiB padding, `da` | 17,248 µs | 6,753 µs |
| 1 KiB padding, `备份` | 107 µs | 116 µs |

The [workflow example](../../../examples/workflow_picker.rs) has a tag
starting with `a` before the repeated `data` padding. That makes the
single-character case especially favorable. The table uses 21 pairs,
thread CPU time and a 15-row cap. Both versions returned the same rows.
The example prints median wall times and order hashes.

In separate checks, 2,622,880 one- and two-character comparisons agreed
with fresh full-entry Skim 0.3.7 scorers. This includes negative scores
across long gaps and cases near both linear cutoffs. Another 35,840
project rankings agreed with a full sort. A 16,384-edit workflow run
checked visible rows and the selected workflow after each edit.

```sh
cargo test --locked --lib picker_query
cargo test --locked --release --lib vim9::benchmarks::large_project_picker -- --ignored --nocapture
cargo run --locked --release --example workflow_picker
```

## Frame capture

The engine checks the grid's wrap flags at every capture because a caller
can change them without changing the cells. Only wrapped rows need extra
information about synthetic gaps and resized boundaries. The cells already
identify spaces typed at the right margin.

| Frame change | Earlier capture | Updated capture |
| --- | ---: | ---: |
| 40 rows, cursor position query | 169 ns | 130 ns |
| 40 rows, single row repainted | 1,429 ns | 1,456 ns |
| 128 rows, cursor position query | 289 ns | 143 ns |
| 128 rows, cursor moved | 386 ns | 239 ns |
| 128 rows, palette changed | 286 ns | 139 ns |
| 128 rows, full scroll | 3,035 ns | 2,889 ns |

The [frame benchmark](../../../crates/jterm_engine/examples/frame_publication_baseline.rs)
times capture separately from input processing and delta construction.
For each 40 × 120 or 128 × 256 grid we took the median of 400 wall times
after 48 warm-ups, then the median of 16 processes. The example checks
that applying each delta reconstructs the corresponding frame. All 7,200
non-timing records agreed within each pair.

With every row except the last wrapped, the 128-row cursor query fell
from 1,022 to 436 ns. To reproduce that variant, move the cursor home
and write `rows * cols` copies of `z` before taking the initial frame.
With only one wrapped row, cursor movement was close to unchanged.

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example frame_publication_baseline
```

## Lossless WebP

In a simple VP8L file the alpha flag is a hint. With that bit clear,
`image-webp` 0.2.5 discarded the alpha channel after decoding. We now
request RGBA through a reader that presents the decoder with a modified
25-byte header. The encoded image stays borrowed. The original input,
extended WebP headers and animation handling are unchanged.

For an opaque 4,096 × 2,048 still this avoids a 24 MiB packed RGB buffer.
Median peak RSS fell from 59,040 to 34,656 KiB. The 32 MiB of retained
pixels still count toward the budget. Median process CPU time including
startup, decode and hashing fell from 108.06 to 60.83 ms.

We measured Linux `VmHWM` after hashing all pixels in 11 pairs of fresh
processes. Both builds used the same 4,000-byte file and returned the
same pixel hash. Separately, we toggled the hint in 112 RGB and RGBA
files and compared all 224 inputs with libwebp 1.5.0. The baseline lost
transparency in 56 cases. The updated decoder agreed byte for byte on all
224.

Two control images outside the simple VP8L case showed little change in
peak RSS. Across 11 pairs the median CPU time for an extended lossless
image rose from 38.38 to 40.30 ms and for a lossy image from 72.94 to
76.16 ms. Individual pairs varied in both directions.

To reproduce the opaque VP8L measurement, copy the
[example](../../../crates/jterm_media/examples/webp_still.rs) to the
baseline and encode the file only once.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test webp
output=$(mktemp -d)
cargo run --locked --release --manifest-path "$manifest" --example webp_still -- encode "$output/opaque.webp"
cargo run --locked --release --manifest-path "$manifest" --example webp_still -- measure "$output/opaque.webp"
```

## Workspace backfill

The host builds a temporary table of pending numeric conversation IDs on
open. A batch now reads up to 64 pending keys and their stored rows in
descending numeric order. This avoids walking completed conversations
again on every poll. Newly queued work keeps its priority. The durable
queue retains its existing format so an older writer can still reopen it.

With 50,000 conversations in the catalog, indexing the oldest 5,000
pending rows took 1.94 seconds of thread CPU time, down from 3.92 seconds.
We ran 79 consecutive batches in each version, including transactions,
metadata decoding, redaction, FTS5 and queue removal. All five measured
pairs improved after one warm-up pair. The timer excludes initial queue
loading, polling delays and verification. Document IDs, conversation IDs,
revisions, event IDs and text agreed after every run. Each database passed
the FTS5 integrity check.

| Pending work at the start of one batch | Earlier | Updated |
| --- | ---: | ---: |
| Oldest conversation | 0.272 ms | 0.335 ms |
| Oldest 64 conversations | 9.598 ms | 9.623 ms |
| Oldest 65 conversations | 24.052 ms | 11.227 ms |
| Oldest 512 conversations | 23.792 ms | 11.812 ms |
| All 50,000 conversations | 20.200 ms | 19.453 ms |

Maintaining the temporary order adds work when rows enter or leave the
queue. Inserting and queuing 512 conversations took 15.76 ms, up from
14.26 ms. Deleting 512 took 11.36 ms, up from 10.62 ms. Setting up the
temporary table and triggers cost 0.43 ms and 8 KiB on an empty queue.
Rebuilding with 50,000 pending entries cost 47.69 ms and 384 KiB.

The isolated harness ran the store methods with SQLite 3.54.1 in memory,
decoding the fields used for metadata. Both versions used optimized store
code with the same development builds of their dependencies. Single-batch
and write timings are medians of nine pairs after warm-up. Write timings
exclude transaction boundaries. Setup numbers use the fourth smallest of
six measurements.

The tests also cover reopening a queue written by an older client,
interleaved arrivals and cascading deletions. A deferred foreign key makes
SQLite reject a commit after the batch has left the queue. Both the durable
and temporary queues return to their previous state, and a retry succeeds.
External text imports now share the same rollback behavior.

```sh
cargo test --locked --lib agent_workspace::store::search
```
