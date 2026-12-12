# Frame capture and scroll deltas, 12 December 2026

`4bd86b19` reused immutable cell buffers across equal adjacent rows and
used the last differing column as a rejection hint. The comparison here
is with `d619b872`. Both builds used the same
[frame scroll example](../../../crates/jterm_engine/examples/frame_scroll_baseline.rs)
from `4e474e08`.

The candidate took less time in 46 of 48 live configurations and 135
of 144 configurations overall. The reported time adds three intervals
for each sample before aggregating. They cover the capture after an
update, the capture after a one-line scroll and creation of the delta
between those frames. It excludes feeding both packets, applying
the delta, transport and rendering. A ratio below one means less time.

| CPU | Rows × columns | Capture history | Lower medians | Geometric mean ratio | Highest ratio |
| ---: | --- | --- | ---: | ---: | ---: |
| 6 | 40 × 120 | Fresh | 12/12 | 0.459 | 0.985 |
| 6 | 40 × 120 | Updated | 9/12 | 0.671 | 1.196 |
| 6 | 40 × 120 | Live | 12/12 | 0.509 | 0.984 |
| 6 | 128 × 256 | Fresh | 11/12 | 0.392 | 1.231 |
| 6 | 128 × 256 | Updated | 11/12 | 0.434 | 1.375 |
| 6 | 128 × 256 | Live | 10/12 | 0.398 | 1.163 |
| 26 | 40 × 120 | Fresh | 11/12 | 0.506 | 1.107 |
| 26 | 40 × 120 | Updated | 12/12 | 0.487 | 0.983 |
| 26 | 40 × 120 | Live | 12/12 | 0.458 | 0.938 |
| 26 | 128 × 256 | Fresh | 11/12 | 0.365 | 1.300 |
| 26 | 128 × 256 | Updated | 12/12 | 0.362 | 0.855 |
| 26 | 128 × 256 | Live | 12/12 | 0.329 | 0.989 |

Fresh starts each sample without a previous capture. Updated starts a
new terminal with a retained empty frame. Live keeps the terminal and
its last capture across alternating inputs. Each group includes empty
rows, repeated short and long rows, distinct counters at several column
positions, moving fields, groups, color-only edits, combining marks,
status text and a full screen of scrolling output.

## Selected live medians

Combined elapsed microseconds at 128 rows and 256 columns.

| Input | CPU 6 before | CPU 6 after | CPU 26 before | CPU 26 after |
| --- | ---: | ---: | ---: | ---: |
| Identical long rows | 67.6 | 55.4 | 137.4 | 47.2 |
| Counter at right edge | 143.9 | 37.9 | 175.1 | 66.4 |
| Counter at left edge | 33.2 | 38.6 | 66.8 | 61.0 |
| Status text | 32.0 | 36.3 | 68.5 | 67.7 |
| Moving field | 79.1 | 55.4 | 113.0 | 72.1 |
| Combining and underline edits | 138.1 | 54.3 | 245.8 | 65.5 |
| Color-only edits | 106.9 | 39.4 | 169.7 | 64.4 |
| Scrolling block | 84.3 | 13.9 | 148.2 | 15.1 |

CPU 6 regressed on left-edge counters and status text in this grid.
At 40 rows in updated mode it also regressed on moving fields. The
largest loss was 37.5% on CPU 6 with left-edge counters in updated mode.
Allocation history affects these cases. For identical long rows on
CPU 6 in live mode, the initial capture alone went from 27.1 to 52.7 µs,
while delta creation fell from 42.5 to 0.7 µs. The tradeoff matters for
consumers that do not request a delta.

Every delivered frame retained the same conservative byte charge as
its baseline counterpart, even when 128 identical rows shared one cell
buffer. The producer additionally caches up to 128 content bounds for
the previous frame, at most 1 KiB of entries on this 64-bit host.
This is separate from the delivery charge. The experiment does not
measure total process memory.

## Verification

[The archive](measurements.zip) contains a manifest and 48 CSV files.
Each run has 24 measured samples after four warmups for each of the 72
cases. The runner used 12 pairs of fresh processes per CPU with the
baseline first on odd pairs and the candidate first on even pairs.
Times come from Rust `Instant` on Linux x86-64. CPU 6 is a performance
core and CPU 26 an efficiency core on a shared Intel Core i9-14900K.
The tables take the median of each process's medians and weight each
input equally when computing ratios.

The adapter checks cell rows, clusters and underline runs after scrolling,
asserts zero unsupported events, and applies each delta to its base.
The verifier checks all 82,944 measurements, including the changed row
counts and delivery charges across builds. It prints each case's median
capture, scroll capture, delta and combined time in nanoseconds, followed
by the distinct cell buffer count for each build and the combined ratio.

```bash
python3.12 docs/benchmarks/hosted-frames-20261212/check.py
```

For a fresh run use Rust 1.97.1, the repository at `4e474e08` and
worktrees at the two measured revisions. Set `work` to the directory
containing `baseline` and `candidate`. Run the following from the
repository root with available logical CPU numbers.

```bash
set -eu
for build in baseline candidate; do
    tree="$work/$build"
    cargo build --locked --release --lib \
        --manifest-path "$tree/crates/jterm_engine/Cargo.toml" \
        --target-dir "$tree/target"
    rustc --edition=2021 -C opt-level=3 --crate-name frame_scroll_baseline \
        --extern jterm_engine="$tree/target/release/libjterm_engine.rlib" \
        -L dependency="$tree/target/release/deps" \
        crates/jterm_engine/examples/frame_scroll_baseline.rs -o "$tree/scroll"
done
for cpu in 6 26; do
    for pair in $(seq 1 12); do
        order="baseline candidate"
        if ((pair % 2 == 0)); then order="candidate baseline"; fi
        for build in $order; do
            taskset -c "$cpu" "$work/$build/scroll" > "$work/$cpu-$pair-$build.csv"
        done
    done
done
```
