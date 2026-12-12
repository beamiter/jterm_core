# Hosted VT · multilingual palette and repeated rows

This is the third snapshot. The [palette follow-up](../hosted-paint-20261212/README.md)
identifies its source patch and uses it as the baseline for the next
comparison. Reconstruct this snapshot before checking its engine manifest.

The ordinary build led the two pinned peers in **32 of 32** comparisons on
the original eight captures after pooling two 12-trial runs. It led in all
eight comparisons on two new localized captures. On four close workloads,
longer runs of at least 32 MiB kept the lead over Ghostty by 2.1% to 17.3%.
These results describe core feed throughput on one shared machine. They
exclude post-feed extraction, keyboard latency, painting, GPU work and
compositing. They cannot establish an overall terminal ranking.

The reference for changes within Jterm is the [second
snapshot](../hosted-archive-20261212/README.md). The release uses the
[measured sources](engine.sha256), the same adapter and ordinary Rust
release profile. See [build identities, input manifests and load](provenance.json).

## What changed

* The palette scanner uses the same pinned two-byte, single-column
  letters as the streaming parser. It keeps intervening ASCII in one span.
  Checked V10 history rows allow these glyphs, including after ASCII
  labels. The history-free writer can omit the archive proof.
* Within a feed, rows derived from one painted source may differ at
  certified ASCII graphics and complete core Han glyphs. Han replacements
  check the original scalar, head, continuation, width and annotations.
  The byte-only edit list stays small. A separate wider edit list is
  tried when the second line cannot reuse the byte-only form.
* A group of verified copies can share an archive template's style and
  geometry checks. Group identity fits in the existing 22-byte certificate
  slot. Individual text edits, ordinary cell mutations and resizing retire
  stale evidence. The reused template still checks each changed scalar and
  the storage admission bound.
* Erasing a row with at most four annotations computes a bit per entry.
  The sorted hits identify the interval to remove. A miss keeps the
  previous shared allocation intact. Tests compare 34,816 combinations of
  columns and ranges with the general eraser.

## Original panel

Every comparison covers a particular capture, core and history choice.
Throughput is input MiB divided by median process CPU seconds in the feed
interval. A lead is simply a higher median. The merged column uses all
24 raw durations per implementation. The paired column takes the median
of the within-trial reference-to-candidate CPU time ratios.

| Groups led by Jterm | First 12 | Second 12 | Merged 24 | Paired 24 |
| --- | ---: | ---: | ---: | ---: |
| Ordinary vs libghostty-vt | 31 | 32 | 32 | 32 |
| Ordinary vs libvte | 32 | 32 | 32 | 32 |
| Ordinary vs previous | 24 | 24 | 25 | 24 |
| Tracked vs previous tracked | 24 | 23 | 26 | 24 |

The first run put retained jq on CPU 10 behind Ghostty by 8.8%, while the
second put it ahead by 4.9%. This was the only change of order vs Ghostty.
The smallest pooled lead over Ghostty was 2.6% for retained ripgrep on CPU
10. Jterm led Ghostty in at least 17 of the 24 individual trials in every
group. Small gaps can change with host scheduling, frequency and shared
caches.

Compared with the previous Jterm build, the median change across ordinary
groups was +3.1% pooled and +3.0% paired. Seven pooled ordinary comparisons
slowed down. The largest decline was 4.3% on retained ripgrep context on CPU
10. The tracked GNU grep `ne` retained result on CPU 10 illustrates the
effect of pooling distinct speed ranges. The two runs slowed by 3.3% and
1.5%. The pooled change was −19.8% and the paired change was −1.9%.
The tracked profile slowed by at most 3.81% in the paired comparisons.

### P-core 10 · [first](main-panel-10.json) · [second](main-replicate-10.json)

