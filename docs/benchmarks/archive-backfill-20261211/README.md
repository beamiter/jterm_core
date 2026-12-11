# Hosted backfill and wide-row offsets, 2026-12-11

Hosted archive templates record the UTF-8 byte offset of each stored scalar.
The existing pen, occupancy, and width checks still run. Reusing a row with
changed scalars now writes directly at the recorded offsets. The offset table
counts toward the shared 8 KiB archive scratch allowance.

Terminals using physical resize history backfill now reuse encoded examples
through the same archive policy. Switching between blink-preserving and
ordinary archives resets the encoded examples. The revived row restores
protection and deferred cursor wrap from its own metadata.

## Actual Git PTY captures

| Build and mode | Capture | Logical CPU | Pairs | No saved rows | 360 saved rows |
| --- | --- | ---: | ---: | ---: | ---: |
| Native, ordinary | Primary | 10 | 14 | +1.63% | +3.00% |
| Native, physical backfill | Primary | 14 | 14 | +0.18% | +17.29% |
| Native, physical backfill | Second | 14 | 10 | −0.19% | +17.34% |
| Native, primary reflow and underline colors | Primary | 12 | 12 | +0.74% | +4.08% |

Values are median paired changes in feed CPU throughput. Native pairs use
4,096-byte chunks, a 120×40 screen, the same captured bytes, and the same
retained and live styled projections. The two captures include the original
Git graph with a diff and the sustained graph-plus-changing-diffs stream.
Each sample targets 8 MiB for the primary or 6 MiB for the second capture.

| Ordinary release peer matrix | Prior Jterm | Final Jterm | libvte 0.84.1 | Ghostty 1.1.0 |
| --- | ---: | ---: | ---: | ---: |
| No saved rows | 271.89 | 274.62 | 173.70 | 269.91 |
| 360 saved rows | 142.32 | 144.36 | 103.66 | 337.35 |

Values are median feed CPU MiB/s on logical CPU 4. Ten trials per peer and
regime alternated retention settings in rotating engine order. The five
builds matched final raw row counts, text, logical column heads, and cursor.
Jterm and Ghostty also matched styled heads, decorated blanks, and physical
background slots. Each sample processed 8,784,375 bytes.

The isolated UTF-8 offset change gained 3.32% and 3.52% in two native Git
history runs. One untimed replay found 4,695 wide template hits that patched
text and 23 exact hits. [Independent offset measurements](../git-wide-offsets-20261211/README.md)

Isolated net charge, metadata folding, and single-buffer recycling measured
−0.23%, −0.83%, and −2.25% respectively on primary Git with 360 saved rows.
The isolated raw receipts and source deltas are archived alongside the final
results.

The native E-core peer run led Ghostty by 17.35% on ASCII redraw, 12.17% on
retained styled spans, and 62.42% on retained CJK. Retained scroll trailed by
9.38%. Both adapters reported 473 saved rows for the retained workloads and
matched cell checksums and cursor state on every trial. The separate prior
Jterm comparison ranged from −2.16% on ASCII redraw to +2.03% on styled redraw
across eight controls.

The engine passed 1,447 unit and integration tests and seven doctests.
The focused regression warms an ordinary template, archives and restores
styles and protected cells in backfill mode, and switches back to ordinary
archives. Strict Clippy, Linux PTY, GTK embedding, and all nine Vim
checkpoints passed.
