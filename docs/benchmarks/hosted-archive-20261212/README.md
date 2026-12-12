# Hosted scrollback storage and history reads

This is the second snapshot in the series. The [multilingual follow-up](../hosted-multilingual-20261212/README.md)
identifies the source patch for this snapshot and shows how to reconstruct
the measured engine before running the commands below.

The ordinary engine increased median feed throughput by **15.0% with 360
retained rows** and 8.9% across all 32 comparisons against the
[previous snapshot](../hosted-streaming-20261212/README.md). These are
medians of the individual throughput changes. The tracked profile gained
6.9% across the same comparisons. The largest retained gain on the P-core
was jq at 31.0%. Both builds used the same native adapter and locked release
profile. This run uses the [engine input manifest](engine.sha256) and
[recorded builds](provenance.json).

## Reading the peer results

Each count below covers eight real PTY captures, two history settings and
two cores of one shared Intel Core i9-14900K. A lead means a higher median
MiB per process CPU second within the timed feed interval. No significance
threshold was applied. The 24-sample column pools both sets of raw intervals
per implementation before taking a median. This can change the ordering
even when two individual changes have the same sign.

| Comparisons led by Jterm | First 12 | Second 12 | Pooled 24 |
| --- | ---: | ---: | ---: |
| Ordinary vs previous | 32 | 31 | 30 |
| Tracked vs previous tracked | 26 | 28 | 27 |
| Ordinary vs libghostty-vt | 29 | 31 | 30 |
| Ordinary vs libvte | 32 | 32 | 32 |

Jterm led both peers on every history-free capture. With history, jq on
CPU 10 trailed Ghostty by 1.1% in the pooled data and was slower in both
runs. Git diff on CPU 26 trailed by 1.1% overall, but the order reversed in
the second run. Ripgrep on CPU 10 also changed order, from 7.1% behind to
5.3% ahead. The two ordinary regressions against the previous Jterm build
were Git diff with history on CPU 26 (0.13%) and Git word diff without
history on CPU 26 (0.72%). The largest tracked regression was 1.89%.

All six programs or profiles rotate through first position twice per run.
Each trial feeds at least 8 MiB in 4096-byte chunks to a 120 × 40 terminal.
The 4,608 timed replays include live state updates and history maintenance.
The synchronous Jterm and libghostty-vt 1.1.1-dev+90c6085 adapters enable
grapheme mode. The GTK3 libvte 0.84.1 adapter uses a realized widget under
Xvfb with a GLib completion barrier. The tracked profile enables primary
reflow, printed-space tracking, underline colors, command observation,
hyperlinks and device answers. No OSC 133 command capture was active.

The [comparison](../../../scripts/terminal-performance/styled-captures.py)
checks repeatability, text, nonblank column heads and the cursor. It also
compares nonblank style, decorated blanks and backgrounds with Ghostty.
The saved-row check requires the same most recent 360 rows plus all 40 live
rows. Ghostty's page pruning can leave extra older rows. Input delivery,
post-feed extraction, rendering and display latency are outside timing.
Scheduling, CPU frequency, cache contention and SMT on CPU 10 can affect
the readings. The results do not establish a general terminal ranking.

### P-core 10 · [first run](panel-10.json) · [second run](replicate-10.json)

