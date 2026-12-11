# Packed palette selectors for narrow UTF-8 history

Short styled narrow UTF-8 rows with named colors use packed selectors in
their retained palette records. One pen uses zero selector bytes. Two pens
use one bit per cell, three or four use two bits, and the remaining supported
palettes use four bits. The existing full-selector and run codecs still
serve the other archive shapes. Selectors cover physical columns, and the
UTF-8 text remains directly available to history search.

The encoder stages the palette, selectors and UTF-8 text in bounded scratch,
then allocates the exact retained payload. Viewport decoding expands the
selectors into a bounded stack buffer before emitting typed cells. The
existing full-selector format reads its selector slice directly. The
focused checks exercise each packed width, byte boundaries, colors,
rendition, truncated rows, invalid indices and padding. They compare the
stored cells and reversed search traversal against the previous format.

## Captured cargo tree output

The comparison uses the preceding ordinary-release engine and the exact
9,661-byte cargo-tree capture. The 8 MiB pressure replay consumes 869 copies.

| Retention measure | Previous palette format | Packed selectors |
| --- | ---: | ---: |
| Charge for the latest 360 rows | 63,496 bytes | 54,535 bytes |
| Saved rows under 8 MiB | 47,587 | 55,307 |
| Exclusive physical history end | 124,228 | 124,228 |

All 47,587 overlapping saved rows and the live grid agree on public cell,
style, copy-text and cursor projections. The ordinary 360-row replay agrees
on its complete saved and live projection. [Original PTY capture](../cargo-tree-pty-20261212/README.md)

## Final release comparison

Each CPU and retention regime uses twelve rotated trials. Values are median
feed MiB per process CPU second. The libvte adapter uses a GTK widget.

| CPU and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| P-core 14, disabled | 168.03 | 167.24 | 195.17 | 239.57 |
| P-core 14, retained control | 95.78 | 104.70 | 106.91 | 268.58 |
| E-core 24, disabled | 124.95 | 122.82 | 120.94 | 146.08 |
| E-core 24, retained control | 68.80 | 76.73 | 70.26 | 156.92 |

The current replay gains 9.40% on P-core 14 and 11.60% on E-core 24 at the
retained setting. Jterm ends with 360 saved rows and has the same 359.43
input-byte-weighted mean as before. Ghostty ends with 519 and has a mean of
358.61 at the calibrated request of 550. Full Jterm saved and live
projections match, and Ghostty matches the shared styled suffix and live
frame. libvte agrees on text, nonblank physical columns and cursor.

An independent CPU 24 feed-window profile uses 12,288 copies and 360 saved
rows. The final styled projections match. Archive policy takes 390 of 1,502
samples, compared with 555 of 1,694 in the preceding release. The named
encoder takes 208 cumulative samples, compared with 356 for the previous
UTF-8 palette encoder. [Sample and source identities](profile/binding.json)

The final history-page control loads 400 fixed pages of 40 rows from the
same 4,096-row cargo-tree tail. Physical copy-page throughput moves by
−1.30% on P-core 14 and −1.93% on E-core 26. Projected viewport-row
throughput moves by −3.92% and −3.10%, respectively.

The ordinary P-core 12 controls at 360 saved rows move by +1.30% for
primary Git, −0.34% for word-diff and −1.15% for ripgrep. P-core 14
repeats ripgrep at −0.61%. The native E-core 28 panel matches all 31 state
projections. Sustained changing unstyled and styled UTF-8 improve 7.78%
and 7.72%, respectively. Repeated styled UTF-8 declines 7.47% and retained
styled spans decline 4.32%. The focused E-core 22 repeat measures −7.54%
on repeated styled UTF-8, +6.90% on changing styled UTF-8 and −3.70% on
retained styled spans.

## Isolated measurements

Rewriting only the named-color encoder while keeping its original bytes
improves retained feed throughput by 9.52% on CPU 14 and 13.41% on CPU 24.
The word-based selector pack improves it by 8.86% and 11.37%, respectively,
while storing more rows. The first packed decoder's viewport read throughput
declines 18.18% on CPU 26. Bounded arithmetic expansion reduces that decline
to 3.14%. A lookup table measures within 0.3 percentage points of arithmetic
expansion for both page operations.

The final source keeps the established UTF-8 dispatcher. Moving it to its
own module gives inconsistent changes across source combinations and CPU
classes. The rebased RGB SGR lexical cache reduces E-core changing UTF-8
throughput by 10.02%, with little paired gain on primary Git on that core.
[Dispatcher experiment](../utf8-dispatch-layout-20261212/README.md)
[RGB lexical-cache experiment](../rgb-sgr-lexical-cache-narrow-20261212/README.md)

The combined engine also supports Kitty `X` and `Y` offsets for stationary
natural-size and one-axis placements. Native Kitty and GTK match on every
aligned RGB byte in seven stages. Twelve PTY cases compare quiet replies
and cursor reports. [Native and GTK offset evidence](../kitty-offset-layouts-20261212/README.md)

The final source passes 1,510 engine tests, seven doctests, 214 runtime tests,
29 Linux PTY tests, the GTK embedding test under Xvfb, strict Clippy and
Rust 1.86 all-target checking.

## Reproduction

Extract `final-engine.tar.gz`, build locked release and link `adapter.rs`
against its rlib. The previous source is the exact
[narrow UTF-8 history release](../narrow-utf8-history-20261212/README.md).
`cargo-peer.py` performs the fixed-history and calibrated peer runs.
`pressure-adapter.rs` reports the charged bytes and the latest styled
projection. `history-suffix.rs` checks the full shared saved tail in pages
of at most 40 rows. `read-history.rs` and `read-history-ab.py` measure the
raw and projected history readers.
