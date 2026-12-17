# One-line scrolling across the five terminal consumers, 17 December 2026

The [previous status comparison](../status-redraw-20261217/README.md)
found a 6.0–6.4% increase in Hosted scroll ingestion time on logical
CPU 28. Its separate delta stage had improved. This experiment compares
the [earlier scheduling checkpoint](../live-viewport-20261217/README.md),
the status checkpoint and the current tree on identical input. It also
measures the shared screen operations used by native hosts.

## Changes

* Each uninterrupted sequence of full-screen upward shifts can record
  the distance from the last captured frame. The distance saturates at
  the grid height. A partial or downward shift expands the mapping
  with a hole for each new row. Subsequent moves preserve the holes.
  Both frame rows and hyperlink lookup use the same source calculation.
* A single full-screen upward shift recycles the outgoing row. With
  default erase colors, it clears only the prefix that could contain
  data when the grid tracks an initialized blank suffix. Untracked
  grids and nondefault erase pens still clear the whole row. Clearing
  through the existing cell store respects deferred ASCII rows.
* The native archive codecs check eight cells at a time for untouched
  default padding. A character other than a space, any flags, colors
  or link identity stop this shortcut. The existing scalar classifier
  handles the remaining prefix. The shared screen also builds the
  single removed row directly in its inline storage before recycling it.

The distance adds eight bytes per grid on the test machine. The Hosted
terminal grew from 4,304 to 4,320 bytes, with the frame unchanged at
224 bytes. A sequence of upward shifts starting with a fresh grid
needs no heap allocation for source indices. A prior explicit mapping
can keep its capacity for subsequent use. This does not measure total
session memory.

## Method

The machine was a shared i9-14900K with Rust 1.97.1. Each series pinned
one process at a time to logical CPU 6, then CPU 28. No CPU or clock
frequency was reserved. Each of the 12 rounds used all three versions
of the [original frame probe](../../../scripts/terminal-performance/frame-status.rs).
Each of the six possible orders occurred twice. The new
[scroll probe](../../../scripts/terminal-performance/scroll-feed.rs)
alternated the status and current builds. Six additional pairs per CPU
checked the preceding status driver. The full series was repeated
after integration tests. Both series are archived separately.

For the original workload a packet positions the cursor at column one
on the last row, sends CRLF and writes a numbered line. Each process
warms up for 20 packets and records 2,000 samples per scenario. It checks
the delta on selected frames, including reconstruction and changed row
indices. P50 and P95 are the medians of process percentiles. The two
grids are 155 columns by 55 rows and 256 columns by 128 rows.

The new driver prebuilds 4,000 packets per case. It times feed and
capture independently inside a loop. Its total includes timer reads
and retiring the previous frame, with no delta construction.
Each process checks the visible lines, cursor, history count, and all
retained pages outside the timed loop. Native cases verify row identities
and content. For paired changes we take the median of final/base time
ratios across matched processes, subtract one and express the result as
a percentage. Negative means less elapsed time.

## Hosted results

The original 128-row CPU 28 case reproduces the regression in both
series. With the new code all four combinations of CPU and size take
less feed time than either reference. Columns under each run are
**scheduling → status → current** in nanoseconds.

| CPU | Rows | Initial feed P50 | Repeat feed P50 | Repeat paired change vs status | Faster pairs |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 6 | 55 | 238 → 243 → 206 | 225.5 → 228 → 197 | −13.31% | 12/12 |
| 6 | 128 | 309 → 309 → 219.5 | 290 → 290.5 → 209.5 | −27.90% | 12/12 |
| 28 | 55 | 519 → 550 → 422.5 | 482.5 → 509.5 → 392 | −22.93% | 12/12 |
| 28 | 128 | 686 → 813.5 → 501.5 | 613 → 650 → 439.5 | −32.82% | 12/12 |

The next table reports **status → current**. Capture and delta come
from the original probe. The loop uses the new driver's CUP, CRLF and
line case with a capture after every feed. Loop values are medians of
per-process average ns per update. Stage medians cannot be added to
recover the loop. The repeat is shown separately since the initial
series had larger fluctuations, especially on CPU 6.

| CPU | Rows | Repeat capture P50 | Repeat delta P50 | Repeat loop | Initial loop change | Repeat loop change |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 6 | 55 | 498 → 508 | 438.5 → 447 | 953.58 → 938.88 | +1.34% | −1.78% |
| 6 | 128 | 968.5 → 994.5 | 907.5 → 905 | 1730.30 → 1694.69 | −0.67% | −2.37% |
| 28 | 55 | 749 → 730 | 656 → 646 | 1365.08 → 1295.39 | −6.34% | −5.06% |
| 28 | 128 | 1621.5 → 1463 | 1559 → 1495 | 2840.88 → 2752.30 | −5.09% | −2.33% |

CPU 6 spent 2.7–2.9% more time capturing the scroll frame in the
repeat. CPU 28 spent 2.5–9.7% less. The new driver also exercises
continuous lines without CUP, blank lines, alternate screen, disabled
history and positioning alone. For continuous lines with no intervening
captures, the repeat's feed change ranged from −13.8% to −26.3%.
With a frame per line, loop changes ranged from −6.2% to +0.1%.

