# Palette painting, dense wide history and GTK latency

Compared with the [previous engine](../hosted-multilingual-20261212/README.md),
the ordinary build increased median throughput across the original 32
comparisons by 5.1%. It improved in 24 of the 32 comparisons. Both 12-trial
runs led both peer builds on all 32. The measured scope is feeding PTY
captures and updating the live grid and bounded history on one i9-14900K.

The [raw measurements](measurements.zip) include both complete runs and
the additional tests below. [Build identities](provenance.json) tie the
[engine sources](engine.sha256) to the binaries. The first attempt at the
second panel was terminated with status 143 before its JSON receipts were
written. Both incomplete runs were discarded and repeated with identical
parameters and binaries.

## Changes

* A three-byte span holds a checked offset, length and one-byte pen. The
  lower five pen bits encode the foreground. The remaining bits preserve
  bold, dim and protection. The live writer uses an immutable 4 KiB table,
  and the short archive uses the same color and rendition codes as before.
* Replacing repeated input slice references with relative offsets keeps
  the plan within 64 bytes for up to 16 spans, down from 128 bytes for 12
  spans on x86-64. The batch still holds at most 32 lines. Full ASCII
  lines and empty CRLFs between colorized lines can stay in the batch.
  Carriage return and line feed preserve the pen and the most recent
  printed character. Incomplete or unsupported sequences fall back before
  their bytes are committed.
* Narrow UTF-8 rows collect drawn spaces in individual bytes and assemble
  the bitmap once. Dense wide templates check the suffix and size limit
  and can rewrite the text after twelve changes even for a certified row.
  The old certified branch abandoned the template at the thirteenth
  change. The cap on edits in the input batch remains sixteen.

## Application replay

The original eight and two localized captures are reported separately.
Each profile takes its turn at the front of the six-program rotation.
The terminal has 120 columns and 40 rows. Each replay feeds at least 8 MiB
using 4096-byte chunks. The ordinary and tracked Jterm adapters both
reproduce the previous complete projection. The three engines agree on
cursor, text and nonblank column heads. Ghostty and Jterm also compare
nonblank style, decorated blanks and all background columns. Retained
runs require all 360 recent saved rows and 40 live rows. Ghostty may
retain additional older pages. Memory and eviction schedules differ.

Rates use MiB per process CPU second inside the feed interval. The
following tables pool 24 raw durations before taking a median. Paired
changes divide each reference time by the Jterm time from the same
six-program trial before taking a median. Small differences may vary
with frequency, SMT and other work on this shared host.

| Comparisons led by ordinary Jterm | Prior build | Ghostty | libvte |
| --- | ---: | ---: | ---: |
| Original first | 20/32 | 32/32 | 32/32 |
| Original second | 22/32 | 32/32 | 32/32 |
| Original merged | 24/32 | 32/32 | 32/32 |
| Localized first | 5/8 | 8/8 | 8/8 |
| Localized second | 7/8 | 8/8 | 8/8 |
| Localized merged | 7/8 | 8/8 | 8/8 |

The original ordinary build comparisons improved in 20/32 on paired
time ratios. Their median gain was 4.8%. The largest pooled loss was
5.0% on GNU grep `ne` without history on CPU 10. CPU 26 improved on the
same input. With tracking enabled, the aggregate rate improved in 22/32.
The tracked profile enables primary reflow, printed spaces, underline
colors, command observation, device answers and hyperlinks. No OSC 133
command block was active.

