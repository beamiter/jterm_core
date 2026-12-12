# Hosted VT streaming and retained output

This report describes the first snapshot in the series. The
[archive follow-up](../hosted-archive-20261212/README.md) identifies its
source patch and gives the commands to reconstruct it. Run the reproduction
below in that snapshot to match this report's engine manifest.

The comparison uses eight unmodified PTY captures, the original engine at
`9da5aa3d6d798f659c4a6797178dab0ec9ae616c` and the [measured engine sources](engine.sha256).
The focus is the work from feeding bytes through updating the live terminal and
its bounded history. The archived captures allow identical runs without the
applications, shell or filesystem contents that generated them.

## Results

Across both CPUs the new ordinary build exceeded libvte in 32 of 32
workload, history and CPU combinations. It exceeded Ghostty in all 16
history-free comparisons and in 10 of 16 retained comparisons. One of
those ten leads was under 1%. With 360 saved rows the ordinary build
trailed Ghostty on jq and Cargo tree on both CPUs, ripgrep on CPU 10
and Git diff on CPU 26. The largest gap was jq on CPU 10, at 93.66
versus 134.42 MiB per process CPU second.

Compared with the original Jterm build, the ordinary profile improved in
28 of 32 comparisons. The two retained ripgrep variants fell by 0.6–3.2%
across the CPUs. With tracking enabled the new build improved in all 32
comparisons, including both ripgrep variants. For each capture the table
shows ordinary throughput first. The last two columns compare the tracked
Jterm profile with its own baseline. All rates are MiB per feed CPU second.

### P-core 10 · [raw timings and projection digests](panel-10.json)

| Capture | Saved | Before | Jterm | Ghostty | libvte | Tracked before | Tracked now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 0 | 36.01 | 413.62 | 102.92 | 99.18 | 35.22 | 418.42 |
| GNU grep `ne` | 0 | 148.19 | 447.41 | 154.93 | 117.88 | 115.49 | 457.45 |
| ripgrep | 0 | 211.15 | 356.83 | 181.66 | 140.48 | 130.35 | 347.62 |
| ripgrep context | 0 | 155.48 | 353.00 | 155.87 | 116.28 | 112.55 | 341.62 |
| jq | 0 | 98.82 | 208.94 | 119.96 | 80.14 | 91.47 | 202.62 |
| Cargo tree | 0 | 78.53 | 258.73 | 126.25 | 117.32 | 75.71 | 256.54 |
| Git diff | 0 | 158.59 | 388.61 | 137.60 | 89.96 | 131.29 | 350.90 |
| Git word diff | 0 | 180.76 | 420.53 | 206.42 | 92.48 | 169.12 | 400.17 |
| GNU grep | 360 | 27.93 | 229.65 | 104.36 | 59.54 | 26.46 | 229.15 |
| GNU grep `ne` | 360 | 70.59 | 213.03 | 163.13 | 59.45 | 55.70 | 208.49 |
| ripgrep | 360 | 163.07 | 161.49 | 212.88 | 63.88 | 61.65 | 167.63 |
| ripgrep context | 360 | 189.00 | 187.95 | 169.13 | 59.54 | 56.85 | 185.12 |
| jq | 360 | 84.13 | 93.66 | 134.42 | 48.58 | 45.54 | 97.28 |
| Cargo tree | 360 | 46.32 | 112.89 | 138.11 | 55.67 | 46.60 | 117.69 |
| Git diff | 360 | 94.60 | 179.80 | 166.07 | 54.17 | 85.15 | 173.56 |
| Git word diff | 360 | 123.27 | 241.31 | 219.87 | 62.70 | 122.73 | 238.30 |

### E-core 26 · [raw timings and projection digests](panel-26.json)