| Capture | Saved | Previous | Jterm | Ghostty | libvte | Tracked before | Tracked now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 0 | 788.04 | 842.90 | 174.40 | 152.70 | 806.03 | 848.75 |
| GNU grep `ne` | 0 | 517.27 | 559.46 | 149.29 | 112.28 | 519.07 | 563.20 |
| ripgrep | 0 | 730.83 | 757.58 | 306.45 | 237.10 | 742.64 | 749.92 |
| ripgrep context | 0 | 725.15 | 777.96 | 269.90 | 196.53 | 708.11 | 755.47 |
| jq | 0 | 453.11 | 512.33 | 220.47 | 142.84 | 445.57 | 503.29 |
| Cargo tree | 0 | 527.24 | 533.17 | 244.55 | 200.43 | 518.53 | 531.32 |
| Git diff | 0 | 783.93 | 798.19 | 285.02 | 180.92 | 720.37 | 725.33 |
| Git word diff | 0 | 886.94 | 874.70 | 413.28 | 167.09 | 843.98 | 849.42 |
| GNU grep | 360 | 486.26 | 493.14 | 173.99 | 95.44 | 481.64 | 483.73 |
| GNU grep `ne` | 360 | 453.82 | 453.02 | 252.36 | 93.13 | 430.76 | 345.50 |
| ripgrep | 360 | 370.08 | 365.92 | 356.73 | 112.39 | 364.67 | 363.02 |
| ripgrep context | 360 | 433.98 | 415.21 | 283.97 | 102.94 | 429.19 | 415.96 |
| jq | 360 | 239.58 | 253.09 | 242.62 | 89.82 | 241.86 | 258.95 |
| Cargo tree | 360 | 278.63 | 276.28 | 265.70 | 105.52 | 283.18 | 277.52 |
| Git diff | 360 | 378.82 | 391.16 | 359.95 | 110.35 | 366.52 | 378.84 |
| Git word diff | 360 | 506.79 | 529.30 | 457.20 | 122.94 | 500.80 | 527.53 |

### E-core 26 · [first](main-panel-26.json) · [second](main-replicate-26.json)

| Capture | Saved | Previous | Jterm | Ghostty | libvte | Tracked before | Tracked now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 0 | 495.53 | 514.64 | 101.00 | 94.16 | 492.75 | 513.40 |
| GNU grep `ne` | 0 | 491.36 | 536.03 | 140.83 | 108.51 | 490.59 | 528.74 |
| ripgrep | 0 | 436.63 | 454.98 | 183.20 | 140.82 | 429.71 | 465.27 |
| ripgrep context | 0 | 431.24 | 471.68 | 152.28 | 115.55 | 419.50 | 465.61 |
| jq | 0 | 282.06 | 323.63 | 117.57 | 83.91 | 274.70 | 313.56 |
| Cargo tree | 0 | 317.77 | 324.01 | 138.72 | 114.66 | 313.06 | 330.60 |
| Git diff | 0 | 505.14 | 519.96 | 185.32 | 103.67 | 461.25 | 489.76 |
| Git word diff | 0 | 551.97 | 559.05 | 248.47 | 97.85 | 523.47 | 543.05 |
| GNU grep | 360 | 313.55 | 308.89 | 105.30 | 64.54 | 312.20 | 301.18 |
| GNU grep `ne` | 360 | 302.35 | 299.48 | 157.35 | 67.84 | 307.68 | 297.63 |
| ripgrep | 360 | 243.27 | 244.46 | 206.98 | 75.66 | 239.66 | 244.69 |
| ripgrep context | 360 | 279.17 | 282.46 | 164.07 | 69.32 | 273.70 | 279.42 |
| jq | 360 | 149.43 | 154.39 | 130.54 | 58.69 | 151.51 | 160.29 |
| Cargo tree | 360 | 158.07 | 159.28 | 148.30 | 66.95 | 161.66 | 162.29 |
| Git diff | 360 | 224.95 | 239.71 | 229.25 | 70.49 | 224.38 | 237.52 |
| Git word diff | 360 | 307.33 | 317.87 | 273.59 | 76.52 | 309.07 | 327.87 |

## Additional multilingual captures

The [capture script](localized.py) generated 512 build records with Latin,
Greek, Cyrillic and Han text, decomposed accents and emoji. Real jq and GNU
grep produced the colored [JSON output](locale-jq.bin.gz) and [search
output](locale-grep.bin.gz) through a PTY. The build records are synthetic. The [input and program hashes](capture.json)
and unmodified compressed output files allow independent replay. These
two cases informed optimization and are reported separately from the
eight original captures.

