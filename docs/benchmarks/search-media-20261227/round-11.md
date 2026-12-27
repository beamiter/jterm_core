# Chat validation, scrolling, picker scoring and APNG blending

The baseline is [Round 10](round-10.md) (`223b4a1`). Each comparison
alternated the two builds on the same logical CPU on a shared Linux
x86-64 host with Rust 1.101.0. Tables give median thread CPU times.
Separate runs can differ substantially, so compare within each pair.

## Saving a chat

The host validates the incoming snapshot and checks the original
history before saving. It then rebuilds the reply inside the transaction.
Previously it could parse the same large JSON template at all three
steps. It now reuses the parsed input for block context whenever the
SQLite template matches the input byte for byte. It still reads the
actual message window, job and revisions. If a trigger rewrites the
template, the host validates the new contents before committing.

| Operation | Message count × size | First run, earlier → updated | Second run, earlier → updated |
| --- | ---: | ---: | ---: |
| Save | 2 × 32 B | 89 → 86 µs | 91 → 88 µs |
| Save | 100 × 32 B | 454 → 386 µs | 474 → 405 µs |
| Save | 100 × 8 KiB | 11.117 → 8.332 ms | 18.036 → 12.686 ms |
| Change title and save | 100 × 8 KiB | 11.374 → 9.164 ms | 13.436 → 11.705 ms |
| Save | 12 × 256 KiB | 23.120 → 19.583 ms | 30.031 → 27.114 ms |
| Edit draft | 100 × 8 KiB | 4.218 → 4.693 ms | 6.361 → 6.452 ms |
| Load | 100 × 8 KiB | 3.392 → 3.276 ms | 4.129 → 4.314 ms |

Each run used one warm-up, then 101 pairs for short messages and 31
pairs for large messages. Saving 100 unchanged 8 KiB messages was faster
in 49 of 62 pairs, changing the title in 43. Edits to drafts and ordinary
loads still parse the stored template. Draft times rose 11.3% and 1.4%
in the two large-message runs.

The isolated in-memory harness used the store's indexes and triggers,
a fixed clock, simplified workspace facts and no active job. The store,
SQLite 3.54.1, rusqlite and serde_json were optimized. Other dependencies
used the same development builds for both versions. The JSON build
differs from Round 10.

A separate comparison checked 360 successful saves and 1,800 rejected
ones. Results, errors, history, drafts, metadata, templates and revisions
agreed. Another 1,152 combinations covered job states, submission
epochs, drafts and read positions. The [store tests](../../../src/agent_workspace/store.rs)
include a same-length context replacement by a trigger. The ignored
benchmark measures wall time on a file-backed database.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Full-height scrolling

For frames up to 128 rows high, a delta covering every row can reuse the
publisher's live destination row table. The receiver validates the entire
delta first, then checks each patch's cell allocation and wrap bit at
its actual row index. Reordered rows work. Deleted or modified patches
and expired destinations fall back to the ordinary application path.

| Apply one delta to an immutable base | Earlier | Updated |
| --- | ---: | ---: |
| 40 × 120, scroll one line | 1,101 ns | 323 ns |
| 128 × 256, scroll one line | 3,364 ns | 824 ns |
| 128 × 256, dense redraw | 12,466 ns | 9,665 ns |
| 128 × 256, one plain row | 3,157 ns | 3,082 ns |
| 128 × 256, one decorated row | 1,114 ns | 1,287 ns |
| 128 × 256, cursor only | 133 ns | 143 ns |

All 17 scroll pairs improved at both sizes. Application avoided one
allocation of 976 or 3,088 bytes respectively. A weak reference can
retain the row table's backing allocation until the delta is dropped
even after the destination expires. It does not keep the cells alive.
On this host `Delta` and `Update` grew from 288 to 304 bytes each.
`CellFrame` stayed at 224 bytes.

The [delta example](../../../crates/jterm_engine/examples/delta_apply_baseline.rs)
ran with a thread CPU clock for these measurements. After one warm-up
pair, each of 17 paired processes averaged 20,000 applications and
drops per scenario following 128 warm-ups. Separate builds counted
allocations. The example uses a wall clock by default.