| Input | Saved | Previous | Jterm | Ghostty | libvte | Tracked before | Tracked now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 0 | 777.12 | 822.59 | 180.46 | 158.98 | 769.62 | 827.21 |
| GNU grep `ne` | 0 | 829.21 | 926.77 | 255.78 | 195.40 | 835.32 | 926.25 |
| ripgrep | 0 | 741.07 | 796.00 | 329.02 | 247.11 | 719.17 | 764.26 |
| ripgrep context | 0 | 699.47 | 725.72 | 270.46 | 200.87 | 681.99 | 711.94 |
| jq | 0 | 268.66 | 328.64 | 153.96 | 102.76 | 276.06 | 304.72 |
| Cargo tree | 0 | 503.25 | 529.61 | 246.33 | 197.96 | 499.51 | 523.75 |
| Git diff | 0 | 763.49 | 765.97 | 279.05 | 173.76 | 702.62 | 701.39 |
| Git word diff | 0 | 857.08 | 862.23 | 406.54 | 161.11 | 824.42 | 837.31 |
| GNU grep | 360 | 466.34 | 530.94 | 189.69 | 106.21 | 464.96 | 526.18 |
| GNU grep `ne` | 360 | 426.46 | 511.32 | 276.13 | 107.46 | 434.80 | 515.83 |
| ripgrep | 360 | 306.38 | 390.93 | 373.80 | 116.63 | 331.31 | 392.22 |
| ripgrep context | 360 | 376.66 | 437.32 | 286.44 | 99.98 | 386.84 | 425.67 |
| jq | 360 | 187.33 | 245.41 | 248.18 | 91.99 | 195.26 | 248.00 |
| Cargo tree | 360 | 234.33 | 279.58 | 266.68 | 103.28 | 251.31 | 282.47 |
| Git diff | 360 | 361.00 | 366.02 | 350.79 | 105.46 | 351.59 | 358.50 |
| Git word diff | 360 | 484.64 | 498.31 | 451.54 | 120.61 | 489.10 | 498.36 |

### E-core 26 · [first run](panel-26.json) · [second run](replicate-26.json)

| Input | Saved | Previous | Jterm | Ghostty | libvte | Tracked before | Tracked now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 0 | 475.91 | 525.27 | 105.68 | 99.39 | 473.46 | 520.39 |
| GNU grep `ne` | 0 | 448.89 | 526.02 | 150.61 | 117.27 | 453.69 | 523.79 |
| ripgrep | 0 | 424.77 | 441.45 | 187.31 | 143.98 | 422.30 | 438.00 |
| ripgrep context | 0 | 434.46 | 439.55 | 154.36 | 116.22 | 428.64 | 429.56 |
| jq | 0 | 264.33 | 293.97 | 122.09 | 86.70 | 259.25 | 286.37 |
| Cargo tree | 0 | 308.42 | 325.95 | 143.27 | 118.03 | 308.56 | 322.46 |
| Git diff | 0 | 511.55 | 518.99 | 193.85 | 107.00 | 479.45 | 475.64 |
| Git word diff | 0 | 561.70 | 557.65 | 248.61 | 97.16 | 541.20 | 530.97 |
| GNU grep | 360 | 300.69 | 338.13 | 110.62 | 70.50 | 299.18 | 337.80 |
| GNU grep `ne` | 360 | 263.33 | 312.20 | 163.66 | 69.30 | 269.54 | 313.89 |
| ripgrep | 360 | 211.45 | 246.99 | 211.91 | 76.71 | 221.35 | 243.13 |
| ripgrep context | 360 | 265.69 | 285.28 | 169.58 | 71.53 | 267.21 | 283.43 |
| jq | 360 | 122.01 | 149.02 | 134.69 | 58.04 | 128.34 | 153.44 |
| Cargo tree | 360 | 145.88 | 162.19 | 153.80 | 67.31 | 156.30 | 165.66 |
| Git diff | 360 | 229.30 | 229.00 | 231.53 | 71.43 | 229.29 | 224.97 |
| Git word diff | 360 | 307.95 | 314.18 | 277.48 | 76.92 | 311.80 | 311.57 |

## History under pressure

A rolling palette batch now groups at most 32 rows. A certified row can
retain its foreground styles in two-byte records. Small encoded payloads
can occupy the row entry itself. Drawn-space bitmaps, continuation
coordinates and annotations retain their separate meanings. The
[history comparison](history.json) matched 48 projections including all
common retained rows under 8 MiB, 360-row pages and viewport widths
120, 64, 19, 1 and 138. All 96 partition checks agreed on state and
charges across feeds of 1, 7, 31, 127, 511 and 4096 bytes. The table
shows tracked rows. The ordinary counts were identical. The limit covers
retained entries and their backing storage, excluding spare capacity and
other process memory.

| Capture | Previous rows | New rows | Change |
| --- | ---: | ---: | ---: |
| GNU grep | 64,820 | 70,913 | +9.40% |
| GNU grep `ne` | 64,820 | 70,913 | +9.40% |
| ripgrep | 56,311 | 59,371 | +5.43% |
| ripgrep context | 66,540 | 71,455 | +7.39% |
| jq | 69,480 | 82,282 | +18.43% |
| Cargo tree | 55,307 | 62,448 | +12.91% |
| Git diff | 28,427 | 28,428 | +0.00% |
| Git word diff | 22,951 | 22,951 | +0.00% |