| CPU | Retained input | Previous | Jterm | Ghostty | libvte | vs previous |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 10 | GNU grep | 530.51 | 531.01 | 195.94 | 109.31 | +0.09% |
| 10 | GNU grep `ne` | 508.62 | 495.40 | 279.34 | 110.27 | -2.60% |
| 10 | ripgrep | 404.04 | 437.94 | 391.73 | 124.29 | +8.39% |
| 10 | ripgrep context | 439.54 | 517.67 | 304.32 | 112.13 | +17.78% |
| 10 | jq | 265.15 | 266.52 | 257.71 | 95.36 | +0.52% |
| 10 | Cargo tree | 284.30 | 315.49 | 277.23 | 108.50 | +10.97% |
| 10 | Git diff | 391.21 | 398.16 | 366.50 | 110.37 | +1.78% |
| 10 | Git word diff | 527.61 | 539.40 | 466.79 | 124.39 | +2.23% |
| 26 | GNU grep | 333.60 | 354.43 | 112.94 | 72.08 | +6.24% |
| 26 | GNU grep `ne` | 316.95 | 339.20 | 172.33 | 72.77 | +7.02% |
| 26 | ripgrep | 260.56 | 276.37 | 222.57 | 82.24 | +6.07% |
| 26 | ripgrep context | 297.18 | 354.78 | 173.45 | 73.26 | +19.38% |
| 26 | jq | 161.96 | 168.66 | 141.71 | 61.92 | +4.14% |
| 26 | Cargo tree | 163.45 | 188.32 | 157.43 | 67.55 | +15.22% |
| 26 | Git diff | 240.81 | 240.36 | 234.21 | 71.01 | -0.19% |
| 26 | Git word diff | 328.59 | 329.96 | 284.00 | 78.86 | +0.42% |
| 10 | Multilingual jq | 320.39 | 324.35 | 242.83 | 95.87 | +1.24% |
| 10 | Multilingual grep | 210.00 | 217.97 | 193.44 | 100.42 | +3.80% |
| 26 | Multilingual jq | 199.56 | 204.16 | 133.38 | 61.98 | +2.31% |
| 26 | Multilingual grep | 133.28 | 139.47 | 119.88 | 67.83 | +4.64% |

Jterm and libghostty-vt 1.1.1-dev+90c6085 use synchronous grapheme-aware
adapters. GTK3 libvte 0.84.1 uses a realized Xvfb widget and a GLib
completion barrier. Post-feed inspection, input dispatch, rendering,
compositing and physical display latency are outside these throughput
numbers. The results cannot establish a general terminal ranking.

### Longer retained feeds

Four applications also ran for at least 32 MiB per trial, twelve times.
These 576 replays supplement the 4,608 original and 1,152 localized
shorter replays. All use the same state checks.

| CPU | Input | Previous | Jterm | Ghostty | libvte | vs Ghostty |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 10 | jq | 275.15 | 275.53 | 266.55 | 103.04 | +3.37% |
| 10 | Git diff | 414.71 | 416.18 | 380.27 | 128.20 | +9.44% |
| 10 | ripgrep | 383.97 | 448.94 | 403.93 | 127.90 | +11.14% |
| 10 | Cargo tree | 289.75 | 324.89 | 281.92 | 111.78 | +15.24% |
| 26 | jq | 164.42 | 171.90 | 143.08 | 65.71 | +20.14% |
| 26 | Git diff | 249.53 | 249.42 | 237.27 | 82.22 | +5.12% |
| 26 | ripgrep | 261.94 | 283.40 | 227.47 | 83.58 | +24.59% |
| 26 | Cargo tree | 166.94 | 190.25 | 159.70 | 71.01 | +19.13% |

## Han substitutions

The [sweep](han-sweep.py) varies the random suffix of 22 Han glyphs,
using the original numeric prefix, RGB styling, seed and generator. The
4 and 22 cases reproduce the fixed-field and entropy controls byte for
byte. The number of randomized positions need not equal the number of
actual differences. Adjacent rows can use the same glyph, and the numeric
prefix changes too. Each point uses ten alternating pairs of at least
8 MiB. All 920 feeds matched cursor, 473 saved rows and styled projection.

