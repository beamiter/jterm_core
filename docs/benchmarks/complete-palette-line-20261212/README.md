# Complete palette lines in retained terminal output

After consuming a visual reset at column zero, the Hosted parser can verify a
complete CRLF-terminated row of ASCII, palette foreground selections and bold
or reset SGR. The path requires a clean default suffix and normal single-cell
ASCII writes. It verifies the entire row before painting. It applies paint
metadata once, constructs the named-style span certificate in one pass over
the admitted pieces, then uses the normal carriage return and line feed.
Partial input, other controls and rows that do not fit use ordinary dispatch.

The focused oracle cuts a mixed input at every byte. It compares replies,
frames, retained cells and search text, current pen, history charge, REP state
and unsupported events. The input exercises full and partial rows, cursor
motion, invalid UTF-8, keycap composition, character-set mapping, hyperlinks,
protected cells, tracked spaces and command observation. A separate witness
calls the complete-line path directly to establish that the test admits it.

The uninstrumented proposed branch with the reset consumed in the existing
scanner matches every complete style projection. In five instrumented
repetitions of the 853-line ripgrep capture, it admitted 3,730 of 4,265
complete lines. The first prototype that examined the reset itself improved
ordinary retained ripgrep by 48.28%. The post-reset implementation improved
the isolated ordinary replay by 45.97% and the native one by 47.31%. Its
ordinary primary Git retained control moved by −0.49%, and its native
word-diff retained control moved by −1.06%.
The E-core control records mixed-emoji history +3.47%, sustained changing
unstyled UTF-8 +12.52% and sustained repeated styled UTF-8 −2.91%.

An ordinary CPU 12 feed-window profile of the isolated post-reset build
uses 4,096 repetitions with 360 saved rows. The 1,039 samples include 363
in archive policy, 195 in the complete-row painter and 164 in the certified
encoder. The original frame and history projection is the comparison
reference. The trace and raw sample receipt have the isolated build's scope.

## Integrated comparison

The native paired measurements use 16 trials per captured stream and check
complete live and retained text, column, style and cursor projections.

| Application capture | No history | 360 saved rows |
| --- | ---: | ---: |
| Colored ripgrep | +0.52% | +44.78% |
| Primary Git graph and diff | +0.47% | −0.89% |
| Second Git graph and diff | +0.99% | −1.05% |
| Git word-diff | +1.53% | +0.81% |

These are the ordinary release peer rates in median MiB per feed CPU
second. Primary Git ran on CPU 4, ripgrep on CPU 12, and word-diff on CPU
14. libvte timing includes GTK widget scheduling.

| Capture and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Ripgrep, no history | 426.68 | 451.48 | 248.14 | 331.11 |
| Ripgrep, retained control | 185.80 | 277.13 | 121.85 | 384.67 |
| Primary Git, no history | 385.21 | 375.57 | 182.54 | 284.48 |
| Primary Git, 360 saved rows | 220.97 | 218.20 | 109.75 | 362.84 |
| Word-diff, no history | 415.24 | 406.60 | 141.24 | 403.12 |
| Word-diff, retained control | 285.64 | 280.30 | 109.54 | 454.50 |

The final ripgrep depth trace is byte-identical to the previous Jterm trace
at the same feed boundaries. Its input-byte-weighted mean is 359.14 saved
rows, compared with Ghostty's 358.70 for a request of 550. The final depths
are 360 and 386, and the shared history and live style projections match.
The two Jterm builds match on all 360 saved rows, and the charge remains
54,137 bytes. The 8 MiB pressure replay still has 56,297 rows at the same
charge and history extent. Word-diff compares the shared suffix with
Ghostty's 291 final rows. Primary Git ends with 360 on all engines.
[Ghostty artifact identities](../ghostty-tip-20261212/README.md)

The final ordinary feed-window profile repeats the prior 4,096-capture
ripgrep run on CPU 12. Its typed terminal projection matches the previous
build. Of 987 samples, 823 include the palette-line route, 333 include
archive policy and 163 include the certified named encoder. Only three
samples include the incremental certificate extension. The preceding
1,526-sample run had 408 archive-policy samples, 156 certified-encoder
samples and 162 incremental certificate-extension samples.

The native E-core panel checks identical cell and cursor digests on all 29
workloads. Sustained changing UTF-8 gains 11.70% and mixed-emoji history
gains 3.88%. Retained styled spans decline 3.95% and sustained styled
history declines 4.41%. A CPU 22 repeat gives +9.10% changing UTF-8,
+4.44% mixed-emoji history, −4.34% retained styled spans and −4.52%
sustained styled history.

The UTF-8 `cargo tree` PTY capture is a separate no-history control on CPU
20. Across eight rotated trials of 869 replays, current Jterm ran at 125.31
MiB per feed CPU second, up from 121.72 for the previous build. The libvte
GTK widget ran at 120.54 and signed Ghostty tip at 147.64. All four finished
with zero history and matching text, nonblank column heads and cursor.
The two Jterm builds and Ghostty also matched on cell styles and backgrounds.
The [capture](../cargo-tree-pty-20261212/cargo-tree.bin) and
[current replay receipt](cargo-tree-h0-final.json) identify the workload
and binaries.

All 1,503 engine tests and seven doctests pass, along with strict Clippy,
Rust 1.86 all-target checking, 214 runtime library tests and 29 Linux PTY
tests. The GTK embedding test and all nine captured Vim checkpoints pass.

## Kitty pixel offsets

Hosted now accepts destination pixel offsets for stationary Kitty image
placements with explicit positive cell columns and rows. The native and
GTK tests verify the inset, cell-edge clamp, source crop interaction and
the visible pixels after scrolling. Placement geometry retains the original
immutable pixel resource. Empty-source and placement-ID behavior remain
separate protocol cases with their native evidence recorded.
[Native and GTK offset verification](../kitty-cell-offset-20261212/README.md)
[Out-of-bounds crop lifecycle](../kitty-empty-crop-research-20261212/README.md)

## Reproduction

The original ripgrep PTY capture and its retention calibration identify the
payload. The paired adapters compare full text, columns, styles and cursor.
Rebuild the archived engine sources in release and link `adapter.rs` with
the resulting rlib. Use `-C target-cpu=native` for both builds when
reproducing the native pairs.
[Actual ripgrep corpus and retained-depth calibration](../retained-utf8-ripgrep-20261212/README.md)
