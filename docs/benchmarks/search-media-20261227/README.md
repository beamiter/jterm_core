# Searching logs and checking media budgets

These measurements compare `5f88e232` with the changes in this tree on
Linux x86-64, Rust 1.101.0, Intel Xeon Platinum 8573C. Each pair used the
same fixture and one logical CPU, alternating which binary ran first.
The machine was shared. The timings cover individual core operations and
exclude native UI work.

## Literal search across 32,000 log rows

Each row contains a distinct trace ID. Two sequences start with a long
and a short miss in opposite orders, followed by the same 16 searches.
The table shows median thread CPU milliseconds over 24 paired release
runs. Each run starts with fresh history. Setup is outside the timer.
All 36 CSV rows per pair agreed on every field except the two clocks.

| Queries | Earlier | Updated | Change |
| --- | ---: | ---: | ---: |
| Long first, all 18 | 18.762 | 14.706 | −21.6% |
| First short miss after a long query | 1.498 | 2.640 | +76.2% |
| Long first, last 16 | 13.456 | 8.279 | −38.5% |
| Short first, all 18 | 20.638 | 14.835 | −28.1% |
| Short first, last 16 | 14.246 | 8.569 | −39.9% |

The first short miss spends extra time recording the set of bytes in each
densely sampled window. Future searches can reject windows without decoding
their rows. The benefit depends on the workload. In eight paired runs of
`--short-series`, total CPU time for styled, mixed Unicode rows changed from
13.304 to 13.430 ms (+1.0%).

## GIF budget

The two-color GIF contains 32 full 512 × 256 frames. Its 123,316 compressed
bytes require 16,777,216 bytes of retained RGBA. With one byte less than
that budget both versions rejected the whole animation. The median time per
rejection fell from 41.621 ms to 0.019 ms because the new decoder checks
the compressed blocks before allocating the frames.

Each of seven paired runs timed ten calls after a warm-up, using wall time.
The earlier rejection samples ranged from 28.052 to 63.272 ms and the new
ones from 0.017 to 0.033 ms. With the exact budget, both versions returned
all the frames. Those timings varied too much to infer a speedup on valid
clips.

## Reproduction

Run these commands at the repository root. For the earlier revision copy
only the two example files into the corresponding crate directories before
building. Compare the same corpus on the same machine. For history sum
`thread_cpu_ns` per corpus in each run, then take the median. For GIF divide
`wall_ns` by the iteration count.

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example history_operation_baseline -- --log-series
cargo run --locked --release --manifest-path crates/jterm_media/Cargo.toml \
  --example gif_budget
```

## Search and comparison correctness

Two deterministic tests exercise changes that are visible even without
timers. The first places two records with both required body phrases behind
4096 newer partial matches. The records must appear on consecutive pages
when the page size is one, excluding hits from another conversation. The second
swaps two runs of 2048 repeated lines. A shortest edit script retains one
run, with 2048 insertions and 2048 deletions.

```sh
cargo test --locked --lib mandatory_body_phrases_narrow_before_the_scan_limit
cargo test --locked --lib reordered_repetitions_use_exact_alignment_at_the_full_limit
```
