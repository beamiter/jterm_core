# Repeated picker characters, chat history, alternating redraws and GIF clears

[Round 13](round-13.md) at `38f52a9` is the measurement baseline.
Commit `16948ff` added the recorded replay example and its report
without changing the engine. Each comparison used the same logical CPU
for both builds on a shared Linux x86-64 host with Rust 1.101.0. The
harnesses alternated run order and measured thread CPU time except
where noted. Each table gives medians and counts how many pairs
favored this revision. The commands exercise the same operations with
the repository's tests and examples. The isolated timing harnesses and
generated differential cases were separate experiments.

## Repeated picker characters

The [scorer](../../../src/picker_query.rs) can compare a character once
for both positions in a query such as `aa` or `界界`. On each hit it
computes the boundary bonus and case penalty once. It first tries to
finish a pair using an earlier position, then records the current
position as a possible start. This order prevents one occurrence from
counting twice. The two letters of `aA` can earn different case penalties,
so they still use the general pair calculation.

| Input | Query | Earlier | Updated | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Workflows | `aa` | 5,572 µs | 3,487 µs | 19/21 |
| Workflows | `tt` | 3,568 µs | 2,325 µs | 20/21 |
| Workflows | `dd` | 3,544 µs | 2,304 µs | 21/21 |
| Workflows | `da` | 143 µs | 159 µs | 6/21 |
| Workflows | `at` | 4,466 µs | 4,507 µs | 8/21 |
| Workflows | `ad` | 4,342 µs | 4,351 µs | 13/21 |
| Workflows | `dt` | 3,570 µs | 3,586 µs | 9/21 |
| Repository | `aa` | 627 µs | 549 µs | 31/41 |
| Repository | `ww` | 195 µs | 188 µs | 23/41 |
| Repository | `rs` | 1,007 µs | 1,053 µs | 19/41 |
| Generated paths | `rr` | 2,438 µs | 1,996 µs | 15/15 |
| Generated paths | `ss` | 2,497 µs | 2,170 µs | 12/15 |
| Generated paths | `ww` | 1,516 µs | 1,387 µs | 13/15 |

Each measurement followed a warm-up pair. The [workflow fixture](../../../examples/workflow_picker.rs)
searches 1,024 entries with 1 KiB of repeated `data` in each command
and checks up to 15 visible results. The two project fixtures use all
5,421 paths in the baseline or [20,000 generated paths](../../../src/vim9_benchmarks.rs)
and check up to 24 results. A separate run of the workflow cases gave
34–40% lower medians for `aa`, `tt` and `dd`, with all 21 pairs faster
for each. The `da` control went from 140 to 146 µs.

We also tried scanning ASCII windows as bytes for every two-character
query. Testing an entire window for ASCII added work for queries that
can finish early. Checking for a literal match at the earliest possible
word head did little for `da`, since the workflow name already contains
a `d` before the matching word. The selected implementation keeps scalar
iteration throughout.

Comparisons against fresh Skim 0.3.7 matchers included 983,040 repeated
pairs, 655,360 random ASCII pairs and 2,621,440 mixed short queries.
All scores agreed, including additional cases near the linear fallback
thresholds. Independent full sorts agreed on 102,400 project rankings.
A further 16,384 workflow edits matched a fresh picker. The example's
25 rows agreed on visible counts and order hashes across both builds.
The two picker examples print wall time in nanoseconds.

```sh
cargo test --locked --lib picker_query::tests
cargo run --locked --release --example workflow_picker
git ls-tree -rz --name-only 38f52a9 | cargo run --locked --release --example project_picker -- aa ww rs
```

## Chat history and SQLite

The [store](../../../src/agent_workspace/store.rs) can pass its message
vector directly to the [snapshot](../../../src/ai/conversation.rs).
A save still compares incoming messages with the original database
window, including any pairs omitted from the visible snapshot.

For a long borrowed transcript the constructor checks roles in order,
then selects complete pairs from newest to oldest before copying text.
A broken role sequence cuts off the transcript. A blank or oversized
message drops that pair. A valid pair that exceeds the remaining budget
stops selection, even when an older, smaller pair would fit. A snapshot
still holds at most 100 messages and 4 MiB of message text per chat.
The SQLite read window has a separate 1 MiB budget for message text.

| Ordinary load | Earlier | Updated | Faster pairs | Rust allocation calls | Requested bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Empty | 27 µs | 27 µs | 98/303 | 13 → 13 | 1,519 → 1,519 |
| 100 × 32 B | 121 µs | 113 µs | 231/303 | 330 → 224 | 50,681 → 35,353 |
| 100 × 8 KiB | 1,771 µs | 1,503 µs | 84/93 | 333 → 227 | 3,792,234 → 2,960,906 |