Both runs led both peers on all eight comparisons. Raw samples cover CPU
10 [first](extra-panel-10.json) and [second](extra-replicate-10.json) and
CPU 26 [first](extra-panel-26.json) and [second](extra-replicate-26.json).

| CPU | Capture | Saved | Previous | Jterm | Ghostty | libvte | Jterm change |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | Multilingual jq | 0 | 242.32 | 590.33 | 215.28 | 144.93 | 2.44× |
| 10 | Multilingual jq | 360 | 129.14 | 316.09 | 235.45 | 93.63 | 2.45× |
| 10 | Multilingual grep | 0 | 81.11 | 314.49 | 184.36 | 147.92 | 3.88× |
| 10 | Multilingual grep | 360 | 58.53 | 210.93 | 191.77 | 101.30 | 3.60× |
| 26 | Multilingual jq | 0 | 159.35 | 358.15 | 117.28 | 83.82 | 2.25× |
| 26 | Multilingual jq | 360 | 84.70 | 189.97 | 127.89 | 59.33 | 2.24× |
| 26 | Multilingual grep | 0 | 56.19 | 205.07 | 111.18 | 89.36 | 3.65× |
| 26 | Multilingual grep | 360 | 38.32 | 130.81 | 115.91 | 65.68 | 3.41× |

## Longer retained runs

The [long replay](long-replay.py) takes the first whole-capture count at
or above 32 MiB leaving the required 360 rows in the pinned Ghostty build.
Each CPU used 12 rotated trials, with the same projection checks. These
[CPU 10](long-10.json) and [CPU 26](long-26.json) times are independent
of the 24-sample results above.

| CPU | Capture | Copies | Previous | Jterm | Ghostty | libvte | vs Ghostty |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | jq | 117 | 249.63 | 268.17 | 254.32 | 99.41 | +5.45% |
| 10 | Git diff | 58 | 378.70 | 394.34 | 366.81 | 122.66 | +7.51% |
| 10 | ripgrep | 468 | 398.85 | 394.88 | 386.79 | 123.23 | +2.09% |
| 10 | Cargo tree | 3474 | 282.89 | 282.97 | 274.23 | 107.21 | +3.19% |
| 26 | jq | 117 | 156.72 | 163.17 | 140.52 | 64.45 | +16.12% |
| 26 | Git diff | 58 | 235.88 | 246.57 | 235.52 | 80.87 | +4.69% |
| 26 | ripgrep | 468 | 263.89 | 263.16 | 224.37 | 81.89 | +17.29% |
| 26 | Cargo tree | 3474 | 167.20 | 168.92 | 158.45 | 70.80 | +6.61% |

## History capacity and read costs

The [original](main-history.json) and [multilingual](extra-history.json)
history checks compare cells, annotations, copy boundaries and viewport
projections at widths 120, 64, 19, 1 and 138. They also cover the full
common tail under the 8 MiB history budget. All 60 checks matched. Each
profile and input was replayed with 1, 7, 31, 127, 511 and 4096-byte
chunks. All 120 partitions preserved the same state and retained charge
within their configuration. The table shows ordinary retained row counts.
Tracked counts were identical except for multilingual grep, where 16,545
became 44,537. Charged storage excludes unused container capacity and other
process memory.

The [read probe](../../../scripts/terminal-performance/styled-history-read.py)
ran 12 alternating pairs in fresh processes per profile on CPU 24 with
16,000 retained rows. Each process warms the three operations once. Export
writes all retained and visible text into reused storage four times. Page
and Project each read all history in 40-row pages, the latter with a warm
reflow layout. The [original](main-reads.json) and [additional](extra-reads.json)
samples verify SHA-256, byte counts, page boundaries and row extents for
all 480 processes. Feed, copying projected text for verification, file I/O
and hashing are outside read timing. Percentages below measure median
CPU time changes, with negative values indicating faster reads.