| Random suffix | CPU 12 | CPU 28 |
| ---: | ---: | ---: |
| 0 | +7.05% | +1.55% |
| 1 | +4.64% | +2.12% |
| 2 | +5.10% | +1.09% |
| 3 | +6.49% | +0.52% |
| 4 | +4.17% | -0.94% |
| 5 | +4.31% | +0.35% |
| 6 | +4.61% | +0.54% |
| 7 | +4.36% | +0.09% |
| 8 | +2.95% | +0.40% |
| 9 | +2.34% | -0.79% |
| 10 | -1.80% | -2.18% |
| 11 | +40.93% | +44.01% |
| 12 | +64.24% | +72.73% |
| 13 | +65.63% | +72.65% |
| 14 | +60.27% | +67.68% |
| 15 | +41.86% | +47.60% |
| 16 | +2.07% | +0.09% |
| 17 | +3.11% | -1.57% |
| 18 | +3.56% | -1.71% |
| 19 | +1.03% | -1.20% |
| 20 | +0.21% | -2.45% |
| 21 | +4.32% | -2.26% |
| 22 | +1.54% | -0.49% |

The gain peaks around the transition from sparse changes to a complete
rewrite. With 11–15 randomized glyphs the range was +40.9% to +72.7%.
With all 22 randomized, the changes were +1.5% and −0.5%. The latter
case normally falls back to ordinary printing.

## GTK key-to-pixel latency

The [minimal host](engine_pixel_probe.rs) attaches the normal GTK4
TerminalPane to RuntimeShell with a real PTY. Four pairs alternate which
build runs first. Each host uses a fresh private Xvfb server at 1600 × 1200,
GTK 4.14.5 with Cairo, DejaVu Sans Mono 10 and CPUs 4–7. The [driver](pixel-pairs.py)
checks the PTY grid at 120 × 40 before measuring. The existing
[observer](../../../scripts/terminal-performance/terminal-key-to-pixel.py)
checks window ownership, focus and process identity, injects a single
XTEST key and waits for an alternating color to reach an XGetImage readback.
Each run excludes five warmups and requires 100 confirmed key receipts.

| Pair | Previous median ms | Jterm median ms | Previous P95 ms | Jterm P95 ms |
| --- | ---: | ---: | ---: | ---: |
| 1 | 2.371 | 2.364 | 4.070 | 4.565 |
| 2 | 2.433 | 2.367 | 8.613 | 4.106 |
| 3 | 2.347 | 2.337 | 8.310 | 4.062 |
| 4 | 2.337 | 2.497 | 8.138 | 8.109 |
| All | 2.367 | 2.364 | 8.168 | 6.166 |

The medians were essentially unchanged. Tail values varied across pairs,
so the pooled P95 difference does not establish a repeatable latency win.
The witness is an idle color echo. It measures software readback and
does not include a desktop compositor or a physical screen.

## Controls, state checks and open items

The full 31-case synthetic panel on CPU 22 had 15 positive changes.
The 14 repeated cases use 12 pairs of at least 16 MiB per case on two
more cores, compared with 10 pairs of at least 12 MiB in the full panel.
Values are paired throughput changes. Sustained styled history fell 5.2%
on CPU 22 and 4.4% on CPU 28, while CPU 12 gained 1.9%.

| Workload | CPU 22 | CPU 12 | CPU 28 |
| --- | ---: | ---: | ---: |
| `unicode-redraw` | -0.43% | -0.34% | -0.90% |
| `fixed-shape-fields` | +0.25% | +5.21% | -0.16% |
| `fixed-shape-entropy` | -0.62% | +2.41% | -0.25% |
| `sustained-history-clusters` | -1.02% | +1.20% | -0.52% |
| `cluster-entropy-history` | -1.25% | +1.39% | -2.53% |
| `mixed-emoji-history` | -1.66% | +0.10% | -1.88% |
| `sustained-history-mixed-emoji` | -0.11% | +1.65% | -2.58% |
| `sustained-history-changing-utf8` | +0.90% | +1.51% | +0.35% |
| `sustained-history-changing-styled-utf8` | +3.23% | +4.41% | +3.12% |
| `retained-cjk` | +2.04% | +6.72% | +1.13% |
| `sustained-history-styled` | -5.18% | +1.89% | -4.35% |
| `retained-scroll` | -2.21% | +2.42% | -2.73% |
| `retained-styled-spans` | -1.23% | +1.90% | -1.47% |
| `styled-redraw` | -2.92% | +2.24% | -1.45% |