| Capture | Saved | Before | Jterm | Ghostty | libvte | Tracked before | Tracked now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GNU grep | 0 | 48.86 | 419.40 | 95.88 | 87.85 | 47.82 | 414.39 |
| GNU grep `ne` | 0 | 164.75 | 407.30 | 137.86 | 104.04 | 124.38 | 408.43 |
| ripgrep | 0 | 234.37 | 380.22 | 170.06 | 126.54 | 159.85 | 375.41 |
| ripgrep context | 0 | 177.61 | 401.58 | 143.38 | 106.01 | 130.73 | 393.28 |
| jq | 0 | 108.20 | 225.30 | 107.83 | 70.51 | 101.03 | 220.09 |
| Cargo tree | 0 | 104.21 | 269.73 | 128.02 | 102.95 | 101.17 | 269.43 |
| Git diff | 0 | 203.53 | 411.07 | 169.95 | 78.43 | 163.42 | 380.19 |
| Git word diff | 0 | 229.07 | 482.68 | 222.15 | 74.02 | 218.35 | 465.97 |
| GNU grep | 360 | 34.87 | 254.65 | 92.30 | 56.82 | 33.51 | 255.15 |
| GNU grep `ne` | 360 | 95.84 | 236.74 | 137.75 | 57.47 | 75.72 | 239.74 |
| ripgrep | 360 | 184.83 | 178.96 | 178.61 | 63.03 | 86.13 | 187.19 |
| ripgrep context | 360 | 239.68 | 237.49 | 141.93 | 58.57 | 79.00 | 238.30 |
| jq | 360 | 95.94 | 105.15 | 113.59 | 46.29 | 58.13 | 108.84 |
| Cargo tree | 360 | 64.49 | 120.91 | 124.83 | 54.55 | 66.96 | 129.85 |
| Git diff | 360 | 119.64 | 178.91 | 188.03 | 50.94 | 105.90 | 178.26 |
| Git word diff | 360 | 147.56 | 253.16 | 226.80 | 56.75 | 144.75 | 257.19 |

### What the numbers cover

Each value is MiB divided by median process CPU seconds inside the adapter's
feed interval. Each of the six configurations ran first twice in 12 trials.
The grid is 120×40. Each adapter receives the same number of complete captures,
split into 4,096-byte reads, with at least 8 MiB per trial. Both GNU grep
captures use 2,153 copies. The modes have different byte counts.

The ordinary Jterm profile starts with grapheme clusters enabled. The tracked
profile also enables primary reflow with printed-space tracking, underline
colors, hyperlink handling, Hosted device answers and the command observer.
The captures contain no active OSC 133 command lifecycle. A live output capture
gets ordinary event processing while it can still collect text. Direct engine
calls omit the PTY, publication, renderer, compositor and display.

The two Jterm builds use the same current Rust adapter, Rust 1.97.1, locked
dependencies and the ordinary release profile. The [libghostty-vt build](../ghostty-tip-20261212/provenance.json)
is 1.1.1-dev+90c6085 with native CPU optimization and grapheme mode on.
Both engines feed synchronously. The [libvte 0.84.1 adapter](../gnu-grep-el-20261212/provenance.json)
uses a realized GTK3 widget on Xvfb with a GLib completion barrier. State
extraction happens after timing. The two panels ran concurrently on separate
logical CPUs of a shared Intel Core i9-14900K under heavy competing load.
CPU 10 shares its P-core with CPU 11. CPU 26 is an E-core. CPU time excludes
descheduling but still reflects frequency, SMT and cache contention. Read
small differences cautiously. [Build hashes and host load](provenance.json)
identify both panels. These measurements cannot establish an overall
terminal ranking, hardware presentation speed or interactive latency.

### State and retention checks

* Each trial must reproduce the same projection for that engine. All four
  Jterm configurations must match the full baseline projection. The adapters
  compare the live grid, cursor, text and nonblank column heads across all
  three implementations. Jterm and Ghostty also compare nonblank rendition,
  decorated blanks and every background column.
* With retention enabled, each comparison requires **all 360** saved rows
  plus the 40 live rows. Jterm requests 360, libvte requests 400 including the
  screen, and Ghostty requests 550 because of its page pruning. The reports
  include the actual counts. Extra older Ghostty rows are excluded. An equal
  suffix leaves eviction timing, memory use and private state unmeasured.
