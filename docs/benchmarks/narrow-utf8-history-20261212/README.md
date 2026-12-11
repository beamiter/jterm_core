# Packed history for narrow UTF-8 rows

Styled rows whose first cell is non-ASCII can use the existing UTF-8
palette history codec even when each cell occupies one column. The private
archive stores a palette, one index per cell and UTF-8 text. The existing
run codec handles rows where the palette would be larger or exceed its pen
limit. Geometry, retained row identities, copy metadata and byte admission
continue through the same archive paths.

The focused oracle compares the two codecs on single-column glyphs,
wrapped and hard rows, indexed and RGB colors, hyperlinks, protection,
blink, overline and both recorded space modes. It verifies decoded cells,
search text, space geometry and the encoded fallback for too many pens.

## Captured cargo tree output

The frozen 9,661-byte PTY capture includes dim UTF-8 box drawing, dependency
names and colored package annotations. The ordinary release adapters replay
those same bytes in 4,096-byte chunks. The isolated archive change gains
14.64% at 360 rows on P-core CPU 14 and 12.07% on E-core CPU 24. No-history
throughput changes by −0.95% and +0.12%, respectively. Full Jterm text,
styles, columns, cursor and history projections match on both processors.
[Original PTY capture](../cargo-tree-pty-20261212/README.md)

| Retention measure | Complete palette-line baseline | Packed narrow UTF-8 |
| --- | ---: | ---: |
| Charge for the latest 360 rows | 125,884 bytes | 63,496 bytes |
| Rows retained under 8 MiB | 24,166 | 47,587 |
| Exclusive physical history end | 124,228 | 124,228 |

The pressure comparison replays 869 copies. At both limits, the full latest
360 rows and live text, styles, columns and cursor match. The retained
projection starts at absolute row 100,062 in the baseline and 76,641 with
the packed representation under the 8 MiB limit.
The final release also matches the digest of all 24,166 shared saved rows
and the live grid. This replay hashes glyphs, colors, exposed rendition and
space state, cluster text, copy text, wrap provenance and cursor. The
observer walks the public history API in pages of at most 40 rows.
[Full shared-history receipts](history-suffix-final.log)

Separate CPU 24 feed-window profiles replay 12,288 captures with 360 saved
rows. Both produce the same final projection. Archive policy accounts for
798 of 1,923 baseline samples and 556 of 1,678 packed-build samples.
The legacy run encoder drops from 513 inclusive samples to 9, and the
UTF-8 palette encoder accounts for 339 samples in the packed build.

The same application also establishes a mean-depth control for signed
Ghostty tip. With a request of 360, Ghostty averages 191.75 saved rows and
ends at 136. Request 550 averages 358.61 rows and ends at 519. Jterm's
fixed request of 360 averages 359.43 and ends at 360. The byte-weighted
means use 2,607 samples after feed chunks and preserve each peer's actual
eviction schedule. [Depth summary](cargo-depths.json)

## Final release comparison

The ordinary release matrix uses twelve rotated trials per CPU and retention
regime. Values are median feed MiB per process CPU second.

| CPU and history | Previous Jterm | Current Jterm | libvte 0.84.1 GTK widget | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| P-core 14, disabled | 178.86 | 181.43 | 207.40 | 252.10 |
| P-core 14, retained control | 85.30 | 98.77 | 110.14 | 279.47 |
| E-core 24, disabled | 124.55 | 126.04 | 122.23 | 148.39 |
| E-core 24, retained control | 61.23 | 69.54 | 70.93 | 158.37 |

The paired retained CPU gain is 16.14% on CPU 14 and 13.66% on CPU 24.
Both Jterm builds and libvte end with 360 rows, and Ghostty ends with 519.
The two Jterm builds match their entire projections, and Ghostty agrees on
the styled live grid and shared 360-row suffix. The libvte check covers
text, physical column heads and cursor. The final Jterm depth trace matches
the preceding build byte for byte. The final 8 MiB pressure replay retains
47,587 rows with the same 124,228 exclusive end and exact latest 360 rows.

The matched ordinary application controls on CPU 12 move by −2.55% / +0.92%
for ripgrep, +0.63% / +0.03% for primary Git, and +1.84% / +1.47% for Git
word-diff, with history disabled / 360 rows. Every paired run compares the
full style and cursor projection. The focused native E-core 22 repeat gives
−5.32% for changing unstyled UTF-8, −3.94% for changing styled UTF-8, −1.41%
for mixed emoji history, and +5.10% for retained styled spans. The full
31-workload E-core 28 panel confirms the changing-input movements at
−5.38% and −3.66%, with retained styled spans up 4.90%.

The final engine passes 1,506 tests and seven doctests, strict Clippy, Rust
1.86 all-target checking, 214 runtime tests, 29 Linux PTY tests and the GTK
embedding test under Xvfb. The release also includes Kitty natural raster
sizing and one-axis aspect scaling. [Native and GTK raster sizing](../kitty-raster-sizing-20261212/README.md)

## Other archive experiments

Four independent probes retained the full styled state. A single stack
record for named certified encodes gains 0.17% on retained ripgrep.
Separating heap-charge calculation for uncommon archive shapes gains 0.52%
on the E-core replay. A named-pen AVX2 painter moves by −0.18%. Encoding
palette lines from their input spans when they are painted moves by −7.05%
after carrying their packed data across the live screen. These measurements
support keeping the established complete-palette route for ripgrep.

A separate box-drawing print probe improved the captured application with
history disabled. In the combined source its dedicated dispatcher slowed
changing unstyled UTF-8 by 13.67% and changing styled UTF-8 by 7.06% in the
E-core 22 repeat. Moving the probe to the caller produced declines of 18.94%
and 9.70% on those same controls. The final source uses the preceding text
dispatcher. [Rejected probe measurements](rejected-box-prefix/)

## Reproduction

The baseline archive and ELF identities are pinned in the
[complete palette-line evidence](../complete-palette-line-20261212/README.md).
Extract the engine and apply one isolated patch with `patch -p1` from the
`jterm_engine` directory. Build locked release and link `adapter.rs` to its
rlib. `git-cpu-ab.py` checks the complete paired frame and history for 0 and
360 saved rows. `pressure-adapter.rs` additionally reports charged bytes and
absolute history bounds. The depth adapters query saved rows at each chunk
boundary. `cargo-peer.py` rotates the uninstrumented engines and compares
their live and shared saved projections.