The table reports medians of three run medians. Each run included one
warm-up pair and 101 timed pairs for short messages or 31 for large
ones. The harness used the store's SQL, indexes and triggers with
in-memory SQLite 3.54.1, simplified workspace facts, a fixed clock and
no active job. Six separate allocation counts agreed. The byte figures
measure requests to the Rust allocator and exclude SQLite's own allocator.

The other operations varied more. For 100 messages of 8 KiB each,
saving took 4,141 → 4,087 µs, editing a draft took 2,230 → 2,159 µs
and reloading with a template took 1,880 → 1,927 µs. They improved
in 46, 42 and 41 of 93 pairs respectively.

Building and dropping a snapshot from 100,000 borrowed messages of
32 bytes took 3.95 ms → 0.20 ms, with 100,007 → 103 allocation calls. This stress
case exceeds the normal SQLite window. On 100 borrowed messages of
8 KiB, it took 328 → 319 µs. An empty history took 126 → 134 ns.
These figures use three runs of 31 pairs each.

Separate checks compared both ownership paths with the baseline on
30,000 mixed histories and 64 near the byte limit. Results also agreed
on 32,238 JSON inputs, 352 combinations of messages and context,
1,152 restore states and 2,160 saves. Failed transactions preserved
the stored messages, drafts, revisions and search records.

```sh
cargo test --locked --lib ai::conversation::tests
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Alternating terminal redraws

[Round 13](round-13.md#decorated-terminal-redraws) made full redraws
cheaper, but the next single-row edit often had to copy two shared
tables. The [receiver](../../../crates/jterm_engine/src/frame.rs) now
remembers whether its last successful delta changed one row. On a full
redraw with complete decoration tables, it can reuse private tables
for underline colors and grapheme clusters. A retained snapshot
prevents in-place changes. Rejected updates leave the hint unchanged.
Consecutive full redraws still share tables.

| Live subscriber, ns per update | 40 rows | 128 rows | Faster pairs at 128 rows |
| --- | ---: | ---: | ---: |
| Receive one row after a redraw | 1,282 → 410 | 3,623 → 517 | 17/17 |
| Receive the redraw | 1,931 → 2,702 | 6,123 → 8,275 | 1/17 |
| Receive both types, average | 1,594 → 1,624 | 4,794 → 4,396 | 14/17 |
| Offer through acknowledgment | 4,104 → 4,030 | 11,083 → 10,942 | 12/17 |
| Include input and capture | 18,280 → 18,876 | 63,177 → 61,592 | 10/17 |

For each viewport size, each process ran one warm-up and four timed
sequences of 128 updates. The table gives medians of the per-process
means across 17 pairs after a warm-up pair.
The receiver does more work during a redraw to reduce the cost of the
next single edit. The average improved at 128 rows and rose slightly at
40. In a separate 21-pair test of consecutive dense updates at 128 rows,
receipt took 3,075 → 3,002 ns without a retained snapshot and
3,137 → 2,958 ns with one.

The [delta example](../../../crates/jterm_engine/examples/delta_apply_baseline.rs)
warms up with one single-row edit, then applies 128 pairs of prebuilt
deltas. Each pair contains one full redraw and one single-row edit.
The CSV reports changed rows per pair and totals across all pairs for
time, allocation calls and requested bytes. Without a retained snapshot,
the earlier receiver requested 126,976 bytes at 40 rows and 397,312
bytes at 128 rows in 256 allocations. Both cases now take zero allocations.
Holding a snapshot during each update leaves the earlier counts unchanged.

Across 4,608 steps we compared the receiver with direct capture and
immutable application, including reordered edits, retained frames, full
resets and invalid updates followed by retries.

```sh
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --receiver
JTERM_COUNT_ALLOCS=1 cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --alternating
```

### Recorded terminal output

[Six application recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
let us check the same inputs with both frame application methods.
The [example](../../../crates/jterm_engine/examples/actual_frame_replay.rs)
now accepts `--receiver` for stateful application. The default still
uses immutable snapshots. Each mode checked full frame equality after
every packet and preserved a copy of the initial frame. For the three
published configurations, both modes matched all three published
verification hashes across 1,447 packets per mode.

None of those configurations produced a single-row delta. To examine
alternating edits we also split the same recordings into fixed 64-byte
packets on a 40 × 120 grid. These sizes are experimental and differ from
the original PTY read boundaries.

| Receiver mode, packet size and grid | Packets | Delta construction and receipt, ms | Faster pairs | Feed through receipt, ms |
| --- | ---: | ---: | ---: | ---: |
| 64 B, 40 × 120 | 15,380 | 24.648 → 26.317 | 4/15 | 84.590 → 86.484 |
| 1,024 B, 40 × 120 | 963 | 2.168 → 1.888 | 9/15 | 18.415 → 15.609 |
| 4,096 B, 40 × 120 | 242 | 0.465 → 0.442 | 10/15 | 9.888 → 9.738 |
| 4,096 B, 128 × 256 | 242 | 1.365 → 1.374 | 9/15 | 19.548 → 15.186 |

The 64-byte case includes 3,754 full redraws immediately after a
single-row edit. Their median receipt cost rose from 1,071 to 1,406 ns.
In 2,247 of those sequences the next packet changed one row again.
For that final edit the median fell from 441 to 426 ns and the 95th
percentile from 810 to 492 ns. Both fell in all 15 pairs. The shorter
tail came with a 2.2% rise in total time and an 11.4% rise in receipt
time across all packets. Counts use row patches within each recording
and allow overlapping sequences. The patch count alone cannot tell us
whether a frame had any private decoration tables to reuse.

[Run totals](round-14-replay.csv) use wall time from the example's
`Instant` intervals. Each process sums packet times over all six files.
Per-edit medians and nearest-rank 95th percentiles are calculated within
each process. The table reports medians over 15 alternating process pairs
after warm-up pair zero. Faster pairs refer to delta construction and
receipt. Capture and input processing contribute to the last column.
Frame comparisons, logging and physical display are outside the timers.
Wall time varied on this host even for packets unaffected by the change.

Copy the current example into the baseline checkout for this comparison.
Extract the recordings following the link above, then run from each
checkout with the same ordered inputs.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo build --locked --release --manifest-path "$manifest" --example actual_frame_replay
replay=crates/jterm_engine/target/release/examples/actual_frame_replay
"$replay" verify 4096 40 120 captures/*.bin | sha256sum
"$replay" --receiver verify 4096 40 120 captures/*.bin | sha256sum
"$replay" --receiver time 64 40 120 captures/*.bin > packets.csv
```

