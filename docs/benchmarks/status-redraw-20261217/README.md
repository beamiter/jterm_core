# Status updates and frame publication, 17 December 2026

The [previous mapped experiment](../live-viewport-20261217/README.md)
found that the GTK worker captured more viewports during fast input.
This comparison measures two costs underneath that scheduler. The VT
parser is shared by the three Hosted adapters (Anvil, Forge and Aether)
and the native profiles (Ember and Frost). The incremental capture
measurements use the Hosted terminal. The GTK scheduling policy is
unchanged.

## Saving and restoring the cursor

An ESC followed by an ordinary final byte in the same feed can emit
its event directly. CSI and control strings keep their own grammar.
Split prefixes, intermediate bytes, embedded controls and charset
designations keep the state machine path. All 79 bytes in the ESC
final range are checked at every split against the engine's frozen
parser in the existing parity suite.

The [external comparison](esc-diff.rs) also exercises all 256 byte
values after ESC, interrupted UTF-8, adjacent controls, empty feeds and
cancellation. It runs both profiles, legacy and bounded behavior, both
batching settings and three small limits. The previous and final builds
produced the same trace digest across 246,744 cases and 2,446,364 parser
steps. The digest covers consumption, event debug output, raw CSI
parameters, string ownership, capture, parser snapshots and rejections.

The [status driver](../../../scripts/terminal-performance/status-redraw.rs)
writes a changing field on row two, then restores the cursor to the
first cell. The benchmark compares ESC 7 and ESC 8 around the update
against the **same sequence in the previous build**. The control
positions the cursor explicitly in both directions. A process runs
4,000 blocks of 128 updates per case after one warmup block on a
120 × 40 grid. Each block fits in a single feed. The native tests
include graphic writes and grid mutations. The host consumes callbacks
with a black box.
The standalone scanner materializes public events.

Each value is the median paired change in elapsed time for the same
input, from ten pairs of release processes on the indicated logical CPU.
Negative changes mean less time. Build order alternates within each CPU.
The host was a shared i9-14900K running Rust 1.97.1 without frequency
control or reserved CPUs. The two CPU panels ran consecutively.

| Path | Save/restore CPU 6 | CPU 28 | Direct positioning CPU 6 | CPU 28 |
| --- | ---: | ---: | ---: | ---: |
| Hosted | −20.26% | −10.12% | +0.95% | +0.33% |
| Ember native | −7.50% | −6.95% | +0.60% | +0.10% |
| Frost native | −5.86% | −6.26% | −0.04% | +0.90% |
| EmberV1 scanner | −19.12% | −14.32% | +1.62% | −0.37% |
| FrostLegacyV1 scanner | −7.66% | −8.95% | +0.31% | +0.35% |

The three terminal paths saved time in 56 of 60 paired save/restore
trials. Direct positioning was mixed. Measurements stop before PTY
scheduling, rendering or compositor feedback.

## Sparse updates and scrolling

A captured frame records the column of a previous difference as a
small search hint. When only one row needs inspection, a mismatch there
can avoid rescanning the common prefix. A miss falls through to the
normal typed comparison. Sparse delta construction can probe that
column again, including when a consumer skipped an intermediate frame.
The hint never certifies equality or contributes to frame identity.
The size of a CellFrame stayed at 224 bytes on this host.

After a width increase, a wrapped row can have trailing synthetic spaces
excluded from logical copy. Stable row positions and identical wrap flags
allow reuse of the previous immutable endpoint table when all touched
endpoints match. An edit that writes a physically identical blank still
requires that check. Scrolls and changes in layout or wrap flags keep
the full calculation.

An initial implementation carried the hint into general row comparisons.
Its full-scroll delta stage took 4.2–6.7% longer. The final version keeps
the original dense comparison and fills a complete delta directly from
the new rows when every row changed and the new frame has no underline
or annotation tables. Tests cover both directions of metadata changes,
wrap-only changes, a reverted field across skipped frames, hyperlinks,
wide glyphs, color-only edits and oversized public rows.

The [frame driver](../../../scripts/terminal-performance/frame-status.rs)
measures feed, capture and delta separately with 20 warmups and 2,000
samples per process and case. It applies sampled deltas, cross-checks
changed indices and keeps an earlier frame alive to check immutability.
Across all pairs, delivery charges and total changed rows match.
The table shows **prior → final** in nanoseconds, taking the median of
the ten process P50s. The archive also contains nearest-rank P95s.

