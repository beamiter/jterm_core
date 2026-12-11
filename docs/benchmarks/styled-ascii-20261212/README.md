# Styled ASCII output and current Ghostty reference, 2026-12-12

The AVX2 RGB ASCII writer builds a cell template from the typed rendition
and writes four cells per group. The printable character goes in the low
character byte and spaces receive the existing flag delta. Both RGB values
occupy initialized fields throughout each input cell. Default-color output
continues through its own writer. Tests compare every group boundary against
typed cells with different glyphs, flags, colors, and hyperlink identifiers.

## Isolated native measurements

| Variant | Primary Git with zero saved rows | Primary Git with 360 saved rows |
| --- | ---: | ---: |
| Packed template patch positions | +0.12% | +0.83% |
| Mixed-color first-half template comparison | +2.24% | +2.11% |
| Template halves | +2.52% | +1.96% |
| RGB ASCII writer | +3.49% | +3.60% |
| Writer for arbitrary colors with template halves | +4.74% | +2.96% |
| RGB writer with template halves | +5.32% | +4.09% |

Every pair matches the raw, styled, and cursor projections. The selected
RGB-only writer has E-core controls of +1.66% styled redraw, +0.59% retained
scroll, and +0.71% ASCII scroll. The two combined writer/compare variants
have retained-scroll controls of −6.49% and −5.71%, respectively. Detailed
per-workload pairs and exact source changes are in `isolated-variants.tar.gz`.

The official signed Ghostty tip `1.1.1-dev+90c6085` was built and checked
against the signed 1.1.0 tag. The VT source is identical between the two
official assets. The prior integrated Jterm build replayed the same captured
Git output at 192.40 MiB per CPU second with 360 saved rows. The tip measured
370.59 MiB per CPU second at the calibrated request, with exact matching
final projections. [Official tip source, signature, and replay](../ghostty-tip-20261212/README.md)

## Integrated build

The integrated build also decodes eight core-Han UTF-8 triples at a time on
AVX2. The vector decoder validates each lane and stays within both input and
output bounds. The original scalar decoder handles the remaining input.

| Real Git corpus | Native paired CPU throughput, zero saved rows | Native paired CPU throughput, 360 saved rows |
| --- | ---: | ---: |
| Primary, 14 pairs on logical CPU 10 | +4.32% | +2.01% |
| Second, 12 pairs on logical CPU 14 | +3.49% | +1.86% |

| Ordinary release peer matrix | Prior Jterm | Integrated Jterm | libvte 0.84.1 | Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Zero saved rows | 329.05 | 351.08 | 188.26 | 290.90 |
| 360 saved rows, calibrated Ghostty request | 191.23 | 196.21 | 114.16 | 369.28 |

Values are median feed CPU MiB/s. Ten interleaved samples per build and
regime ran on logical CPU 4. Each replay covers 8,784,375 input bytes. The
integrated native sampled depth trace matches the previous 2,145-point
trace, with a byte-weighted mean of 359.23. The requested Ghostty depth is
550, with calibrated mean 358.31 and final depth 360. Text, nonblank
column heads, and cursor match across all five builds. Jterm and Ghostty
also match styled heads, decorated blanks, and physical backgrounds.

Integrated E-core controls versus prior Jterm include +19.90% CJK redraw,
+5.83% retained CJK, +4.23% styled redraw, and −1.94% ASCII redraw. All
control cell/cursor checks passed. The integrated build also passes the nine
captured Vim checkpoints, engine tests, seven doctests, Rust 1.86 all-target
checking, strict Clippy, Linux PTY, and GTK embedding.

A foreground PTY in Hosted GTK/X11 painted adjacent Han glyphs and styled
ASCII on two RGB backgrounds. The graphics-only and text-optimized builds
reported the same cursor position. All 40,911 pixels in the two-row crop
match byte-for-byte. The crop, fixture, capture script, and exact binary
hashes are archived under `pixels`.

Hosted Kitty graphics accepts direct zlib RGB/RGBA uploads after validating
the declared layout and stream completion. Pending transfers accept the
metadata-free final APC emitted by the client when it omits `m=0`. The
native GTK and Kitty replies agree for all six controls, including the
real three-APC compressed upload. [Native graphics reply comparison](graphics-client-parity.json)