| Capture | Previous rows | New rows | Export | Page | Project | Export tracked | Page tracked | Project tracked |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 70,913 | 70,913 | -0.43% | -0.38% | +2.28% | +2.09% | +0.07% | +2.17% |
| GNU grep `ne` | 70,913 | 70,913 | +1.24% | +0.29% | +2.07% | +0.95% | -0.27% | +2.86% |
| ripgrep | 59,371 | 59,371 | +3.02% | -0.26% | +0.49% | +3.14% | +0.23% | +3.24% |
| ripgrep context | 71,455 | 71,455 | -0.57% | -0.08% | +3.54% | -1.75% | +0.87% | +2.11% |
| jq | 82,282 | 84,640 | -4.29% | +1.41% | +1.13% | -5.04% | +0.92% | +2.14% |
| Cargo tree | 62,448 | 63,732 | -3.14% | -1.81% | -1.31% | -3.23% | -0.81% | -0.49% |
| Git diff | 28,428 | 28,428 | -3.08% | -1.38% | -1.79% | -1.80% | -0.04% | +0.21% |
| Git word diff | 22,951 | 22,951 | -4.31% | -0.94% | -1.38% | -2.78% | -1.36% | -0.80% |
| Multilingual jq | 56,625 | 84,262 | -42.74% | -0.76% | -6.27% | -44.49% | -0.81% | -6.37% |
| Multilingual grep | 16,524 | 44,379 | -57.47% | -8.53% | -19.83% | -57.24% | -6.16% | -16.24% |

## Synthetic controls

The [31 deterministic inputs](controls.json) ran for ten pairs of at
least 12 MiB on CPU 22. Twenty improved. The ten selected cases below
also ran for 12 pairs of at least 16 MiB on [CPU 12](controls-12.json)
and [CPU 28](controls-28.json). The numbers are paired throughput changes
against the second snapshot. The largest repeatable losses here were in
the high-variation fixed fields workload.

| Case | CPU 22 | CPU 12 | CPU 28 |
| --- | ---: | ---: | ---: |
| `unicode-redraw` | +0.94% | +0.63% | +0.33% |
| `fixed-shape-fields` | +45.58% | +49.30% | +45.11% |
| `fixed-shape-entropy` | -2.54% | -4.07% | -1.98% |
| `sustained-history-clusters` | +10.32% | +9.44% | +10.17% |
| `cluster-entropy-history` | +0.20% | -1.80% | +0.52% |
| `mixed-emoji-history` | +5.46% | -1.11% | +5.02% |
| `sustained-history-mixed-emoji` | -0.20% | -1.23% | +1.30% |
| `sustained-history-changing-utf8` | +6.46% | +10.68% | +7.18% |
| `sustained-history-changing-styled-utf8` | +28.54% | +30.75% | +27.32% |
| `retained-cjk` | +26.18% | +20.57% | +26.37% |

## Interpretation and validation

The 6,336 timed replays rotate six profiles equally. The original series
contains 4,608, the multilingual series 1,152 and the longer series 576.
Each uses a 120-column, 40-row terminal and 4096-byte feed chunks. The
tracked Jterm profile enables primary reflow, explicit space tracking,
command observation, underline colors, hyperlinks and device answers.
There is no active OSC 133 command capture. The ordinary and tracked Jterm
projections must both reproduce the previous version. Jterm, Ghostty and
libvte must agree on cursor, text and nonblank column heads. Jterm and
Ghostty also compare styles, decorated blanks and all background columns.
The comparison requires the complete 360-row overlap plus 40 live rows.
Ghostty may retain earlier pages because its limit is page-based.

Jterm and libghostty-vt 1.1.1-dev+90c6085 feed synchronously in grapheme
mode. libvte 0.84.1 uses a realized GTK3 widget on Xvfb and a GLib barrier.
The logical CPUs on this shared i9-14900K ran concurrently. CPU 10 has an
SMT sibling. Per-process CPU clocks exclude time off CPU but still reflect
frequency and resource contention. The results apply to these particular
builds and inputs. Broader application coverage, latency and renderer
measurements are still needed.