## Shared screen operations

The native cases use the public screen APIs with one changing
character per row and a long blank tail. The vertical case calls
`vertical_motion` with capture, as on the Ember path. The legacy case
calls `archive_frost_legacy_row` before `scroll_region_one`, as on
the Frost path. They omit application history storage, native parser
dispatch, PTYs and UI callbacks. The region case omits capture, and
the bare grid control bypasses the screen owner entirely.

| CPU | Rows | Vertical ns, repeat | Initial change | Repeat change | Legacy ns, repeat | Initial change | Repeat change |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 6 | 55 | 173.38 → 129.57 | −21.44% | −26.66% | 153.77 → 114.84 | −24.94% | −25.60% |
| 6 | 128 | 237.70 → 185.89 | −24.11% | −21.55% | 218.19 → 166.05 | −23.14% | −23.86% |
| 28 | 55 | 281.52 → 239.83 | −14.44% | −14.69% | 260.59 → 216.10 | −15.98% | −17.16% |
| 28 | 128 | 392.67 → 332.28 | −15.98% | −15.49% | 371.48 → 308.38 | −18.58% | −17.02% |

The two paths with archive capture improved in every repeat pair.
The region-only control varied from −7.6% to +0.3%. Bare grid time
varied from −2.1% to +1.0%. The measurements support an improvement
for scrolling short lines with blank padding. They do not establish
a gain for every grid operation.

## Other workloads

The six-pair non-scrolling status controls had mixed results.
In the initial panel, CPU 6's native Ember save/restore case took
13.25% longer. The repeat showed +2.31%. The repeat's three terminal
paths showed save/restore changes from −0.56% to +3.24% and direct
positioning changes from +0.56% to +5.42%. The largest repeat regression
was direct Hosted positioning on CPU 6, slower in all six pairs.
The shared parser itself did not change in this round.

The [eight stored PTY captures](../visible-and-history-20261217/README.md)
on CPU 28 passed the same per-packet witnesses and final output checks.
The first pass overlapped integration tests and used six pairs of at least
2 MiB. The repeat ran after those tests and used eight pairs of at least
4 MiB. For each input, the CPU ratio divides final median process CPU
time by the status build's median. Geometric means across inputs were
1.0075 then 0.9993 for feed alone and 0.9874 then 0.9982 for a consumer
taking deltas every eight packets. The repeat's feed ratios ranged from
0.9753 to 1.0192. These broader workloads show little overall change.

## Verification and replay

The [differential probe](scroll-diff.rs) compared 46,560 archive cases
across lengths, positions, wrapping and blink policies. The same builds
agreed on 1,059 snapshots of edits, decorated text, full-screen and
partial up and down shifts with capture intervals of 1, 3, 7 and 31.
The probe reapplies deltas and checks earlier frames, cursor and history.
Separate tests cover the transition from a distance to a row map, base
changes, resize, the ring boundary, pending rows, wide cells, printed
spaces, tab padding, erasure with a background and hyperlink resources.

The NVIDIA GeForce RTX 4090 D (driver 570.153.02) passed GL and Vulkan
checks on private Weston virtual outputs at 60, 120 and 240 Hz. Twelve
fresh processes returned 720 presentation receipts in the burst and
stream cases. A separate offscreen replay matched 960 previous pixel
fingerprints. These graphics runs check compatibility. No physical
keyboard or monitor latency is inferred from CPU or compositor timings.

From the repository root, check [source hashes](sources.sha256) and
recompute summaries from the [observations](measurements.zip). The
checker validates timing order, input sizes, frame delivery charges,
changed row counts, output digests and the original two frame binary
hashes against the status checkpoint. The first two frame binaries
and all final timed probes were independently rebuilt byte for byte.

```sh
report=docs/benchmarks/scroll-feed-20261217
sha256sum -c "$report/sources.sha256"
python3 -B "$report/check.py"
```

On Linux, use available CPU numbers for a new comparison. The
[builder](build.sh) restores the previous source in a new directory
with [the reverse patch](baseline.patch.gz) and restores the earlier
version from that copy with the preceding checkpoint's patch. Each
version has a separate Cargo target directory.

```sh
work=$(mktemp -d)/build
bash "$report/build.sh" "$work"
python3 -B "$report/pairs.py" "$work" "$work/results" --cpus 6 28
python3 -B "$report/check.py" "$work/results"
python3 -B scripts/terminal-performance/observe-panel.py \
  --baseline "$work/base/observe-native" --candidate "$work/final/observe-native" \
  --suite captures --mib 4 --trials 8 --cpu 28 --output "$work/replay.json"
```

The [private compositor instructions](../mapped-and-search-20261217/README.md#verify-and-replay)
describe the mapped GTK test. Use `--burst` and `--stream` separately
with `--refresh-mhz` set to 60000, 120000 or 240000.
