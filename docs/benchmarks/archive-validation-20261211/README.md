# Hosted archive validation and inline geometry, 2026-12-11

Template cells retain the glyph, exact foreground and background keys,
raw flags, and hyperlink ID in the same footprint as a live cell. On a
matching little-endian layout, a live cell with two RGB colors has initialized
storage throughout, allowing one word comparison to distinguish identical
text, changed scalars, and mismatched attributes. The portable path compares
the canonical color keys and attributes. Both paths require the existing
occupancy and scalar-width checks before a patch.
[Rust primitive enum layout](https://doc.rust-lang.org/reference/type-layout.html#primitive-representation-of-enums-with-fields)

Archive geometry stores wide-continuation positions and drawn-space words in
the inline storage available under SmallVec's `union` representation. On
64-bit targets the inline geometry fits eight words and the row entry still
uses 72 bytes. Width and occupancy metadata that exceeds inline storage has
the same capacity-based charge as before.

## Actual Git PTY captures

| Capture and native A/B | Logical CPU | Pairs | No saved rows | 360 saved rows |
| --- | ---: | ---: | ---: | ---: |
| Primary, 8 MiB target | 10 | 14 | −1.08% | +8.37% |
| Second, 6 MiB target | 14 | 12 | −1.09% | +7.24% |

Figures are median paired changes in feed CPU throughput with 4,096-byte
feeds and identical live and retained styled projections. When 360 rows
were retained, the primary capture's charged history fell from 160,348 to
157,180 bytes. The second fell from 155,902 to 152,996 bytes. The charge
probe compares actual retained data and verifies the styled projection.

A separate allocator-counting replay of 8,784,375 input bytes with 360 saved
rows recorded 380,393 allocations before and 305,516 afterward, a 19.7%
reduction. At zero saved rows both builds recorded 146,585 allocations.
The counters cover the feed interval and were collected separately from the
timing trials. Reallocations, frees, and requested allocation bytes are in
`allocations.json`.

| Ordinary release peer matrix | Prior Jterm | Archive build | libvte 0.84.1 | Ghostty 1.1.0 |
| --- | ---: | ---: | ---: | ---: |
| No saved rows | 297.18 | 288.45 | 190.71 | 290.40 |
| 360 saved rows | 158.85 | 174.50 | 115.88 | 366.06 |

Values are median feed CPU MiB/s on logical CPU 4. Ten trials per build and
regime alternated retention settings in rotating engine order. The five
builds matched raw row counts, text, nonblank column heads, and cursor in
both regimes. Jterm and Ghostty also matched styled heads, decorated blanks,
and physical backgrounds. Each sample processed 8,784,375 bytes.

The integrated build with the printable key-release fix was remeasured using
the same interleaved ordinary matrix. At 360 saved rows it recorded 170.44
MiB/s, compared with 158.71 for prior Jterm, 114.51 for libvte, and 362.93 for
Ghostty. At zero saved rows it recorded 290.74 MiB/s, compared with 292.90
for prior Jterm, 186.99 for libvte, and 287.94 for Ghostty. The same final
projections passed in both regimes.

E-core controls against prior Jterm gained 7.45% for retained styled spans,
5.53% for retained scroll, and 3.30% for retained CJK. Styled redraw declined
3.15%. In a direct E-core pairing with Ghostty, Jterm led by 16.09% on ASCII
redraw, 18.94% on retained styled spans, and 67.18% on retained CJK. Retained
scroll trailed by 5.25%. Every synthetic sample matched the cell checksums
and cursor, and each retained workload finished at 473 saved rows.

All nine Vim PTY replay checkpoints match the pinned libvte and Ghostty
outputs. The archive build passed 1,448 engine unit and integration tests,
seven doctests, all-target Rust 1.86 compilation, strict Clippy, and Linux PTY
integration. Geometry tests exercise the inline and heap boundary. The
color comparison test crosses the named palette, indexed and RGB colors,
changes of Unicode scalar, flags, and link identity.

The single-row reset experiment changed Git CPU throughput by +0.36% with
history disabled and −0.07% with 360 rows saved. The isolated patch and raw
samples are in `one-row-reset-probe.tar.gz`.

The integrated engine test, Rust 1.86, Clippy, Linux PTY, and GTK embedding
receipts are archived alongside the integrated matrix. The printable release
behavior is independently checked through actual GTK and pinned Kitty code.
[Printable release conformance](../kitty-keyboard-20261211/plain-release.json)
