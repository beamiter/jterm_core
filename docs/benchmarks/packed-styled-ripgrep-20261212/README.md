# Packed styled history and palette ASCII dispatch

Short styled rows with named or default colors, drawn spaces and no links can
use a four-byte record per span. The record holds the end column, both named
colors and the rendition. The row bitmap restores drawn spaces. The decoder
continues to accept the prior styled-span format, and search, range reads and
history projection use the same checked span representation for both.

Tests compare every named foreground and background pair against legacy
storage with wrap, blink and overline. They compare full decoded cells, the
drawn-space bitmap, search text and a range crossing the span and blank suffix.
The validator also rejects truncated rows, out-of-range colors and columns,
unsupported flag bits and trailing bytes.

The palette ASCII dispatch handles a printable span between a complete
single-color palette command and a known rendition reset. It verifies the
available column count, grid metadata and terminal modes before consuming the
span and reset together. Existing processing handles incomplete, overlong and
other rendition sequences. The final helper limits its text lookahead to the
fitting columns. The split oracle covers selectors, cursor and wrap modes,
repetition, command observers and both rendition reset spellings.
[Isolated palette dispatch evidence](../palette-ascii-reset-20261212/README.md)

The graphics change returns the exact Kitty `ENOENT` response when a positive
image ID is put after its upload has been removed. The stock client retries the
upload on this status. Nine Kitty and Hosted GTK reply envelopes match,
including quiet controls, data deletion and placement-only deletion.
[Native reply and client retry evidence](../kitty-put-missing-20261212/README.md)

## Isolated experiments

An untimed real ripgrep replay scanned 8,329 spans containing 135,365 cells.
All spans had named or default colors and no hyperlinks. The common four-span
shape accounted for 1,990 of 2,047 admitted rows. The scalar and vector
group scans, combined record loop and full-row scan with the existing
variable-length format all ran slower on this capture. The annotated
disassembly records the 410 samples in the previous scan routine.

The isolated four-byte named format improved retained ripgrep by 4.57% and
changed retained primary Git by −0.42%. At 360 rows, ripgrep's accounted history
fell from 60,899 to 54,137 bytes with complete state and style equality.
With the normal 8 MiB byte budget and a 120,000-row cap, the intermediate
build retained 56,297 rows versus 49,737 previously. Both reached the same
absolute final history position.

The separate E-core palette dispatch run improved ripgrep by 41.16% with
history disabled and 25.77% with 360 saved rows. The P-core run found gains of
52.55% and 17.03%. Primary Git declined by 1.28% with history on that P-core
run. Complete projected state and styles matched the preceding build.

## Integrated results

Native release used 16 paired trials of approximately 8 MiB per capture.
All trials preserved the complete visible and retained state and styles.

| Real PTY stream | No history | 360 saved rows |
| --- | ---: | ---: |
| Colored ripgrep | +48.65% | +27.16% |
| Primary Git graph and diff | −2.31% | −1.71% |
| Second Git graph and diff | −0.01% | −0.10% |
| Git word-diff | −0.44% | −0.29% |

The ordinary release rates below are median MiB per feed CPU second. The
primary Git comparison ran on CPU 4, ripgrep on CPU 12, and word-diff on
CPU 14. VTE timing includes GTK widget scheduling.

| Corpus and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Ripgrep, no history | 314.55 | 473.57 | 254.39 | 337.50 |
| Ripgrep, retained control | 133.92 | 168.87 | 125.80 | 395.78 |
| Primary Git, no history | 394.17 | 389.40 | 188.02 | 294.56 |
| Primary Git, 360 saved rows | 222.57 | 220.52 | 111.47 | 373.40 |
| Word-diff, no history | 424.70 | 422.41 | 146.69 | 415.28 |
| Word-diff, retained control | 287.16 | 286.11 | 112.25 | 472.53 |

Ghostty and Jterm finish with 386 and 360 saved rows on ripgrep and 291 and
360 on word-diff. The prior depth probes on the same streams report close
mean depth at Ghostty's request of 550. The shared history and live grid
match for text, column heads and cursor. Jterm and Ghostty also match
rendition and backgrounds. Both Jterm builds match on all 360 saved rows.
[Ghostty artifact identity](../ghostty-tip-20261212/README.md)

The final build repeats the 8 MiB pressure result with 56,297 rows versus
49,737 at the same final history coordinate. Its latest 360 saved rows and
the live grid match the preceding build, including styles. Displaying 360
saved rows charges 54,137 bytes instead of 60,899.

The final ordinary ripgrep profile repeated the previous 4,096-capture run
on CPU 12 with identical complete styled state. The feed window collected
1,721 samples. Archive policy accounts for 721 inclusive samples, versus
781 in the preceding 2,095-sample run. The named style encoder accounts for
414 inclusive samples, or 24.1% of the final feed profile. Archive encoding
thus remains a substantial cost on this stream.

The 29-workload E-core control panel matched all cell checksums and cursor
states. Retained styled spans gained 1.52% and non-CJK history gained 2.97%.
Mixed-emoji history declined 4.80%, and sustained mixed-emoji history
declined 4.11%. The CPU 22 repeat confirmed these directions, including
+3.78% non-CJK history and −4.39% mixed-emoji history. All 1,490 engine checks,
seven doctests, strict Clippy and
Rust 1.86 all-target checking passed. The runtime PTY suite and GTK
embedding test passed, along with all nine Vim checkpoints.

## Reproduction

The bundle contains the frozen engine source and the Rust adapters.
Build the engine in ordinary release and link `adapter.rs` against its release
rlib. For a native release specify `-C target-cpu=native` for both builds.
`git-cpu-ab.py` runs paired feeds and verifies full projections. For the
8 MiB history pressure comparison link `pressure-adapter.rs` and pass the
ripgrep payload, 100 repeats and a 120,000-row limit. It prints the charge and
absolute history extent, followed by the latest 360 rows and live grid.
[Exact ripgrep PTY capture and retention calibration](../retained-utf8-ripgrep-20261212/README.md)