The ordinary and tracked profiles preserved all 60 history comparisons
and 120 chunk-partition observations. The same ten inputs retained the
same number of rows in the default 8 MiB history budget. A separate 480
fresh-process comparison checked identical exported and paged text with
16,000 retained rows. Read time changes across the three operations
ranged from about −2.5% to +2.6%.

The engine passed 1,593 tests including doctests, strict Clippy and
rustdoc, formatting, the Rust 1.86 all-target check and the engine-only
dependency boundary. The [additional test runner](cache-check.py) passed
five separate tests, including three existing stress probes. Its
[grid comparison](grid-oracle.rs) makes 17,280 hot and cold archive
comparisons following structural and annotation edits. Its
[terminal comparison](terminal-oracle.rs) uses 18 configurations to match
normal feeds, scalar dispatch and cold-cache output, including frame
deltas, rollback, reflow, selection and history charge. Test hooks exist
only inside a disposable copy.

The two builds reproduced all nine [Vim checkpoints](../hosted-archive-20261212/vim-checkpoints.json).
GTK passed 73 library tests and 24 selected display tests. Runtime checks
covered 214 unit tests, the separately run compiled terminal profile,
29 PTY cases and the child-wait test. All 13 protocol tests passed.
An unrelated process exiting during a Linux process census caused one
initial Python failure. The scan now treats ESRCH like ENOENT during
enumeration while still rejecting a lost selected process. After adding
both regression tests, 102 script tests passed three consecutive runs.

