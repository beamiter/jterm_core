# Direct packed history viewport rows

A complete packed UTF-8 source row can decode directly into the immutable
cell array published by the viewport. The decoder unpacks the selectors,
writes every visible cell into one allocation, fills any implicit blank
tail and restores drawn-space occupancy. The existing reader handles
partial and joined source rows, width-one geometry and rows with annotation
or underline sidecars. Cached viewports retain and account for the same
published row shapes.

The focused oracle compares the direct path with the staged reader across
unaltered, smaller and single-column widths. It includes drawn trailing
spaces, wrapping, copy geometry, grapheme annotations and underline runs.
The cargo-tree replay verifies the complete 4,096-row projected history
across viewport widths 120, 64, 19, 1 and 138. Its pressure replay preserves
the earlier history charge, 55,307 saved rows and their complete raw
projection under 8 MiB.

## Final viewport and replay measurements

The ordinary reader measures 400 requests for pages of 40 rows against the
same 4,096-row cargo-tree tail. The jump schedule advances 113 rows between
requests. The scroll schedule advances one row and reuses the overlapping
part of the previous viewport. Each measurement uses 16 alternating pairs.

| Workload | P-core 14 gain | E-core 26 gain |
| --- | ---: | ---: |
| Projected viewport jumps | +26.64% | +38.99% |
| Projected one-row scrolling | +5.57% | +6.86% |
| Physical copy page control, jump run | −1.55% | −0.59% |

An independent CPU 27 profile covers 256,000 viewport jumps. Both runs end
with the same layout depth and retained charge. Scoped CPU time changes
from 2.704 to 1.892 seconds. Out of 2,701 baseline samples, 1,894 include
full physical decompression. The final profile has 1,888 samples, of which
38 include full physical decompression and 557 include the direct packed
prefix path. [Profile and binary identities](profile/binding.json)

The native release improves sustained repeated styled UTF-8 by 15.49% on
CPU 6, 15.47% on CPU 14 and 19.67% on CPU 28. Both P-core panels also improve
ASCII redraw, and the 31-workload E-core panel matches every projection.
E-core 28 changing styled UTF-8 declines 6.38% in that panel. The E-core
22 repeat measures +20.56% for repeated styled UTF-8 and −6.11% for
changing styled UTF-8. In ordinary
P-core 12 tests with 360 saved rows, primary Git changes by −1.61%, word-diff
by −0.86%, ripgrep by −2.05%, and jq by +0.26%. A matched E-core cargo-tree
replay gives a paired change of +0.18% with history and +1.25% without history.

## Independent jq capture

An actual jq 1.6 process emits colored, sorted JSON into a PTY. The final
ordinary Jterm replay uses 29 copies of the 290,638-byte capture. Results
are median feed MiB per process CPU second on E-core 18. The libvte
adapter uses a realized GTK widget.

| History | Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: |
| Disabled | 130.58 | 88.11 | 123.48 |
| Retained control | 69.74 | 60.65 | 138.39 |

At the retained setting Jterm and libvte end with 360 rows and Ghostty ends
with 504. Jterm's final depth trace matches the preceding release exactly.
Mean depth is 359.63 for Jterm and 357.49 for Ghostty at request 550. The
common 360 saved rows and live grid agree on text, columns and cursor across
all three adapters. Jterm and Ghostty also agree on the shared styles and
backgrounds. [Final jq receipts](final-jq-peer-e18.json.gz)
[Independent P/E comparison and capture](../jq-pty-comparator-20261212/README.md)

## Experiments

The first immutable-row implementation improves the cold viewport read
by 27.06% on P-core 14 and 35.55% on E-core 26. Collecting into an exact-size
iterator gives 18.26% and 17.84% on the same runs. Extending that iterator
implementation to physical copy-page decoding gives −7.49% and −8.88% for
the raw page control. The release uses the bounded direct fill for viewport
rows and the established staged reader for raw copy pages.

The engine also uses the tracked nondefault-cell end as a proof for replay
into an already blank suffix. Geometry checks still apply before the proof,
and segments inside the tracked content use the exact cell scan. The
differential test checks the proof after scrolls, wide writes, checkpoint
restoration, raw mutation and resize. [Isolated replay experiments](../replay-suffix-proof-20261212/README.md)

The release extends Kitty X/Y offsets to cursor-moving placements, including
the default cursor mode. Native Kitty and GTK match on all aligned pixels
in eight stages and on every reply in a 72-record protocol matrix.
[Native and GTK evidence](../kitty-moving-offsets-20261212/README.md)

The final source passes 1,514 engine tests, seven doctests, 214 runtime
tests, 29 Linux PTY tests, the GTK embedding test under Xvfb, strict Clippy
and Rust 1.86 all-target checking.

## Reproduction

The [preceding source](../packed-narrow-selectors-20261212/README.md) and
`final-engine.tar.gz` pin the two release builds. Build locked release and
link the archived adapter or reader against the corresponding engine rlib.
`read-history.rs` and `read-history-walk.rs` drive the page benchmarks.
`viewport-suffix.rs` checks resized projections and `history-suffix.rs`
checks the retained raw rows under pressure.
