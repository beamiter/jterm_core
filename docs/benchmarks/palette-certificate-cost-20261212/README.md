# Palette certificate costs and shared-raster crops

On the preceding ripgrep profile, maintaining the styled-ASCII certificate
accounted for 12.2% of feed samples and certified encoding for 10.8%. An
append can compare its pen with the immediately preceding cell. The
certificate proves that this cell is in the last span and that both pens
have no color payload or hyperlink. The comparison masks space bits because
they describe occupancy, even when that preceding cell is a drawn space.

New certificates still require a known default row at column zero. Extending
an existing certificate uses its proven end and suffix. This covers a valid
certificate whose row bounds were conservatively raised when history was
disabled and re-enabled. The regression test checks that the continued span
matches the exact bytes, row geometry, decoded cells and charge of a fresh
scan. Ordinary edits still invalidate the certificate.

The packed encoder streams span boundaries directly into the legacy-size
check, computes the drawn-space mask from the certified text, and writes the
compatible little-endian record slice in one copy. The big-endian path
still writes one little-endian record at a time. The wire format and all
archive readers are the same.

The isolated change gains 6.98% on native retained ripgrep and 1.71% on
native retained primary Git. Ordinary release gains 1.53% and 0.62% on
these two cases. The selected layout keeps the certificate's existing
fields. A cached-key variant gained 7.22% on native retained ripgrep and
regressed styled redraw by 5.35% and 6.18% on two E-core runs. It remains
in the experimental receipts. The gather experiments and separate
record-copy experiments are also included.

## Integrated measurements

The native paired runs use the same captured bytes and verify the complete
visible and retained projections, including text, style and cursor.

| Captured application output | No history | 360 saved rows |
| --- | ---: | ---: |
| Colored ripgrep | +1.17% | +5.45% |
| Primary Git graph and diff | +2.22% | +1.88% |
| Second Git graph and diff | +2.70% | +1.18% |
| Git word-diff | +0.68% | +3.96% |

The ordinary release comparison reports median MiB per feed CPU second.
Primary Git ran on CPU 4, ripgrep on CPU 12, and word-diff on CPU 14. The
libvte measurement includes GTK widget scheduling.

| Corpus and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Ripgrep, no history | 455.65 | 449.87 | 250.14 | 331.87 |
| Ripgrep, retained control | 182.95 | 187.82 | 122.14 | 383.57 |
| Primary Git, no history | 373.65 | 388.07 | 183.53 | 285.38 |
| Primary Git, 360 saved rows | 218.07 | 220.77 | 111.07 | 361.10 |
| Word-diff, no history | 406.03 | 415.06 | 144.01 | 406.52 |
| Word-diff, retained control | 278.86 | 281.89 | 110.17 | 452.35 |

The retained depths match at 360 for primary Git. Ghostty ends at 386 for
ripgrep and 291 for word-diff, compared with 360 for Jterm and libvte.
The prior exact-input calibration found closely matched mean depths for
both captures. The peer tests verify text, column heads and cursor, and
the common Jterm and Ghostty styled suffix. Jterm retains the same
54,137-byte charge for the 360 ripgrep rows and the same 56,297 rows under
the 8 MiB pressure replay.
[Ghostty binary and source identities](../ghostty-tip-20261212/README.md)

The same ordinary ripgrep feed profile collected 1,526 samples on CPU 12,
with identical complete styled state to the previous 1,480-sample run.
Certificate extension accounted for 10.6% versus 12.2%. Writing packed
named rows accounted for 7.3% versus 8.8%. These sampling shares describe
the profile, and the separate paired trials measure throughput.

The E-core 29-workload panel matches its cursor and cell checksums.
Sustained changing UTF-8 gains 10.44%, retained styled ASCII changes by
+0.04%, and mixed-emoji history declines 1.14%. Sustained styled and
CJK history decline 2.11% and 2.49%, respectively.

The final build passes all 1,498 engine tests, seven doctests, strict
Clippy, Rust 1.86 all-target checking, 214 runtime library tests and 29
Linux PTY tests. The GTK embedding test and all nine captured Vim
checkpoints pass.

## Native source cropping

Hosted now supports nonempty Kitty source rectangles without copying image
pixels. A placement holds its rectangle and an immutable reference to the
original raster. A subsequent whole-image placement can reuse that raster.
The GTK row clip displays the selected source and preserves its geometry
through a terminal scroll. The original decode and pixel budgets still
apply. Empty intersections return `ENOTSUP` and the crop scope is the
verified pinned native Kitty behavior.

The native and GTK tests draw distinct quadrant colors, select one quadrant,
then place an asymmetric crop and scroll two rows. Both implementations
show the correct colors and preserve exactly the lower half's pixel count
after the scroll on their respective cell sizes. Chunked transfer and
every-split engine tests also exercise retained raster identity.
[Native and GTK crop receipts](../kitty-source-crop-20261212/README.md)

## Reproduction

The archived engine source is the exact production freeze. The runnable
paired adapter records feed process CPU and verifies complete row and style
projections. Use release builds, with `-C target-cpu=native` for both the
engine and adapter when reproducing the native pairs. The corpus, PTY
geometry and mean-depth calibration are included with their original
capture receipts.
[Ripgrep PTY capture](../retained-utf8-ripgrep-20261212/README.md)