Including construction and destruction of each delta, 128-row scrolling
fell from 7,820 to 5,149 ns in the same 17-pair comparison. Requested
bytes fell from 7,184 in two allocations to 4,096 in one. Dense redraws
fell from 24,979 to 22,349 ns. A single decorated row rose from 1,381
to 1,465 ns. These measurements exclude the cost of capturing a frame.

A sequence test included offering and taking each frame, receiving
the update and acknowledging it. Each process warmed up once, then
ran 32 sequences of 128 updates starting from a full frame. At 128
rows, continuous scrolling fell from 8,265 to 5,403 ns per update,
faster in 16 of 17 pairs. Alternating scrolling with single-row edits
rose from 4,288 to 4,719 ns. In a separate receiver-only test with all
destination frames dropped before replay, time rose from 3,336 to
3,728 ns.

One-row text edits on a receiver that owns its table varied with
the workload. The initial 256-update run rose from 128 to 255 ns
at 40 rows and 242 to 345 ns at 128 rows. With 8,192 consecutive
updates these changed from 232 to 260 ns and 276 to 325 ns. Reusing
the same 256 updates for 64 replays after five warm-ups gave 114 to
121 ns and 140 to 138 ns. Each comparison used 17 pairs.

On a less busy host, another 21 pairs confirmed the cost for a short
sequence of one-row edits. Time rose from 92 to 116 ns at 40 rows and
96 to 135 ns at 128 rows. Replaying the warmed-up sequence 64 times
gave 93 to 81 ns and 104 to 106 ns respectively. The short, cold run
consistently regressed, while the warmed-up runs varied.

Randomized checks covered 3,072 full-height changes at heights from
1 to 256, including edited and expired deltas. Another 6,912 metadata
updates and 3,840 scroll updates agreed with full-frame replay.

```sh
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --round-trip
JTERM_COUNT_ALLOCS=1 cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline
```

## Picker scoring

For two-character queries and ASCII queries of 3 to 16 characters, the
picker computes the score of the literal at a word boundary. Under Skim
0.3.7 defaults, a gap can earn at most 8 boundary points minus 4 gap
points. This equals the minimum consecutive bonus. An ASCII case change
can gain two points at a camel-case boundary but costs two points.
Only column one can double the first boundary bonus.

For the 3 to 16 byte ASCII patterns, the picker can return immediately
when the first possible start is a literal match at a word boundary.
For two-character queries below the cutoff it finds the last character
with a reverse search and skips a duplicate forward scan. Both paths
stop scoring a candidate as soon as any match reaches its maximum. The
original candidate width still determines whether to use Skim's linear
fallback.

| Quick Open input | Query | Earlier | Updated |
| --- | --- | ---: | ---: |
| 20,000 generated paths | `workspace` | 6,383 µs | 1,521 µs |
| 20,000 generated paths | `module` | 5,120 µs | 1,643 µs |
| 20,000 generated paths | `src/cmd` | 1,768 µs | 1,124 µs |
| 20,000 generated paths | `ww` | 2,365 µs | 2,041 µs |
| 20,000 generated paths | `md` | 2,578 µs | 2,005 µs |
| 20,000 generated paths | `rs` | 3,198 µs | 3,398 µs |
| 20,000 generated paths | `数据` | 1,201 µs | 1,416 µs |
| 5,417 repository paths | `main.rs` | 570 µs | 430 µs |
| 5,417 repository paths | `Cargo.toml` | 444 µs | 388 µs |
| 5,417 repository paths | `picker` | 359 µs | 333 µs |
| 5,417 repository paths | `md` | 617 µs | 605 µs |
| 5,417 repository paths | `ww` | 313 µs | 330 µs |
| 5,417 repository paths | `a` | 943 µs | 981 µs |

The release harness kept 24 results and checked their order after every
search. We used one warm-up and 15 pairs on the [generated paths](../../../src/vim9_benchmarks.rs)
and 41 pairs on the output of `git ls-tree -rz --name-only 223b4a1`.
Every generated path begins with `workspace/module_`. Both of those
word matches improved in all 15 pairs. The `md` query improved in only
nine of 15 pairs on generated paths and 21 of 41 on repository paths.
On the repository, `main.rs` improved in 33 pairs and `Cargo.toml` in 28.

