# Searching logs and checking media budgets

The baseline is `5f88e232`. Round 1 ends at `12df061`. Measurements used
Linux x86-64, Rust 1.101.0 and an Intel Xeon Platinum 8573C. Each pair used the
same fixture and one logical CPU, alternating which binary ran first.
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

The first short miss after a long query still costs more than the baseline
because it builds the byte set. Results vary with the text and host load.
For styled Unicode rows in eight pairs of `--short-series`, Round 2 took
8.3% longer than Round 1 in one comparison and 9.3% less time than the
baseline in another.

To repeat the comparisons, use the same `--log-series` fixture below for
all three builds. Pin each binary to one logical CPU and alternate run
order. Within each corpus, `query_index` 1 is the second search and
indices 2 through 17 are the final 16 searches.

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
cargo test --locked --lib reordered_repetitions_use_exact_alignment_at_the_full_limit
```
