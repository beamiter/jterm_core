# Hosted history archive shapes, 2026-12-11

History capture keeps an upper bound on the last non-default cell in each
tracked row. Ordinary writes widen the bound as needed. Physical row moves
carry it, raw mutable access invalidates affected bounds, and freshly cleared
rows derive their bound from the erase cell. Compression and template reuse
skip the proven default suffix. Reflow, copied spaces, wrap geometry, raw row
identities, and styled cells are covered by byte and state comparisons.

The wide row cache keeps up to four templates and promotes the last template
used. The wide and styled ASCII templates share the existing 8 KiB dynamic
allowance with archive scratch. Every hit validates the full material row
prefix and the legacy encoding admission rule. Focused tests exercise exact
encoded bytes, geometry capacity, retained-byte charge, budget trimming, and
reused rows whose previously default suffix changes.
[Independent four-slot measurements](../git-wide-template-20261211/README.md)

The benchmark uses a 120×40 screen, 4096-byte feeds, and the original captured
585,625-byte Git graph and changing diff stream. Primary comparisons use
process CPU time for the feed interval. Whole-child CPU time supplements the
synthetic control workloads. Wall clock samples remain in the raw reports.
The baseline and final engine source, probes, and inputs are individually
identified in `provenance.json`.

| Actual Git output, saved rows | Prior Jterm | Final Jterm | Ghostty 1.1.0 | libvte 0.84.1 |
| --- | ---: | ---: | ---: | ---: |
| 0 | 133.53 | 134.36 | 136.91 | 94.31 |
| 360 | 60.19 | 70.81 | 164.99 | 57.02 |

Values are median feed CPU throughput in MiB/s. The ordinary release matrix
ran ten samples per engine and regime on logical CPU 4, rotating engine order
and alternating retention settings. Each sample processed 8,784,375 bytes.
All final raw row counts, text, nonblank logical column heads, and cursor
positions match in both regimes. Jterm and Ghostty also match foreground and
rendition on heads and decorated blanks and every physical background slot.

The native-build comparisons used alternating pairs with live and retained
styled state verification. The second capture contains the original color Git
graph and a single diff, while the primary capture also includes sixteen
changing diff segments.

| Capture | Logical CPU | Pairs | History disabled | 360 saved rows |
| --- | ---: | ---: | ---: | ---: |
| Primary Git capture, 8 MiB target | 14 | 14 | −3.34% | +17.75% |
| Second Git capture, 6 MiB target | 12 | 10 | −3.26% | +18.21% |

On the E core control panel, the final native build gained 9.34% on retained
CJK, 3.48% on retained scroll, 2.97% on retained ASCII, and 1.34% on retained
styled spans. ASCII redraw gained 2.36% and ASCII scroll changed by −0.13%.
In the direct Ghostty pairing, Jterm led by 15.85% on ASCII redraw, 69.81% on
retained CJK, and 15.24% on retained styled spans. Retained scroll trailed by
3.97%. Each retained workload ended with 473 saved rows on both engines.
All final cell checksums and cursor checks passed.

All nine Vim PTY replay checkpoints matched the pinned libvte and Ghostty
outputs. The engine suite passed 1,444 unit and integration tests and seven
doctests. Strict Clippy, the Linux PTY suite, and the GTK embedded-terminal
test passed. The final grid-only run also checks interleaving wide and styled
ASCII templates after the four-slot cache is full.
