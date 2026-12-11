# Bulk physical clear on actual Vim redraw

An actual Vim PTY capture contains 120 scripted live updates and nine checkpoint views, 40,706 bytes at 120×40. The exact retained-row-charge baseline spends 12.4% self samples in Hosted full-display erasure. Optimized native assembly still reconstructs each 16-byte TerminalCell with scalar field stores because its Color enums have padding.

For fills of at least 128 cells, the grid writes one typed cell and uses disjoint bulk copies to double the initialized prefix until it reaches the end. Smaller fills use `slice::fill`. The existing invalidation and post-fill reset preserve row identity, wraps, background color erase, copy geometry, annotations, underline colors and retained accounting.

## Actual application result

Sixteen alternating pairs replay at least 16 MiB through the full-feature Terminal adapter in 4,096-byte chunks. The process CPU clock measures the feed window. Both native and ordinary builds use matching optimized adapter and engine flags.

| Comparison | P6, limit 0 | P6, limit 360 | E core, limit 0 | E core, limit 360 |
| --- | ---: | ---: | ---: | ---: |
| Native copyfill vs exact bf51 baseline | +10.39% | +10.16% | E20 +11.31% | E20 +10.34% |
| Ordinary copyfill vs exact bf51 baseline | +11.48% | +11.79% | E20 +11.51% | E20 +11.58% |
| Native mask+copyfill vs exact mask-only | +10.09% | +10.36% | E30 +8.11% | E30 +8.05% |

Vim uses the alternate screen and saves zero rows in both configurations. Every timed styled state matches. The nine original checkpoint prefixes agree on text, grapheme heads, foreground, background, rendition and cursor.

The E20 feed profile collects 1,463 samples on the baseline and 1,297 with bulk fill enabled. The optimized clear uses bulk copies. Both clock-window receipts record two executable process-clock reads, one start and one stop.

## Controls and exact composition

Twelve alternating native 96 MiB control pairs measure −4.63% for P6 ASCII redraw and −3.69% for repeated plain UTF-8. Both fixtures exercise paths outside full-display erase. A separate baseline rebuild is byte-identical at SHA-256 `61f10949cdf26df27b5422401d6367888d437b9763a6cbdd07ff6f73958991bf`. Its A/A controls measure +0.34% and −0.46%, respectively.

Two variants outline the large-copy helper or restrict it to Hosted ED2. Both retain the Vim gain and the P6 ASCII slowdown. The release uses the generic bulk fill measured above.

The additive comparison uses the isolated palette-space bitmap as its baseline. The preparation patch and source manifest identify that build. The bulk fill changes P6 ASCII by +0.17% and repeated plain UTF-8 by +0.005%. Primary Git changes by +0.65% without history and +1.06% with 360 rows on P6, and +0.18% and −0.62% on E30. Ripgrep on E30 changes by +0.44% and −0.07%. All styled projections agree. The additive E20 controls measure −3.01% for changing plain UTF-8, −2.11% for styled, −2.00% for mixed emoji, −0.14% for repeated styled, −0.03% for repeated plain, −0.76% for CJK and −0.23% for ASCII.

## Correctness and reproduction

The combined mask build passes 707 engine unit tests and Clippy with warnings denied. The focused fill test compares cells, physical ring start, row IDs and revisions, wrap and copy geometry, annotations, underline colors, certificates and source-change metadata against the previous typed fill. It covers sizes 0, 1, 127, 128 and 129, larger grid sizes between powers of two, rotated origins, RGB, indexed, bright and default erase colors, wide and astral scalars, hyperlinks and arbitrary style bits. It repeats the comparison after a default clear.

The baseline engine archive is in `retained-row-charge-20261212`, and the Vim capture is in the sibling `vim-tui` package. Apply `mask-preparation.patch.gz` and then `copyfill.patch` for the additive comparison. Build the engine and `adapter.rs` with matching release flags and pin the runners with `taskset`. The source manifest identifies the engine inputs and executable fingerprints. Update the runner paths for another checkout.