| Case | Grid | Capture CPU 6 | Delta CPU 6 | Capture CPU 28 | Delta CPU 28 |
| --- | --- | ---: | ---: | ---: | ---: |
| Status digits | 155 × 55 | 532.5 → 503 | 54 → 36 | 790 → 757 | 88.5 → 70.5 |
| Status digits | 256 × 128 | 1012 → 998 | 55 → 37.5 | 1479.5 → 1467.5 | 90.5 → 74 |
| Late character | 155 × 55 | 686 → 515.5 | 189.5 → 36 | 984 → 759.5 | 283 → 70.5 |
| Late character | 256 × 128 | 1253.5 → 992.5 | 285 → 37 | 1811.5 → 1460.5 | 427.5 → 72.5 |
| Late color | 155 × 55 | 686 → 515.5 | 189.5 → 36 | 979.5 → 754 | 281 → 69.5 |
| Late color | 256 × 128 | 1241 → 994 | 282.5 → 37 | 1803.5 → 1457.5 | 422 → 72.5 |
| Moving color | 155 × 55 | 657 → 643 | 164 → 36 | 927.5 → 941 | 237 → 70.5 |
| Moving color | 256 × 128 | 1215.5 → 1205.5 | 260.5 → 37 | 1760.5 → 1770 | 378 → 74 |
| Widened screen | 155 × 55 | 1304.5 → 584.5 | 66.5 → 39 | 2094 → 938 | 90 → 51 |
| Widened screen | 256 × 128 | 3013 → 1101 | 100 → 39.5 | 4809.5 → 1898 | 143 → 52 |
| Full scroll | 155 × 55 | 510.5 → 499.5 | 674.5 → 443 | 767.5 → 748.5 | 890 → 655.5 |
| Full scroll | 256 × 128 | 973 → 973 | 1465 → 916 | 1644.5 → 1607 | 2253 → 1545 |
| Full-row color | 155 × 55 | 515.5 → 520 | 37.5 → 37 | 773 → 770 | 74 → 77 |
| Full-row color | 256 × 128 | 984 → 984.5 | 38 → 38 | 1450 → 1475 | 74.5 → 79.5 |
| Identical rewrite | 155 × 55 | 369 → 343 | 25.5 → 25 | 580 → 600 | 34 → 34.5 |
| Identical rewrite | 256 × 128 | 539.5 → 537.5 | 25 → 25 | 979 → 1008.5 | 35 → 37 |

The first draft's scrolling slowdown is absent in the final delta stage.
The feed stage alone was still 6.0–6.4% slower for the scroll workload
on CPU 28. Small changes in the opposite direction on other workloads
do not cancel this regression. Identical rewrites and full-row color
changes have mixed results. Stage medians cannot be added to infer
end-to-end latency.

## Replay and graphics checks

The [eight stored PTY streams](../visible-and-history-20261217/README.md)
were also replayed on CPU 28. Each stream ran in six alternating pairs
with at least 2 MiB per process. The per-packet witness and all timed
output checks matched. For each stream we divided the median process
CPU time of the final build by that of the baseline. Geometric means
across streams were 0.990 for feed alone and 0.987 for a consumer
requesting a delta every eight packets. The feed ratios ranged from
0.970 to 1.011. This separate check overlapped other tests on the host.
The results do not establish a general throughput gain.

A separate run used both GL and Vulkan on a GeForce RTX 4090 D with
driver 570.153.02. Twelve private Weston processes ran the previous
burst and stream probes at 60, 120 and 240 Hz. All 720 Wayland
presentation receipts passed the existing text, cursor, timestamp and
refresh checks. Another offscreen replay matched 960 previously recorded
pixel fingerprints. These are functional checks on the final build.
The CPU percentages above exclude compositing, display scanout and
keyboard dispatch.

## Verification

From the repository root, verify the [recorded trials](measurements.zip)
and [source hashes](sources.sha256) using Python 3.11 or newer.

```sh
report=docs/benchmarks/status-redraw-20261217
sha256sum -c "$report/sources.sha256"
python3 -B "$report/check.py"
```

The checker verifies trial order and CSV digests, recomputes the paired
figures from process samples, and validates the hardware reports and
stored capture summaries. Per-process frame percentiles are recorded
by the Rust probe. The archive's `initial/` directory preserves the
earlier experiment with a slower scroll delta. Apply `first.patch.gz`
to a fresh copy of the final engine to restore that experiment.
`native-original.patch` restores the preceding native probe before
its host constructor was shared with the new status driver.

To repeat the comparison on Linux, run the following commands with two
available logical CPUs. The [build script](build.sh) applies the
[reverse patch](baseline.patch.gz) in a new copy of the engine. It
uses separate Cargo target directories and rejects identical status
or frame executables. The release flags and the probe source are the
same for both builds. On this machine both sets of timed binaries
reproduced byte for byte. The untimed trace executable embeds its source
path, so its digest can change after moving it.

```sh
work=$(mktemp -d)/build
bash "$report/build.sh" "$work"
python3 -B "$report/pairs.py" "$work/base" "$work/final" "$work/measurements" --cpus 6 28
python3 -B "$report/check.py" "$work/measurements"
python3 -B scripts/terminal-performance/observe-panel.py \
  --baseline "$work/base/observe-native" --candidate "$work/final/observe-native" \
  --suite captures --trials 6 --mib 2 --cpu 28 --output "$work/replays.json"
```

Follow the [private compositor setup](../mapped-and-search-20261217/README.md#verify-and-replay)
to rerun the mapped probe with `--burst` or `--stream` and
`--refresh-mhz` set to 60000, 120000 or 240000.
