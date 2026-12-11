# Inline and shared row annotations, 2026-12-12

The first annotation now fits inside the row metadata allocation. A grid
remembers the most recent single inline text annotation through a weak
reference. New rows can share it when column and text agree. An edit uses
copy-on-write and the weak reference does not keep otherwise unused row
data alive. A normal clone reserves the exact entry count and a replay
clone preserves spare capacity. Focused tests verify isolation, copy
operations, and charge equality between unique and shared editing paths.

## Actual Git output with the annotation change

| Capture and history regime | Prior feed allocations | New feed allocations | Prior charged history | New charged history |
| --- | ---: | ---: | ---: | ---: |
| Primary, zero saved rows | 146,585 | 3,935 | 0 B | 0 B |
| Primary, 360 saved rows | 232,264 | 89,614 | 140,044 B | 105,772 B |
| Second, zero saved rows | 112,800 | 3,637 | 0 B | 0 B |
| Second, 360 saved rows | 179,559 | 70,396 | 136,084 B | 102,260 B |

Allocator counters cover the feed loop, independently from timing. The
history charge comes from `history_retained_bytes()` after replay. All live
and saved styled projections match for both captures. The count gives
allocator calls and requested bytes, and the history charge follows the
existing per-row accounting policy for shared ownership.

| Capture | Paired CPU throughput, zero saved rows | Paired CPU throughput, 360 saved rows |
| --- | ---: | ---: |
| Primary, 14 pairs at 8 MiB | +2.69% | +2.23% |
| Second, 12 pairs at 6 MiB | +1.98% | −0.49% |

Native runs use 4,096-byte chunks at 120×40 on logical CPU 10. E-core
controls on CPU 30 range from −2.43% on changing emoji redraw to +1.04%
on ASCII redraw. All control projections pass. The zero-history and
history-retained cases use separate paired comparisons.

The row rotation and early template rejection experiments remained within
−1.55% to +1.51% on the primary Git pair. Their isolated source and raw data
are archived here. The original annotation variants with derived SmallVec
cloning exposed a capacity difference on the existing forced-copy tests.
The selected variant explicitly controls clone capacity and passes those
tests, the complete engine suite, Rust 1.86 checking, and strict Clippy.

## Retention comparison

Ghostty 1.1.0 with a history request of 64 and Jterm with a limit of 360
both finish the primary Git replay at 360 saved rows. Their input-byte
weighted post-chunk means are 191.36 and 359.23 rows. Requesting 550 from
Ghostty raises its sampled mean to 358.31 while keeping the same final
360-row state. Page-pruning trajectories still differ. A separate ten
sample audit on the prior engine measures 185.69 MiB/s for Jterm at 360
and 358.97 MiB/s for Ghostty at the calibrated request. The matrix runner
accepts that request through `--ghostty-retained-request`.
[Trajectory and suffix audit](../git-retention-trajectory-20261212/README.md)

## Integrated build and ASCII scroll

Before reusing the top physical rows for an ASCII scrolling batch, the grid
captures their content bounds. It then clears only the old tail beyond the
new text. The private differential test compares the actual cell storage,
ring origin, row metadata, archived bytes, and retained charge against the
full-tail clearing implementation through 84 configurations and 18
iterations per configuration.

| Integrated E-core workload | Paired CPU throughput vs prior Jterm | Paired CPU throughput vs Ghostty 1.1.0 |
| --- | ---: | ---: |
| ASCII scroll | +24.82% | +92.77% |
| ASCII redraw | +3.65% | +18.92% |
| Retained CJK | +0.13% | +68.05% |
| Retained styled spans | +0.33% | +16.83% |
| Retained scroll | −0.09% | −7.48% |

All cell and cursor checks pass. The changing emoji redraw control versus
prior Jterm decreases 2.29%. The separate ordinary build for the padding
change gains 36.94% on ASCII scroll and 0.33% on styled redraw. Native
integrated Git changes at zero history are +2.21% and +1.63% on the two
captures, and at 360 rows they are −0.44% and −1.42%. The integrated
allocation and retained-history receipts reproduce the storage gains in
both tables above.

| Ordinary release peer matrix | Prior Jterm | Integrated Jterm | libvte 0.84.1 | Ghostty 1.1.0 |
| --- | ---: | ---: | ---: | ---: |
| Zero saved rows | 319.25 | 328.44 | 186.22 | 286.37 |
| 360 saved rows, calibrated Ghostty request | 189.44 | 191.11 | 114.22 | 359.90 |

Values are median feed CPU MiB/s. The integrated trajectory matches all
2,145 prior native samples, with a mean of 359.23 and a final depth of 360.
The Ghostty request is 550 for the retained regime. Each sample replays
8,784,375 bytes from the same Git capture on logical CPU 4. The five builds
match text, logical column heads, and cursor across the full final rows.
Jterm and Ghostty also match rendition and background projections.

The integrated engine suite, doctests, Rust 1.86 all-target check, strict
Clippy, Linux PTY, GTK embedding, and nine Vim trace checkpoints pass.
