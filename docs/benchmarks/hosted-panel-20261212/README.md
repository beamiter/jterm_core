# Hosted ingestion panel, 12 December 2026

This is a checkpoint between `7012bef0` and `d619b872`. It covers
ingestion into a 120 × 40 terminal, including scrollback where enabled.
The measured changes include ASCII scrolling, combining marks, emoji
redraws and mixed styled logs. These 73 deterministic inputs were also
used in development. They do not establish a general terminal ranking.

## Eight paired trials per input

A win means higher median throughput in MiB per process CPU second.
Ratios are geometric means of per-input ratios, with each eligible input
weighted equally. Pair counts compare CPU times within the same trial.

| Logical CPU | Reference | Higher medians | Faster pairs | Ratio |
| ---: | --- | ---: | ---: | ---: |
| 6 | Previous Jterm | 60/73 | 489/584 | 1.813× |
| 26 | Previous Jterm | 59/73 | 482/584 | 1.773× |
| 6 | libghostty-vt | 50/73 | 405/584 | 1.389× |
| 26 | libghostty-vt | 58/73 | 454/584 | 1.453× |
| 6 | GTK3 VTE | 51/51 | 408/408 | 5.470× |
| 26 | GTK3 VTE | 51/51 | 408/408 | 5.378× |

The largest remaining Ghostty advantages were sustained automatic wraps
and long, constantly changing ASCII rows. The Jterm to Ghostty ratios
on `wrap-half` were 0.513× and 0.506×. Both CPUs also showed an
approximately 13% loss against the earlier Jterm on `ascii-scroll` with
history disabled. The same input with sustained history enabled improved
on both CPUs.

## Sensitivity to timing noise

The host was shared. Median absolute deviations divided by median CPU
time reached 48.5% on CPU 6 and 12.0% on CPU 26. We reran every case
where any eligible executable exceeded 5%, using 16 trials instead of
eight. This selected 16 cases on CPU 6 and two on CPU 26. Adapter
arguments, input volumes, final depths and state hashes stayed unchanged.
The following table substitutes the repeat medians only in those cases.

| Logical CPU | Reference | Higher medians | Ratio |
| ---: | --- | ---: | ---: |
| 6 | Previous Jterm | 61/73 | 1.794× |
| 26 | Previous Jterm | 59/73 | 1.775× |
| 6 | libghostty-vt | 51/73 | 1.412× |
| 26 | libghostty-vt | 58/73 | 1.458× |
| 6 | GTK3 VTE | 51/51 | 5.516× |
| 26 | GTK3 VTE | 51/51 | 5.396× |

The change in Ghostty ranking came from `variable-pen` on CPU 6.
Three Jterm comparisons changed direction on CPU 6. The repeats still
had some high dispersion and the no-history ASCII regression persisted.

## What matched

The same Rust 1.97.1 release profile and adapter source were used for
both Jterm revisions. All sample records matched the untimed run of
their own adapter. The two Jterm builds also had to agree on all adapter
state, including pending wrap. The Jterm adapters enabled grapheme
handling with command tracking disabled.

Ghostty ran libghostty-vt 1.1.1-dev+90c6085 with grapheme mode enabled.
GTK3 VTE 0.84.1 ran in a realized Xvfb widget with an ordered GLib barrier.
The common projection checks dimensions, cursor, physical row text with
trailing ASCII spaces trimmed, and nonblank character heads. The Ghostty
comparison additionally checks nonblank styles, styled blanks and
background columns. All 73 Ghostty projections matched. Of the 22 excluded
VTE projections, 21 differed in character heads. Three of those also
differed in cursor and two in row text. On `wrap-plain` the adapter
rejected disagreement between its cursor API and the independent cursor
report. No timing from those 22 comparisons enters the VTE ratios.

The 58 history cases used a minimum of 360 retained rows, calibrated
outside timing to the actual final Ghostty depth. Observed depths ranged
from 383 to 733. Equal final depth does not imply equal memory use or
intermediate eviction work. Both CPUs are on one Intel Core i9-14900K,
with CPU 6 on a performance core and CPU 26 on an efficiency core.
The ingestion timings exclude frame delivery, painting and interaction.

## Reproduction

[Measurements](measurements.zip) contain schedules, hashes, calibrations,
differences, sample times and derived rates. Run the verifier from the
repository root. It checks the archive digest, regenerates the inputs,
checks the comparison gates and recomputes both tables.

```bash
python3.12 docs/benchmarks/hosted-panel-20261212/check.py
```

Follow the [adapter build instructions](../../../scripts/terminal-performance/README.md#hosted-ingestion-controls-and-transcript-anchors)
with the two indicated library revisions and the scripts from `d619b872`.
The runner pins each fresh adapter to the given CPU, rotates the test
order and reverses alternate trials. Each trial feeds at least 8 MiB
in 4096-byte chunks. Use a different output filename for each run.

```bash
xvfb-run -a python3.12 scripts/terminal-performance/hosted-control-panel.py \
  --suite all --cpu "$cpu" --trials 8 --mib 8 --match-history \
  --baseline "$work/baseline/peer" --candidate "$work/candidate/peer" \
  --ghostty "$ghostty" --libvte "$libvte" --output "$work/all-$cpu.json"
```

For the repeats set `--trials 16` and supply one `--case` argument per
selected name in the corresponding `repeat-*.json` report.