* A separate [history check](history.json) compares full cell and annotation
  digests of the two Jterm builds, using both profiles. It checks 360 retained
  rows, then paint and copy projections at widths 120, 64, 19, 1 and 138.
  With a 1,000,000-row ceiling it compares the entire common tail under the
  default 8 MiB limit. All 48 checks agree on their respective projections.
  The charges cover retained history entries and their backing storage.
  They exclude spare container capacity and do not measure process RSS.
* The same captures were replayed with reads of 1, 7, 31, 127, 511 and
  4,096 bytes in each profile, with enough input to fill the last 360 saved
  rows. All 96 observations agree within each capture and profile, including
  the byte charge. The [integration test](../../../crates/jterm_engine/tests/history_ascii_batch.rs)
  also compares 288 configurations through subsequent edits, UTF-16 copy
  offsets and three resizes.

The tracked profile retained the following tail lengths under byte
pressure. The two GNU grep invocations render identical search results.

| Capture | Baseline rows | Candidate rows | Change |
| --- | ---: | ---: | ---: |
| GNU grep | 55,503 | 64,820 | +16.79% |
| GNU grep `ne` | 55,503 | 64,820 | +16.79% |
| ripgrep | 49,737 | 56,311 | +13.22% |
| ripgrep context | 57,402 | 66,540 | +15.92% |
| jq | 62,290 | 69,480 | +11.54% |
| Cargo tree | 55,249 | 55,307 | +0.10% |
| Git diff | 28,424 | 28,427 | +0.01% |
| Git word diff | 22,951 | 22,951 | +0.00% |

### Controls and compatibility

The [31 generated controls](controls-cpu.json) alternate the two ordinary
builds for ten pairs on CPU 22. Each run processes at least 12 MiB and
compares every projected row and style. The median paired CPU throughput
ratio improved in 19 cases. Changing UTF-8 history reached 3.45× the
baseline rate, styled scrolling reached 3.02× and changing styled UTF-8
history reached 2.75×. The [wall-clock run](controls-wall.json) separately
checks the native cursor, cell digest and exact expected depth. Shared host
scheduling made those wall-clock timings especially variable.

The three largest CPU regressions and two changing UTF-8 controls
were rechecked with 12 pairs of at least 16 MiB per case on
[CPU 12](repeat-12.json) and [CPU 28](repeat-28.json). Percentages are
median paired changes versus the baseline on each CPU. The Unicode redraw
and fixed-shape field regressions recur on all three cores. The larger
cluster regression on CPU 22 did not reproduce at that magnitude.

| Control | CPU 22 | CPU 12 | CPU 28 |
| --- | ---: | ---: | ---: |
| `unicode-redraw` | -6.21% | -3.85% | -6.39% |
| `fixed-shape-fields` | -5.14% | -6.63% | -4.74% |
| `sustained-history-clusters` | -13.18% | +2.71% | -2.13% |
| `sustained-history-changing-utf8` | +245.09% | +352.08% | +256.32% |
| `sustained-history-changing-styled-utf8` | +175.28% | +293.85% | +173.44% |

The [Vim replay](vim-checkpoints.json) checks each SHA-256-verified
[recorded prefix](../vim-tui-20261211/capture.zip) using the
[full-feature adapter](../vim-bulk-clear-20261212/adapter.rs) linked separately
against the baseline and candidate. Both builds agree at all nine checkpoints
on the complete styled projection, and each cursor matches the recorded
position. This exercises alternate-screen drawing and restoration.

The engine passed 1,564 tests including doctests. Separate checks covered
Rust 1.86 all targets, formatting, strict Clippy and rustdoc, the engine
dependency boundary, 97 Python tests, 214 runtime unit tests plus the
compiled terminfo profile, 29 Linux PTY tests, child wait ownership and
13 protocol tests. The runtime tests ran serially because several fixtures
hold the process-wide session quota. GTK 4.14.5 passed 73 ordinary library
tests and 24 selected display tests under private Xvfb, including embedding.
The joined-emoji reference fixture required Noto Color Emoji in the SDK.

The optional [stress cases](stress.rs) compare the ordinary parser with
batched input across 18,000 seeded cases, every single feed split of a
changing RGB log, and all 94 printable non-space replacements at every
byte of eleven templates. They include incomplete input, altered controls,
wide and combining text, history, cursor replies and resize.

