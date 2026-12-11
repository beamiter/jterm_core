# Batched scrolling of complete palette lines

Hosted can validate consecutive palette lines at the bottom of a full-screen
scroll region, archive the outgoing rows in input order and rotate the grid
once. Each staged line must fit, end in CRLF and leave a default-color erase
pen. The capped batch leaves the old bottom row on screen, so every outgoing
row exists before the following lines are painted. The painter writes the
new prefixes over the recycled rows and clears the uncovered part of each
old content bound. Normal line dispatch handles the first ineligible line.

The differential oracle checks the batched path against one-byte feeding at
2, 3, 9 and 40 rows. It exercises active transcript identities, small
history limits, command observation, wide and annotated rows, inherited
and reset-led colors, and a nondefault erase pen. It compares raw paint,
saved rows, space metadata, text, cursor, reply order and source lookup.

## Isolated measurements

The first version groups up to eight rows and fills each recycled row before
painting. It improves ordinary retained jq on P-core 14 by 11.24% and on
E-core 24 by 2.38%. The final painter overwrites the typed prefixes and
clears the remaining old content once. Its isolated gains are 17.39% and
13.26% for retained jq on those same cores, and 10.90% for retained ripgrep
on P-core 12. The complete styled projections match.

An untimed single-capture trace of the eight-row version groups 5,020 jq
lines and 701 ripgrep lines. The sixteen-row alternative improves the jq
control by 2.26% on P-core 14 and changes it by −0.28% on E-core 24 relative
to eight rows. It retains the same capture and projection semantics.

The isolated E-core 27 feed profile replays 1,024 jq captures at 360 saved
rows. The eight-row painter yields 2,859 samples and 107 inclusive shift
samples. The preceding frozen release yields 3,386 samples and 635 shift
samples on the same CPU and projection.

A separate batch admission probe reserved the peak history charge for a
window before replacing its oldest rows. It moved retained jq throughput by
+0.64% on P-core 14 and +1.25% on E-core 26, and retained ripgrep by −1.38%
on E-core 24. The scroll batch uses the established per-row history
admission policy.

The feed-gate probe for history-disabled jq recovers about 1% on both cores
and has regressions in retained P-core controls. The atomic ASCII-tail
rewrite likewise produces mixed controls. These experiments have separate
source and timing receipts.
[Feed-gate validation](../inherited-palette-feed-gate-20261212/README.md)
[ASCII-tail validation](../sealed-ascii-tail-negative-20261212/README.md)

## Final release comparison

The final ordinary release improves retained jq by 17.46% on P-core 14
and 14.86% on E-core 18. Retained ripgrep improves 11.25% and 10.25% on
the same cores. No-history jq improves 2.56% and 3.37% relative to the
immediately preceding release. Ordinary retained primary Git improves
12.08% on E-core 18 and changes by +0.69% on P-core 14. These are sixteen
paired trials per CPU and application with the full styled state checked.

The peer matrix uses twelve rotated trials and reports median MiB per feed
CPU second. VTE uses a realized GTK widget. The Ghostty adapter links its
pinned signed VT release.

| Capture, CPU and history | Jterm | libvte 0.84.1 | Ghostty tip |
| --- | ---: | ---: | ---: |
| jq, P-core 8, disabled | 200.74 | 149.72 | 207.99 |
| jq, P-core 8, retained control | 161.60 | 94.20 | 230.78 |
| jq, E-core 24, disabled | 128.13 | 88.16 | 121.68 |
| jq, E-core 24, retained control | 104.22 | 61.27 | 138.65 |
| ripgrep, E-core 26, disabled | 274.32 | 150.16 | 192.90 |
| ripgrep, E-core 26, retained control | 203.09 | 80.65 | 218.66 |

The jq mean sampled depths are 359.63 and 357.49 for Jterm and Ghostty.
The ripgrep test uses the first complete replay count above 8 MiB where
Ghostty retains at least 360 rows at the calibrated request. At 119 repeats,
mean sampled depths are 359.28 and 358.73. Jterm and VTE finish with 360
saved rows in both captures. Ghostty finishes with 504 for jq and 371 for
ripgrep. Text, columns and cursor match over the complete 360-row shared
tail and live grid. The Jterm and Ghostty projections also match styles
and backgrounds. [Endpoint calibration](ripgrep-endpoint-sweep.json)

Under 8 MiB pressure, the final build matches the previous typed projection
and charge for all 68,416 saved jq rows and all 56,297 saved ripgrep rows.
Their projected viewport digests match across five widths. The final jq
profile uses the same 1,024 captures and E-core 27 as the preceding profile.
Total samples fall from 3,386 to 2,831, and inclusive shift samples fall
from 635 to 124. [Profile identity](profile/binding.json)

The final E-core 28 panel matches all 31 state projections. Changing
styled UTF-8 declines 10.08% and changing unstyled UTF-8 declines 1.92%.
The CPU 22 repeat measures declines of 10.61% and 2.21%, respectively.
The cold graphics-dispatch outline and boxed graphics-state probes reduce
the changing-styled decline in their isolated E-core tests and have
varying results on other controls. The release keeps the established
graphics state representation.

## Named Kitty placements

The release accepts distinct stationary placement IDs on a shared stored
raster. A client can move one placement, delete another and reuse the image
until its final view is released. Eligible underlying scalar text and style
survive placement and deletion. The exact final GTK build matches the
native lifecycle replies, all nine natural-size painted components and
their relative positions in the six painted stages. Both backends restore
their underlying styled text. [Native and GTK evidence](../kitty-named-placements-20261212/README.md)

The release passes 1,534 engine tests, seven doctests, 214 runtime tests,
29 Linux PTY tests, GTK embedding, strict Clippy and Rust 1.86 all-target
checking.

## Reproduction

Build the previous [inherited palette-line source](../inherited-palette-jq-20261212/README.md)
or the exact `final-engine.tar.gz` in locked release and link `adapter.rs`
against its rlib. `git-cpu-ab.py` records paired release timings and complete
states. `compare-peers.py` accepts the calibrated repeat count for a chosen
PTY capture. `history-suffix.rs` and `viewport-suffix.rs` check the complete
pressure tail and resized viewport projection.