## Reading 16,000 retained lines

The [read benchmark](../../../scripts/terminal-performance/styled-history-read.py)
alternates two fresh processes for 12 pairs on CPU 24. Each warms the
three operations once. Export writes all retained and visible text four
times into a reused buffer. Page walks all physical history in 40-row
pages. Project walks all 40-row viewports with a warmed layout. Timed
sweeps include page destruction. Startup, feed, hashing, file I/O and
copying text from the projected pages for verification are excluded.
The separate [witnesses and raw samples](reads.json) compare SHA-256,
byte counts, page boundaries and geometry across all processes. The
runner also checks the complete page headers and UTF-8 payload lengths.

The table shows the percentage change in median process CPU time. A
negative value is faster. The last three columns enable tracking.

| Capture | Export | Page | Project | Export tracked | Page tracked | Project tracked |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | -30.20% | +3.50% | -8.54% | -29.90% | -0.63% | -8.77% |
| GNU grep `ne` | -28.49% | +2.20% | -8.65% | -29.20% | +1.17% | -7.53% |
| ripgrep | -22.05% | -5.38% | -20.71% | -22.63% | -6.02% | -14.72% |
| ripgrep context | -30.73% | +0.77% | -13.97% | -32.29% | -0.52% | -10.63% |
| jq | -43.38% | -0.13% | -3.33% | -46.26% | -1.69% | +1.23% |
| Cargo tree | -80.83% | -7.87% | -3.05% | -81.64% | -9.23% | -1.72% |
| Git diff | -72.02% | +2.29% | +2.36% | -73.19% | +0.04% | +1.17% |
| Git word diff | -73.89% | -1.99% | +1.14% | -74.43% | -0.14% | +1.73% |

All 16 exports were faster, by 22.0% to 81.6%. The largest increases in
physical page and projected viewport time were 3.50% and 2.36% respectively.
The checked short-run reader can borrow text directly. Sparse wide rows
splice grapheme replacements into the UTF-8 payload while omitting
continuation cells. More complex copy boundaries still use cell streaming.

## Controls and validation

The [31 synthetic cases](controls-cpu.json) compare with the previous
snapshot on CPU 22 using ten alternating pairs of at least 12 MiB.
Twenty-five improved. [CPU 12](repeat-12.json) and [CPU 28](repeat-28.json)
repeat six cases with 12 pairs of at least 16 MiB. Values are median
paired changes in throughput. The E-core slowdowns for high-variation
clusters and mixed emoji recur on CPU 28.

| Input | CPU 22 | CPU 12 | CPU 28 |
| --- | ---: | ---: | ---: |
| `unicode-redraw` | +7.30% | +1.84% | +7.43% |
| `fixed-shape-fields` | +4.58% | +0.04% | +4.80% |
| `sustained-history-clusters` | +2.30% | -0.75% | +3.61% |
| `cluster-entropy-history` | -4.77% | +0.50% | -4.71% |
| `mixed-emoji-history` | -3.57% | +0.61% | -3.05% |
| `sustained-history-repeated-utf8` | -2.17% | +2.85% | -0.40% |

Two additional checks use the Git base `9da5aa3d` directly on [CPU
12](original-12.json) and [CPU 28](original-28.json). Fixed-shape fields
varied from −1.67% to +2.25%. Unicode redraw was 0.23–2.57% slower.
Sustained grapheme-cluster history remained 5.73–8.83% slower, even though
changing UTF-8 and changing styled UTF-8 history improved on both CPUs.

The engine passed 1,574 tests including doctests, three additional
[stress cases](../hosted-streaming-20261212/stress.rs), formatting,
strict Clippy and rustdoc, the engine-only boundary and Rust 1.86 checks.
Coverage includes 79,680 generated archive comparisons and all 65,536 two-byte
record patterns. The [Vim playback](vim-checkpoints.json) compared all
nine verified input prefixes against the previous snapshot and Git base.
Each digest covers the adapter output starting with the cursor row after
removing the two time fields and their record prefix.