### Frontend compatibility

The local frontend builds used isolated dependency overrides. Frost
at `cd0db223` passed 13 parser, 3 selection-copy and 105 projection tests.
Ember at `2aac0156` passed 574 terminal tests, with 11 ignored and one
failure in `title_original_production_golden`. Its expected-state adjustment
clips the off-page starting row of `CSI 22 $ t` to the final visible row.
Both the baseline and candidate ignore the off-page edit in normal and
origin modes. Valid in-page edits reverse the requested row in both.
The [original title capture comparison](ember-title.json) matched all
36,184 unadjusted snapshots. The formal frontend failure remains.

The full cross-repository boundary script also reports the same three
frontend checks on both revisions. Ember still performs part of rich-text
copy locally and uses its own synchronized-output deadline. The Frost
rectangular-copy helper still handles wide continuations locally.
The engine-only check now accounts for the existing Kitty zlib dependency.

## Reproduction

Run in the repository root. Use the same toolchain and no extra compiler flags.
Point `GHOSTTY` and `VTE` at the two peer executables identified above.
The panels include binary hashes, input hashes and raw wall and CPU timings.

```sh
work=$(mktemp -d)
base=9da5aa3d6d798f659c4a6797178dab0ec9ae616c
engine=crates/jterm_engine
scripts=scripts/terminal-performance
report=docs/benchmarks/hosted-streaming-20261212
sha256sum -c "$report/engine.sha256"
git archive "$base" "$engine" | tar -x -C "$work"
mkdir "$work/stress"
cp -R "$engine/src" "$engine/tests" "$engine/Cargo.lock" "$engine/Cargo.toml" "$work/stress/"
cat "$report/stress.rs" >> "$work/stress/src/terminal/tests.rs"
cargo test --locked --manifest-path "$work/stress/Cargo.toml" --lib stress_
for version in baseline candidate
do
    src=$engine
    if [ "$version" = baseline ]; then src=$work/$engine; fi
    CARGO_TARGET_DIR=$work/$version cargo build --locked --release \
        --manifest-path "$src/Cargo.toml" --lib --example native_peer_ingest
    release=$work/$version/release
    rustc --edition=2021 -C opt-level=3 --crate-name styled_app_native \
        --extern jterm_engine="$release/libjterm_engine.rlib" -L dependency="$release/deps" \
        "$scripts/styled-app-native.rs" -o "$work/$version-peer"
done
for cpu in 10 26
do
    xvfb-run -a python3 "$scripts/styled-captures.py" \
        --baseline "$work/baseline-peer" --jterm "$work/candidate-peer" \
        --ghostty "$GHOSTTY" --libvte "$VTE" --cpu "$cpu" --trials 12 \
        --output "$work/panel-$cpu.json"
done
python3 "$scripts/styled-history-check.py" \
    --baseline "$work/baseline/release/libjterm_engine.rlib" \
    --candidate "$work/candidate/release/libjterm_engine.rlib" \
    --output "$work/history.json"
python3 "$report/check-controls.py" --cpu 22 --trials 10 --mib 12 \
    --baseline "$work/baseline-peer" --candidate "$work/candidate-peer" \
    --output "$work/controls-cpu.json"
for cpu in 12 28
do
    python3 "$report/check-controls.py" --cpu "$cpu" --trials 12 --mib 16 \
        --baseline "$work/baseline-peer" --candidate "$work/candidate-peer" \
        --workload unicode-redraw --workload fixed-shape-fields \
        --workload sustained-history-clusters --workload sustained-history-changing-utf8 \
        --workload sustained-history-changing-styled-utf8 --output "$work/repeat-$cpu.json"
done
python3 "$scripts/native-peer-ingest.py" --cpu 22 --trials 10 --mib 12 \
    --baseline "$work/baseline/release/examples/native_peer_ingest" \
    --jterm "$work/candidate/release/examples/native_peer_ingest" \
    --extended-history --dense-cjk --archive-variability --complex-unicode \
    --sustained-history --output "$work/controls-wall.json"
```