The three existing cross-repository failures remain in Ember and Frost
copy ownership and the Ember synchronized-output deadline. The
[earlier Ember title discrepancy](../hosted-streaming-20261212/README.md#frontend-compatibility)
was not retested in the application. No sibling checkout was changed.

## Reproduce

Use the [verifier](verify.py) to validate the archive checksum, binaries,
measurements and medians and print the tables. It uses Python 3 and the
earlier repository scripts. Build the current and previous snapshots
in separate directories to collect fresh input. The previous snapshot
uses the cumulative `jterm-core-vte-multilingual-20261212.patch` in the
bundle. Set `BASELINE_PATCH` to its absolute path and `GHOSTTY` and `VTE`
to the peer executables recorded in provenance. Run from the repository
root and select CPUs that exist on your machine. The original panels ran
concurrently on two cores. The commands below run in sequence.

```sh
set -eu
work=$(mktemp -d)
base=9da5aa3d6d798f659c4a6797178dab0ec9ae616c
report=docs/benchmarks/hosted-paint-20261212
prev=docs/benchmarks/hosted-multilingual-20261212
scripts=scripts/terminal-performance
engine=crates/jterm_engine
python3 "$report/verify.py"
python3 "$report/cache-check.py"
sha256sum -c "$report/engine.sha256"
echo "507764d52c49cc68cf0b4637be6e43603f9fac68a416cc9de818d4f31f432340  $BASELINE_PATCH" | sha256sum -c -
mkdir "$work/before"
git archive "$base" "$engine" docs/PARSER_PERFORMANCE_BASELINE.md \
    "$scripts/styled-app-native.rs" | tar -xf - -C "$work/before"
(cd "$work/before" && git apply "$BASELINE_PATCH" && sha256sum -c "$prev/engine.sha256")
for arm in before after
do
    src=$engine
    if [ "$arm" = before ]; then src=$work/before/$engine; fi
    CARGO_TARGET_DIR=$work/build-$arm cargo build --locked --release --manifest-path "$src/Cargo.toml" --lib
    dir=$work/build-$arm/release
    rustc --edition=2021 -C opt-level=3 --crate-name styled_app_native \
        --extern jterm_engine="$dir/libjterm_engine.rlib" -L dependency="$dir/deps" \
        "$scripts/styled-app-native.rs" -o "$work/peer-$arm"
done
for cpu in 10 26
do
    set -- --cpu "$cpu" --trials 12 --baseline "$work/peer-before" \
        --jterm "$work/peer-after" --ghostty "$GHOSTTY" --libvte "$VTE"
    for run in panel replicate
    do
        xvfb-run -a python3 "$scripts/styled-captures.py" "$@" --output "$work/main-$run-$cpu.json"
        xvfb-run -a python3 "$prev/localized.py" feed "$@" --output "$work/extra-$run-$cpu.json"
    done
    xvfb-run -a python3 "$prev/long-replay.py" "$@" --output "$work/long-$cpu.json"
done
set -- --baseline "$work/build-before/release/libjterm_engine.rlib" \
    --candidate "$work/build-after/release/libjterm_engine.rlib"
python3 "$scripts/styled-history-check.py" "$@" --output "$work/main-history.json"
python3 "$prev/localized.py" history "$@" --output "$work/extra-history.json"
python3 "$scripts/styled-history-read.py" "$@" --cpu 24 --trials 12 --output "$work/main-reads.json"
python3 "$prev/localized.py" reads "$@" --cpu 24 --trials 12 --output "$work/extra-reads.json"
set -- --baseline "$work/peer-before" --candidate "$work/peer-after"
controls=docs/benchmarks/hosted-streaming-20261212/check-controls.py
python3 "$controls" "$@" --cpu 22 --trials 10 --mib 12 --output "$work/controls.json"
for cpu in 12 28
do
    python3 "$report/han-sweep.py" "$@" --cpu "$cpu" --trials 10 --output "$work/han-$cpu.json"
    python3 "$controls" "$@" --cpu "$cpu" --trials 12 --mib 16 \
        --workload unicode-redraw --workload fixed-shape-fields --workload fixed-shape-entropy \
        --workload sustained-history-clusters --workload cluster-entropy-history \
        --workload mixed-emoji-history --workload sustained-history-mixed-emoji \
        --workload sustained-history-changing-utf8 --workload sustained-history-changing-styled-utf8 \
        --workload retained-cjk --workload sustained-history-styled --workload retained-scroll \
        --workload retained-styled-spans --workload styled-redraw --output "$work/controls-$cpu.json"
done
```

For the separate key-to-pixel measurements use the same GTK development
libraries, runtime and fonts for both builds. The original SDK and runtime
image digests are in provenance. The observer requires Xvfb, XTEST, xauth,
xprop, xdotool, ImageMagick and Pillow. Keep each trial on its own isolated
display. The observer used the original process-identity reader from the
Git base. The later RSS census change is outside the measured code.

```sh
cp "$report/pixel-pairs.py" "$scripts/terminal-key-to-pixel.py" "$work/"
git show "$base:$scripts/terminal-baseline.py" > "$work/terminal-baseline.py"
for arm in before after
do
    mkdir "$work/gtk-$arm"
    cp -R crates/jterm_gtk_view crates/jterm_protocol crates/jterm_runtime "$work/gtk-$arm/"
    src=$engine
    if [ "$arm" = before ]; then src=$work/before/$engine; fi
    cp -R "$src" "$work/gtk-$arm/jterm_engine"
    cp "$report/engine_pixel_probe.rs" "$work/gtk-$arm/jterm_gtk_view/examples/"
    CARGO_TARGET_DIR=$work/gtk-build-$arm cargo build --locked --release \
        --manifest-path "$work/gtk-$arm/jterm_gtk_view/Cargo.toml" --example engine_pixel_probe
done
export GTK_A11Y=none GSK_RENDERER=cairo GDK_BACKEND=x11
for trial in 1 2 3 4
do
    arms='before after'
    if [ $((trial % 2)) -eq 0 ]; then arms='after before'; fi
    for arm in $arms
    do
        taskset -c 4-7 xvfb-run -a -s '-screen 0 1600x1200x24 -nolisten tcp' \
            python3 "$work/pixel-pairs.py" "$work/gtk-build-$arm/release/examples/engine_pixel_probe" \
            "$work/$arm-$trial" --samples 100
    done
done
```