The performance scripts passed 100 unit tests. Runtime validation passed
214 unit tests, the separate terminfo check, 29 PTY tests and one child
wait test. All 13 protocol tests, 73 GTK library tests and 24 selected
GTK display tests passed. The display runs used Xvfb with GTK 4.14.5
and Noto Color Emoji for joined glyphs.

The full sibling boundary check still reports three failures in Ember
and Frost selection ownership and Ember's synchronized-output timer.
The [earlier Ember golden mismatch](../hosted-streaming-20261212/README.md#frontend-compatibility)
remains open. The sibling application suites were not rebuilt for this
snapshot. No frontend source was changed.

## Reproduction

Start in the current repository root. The previous snapshot is the
`jterm-core-vte-20261212.patch` in the comparison bundle. Set
`BASELINE_PATCH` to its absolute path. Set `GHOSTTY` and `VTE` to the
adapter executables in [provenance](provenance.json). Running
`python3 docs/benchmarks/hosted-archive-20261212/summary.py` checks
and recomputes the pooled rates from the four saved panels without
building or launching any terminal.

```sh
set -eu
work=$(mktemp -d)
base=9da5aa3d6d798f659c4a6797178dab0ec9ae616c
engine=crates/jterm_engine
scripts=scripts/terminal-performance
report=docs/benchmarks/hosted-archive-20261212
previous=docs/benchmarks/hosted-streaming-20261212
echo "88093ea9bd2ffbc3e45886ecf3b4112d7086c1f032ed01c7dba5b7de5f123bff  $BASELINE_PATCH" | sha256sum -c -
sha256sum -c "$report/engine.sha256"
mkdir "$work/before"
git archive "$base" "$engine" docs/PARSER_PERFORMANCE_BASELINE.md \
    "$scripts/styled-app-native.rs" | tar -xf - -C "$work/before"
(cd "$work/before" && git apply "$BASELINE_PATCH" && sha256sum -c "$previous/engine.sha256")
for version in baseline candidate
do
    src=$engine
    if [ "$version" = baseline ]; then src=$work/before/$engine; fi
    CARGO_TARGET_DIR=$work/$version cargo build --locked --release \
        --manifest-path "$src/Cargo.toml" --lib --example native_peer_ingest
    dir=$work/$version/release
    rustc --edition=2021 -C opt-level=3 --crate-name styled_app_native \
        --extern jterm_engine="$dir/libjterm_engine.rlib" -L dependency="$dir/deps" \
        "$scripts/styled-app-native.rs" -o "$work/$version-peer"
done
for run in panel replicate
do
    for cpu in 10 26
    do
        xvfb-run -a python3 "$scripts/styled-captures.py" --cpu "$cpu" --trials 12 \
            --baseline "$work/baseline-peer" --jterm "$work/candidate-peer" \
            --ghostty "$GHOSTTY" --libvte "$VTE" --output "$work/$run-$cpu.json"
    done
done
cp "$report/summary.py" "$work/"
python3 "$work/summary.py"
python3 "$scripts/styled-history-check.py" \
    --baseline "$work/baseline/release/libjterm_engine.rlib" \
    --candidate "$work/candidate/release/libjterm_engine.rlib" --output "$work/history.json"
python3 "$scripts/styled-history-read.py" --cpu 24 --trials 12 \
    --baseline "$work/baseline/release/libjterm_engine.rlib" \
    --candidate "$work/candidate/release/libjterm_engine.rlib" --output "$work/reads.json"
python3 "$previous/check-controls.py" --cpu 22 --trials 10 --mib 12 \
    --baseline "$work/baseline-peer" --candidate "$work/candidate-peer" \
    --output "$work/controls-cpu.json"
for cpu in 12 28
do
    python3 "$previous/check-controls.py" --cpu "$cpu" --trials 12 --mib 16 \
        --baseline "$work/baseline-peer" --candidate "$work/candidate-peer" \
        --workload unicode-redraw --workload fixed-shape-fields --workload sustained-history-clusters \
        --workload cluster-entropy-history --workload mixed-emoji-history \
        --workload sustained-history-repeated-utf8 --output "$work/repeat-$cpu.json"
done
```

The saved panels on the two cores overlapped in time. The commands above
run serially to simplify reproduction. The output files are created once.
Choose CPUs present on the host and use a fresh output directory for a
new series. CPU numbers and throughput are host-specific.
