# Hosted annotated archive storage, 2026-12-12

An encoded row with annotations and no underline color runs holds the
encoded byte buffer and annotation reference in the archive entry. Copy and
revival wrappers expose the same annotations, text, and rendition. The
64-bit archive entry remains 72 bytes. Template reuse also copies inline
or exactly sized geometry directly and writes validated ASCII patches
into the encoded bytes.

## Annotated archive build

| Actual Git capture | Native paired CPU gain, zero history | Native paired CPU gain, 360 saved rows |
| --- | ---: | ---: |
| Primary, 14 pairs at 8 MiB | +1.42% | +3.92% |
| Second, 12 pairs at 6 MiB | +1.91% | +4.15% |

Native pairs process the same bytes at 120×40 in 4,096-byte feed chunks on
logical CPU 10. Live and retained text, rendition, backgrounds, and cursor
match. The primary and second captures also matched these projections in
separate allocation and retained-charge probes.

| Capture and depth | Prior allocator calls | New allocator calls | Prior charged history | New charged history |
| --- | ---: | ---: | ---: | ---: |
| Primary, 360 saved | 305,516 | 232,264 | 157,180 B | 140,044 B |
| Second, 360 saved | 235,919 | 179,559 | 152,996 B | 136,084 B |

Allocation counters cover the feed interval and are collected separately from
timing. The retained charge comes from `history_retained_bytes()` after replay.
Primary feed demands took 15 capture repeats and the second took 173. At zero
saved rows allocator counts matched the prior Jterm build.

| Ordinary peer matrix | Prior Jterm | Annotated archive build | libvte 0.84.1 | Ghostty 1.1.0 |
| --- | ---: | ---: | ---: | ---: |
| Zero saved rows | 289.45 | 291.47 | 188.83 | 289.04 |
| 360 saved rows | 170.44 | 176.86 | 113.96 | 365.70 |

Values are median feed CPU MiB/s. The ten trials per engine and regime
rotated engine order and alternated retention at the same 120×40 geometry
on logical CPU 4. The five builds matched final row count, text, nonblank
logical columns, and cursor. Jterm and Ghostty also matched styled heads,
decorated blanks, and physical background slots.

The E-core styled redraw control declined 3.52% against prior Jterm. Other
controls ranged from −1.93% on changing emoji redraw to +1.70% on retained
CJK. The direct archive build passed 1,450 engine tests, seven doctests,
Rust 1.86 all-target checking, strict Clippy, Linux PTY, GTK embedding, and
nine live Vim replay checkpoints.

The paired RGB experiment had 4,002 eligible hits out of 4,718 across a
primary capture pass. It changed retained CPU throughput by −0.44%.
The isolated output and annotation patches and all three timing variants
are in `isolated-variants.tar.gz`.

## Archive and wide-text paint build

A width-stable two-column scalar and its following ASCII span can share one
grid write. Admission checks the grapheme break, the right edge, the
character set, and the affected row metadata. The scalar and ASCII span
keep their original pen and space/width properties through the combined
write. [Independent paint measurements and all-split tests](../git-wide-ascii-paint-20261212/README.md)

| Actual Git capture | Native paired CPU gain, zero history | Native paired CPU gain, 360 saved rows |
| --- | ---: | ---: |
| Primary, 14 pairs at 8 MiB | +10.08% | +7.97% |
| Second, 12 pairs at 6 MiB | +10.24% | +9.78% |

Native pairs above compare the archive and paint build to the start-of-turn
engine on logical CPU 14. The two captures also match at chunk sizes 1, 2,
3, 7, 47, 256, 4,096, and 16,384 bytes for both builds, with 360 saved
rows. This verifies 32 full live and retained projections across the two
captures, engines, and feed chunk sizes.

In the corresponding ordinary release matrix at 360 saved rows, Jterm
reached 191.86 MiB/s compared with 173.75 prior Jterm, 115.30 libvte, and
367.10 Ghostty. At zero saved rows it reached 326.52 MiB/s compared with
295.88 prior Jterm, 192.35 libvte, and 293.45 Ghostty. All final row and
style comparisons in the peer matrix passed. The E-core controls against
prior Jterm include −5.48% on ASCII scroll, −5.03% on styled redraw, and
−4.57% on changing emoji redraw. An isolated compiler inlining experiment
changed native primary Git by +0.14% at zero history and −0.25% at 360 rows.

The archive and paint build also matches all nine captured Vim checkpoints.
Focused tests compare prefix and final projections at every
input split, including REP, controls, wrapping, and Unicode clusters.

## Integrated worktree

| Actual Git capture | Native paired CPU gain, zero history | Native paired CPU gain, 360 saved rows |
| --- | ---: | ---: |
| Primary, 14 pairs at 8 MiB | +10.24% | +9.66% |
| Second, 12 pairs at 6 MiB | +10.34% | +8.87% |

The integrated native pairs used logical CPU 10 for the primary capture
and 14 for the second. Both final styled projections match prior Jterm.

| Ordinary release peer matrix | Prior Jterm | Integrated Jterm | libvte 0.84.1 | Ghostty 1.1.0 |
| --- | ---: | ---: | ---: | ---: |
| Zero saved rows | 290.99 | 320.20 | 187.88 | 288.74 |
| 360 saved rows | 170.64 | 189.77 | 114.06 | 362.99 |

The same ten-pair-per-regime CPU 4 method verifies all text and cursor
projections across the five builds, plus rendition and background parity
between Jterm and Ghostty. Integrated E-core controls measure −5.27% for
ASCII scroll, −4.85% for styled redraw, and −4.63% for changing emoji redraw
against prior Jterm. The integrated worktree passed 1,454 engine tests, seven
doctests, strict Clippy, Rust 1.86 all-target checking, Linux PTY, GTK embedding,
and all nine captured Vim checkpoints.

Horizontal wheel directions match libvte's native SGR reports through a
real Hosted PTY. The native controls also cover legacy encodings, alternate
scroll, modifiers, and focus and mode-generation boundaries.
[Horizontal wheel verification](../horizontal-wheel-20261212/provenance.json)