## GIF background disposal

The [GIF decoder](../../../crates/jterm_media/src/gif_animation.rs)
can now copy sparse row bands even with a pending background clear.
A full-width clear removes whole bands from the occupied set. Edge
bands stay marked if any of their rows survive. On a sparse copy the
decoder only clears pixels in copied bands. A dense copy still needs
the entire clipped rectangle cleared.

| 16 frames, 1024 × 512 | Earlier | Updated | Faster pairs | Peak RSS in KiB |
| --- | ---: | ---: | ---: | ---: |
| Moving patch over a kept image | 28.77 ms | 2.86 ms | 13/13 | 30,704 → 4,676 |
| Clear 504 rows, then keep patches | 36.22 ms | 11.25 ms | 13/13 | 32,608 → 9,544 |
| Clear 504 rows, then restore overlays | 10.82 ms | 10.92 ms | 8/13 | 7,720 → 7,708 |
| Clear 256 rows, then restore overlays | 21.71 ms | 22.19 ms | 5/13 | 21,064 → 21,072 |
| Clear one row, then restore overlays | 33.99 ms | 41.26 ms | 4/13 | 34,540 → 34,508 |
| Moving patch on a blank canvas | 2.50 ms | 2.94 ms | 7/13 | 3,196 → 3,232 |

The [example](../../../crates/jterm_media/examples/gif_disposal.rs)
adds two fixtures. In `sprite` the first frame keeps a 42 × 24 image
and the next 15 use `Background` disposal for a moving 32 × 24 patch.
In `after` a full frame and a 504-row clear precede 14 kept patches
alternating between two distant strips.

The timing harness used 13 process pairs. Each process warmed up once
and hashed all pixels and delays. Times are medians of per-process
averages for two in-memory decodes including drops. The example reports
hashes and memory use. Peak RSS is the median from seven fresh processes
per build. It depends on how the system backs untouched zero pages.
The decoder still charges 32 MiB for all 16 canvases in every case.

In another 21 process pairs the two new fixtures improved by 89.6%
and 65.9%, both in every pair. The one-row and blank controls were
noisy. Their medians rose by 0.6% and 24.3% respectively, each with
10 faster pairs. A separate 16-pair comparison in one process saw
increases of 2.8% and 2.4% on those controls.

Both versions produced identical delays and 782,069,568 bytes of RGBA
across 12,288 GIFs and 98,304 frames. Reducing the exact pixel budget
by one byte, truncating halfway or removing the trailer rejected each
input. A separate pixel model checked 527,360 composition steps at
heights from 1 through 4,096.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test gif
tmp=$(mktemp -d)
for mode in sprite after; do
  cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- encode "$mode" "$tmp/$mode.gif"
  cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- measure "$tmp/$mode.gif"
done
```
