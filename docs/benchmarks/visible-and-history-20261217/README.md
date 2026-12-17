# Screen reads, history pages and GTK readback, 17 December 2026

This comparison uses the [previous native print and erase checkpoint](../native-print-and-erase-20261217/README.md)
as the baseline. Rebuilding the earlier tree reproduced both previous
engine probe digests. The drivers used Rust 1.97.1 on one shared i9-14900K
without frequency control or CPU reservation. Engine probes ran separately
on logical CPUs 6 and 28. Integration tests overlapped some early runs.

## Reading while output arrives

The eight stored PTY captures cover two GNU grep settings, ripgrep with
and without context, jq, Cargo tree, Git and Git word diff. Each run feeds
4096-byte packets into a 120 × 40 Hosted terminal with 360 retained rows.
The witness compares visible and retained text and history charges at
every packet. It checks the public frame against visible text and reapplies
each changed frame's delta. Timed output counts and final state hashes
must agree.

Numbers below are current divided by prior time. Lower is faster.
The driver takes each process's operation percentile, then the median
across alternating process pairs. Each input has equal weight in the
geometric mean. CPU time for the full loop also includes ingestion.

| Capture replay | CPU 6 | CPU 28 |
| --- | ---: | ---: |
| Screen text P95, every packet, initial | 0.473× | 0.447× |
| Screen text P95, every packet, repeat | 0.451× | 0.440× |
| Full loop CPU, screen text every packet, repeat | 0.878× | 0.866× |
| Feed only CPU, repeat | 0.998× | 0.994× |
| Retained export P95, every eight packets, repeat | 1.007× | 0.995× |
| Frame capture and delta P95, every eight packets, repeat | 1.009× | 1.011× |

All eight screen reads improved on each CPU. The initial run used six
pairs of at least 2 MiB. Individual delta timings varied substantially,
so all eight captures were repeated with ten pairs of at least 4 MiB.
The repeat still showed a 10.7% increase in P95 delta time for GNU grep
on CPU 6. Across 13 synthetic controls, six pairs of 2 MiB each, frame
and delta P95 fell 5.9% and 7.2% overall. Repeated ASCII redraw accounted
for much of this gain, with reductions of 69.6% and 66.4%. This does
not establish a general improvement in frame generation.

## Scanning 16,000 saved rows

The [history reader](../../../scripts/terminal-performance/styled-history-read.py)
measures warm read operations independently of ingestion. Six alternating
pairs replayed each stored capture with tracking off and on. Each
physical page includes decoded cells and copy text. A projected viewport
omits preassembled copy text. A sweep visits 40 rows at a time.

| Median process CPU ratio | CPU 6 | CPU 28 |
| --- | ---: | ---: |
| Physical page sweep | 0.765× | 0.800× |
| Projected viewport sweep | 0.986× | 0.995× |
| Four retained exports | 1.000× | 0.994× |

All 32 physical-page comparisons improved. Export and projection were
mixed, including a 22.9% increase in tracked word-diff export time on
CPU 6. The separate history checks matched 48 prior/current comparisons,
including retained bytes, text digests and resized viewports. Each of 16
input/profile combinations also matched at six packet sizes from 1 to
4096 bytes.

## GTK key to pixel

Both builds used the same focused GTK4 RuntimeShell and TerminalPane
example, a real PTY, the Cairo renderer and a private Xvfb display.
Each of ten pairs alternated which executable ran first. A run excluded
five warmups and measured 30 XTEST key presses through root-window pixel
readback. The first four pairs used a temporary launcher and the remaining
six used the checked-in launcher with the same host binaries, grid and
witness. The median of per-run medians rose from **3.56 to 3.83 ms**.
The median of per-run P95 values fell from 6.26 to 4.48 ms. Individual
runs reached roughly 17 ms at P95. The spread and opposite directions
preclude a clear latency claim. X11 readback excludes physical monitor
presentation. Early setup attempts without GTK focus timed out before
sampling. The example now explicitly focuses the terminal.

## Verification and replay

From the repository root, verify the [raw measurements](measurements.zip)
and the source hashes.

```sh
report=docs/benchmarks/visible-and-history-20261217
python3 -B "$report/check.py"
sha256sum -c "$report/sources.sha256"
```

Use the [previous build recipe](../native-and-hosted-redraw-20261217/README.md#verification)
with the `report` variable above so that [baseline.patch.gz](baseline.patch.gz)
applies to the extracted engine at `4f0b4c84debda24e44ee8372414fa51460ae07ed`.
After building both libraries, run these commands from the same shell.

```bash
for tag in baseline candidate; do
  tree="$work/$tag"
  rustc --edition=2021 -C opt-level=3 -L dependency="$tree/target/release/deps" \
    --extern jterm_engine="$tree/target/release/libjterm_engine.rlib" \
    "$scripts/observe-native.rs" -o "$tree/observe-native"
done
libs=(--baseline "$work/baseline/target/release/libjterm_engine.rlib"
      --candidate "$work/candidate/target/release/libjterm_engine.rlib")
for cpu in 6 28; do
  python3 -B "$scripts/observe-panel.py" --suite captures --cpu "$cpu" \
    --baseline "$work/baseline/observe-native" --candidate "$work/candidate/observe-native" \
    --trials 10 --mib 4 --output "$work/repeat-$cpu.json"
  python3 -B "$scripts/styled-history-read.py" "${libs[@]}" --cpu "$cpu" \
    --trials 6 --output "$work/reads-$cpu.json"
done
python3 -B "$scripts/styled-history-check.py" "${libs[@]}" --output "$work/parity.json"
```

For the initial pass, change the output path and set `--trials 6 --mib 2`.
For controls use those same settings with `--suite standard` and one
`--case` per input in `controls-6.json`. To measure an independently built
GTK example, run `python3 scripts/terminal-performance/gtk-pane-readback.py --host PATH --output FILE`.