| Workflow search over 1,024 entries | Earlier | Updated |
| --- | ---: | ---: |
| Metadata only, `build` | 151 µs | 30 µs |
| Metadata only, `ops` | 145 µs | 137 µs |
| 1 KiB padding, `da` | 5,158 µs | 217 µs |
| 1 KiB padding, `data` | 10,363 µs | 204 µs |
| 1 KiB padding, `aa` | 6,153 µs | 6,152 µs |
| 1 KiB padding, `at` | 4,599 µs | 4,652 µs |
| 1 KiB padding, `db` | 64 µs | 71 µs |

The [workflow fixture](../../../examples/workflow_picker.rs) keeps
15 entries. Every name starts with `build` and the padded commands
repeat `data`. This favors early termination for `build`, `da` and
`data`, which improved in all 21 pairs after one warm-up. A query
such as `at` matches inside the repeated word and still scans it.
The example reports wall time and an order hash.

We checked independent Skim scores on 2,622,880 short queries and
cutoff cases, 262,144 longer ASCII cases, 799,840 mixed cases and
196,608 comparisons targeting word boundaries and case changes.
All agreed. A full sort matched 51,200 project rankings and a fresh
workflow picker matched the results and selection after 16,384 edits.

```sh
cargo test --locked --lib picker_query
cargo test --locked --release --lib vim9::benchmarks::large_project_picker -- --ignored --nocapture
cargo run --locked --release --example workflow_picker
```

## APNG blending

For `Over` pixels the decoder now handles zero and full alpha before
unpacking channels. For partial alpha it looks up the normalized channel
values in a 1 KiB table. It keeps the order of floating-point operations
and final truncation used by `image::Pixel::blend`.

| Decode and drop | Earlier | Updated |
| --- | ---: | ---: |
| 2044 × 2044 patch, varying alpha | 162.20 ms | 124.90 ms |
| Same patch, opaque | 63.62 ms | 54.68 ms |
| Same patch, transparent | 59.65 ms | 58.33 ms |
| 64 full 512 × 256 frames, varying alpha | 282.96 ms | 240.20 ms |
| Same frames, fully transparent overlays | 70.06 ms | 58.08 ms |
| Near-full-width replacement | 43.30 ms | 47.92 ms |
| Indexed PNG with transparency, 1024 × 512 | 1.103 ms | 1.147 ms |
| Indexed PNG with transparency, 4096 × 2048 | 43.11 ms | 38.39 ms |

Both varying-alpha samples were faster in 10 of 11 paired processes.
The wide replacement and smaller indexed PNG controls were faster in
four pairs each. We rotated fixture order and alternated the two builds.
Each process hashed the pixels and delays of one warm-up decode, then
averaged two decodes and drops of preloaded bytes, or six for the
smaller still. The retained budget was 32 MiB.

The stills and wide replacement do not use the new blend routine.
In a separate comparison that linked both builds in one process,
wide replacement fell from 40.19 to 38.67 ms with eight of 16 pairs
faster. For the two indexed stills, we ran three builds (`4c81285`,
`223b4a1` and this revision) in all six orders five times. Compared
with `223b4a1`, the smaller image took 0.2% longer and the larger
image took 0.7% less time. These controls showed no consistent change.

A separate comparison checked pixels and delays byte for byte for
3,168 files containing 31,680 frames, with and without Adam7. Cases
included every palette depth, grayscale, RGB and alpha at 8 and 16
bits. Both decoders rejected truncated data and insufficient budgets.
Another 8,388,608 random color comparisons covered every pair of
foreground and background alpha bytes, with 128 samples per pair.
They agreed with the original blend operation.

The [APNG example](../../../crates/jterm_media/examples/apng_patch.rs)
can generate the 64-frame input and report retained bytes, peak RSS
on Linux and the pixel hash.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --lib over_matches_image
cargo test --locked --manifest-path "$manifest" --test apng
tmp=$(mktemp -d)
cargo run --locked --release --manifest-path "$manifest" --example apng_patch -- encode dense rgba8 "$tmp/dense.png"
cargo run --locked --release --manifest-path "$manifest" --example apng_patch -- measure "$tmp/dense.png"
```
