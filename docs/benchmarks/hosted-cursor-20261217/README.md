# Cursor edits and shared VT framing, 17 December 2026

The baseline is `4f0b4c84debda24e44ee8372414fa51460ae07ed`. Both builds
used Rust 1.97.1 in release mode on the same i9-14900K. Logical CPUs 6 and
28 ran separately, pinned without reservation or frequency control.
[Source hashes](sources.sha256) identify the modified engine files and drivers.

## Hosted redraws

The four synthetic streams exercise sparse digits, relative motion, a
colored Chinese progress display with EL, and mixed three- and four-byte
Han ideographs. They were available during development. At 120 × 40, each
adapter received 4096-byte chunks and at least 8 MiB per trial. The Jterm
builds enabled graphemes, reflow, underline colors, hyperlinks, command
observation and device replies. These cases use the primary screen without
saved rows. Each number is MiB per process CPU second from the median of
12 trials with rotating order, after a separate projection run.

| CPU | Case | Baseline | Candidate | Ghostty | Candidate / baseline |
| ---: | --- | ---: | ---: | ---: | ---: |
| 6 | Sparse | 97.6 | 414.8 | 337.1 | 4.25× |
| 6 | Relative | 56.8 | 363.3 | 332.9 | 6.39× |
| 6 | Dashboard | 106.1 | 243.6 | 252.6 | 2.30× |
| 6 | Extended Han | 60.7 | 229.8 | 67.2 | 3.79× |
| 28 | Sparse | 58.5 | 247.7 | 183.9 | 4.23× |
| 28 | Relative | 40.0 | 173.0 | 163.9 | 4.32× |
| 28 | Dashboard | 71.5 | 190.4 | 170.8 | 2.66× |
| 28 | Extended Han | 37.9 | 140.1 | 44.2 | 3.69× |

The four-case geometric mean was 3.92× on CPU 6 and 3.66× on CPU 28.
The candidate trailed [libghostty-vt 1.1.1-dev+90c6085](../ghostty-tip-20261212/provenance.json)
by 3.5% on the CPU 6 dashboard. Both Jterm builds produced matching
projections, including pending wrap. Ghostty in grapheme mode matched
text, nonblank column heads, cursor, nonblank styles, styled blanks and
background columns. These comparisons exclude PTY traffic, GUI drawing,
compositor latency and the native Ember and Frost dispatchers.

Twelve existing controls used eight trials of at least 4 MiB each. The
candidate-to-baseline geometric means were 1.018× and 1.013× respectively.
The slowest ratio was 0.975× on ASCII redraw on both CPUs. Small differences
may reflect scheduling or code layout. The controls cover scrolling,
history, wrap, accents, ASCII, CJK, changing emoji and styled redraws.

[Raw samples](measurements.zip) include the three-adapter runs above as
`headless-*.json` and the controls as `control-*.json`. Additional
`cursor-*.json` runs include the [GTK3 VTE 0.84.1 widget](../libvte-unicode-20261211/provenance.json)
under Xvfb. Those four-adapter timings varied substantially across runs,
so they are excluded from the table. Their text, column and cursor gates
remain useful. The `busy/` directory retains measurements during builds
and tests. The `overlap/` directory retains the CPU 28 pass that overlapped
another timing process. The table uses the isolated repeat for that CPU.

## Shared scanner

The [framing probe](parser_probe.rs) exercises the bounded public scanner,
including event materialization. The control stream mixes DECRQM, cursor
style, rectangular attributes and a cursor query. The discard stream
exceeds a 4096-byte DCS limit, embeds an erase, terminates and issues a
real query. Each 4 MiB replay verifies CSI and rejection counts. Eight
alternating process pairs each warm up once. Ratios below divide baseline
median elapsed time by candidate median elapsed time in the `primary`
[framing samples](framing.csv). The discard case measures skipping opaque
bytes after rejection. Ordinary application text does not use this path.

| CPU | Profile | Controls | Discard |
| ---: | --- | ---: | ---: |
| 6 | EmberV1 | 1.35× | 8.90× |
| 6 | FrostLegacyV1 | 1.44× | 16.08× |
| 28 | EmberV1 | 1.27× | 17.22× |
| 28 | FrostLegacyV1 | 1.29× | 16.93× |

## Reproduction

From the repository root, verify the recorded Hosted samples and source identities.

```sh
report=docs/benchmarks/hosted-cursor-20261217
python3 -B scripts/terminal-performance/check-hosted-panel.py "$report/measurements.zip"
sha256sum -c "$report/sources.sha256"
```

Build both adapters following the [control panel instructions](../../../scripts/terminal-performance/README.md).
Use the current driver for both revisions. With the same `work`, `scripts`,
`cpu` and `ghostty` variables, repeat for each CPU.

```bash
python3 -B "$scripts/hosted-control-panel.py" --suite cursor --tracked \
  --cpu "$cpu" --trials 12 --mib 8 --baseline "$work/baseline/peer" \
  --candidate "$work/candidate/peer" --ghostty "$ghostty" --output "$work/headless-$cpu.json"
for tag in baseline candidate; do
  tree="$work/$tag"
  rustc --edition=2021 -C opt-level=3 "$report/parser_probe.rs" \
    --extern jterm_engine="$tree/target/release/libjterm_engine.rlib" \
    -L dependency="$tree/target/release/deps" -o "$tree/probe"
done
for trial in {0..7}; do
  order=(baseline candidate)
  if ((trial % 2)); then order=(candidate baseline); fi
  for tag in "${order[@]}"; do
    taskset -c "$cpu" "$work/$tag/probe" "$trial" | sed "s/^/primary,$cpu,$tag,/"
  done
done
```
