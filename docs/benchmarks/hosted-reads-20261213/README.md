# Transient scrolling and text observation, 13 December 2026

This checkpoint covers two changes on the same shared Linux x86-64 host.
CPU 6 is a performance core of an Intel Core i9-14900K. CPU 26 is an
efficiency core. All adapters ran as fresh processes pinned to one
logical CPU with Rust 1.97.1 release libraries. The input arrives in
4096-byte packets on a 120 × 40 grid.

## Scrolling with zero saved rows

The earlier [73-case panel](../hosted-panel-20261212/README.md) showed a
loss on `ascii-scroll` when history was disabled. `cc7cd1ff` scans
printable ASCII with a signed range test, avoids scanning discarded
bottom rows and specializes transient writes. Its repaint table only
needs to be populated for a new transient batch if two sample lines
have a common body. Each reuse still checks the affected bytes.

The [scroll records](scroll.zip) cover `ascii-scroll` and all 17 scroll
controls. Ratios compare medians of process CPU throughput within each
input and then take the geometric mean across eligible inputs.

| Reference | CPU | Trials × minimum MiB | Higher medians | Ratio |
| --- | ---: | ---: | ---: | ---: |
| Immediate predecessor engine `4bd86b19` | 6 | 16 × 16 | 18/18 | 1.152× |
| Immediate predecessor engine `4bd86b19` | 26 | 16 × 16 | 18/18 | 1.157× |
| Earlier Jterm `7012bef0` | 6 | 12 × 8 | 12/18 | 1.284× |
| Earlier Jterm `7012bef0` | 26 | 12 × 8 | 15/18 | 1.410× |
| libghostty-vt | 6 | 12 × 8 | 14/18 | 1.474× |
| libghostty-vt | 26 | 12 × 8 | 16/18 | 1.642× |
| GTK3 VTE | 6 | 12 × 8 | 17/17 | 6.023× |
| GTK3 VTE | 26 | 12 × 8 | 17/17 | 7.497× |

On `ascii-scroll` the improvement over `4bd86b19` was 9.9% on CPU 6 and
21.3% on CPU 26. Relative to `7012bef0`, it was 5.0% slower on CPU 6
and 8.4% faster on CPU 26. CPU 6 was noisy, so the entire four-engine
series was repeated on that CPU with 16 trials. The repeat gave ratios
of 1.252× over `7012bef0` and 1.247× over Ghostty, each with 10/18
higher medians. `ascii-scroll` was 1.4% slower than `7012bef0` in
that repeat. Individual median absolute deviations reached 52% of
median CPU time. The available CPU 6 data do not show a stable ranking
on each input.

Peer versions and projection checks follow the earlier panel. The VTE
adapter rejected `wrap-plain` because its cursor API and the independent
report disagreed. This excludes it from that case. A zero-row history
budget is a different workload from retaining scrollback.

## Feeding while a client reads

[Reader measurements](reads.zip) compare `cc7cd1ff` and `7c12336a` with
360 saved rows allowed. A separate witness run on each input compares
both versions' complete visible and retained bytes after every packet.
It checks public frame text and reconstructs every changed frame from
its predecessor. In timed runs each operation has a fixed packet stride.
Output counts and the final text and retained byte digests must match
for both builds in every pair.

Each profile includes all 12 default streams from `observe-panel.py`,
eight alternating pairs per stream and at least 4 MiB per trial. The
throughput ratio uses thread CPU time for feed and requested reads
together. Latency ratios use elapsed wall time for the operation alone.
The runner takes the median of each process's p50 or p95, then computes
the geometric mean of the per-input ratios. A lower latency ratio is
better. The delta profile captures a frame and generates a delta when
its stamp changes. Display and transport are outside the measurement.

| CPU | Operation | Packet stride | Higher throughput | Throughput | p50 latency | p95 latency |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 6 | Feed only | — | 6/12 | 1.003× | — | — |
| 26 | Feed only | — | 4/12 | 0.998× | — | — |
| 6 | Visible text | 1 | 12/12 | 2.057× | 0.154× | 0.180× |
| 26 | Visible text | 1 | 12/12 | 2.151× | 0.155× | 0.170× |
| 6 | Visible text | 16 | 12/12 | 1.095× | 0.162× | 0.206× |
| 26 | Visible text | 16 | 12/12 | 1.099× | 0.167× | 0.214× |
| 6 | Retained export | 8 | 7/12 | 1.054× | 0.734× | 0.745× |
| 26 | Retained export | 8 | 9/12 | 1.064× | 0.767× | 0.786× |
| 6 | Frame delta | 8 | 5/12 | 0.994× | 1.016× | 0.990× |
| 26 | Frame delta | 8 | 7/12 | 1.005× | 0.996× | 1.000× |

An export can still take longer on individual streams. CPU 6 had
a minimum throughput ratio of 0.849× on export. The most consistent
benefit was visible text, especially for clients reading every packet.

## Verification and replay

Run `python3.12 docs/benchmarks/hosted-reads-20261213/check.py` from the
repository root. The checker validates both archive digests, regenerates
the inputs and recomputes the summary tables.

Build the [common adapter](../../../scripts/terminal-performance/README.md#hosted-ingestion-controls-and-transcript-anchors)
for the scroll tests. Select `--saved-rows 0`, `--suite all`, and
`--case ascii-scroll` plus one `--case` for each entry in `scroll_inputs`.
The four-engine runs include `--match-history`. The Jterm-only runs
compare `4bd86b19` directly with `cc7cd1ff`.

For reader runs, check out `cc7cd1ff` and `7c12336a` as `baseline` and
`candidate` under a directory named by `work`. From the repository at
`5afa428f` use the same adapter source for both.

```bash
set -eu
scripts=scripts/terminal-performance
for build in baseline candidate; do
    tree="$work/$build"
    cargo build --locked --release --lib \
        --manifest-path "$tree/crates/jterm_engine/Cargo.toml" \
        --target-dir "$tree/target"
    rustc --edition=2021 -C opt-level=3 --crate-name observe_native \
        --extern jterm_engine="$tree/target/release/libjterm_engine.rlib" \
        -L dependency="$tree/target/release/deps" \
        "$scripts/observe-native.rs" -o "$tree/observe"
done
for cpu in 6 26; do
    python3.12 "$scripts/observe-panel.py" --cpu "$cpu" \
        --baseline "$work/baseline/observe" --candidate "$work/candidate/observe" \
        --output "$work/live-$cpu.json"
done
```
