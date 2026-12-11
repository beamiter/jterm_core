# Palette write proof and retained history

A complete palette ASCII write can start a span certificate on a row with a
known default suffix. Later ASCII appends extend the span ends as long as the
colors are named or default, space flags are untracked, and the write does not
repair a neighboring cell. Cell edits invalidate the certificate. Full row
shifts carry it alongside the existing plain-ASCII certificate. Packed history
capture uses the certified span boundaries, the text and each span head. The
stored format and its search decoder are the existing packed named spans.

The archive differential compares the exact encoded bytes, decoded cells,
reflow geometry, flags, row identity and retained charge with a fresh scan.
It checks wrapped and unwrapped rows, shifts, cell and cluster edits, RGB
appends and changes in printed-space recording. The first retained frame
capture without a valid certificate takes the ordinary encoder.

In an untimed five-replay ripgrep trace, 3,232 of 3,480 packed styled rows
were entirely covered by ASCII batch writes. The palette-initiated certificate
improved the ordinary isolated retain-360 run by 6.68%, with primary Git
changing by +0.14%. An earlier general append variant gained 10.22% on
ripgrep and lost 4.75% on retained primary Git. The selected implementation
starts its proof at the existing palette batch entry point. The exact raw
state and style projections match throughout the timing comparisons.

For a separate history-accounting experiment, 3,861 of 3,931 observed
ripgrep row replacements had different incoming and outgoing charges. A
candidate transferred only the charge difference when replacing an oldest
row at the row limit. Retained ripgrep gained 0.31%. The production budget
path remains the measured baseline for the integrated comparisons.

The integrated engine also increases the sampling interval for missed styled
UTF-8 replays. Its isolated ordinary tests gain 2.34–2.85% on retained
ripgrep and 2.02% on primary Git. On a short 24-row repeating burst after
changing lines, the ordinary build loses 1.52%. Stable and changing UTF-8
controls are reported separately from that transition workload.
[Styled replay sampling measurements](../styled-replay-sampling-20261212/README.md)
[Replay sampling measurements](../styled-replay-sampling-20261212/README.md)

## Integrated measurements

The native paired runs replayed the same input for each build and validated
the full text, style, column and cursor projections. The table reports median
paired changes in feed CPU throughput.

| Captured application output | No history | 360 saved rows |
| --- | ---: | ---: |
| Colored ripgrep | −3.37% | +6.71% |
| Primary Git graph and diff | −0.12% | +1.43% |
| Second Git graph and diff | −1.59% | +0.58% |
| Git word-diff | +0.81% | +0.72% |

The ordinary peer rates are median MiB per process CPU second. Primary Git
ran on CPU 4, ripgrep on CPU 12, and the word-diff repeat ran on CPU 8.
The initial word-diff run on CPU 14 had bimodal no-history timings across
all engines. Both word-diff receipts are preserved.

| Corpus and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Ripgrep, no history | 468.20 | 460.14 | 252.51 | 335.36 |
| Ripgrep, retained control | 165.98 | 183.86 | 121.40 | 384.94 |
| Primary Git, no history | 379.62 | 375.60 | 183.47 | 287.35 |
| Primary Git, 360 saved rows | 216.01 | 219.01 | 111.47 | 364.60 |
| Word-diff, no history | 423.82 | 420.08 | 147.63 | 417.94 |
| Word-diff, retained control | 287.61 | 288.45 | 113.52 | 467.94 |

The retained primary Git comparison ends at 360 rows on each engine.
Ghostty ends at 386 for ripgrep and 291 for word-diff. Jterm and libvte end
at 360 for both streams. The prior retention calibration found that the
input-byte-weighted depths are close on these exact captures. The raw peer
receipts verify the common history and the live grid. VTE timing includes
GTK widget scheduling. Within Jterm, the final and preceding builds match
on all 360 retained rows and on the 54,137-byte history charge for ripgrep.
The 8 MiB pressure replay still retains 56,297 rows at the same charge and
absolute row extent.
[Ghostty binary and source identities](../ghostty-tip-20261212/README.md)

CPU 12 profiles use the same 4,096 ripgrep repetitions, feed-window shim,
history limit and complete terminal projection. Archive policy drops from
721 inclusive samples out of 1,721 to 413 out of 1,480. Replay preparation
drops from 115 to 50 inclusive samples. The certified encoder accounts for
160 final samples and the ordinary named encoder for 36. Retained-row
admission remains visible at 97 samples.

The 29-workload native E-core panel matches full cursor states and cell
checksums. Retained styled spans gain 1.32% and mixed-emoji history gains
1.49%. The panel records −8.62% on sustained changing unstyled UTF-8 and
−4.85% on sustained repeated styled UTF-8. A same-CPU follow-up uses the
internal feed CPU clock and compares exact full states. Changing unstyled
UTF-8 with 1,024 retained rows measures +0.13%, and changing styled UTF-8
with that history limit measures +0.42%. Both sets of receipts are included.
Outlining the certificate packing helper measured −0.14% on changing UTF-8
and +0.47% on retained ripgrep relative to the integrated build.

The final source passes 1,494 engine tests, seven doctests, strict Clippy,
Rust 1.86 all-target checking, 214 runtime library tests, 29 Linux PTY
tests, GTK embedding and all nine captured Vim checkpoints.

## Deleting Kitty graphics

Successful supported deletes are silent, including active-screen clears,
known and unknown image IDs, and deletes that cancel an unfinished upload.
All 30 success cases match native Kitty's raw envelopes. The existing Hosted
validation policy accounts for four retained differences in the 53-case
native matrix. The actual image, historical slices, and resource ownership
remain governed by the existing delete operations.
[Native delete-reply evidence](../kitty-delete-reply-20261212/README.md)

## Reproduction

The bundled source archive contains the exact engine build input. Build the
Rust engine under the release profile and link `adapter.rs` with the resulting
rlib. Specify `-C target-cpu=native` for both builds to reproduce the native
pairs. The bundled paired harness verifies complete row and style projections.
`pressure-adapter.rs` prints byte charges, absolute row extent, and the latest
360 retained rows under the ordinary 8 MiB budget.
[Original ripgrep and retention calibration](../retained-utf8-ripgrep-20261212/README.md)
