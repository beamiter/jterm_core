# Retained UTF-8, styled search output, and visible image clearing

This engine freeze combines archive admission and encoding changes, a narrow
extension to wide-character and ASCII fusion, the full-screen one-row scroll
path, and Hosted graphics clearing. The ordinary and native adapters in the
receipts were built from the same engine sources.

## Archive and rendering changes

When a template has only default or named colors, equality of initialized
color tags proves the pen colors match. Scalar text, raw flags and hyperlink
identity are also checked. Indexed and RGB colors continue through full color
comparison. The existing typed-cell oracle also checks the tag comparison
across the full palette and its payload-bearing variants.

A sparse patch can remove at most two adjacent transitions per changed
character. When observing an encoded template, the cache computes the number
of changed characters whose lower bound still makes the compact format
cheaper. A patch above that threshold rechecks the row's transitions. Tests
exercise both a full twelve-character patch and a patch that collapses two
transitions and must fall back to legacy storage.

For a narrow ASCII row with a confirmed default suffix, a different pen at
the row's other end proves that the single-pen codec cannot represent it.
The compact styled-span encoder can then finish the row before the general
geometry scan. A focused test compares both representations' bytes, decoded
cells, geometry and retained charge for wrapping and saved spaces.

Wide-character and ASCII fusion can move the known prefix into the grid
while reserving an extendable final ASCII character for the streaming writer.
The differential test cuts the inputs at every byte and exercises keycaps,
variation selectors, invalid UTF-8, insertion and wrap boundaries. The
one-row scroll specialization moves the existing grid and metadata, with an
exact differential across 12,000 shifts.
[Deferred ASCII fusion checks](../utf8-deferred-ascii-20261212/README.md)
[One-row shift checks](../grid-shift-specialization-20261212/README.md)

## New application capture

Stock ripgrep 16.0.0 ran in a 120×40 PTY against the frozen engine source
snapshot. It searched engine source and tests for `grapheme|ScrollbackLine`
with headings, line numbers and colored matches. The unedited 72,134-byte
capture has 853 CRLF lines. The metadata and compressed payload are in
`ripgrep/`. The first exact profile with 360 saved rows attributed 39.9% of
the 2,264 feed samples cumulatively to archive policy, including 33.2% in
fresh compression and 18.3% in styled-span encoding. The isolated
early-archive change improved the retained stream by 6.72%.

The same ripgrep profile on the final adapter produced 2,095 samples with
identical complete styled state. Fresh compression decreased from 751 to
603 inclusive samples and represented 28.8% of final samples. Styled-span
encoding accounted for 22.6% of final samples. Both profiles use the same
CPU, input, repeat count and feed-window shim.

The peer harness repeats the capture 100 times, giving 7,213,400 bytes per
sample. Ghostty request 550 produces a byte-weighted mean of 358.70 saved
rows versus Jterm's 359.14. Ghostty ends with 386 rows versus Jterm's 360.
The complete Jterm state and styles match across the two Jterm builds. The
common retained suffix and live grid match Ghostty's projected styles, with
text, column heads and cursor also checked against libvte.

## Integrated performance

The native release uses 16 paired trials per capture, replaying approximately
8 MiB per trial in 4,096-byte chunks. Every paired run matches the complete
text, physical column heads, styles, cursor and retained history.

| Captured application output | No history | 360 saved rows |
| --- | ---: | ---: |
| Primary Git graph and diff | +1.78% | +3.77% |
| Second Git graph and diff | +1.37% | +3.73% |
| Git word-diff | +2.62% | +4.40% |
| Colored ripgrep | +8.37% | +8.46% |

The ordinary release reports median feed MiB per process CPU second. The
primary comparison used CPU 4, ripgrep used CPU 12, and word-diff used a
twelve-trial repeat on CPU 14 after the initial CPU 8 run showed bimodal
CPU times across all engines. Both raw word-diff runs are included.

| Corpus and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Primary Git, no history | 361.37 | 380.24 | 181.51 | 284.29 |
| Primary Git, 360 saved rows | 207.56 | 215.43 | 109.95 | 358.72 |
| Word-diff, no history | 421.23 | 425.84 | 145.48 | 417.42 |
| Word-diff, retained control | 275.50 | 285.11 | 113.37 | 468.42 |
| Ripgrep, no history | 284.41 | 306.97 | 246.34 | 331.81 |
| Ripgrep, retained control | 115.31 | 127.42 | 120.04 | 376.44 |

For primary Git all four engines finish with 360 rows in the retained regime.
For word-diff Ghostty ends with 291 and Jterm and libvte with 360. Styled
comparisons validate the shared retained suffix and the full live grid. Jterm's
two builds match all 360 retained rows and the exact 132,110-byte retained
history charge on word-diff. VTE timing includes GTK widget scheduling.
[Ghostty artifact identity](../ghostty-tip-20261212/README.md)

The E-core panel matched cursor and cell checksums on all 29 workloads.
Sustained history with changing unstyled UTF-8 gained 9.26% versus the
immediate preceding build and 9.95% in a separate exact-state paired test
against the build before the regression. Sustained changing styled UTF-8
gained 6.99%. Retained scroll and styled spans declined 2.59% and 2.62%,
and non-CJK history declined 3.47%. A separate CPU 22 repeat confirmed the
direction of these five changes, including +10.32% changing unstyled UTF-8
and −2.94% retained styled spans.

Validation includes 1,484 engine tests, seven doctests, all-target Clippy,
all-target Rust 1.86 checking, 214 runtime library tests, 29 Linux PTY cases,
GTK embedding and nine captured Vim checkpoints. The range differential
also passed after changing the construction of its intentional empty range
to satisfy the Clippy lint. This edit did not change either release adapter.

## Actual Kitty client

The stock `kitten icat --clear` now clears its image in Hosted GTK. A placement
partially scrolled into history has its selected historical slices removed
with the live part. History charges are adjusted through the retained-row
mutation API. Prior snapshots retain their original image. Uppercase `A`
releases upload data when no independent history placement references it.
[Kitty native and Hosted pixel evidence](../icat-clear-20261212/implementation.json)