The engine passed 1,588 tests including doctests and three additional
[stress probes](../hosted-streaming-20261212/stress.rs). Checks included
formatting, strict Clippy and rustdoc, Rust 1.86 all targets, engine-only
dependency boundaries and 100 performance-script tests. Nine [Vim
prefixes](../hosted-archive-20261212/vim-checkpoints.json) reproduced the
earlier projection hashes and cursor positions. Runtime checks covered
214 unit tests, the separate terminfo profile, 29 PTY tests and one
child-wait test. The protocol passed 13 tests.

GTK 4.14.5 passed 24 selected display tests on Xvfb. During parallel
replay the ordinary GTK library suite reported 72 passes and a workspace
file-notification timeout, also seen on four retries. A fresh process
under the shared user received EMFILE from inotify initialization. The
same compiled suite passed all 73 tests twice for each build in a separate
container user. After replay, the original user could create file watches
again and the same suite passed twice, with unchanged timeout and limits.

Three existing cross-repository checks remain open for selection handling
in Ember and Frost and synchronized output in Ember. The earlier [Ember
title discrepancy](../hosted-streaming-20261212/README.md#frontend-compatibility)
was not rerun. Neither frontend repository was modified.

## Reproduction

The [summary](summary.py) reads the saved timings, checks the projection
identities across runs and recomputes pooled and paired results. Run it
directly with Python 3. The [localized runner](localized.py) replays the
frozen bytes by default. Its optional `verify` command regenerates both
PTY streams using the installed jq and GNU grep.

For fresh measurements start at the repository root with the candidate
already applied. The previous snapshot is the cumulative patch
`jterm-core-vte-archive-20261212.patch` from the comparison bundle. Set
`BASELINE_PATCH` to its absolute path and `GHOSTTY` and `VTE` to the pinned
executables in [provenance](provenance.json). Use separate build directories.
The commands below run serially. Adjust CPU numbers for other hosts.

```sh
set -eu
work=$(mktemp -d)
base=9da5aa3d6d798f659c4a6797178dab0ec9ae616c
engine=crates/jterm_engine
scripts=scripts/terminal-performance
report=docs/benchmarks/hosted-multilingual-20261212
previous=docs/benchmarks/hosted-archive-20261212
echo "c06781e6c613752bc35c70d11cfb5069f0284c74c9d1ace8012a4f821c2af761  $BASELINE_PATCH" | sha256sum -c -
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
for cpu in 10 26
do
    set -- --cpu "$cpu" --trials 12 --baseline "$work/baseline-peer" \
        --jterm "$work/candidate-peer" --ghostty "$GHOSTTY" --libvte "$VTE"
    for run in panel replicate
    do
        xvfb-run -a python3 "$scripts/styled-captures.py" "$@" --output "$work/main-$run-$cpu.json"
        xvfb-run -a python3 "$report/localized.py" feed "$@" --output "$work/extra-$run-$cpu.json"
    done
    xvfb-run -a python3 "$report/long-replay.py" "$@" --output "$work/long-$cpu.json"
done
set -- --baseline "$work/baseline/release/libjterm_engine.rlib" \
    --candidate "$work/candidate/release/libjterm_engine.rlib"
python3 "$scripts/styled-history-check.py" "$@" --output "$work/main-history.json"
python3 "$report/localized.py" history "$@" --output "$work/extra-history.json"
python3 "$scripts/styled-history-read.py" "$@" --cpu 24 --trials 12 --output "$work/main-reads.json"
python3 "$report/localized.py" reads "$@" --cpu 24 --trials 12 --output "$work/extra-reads.json"
set -- --baseline "$work/baseline-peer" --candidate "$work/candidate-peer"
controls=docs/benchmarks/hosted-streaming-20261212/check-controls.py
python3 "$controls" "$@" --cpu 22 --trials 10 --mib 12 --output "$work/controls.json"
for cpu in 12 28
do
    python3 "$controls" "$@" --cpu "$cpu" --trials 12 --mib 16 \
        --workload unicode-redraw --workload fixed-shape-fields --workload fixed-shape-entropy \
        --workload sustained-history-clusters --workload cluster-entropy-history \
        --workload mixed-emoji-history --workload sustained-history-mixed-emoji \
        --workload sustained-history-changing-utf8 --workload sustained-history-changing-styled-utf8 \
        --workload retained-cjk --output "$work/controls-$cpu.json"
done
```
