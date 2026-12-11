# Complete inherited-palette lines in colored jq output

Hosted can preflight a complete printable ASCII line that starts at column
zero with inherited default colors and optional bold, or begins with the
compound bold/default-foreground SGR. The bounded scanner handles the
supported palette selections, resets and bold transitions through CRLF. It
commits a row only after checking the complete input and its terminal
geometry. The existing writer records named span boundaries for archival,
and line feed follows the normal capture and row identity path.

The oracle compares raw cells, complete history, current rendition,
grapheme state, repeat behavior and ordered replies at every split. It covers
indented blanks, OSC link fallback, active grapheme and partial UTF-8 state,
wrapping, command observation and valid control-only lines. Short certified
runs use the supplied pen and attach the drawn-space marker as each cell is
written. A separate oracle compares that writer with the general ASCII
writer across lengths and both all-space and mixed text runs.

## Captured application

The fixture is the exact 290,638-byte colored jq 1.6 PTY capture from the
independent peer comparison. It carries the application's original
indentation and compound SGR, including inherited bold/default punctuation.
[Capture and prior peer measurements](../jq-pty-comparator-20261212/README.md)

An early implementation saves 1,014 samples in an E-core 24 feed profile
of 1,024 captures at 360 saved rows. Fresh compression moves from 1,169
inclusive samples in the preceding release to 662 in the preflight build.
Both builds produce the same styled projection. The subsequent split oracle
covers the explicit control-only fallback.

## Final release comparison

The final ordinary release improves the paired jq retained feed by 36.58%
on P-core 14 and 28.83% on E-core 26. Their no-history controls change by
−5.25% and −3.34%. An independent inherited-line build improves retained
throughput by 25.88–31.00% at widths 80 and 160, with the complete typed
projection checked at both widths.
[Width controls](../jq-inherited-widths-20261212/README.md)

The peer table uses the final merged release. Values are median MiB per feed
CPU second from twelve rotated trials. The libvte adapter uses a GTK widget.

| CPU and history | Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: |
| P-core 8, disabled | 203.98 | 150.22 | 229.44 |
| P-core 8, retained control | 143.67 | 95.64 | 254.36 |
| E-core 24, disabled | 124.66 | 89.50 | 122.72 |
| E-core 24, retained control | 91.54 | 61.62 | 139.57 |

The final Jterm depth trace matches its predecessor byte for byte. Its
input-byte-weighted mean is 359.626 rows. With a request of 550, Ghostty's
mean is 357.491 and its final depth is 504. The peers agree on all text,
columns and cursor in the common 360 rows plus the live grid. Jterm and
Ghostty also agree on the shared styles and background columns.

The ordinary P-core 14 retained controls change by +0.26% for primary Git,
+0.04% for word-diff, +4.35% for ripgrep and +0.81% for cargo tree. The
8 MiB jq stress run retains 68,416 rows at the same charge and exclusive
history end as the previous release. The complete retained-cell digest and
the viewport digest across five widths both match.

On E-core 27 with 1,024 captures, the final feed-window profile sees 3,386
samples with 713 inclusive samples in fresh compression. The prior release
sees 4,098 samples with 1,169 in fresh compression on the same core. Both
profiles produce the same final styled projection.
[Profile and release identities](profile/binding.json)

## Isolated archive experiments

Four archive probes preserve the full terminal projection. The early
styled archive gate changes retained throughput by −2.86% on E-core 24
and −1.11% on P-core 14. The span-loop rewrite measures +1.00% and +1.32%
on E-core 26 and P-core 14. Inline space-mask construction measures +1.66%
on E-core 28 and −1.66% on P-core 14. The erase-tail witness measures
+0.79% and −0.07% on E-core 26 and P-core 14. The inherited-line emitter
retains the existing archive encoder.

An untimed single-capture trace sees 3,132 packed named records out of 5,870
generic encoded rows. They have 23 distinct style layouts. A simulation
using only the tagged rows sees zero layout hits with an eight-entry LRU
and 3,062 with a 16-entry LRU. The trace measures archived layout recurrence.
[Layout trace summary](layout-recurrence.json)

## Numbered Kitty resources and general controls

Direct uploads can name an image number. Placement selects the newest
resource with that number and whole-resource deletion exposes an older
resource when one is still retained. Explicit-ID replacement preserves the
resource's original number and position in creation order. New resources
derive their order from the existing retained set.

The original native comparison covers 49 protocol controls. The final
release reruns all twelve real-client stages with exact graphics envelopes
and all six painted RGB patches byte-identical. Malformed numbered transfers
use Hosted's last-good resource policy, whose observable replies and
fallback differ in the recorded native failure cases.
[Image-number lifecycle](../kitty-image-numbers-20261212/README.md)

The final E-core 28 native panel matches all 31 state projections.
Changing styled UTF-8 improves 0.89%, and changing unstyled UTF-8 declines
6.49%. A CPU 22 repeat checks this split. The discarded layout with a
separate inline birth counter records a 10.07% changing unstyled slowdown
and a 5.84% changing styled slowdown on CPU 22. All compared Rust `Terminal`
values occupy 4,112 bytes. The final CPU 22 repeat measures +1.44% on changing
styled UTF-8 and −6.57% on changing unstyled UTF-8.
[Rejected changing UTF-8 experiments](../changing-styled-dispatch-negative-20261212/README.md)

The release passes 1,523 engine tests, seven doctests, 214 runtime tests,
29 Linux PTY tests, the GTK embedding test, strict Clippy and the Rust 1.86
all-target check.

## Reproduction

Extract `final-engine.tar.gz`, build locked release and link `adapter.rs`
against the corresponding engine rlib. The preceding build is the
[direct-history-viewport release](../direct-history-viewport-20261212/README.md).
The replay tools record paired CPU samples, normalized depth, saved/live
projection and full retained rows under pressure. The jq fixture is preserved
in the [application archive](../jq-pty-comparator-20261212/application-capture.zip).
