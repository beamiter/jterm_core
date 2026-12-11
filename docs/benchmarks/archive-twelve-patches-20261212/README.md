# Twelve-scalar archive patches and paired RGB rendition

A history template now accepts up to twelve scalar replacements, with the
existing cell pen, occupancy, UTF-8 length, suffix and encoded-size checks.
The cache rejects a template early when its last non-default cell falls beyond
the row's known content bound. Dense wide rows retain their separate rewrite
path. The new tests compare fresh and reused archive bytes through the exact
patch limit, including a mixed-color row that has twelve palette entries.

In fifteen untimed repetitions of the real Git word-diff capture, the previous
eight-scalar path declined 1,300 template comparisons after the eighth change.
They had 9–12 changed scalars and all passed a complete check of the pen,
occupancy, UTF-8 length and suffix. The isolated cap increase improved retained
word-diff by 11.03% in native release and 12.77% in ordinary release. Limits of
16 and 24 brought no extra throughput on this capture. A separate ordinary
release replay of 76 captures preserves the full styled state and the 132,110
byte history charge at 360 saved rows.

On the primary Git capture, 6,400 of the 15,726 SGRs are paired RGB foreground
and background settings. The short parser decodes both groups in a single
pass, optionally consuming a leading bold command. The Hosted reducer applies
both colors directly when all six channels fit in a byte. A full scan handles
other spellings, invalid channels, and incomplete input. The ordinary-dispatch
oracle compares replies, frames, command output, annotations and parser state
at every split of representative valid and invalid inputs.

The measured release also includes the pinned-width path for 79 emoticons.
Its independent evidence verifies Unicode presentation selectors, ASCII
boundaries, malformed UTF-8 and complex grapheme fallbacks. A candidate with
80 emoticons failed the selector-width proof for U+1F610 and was narrowed
before integration. [Emoticon dispatch evidence](../utf8-emoticon-route-20261212/README.md)

The separate row-recycle experiment modeled 58.82% fewer cell stores in
primary Git and a 0.45% retained feed improvement. Word-diff measured 48.60%
fewer modeled stores and a 0.63% feed improvement. The existing clear path
remains the production choice.
[Row-recycle experiment](../row-recycle-negative-20261212/README.md)

## Integrated comparison

The native release paired each corpus with the preceding engine freeze for
16 trials at approximately 8 MiB per trial, on a 120×40 grid with 4,096-byte
feeds. Every comparison matches the complete live and retained projections.

| Captured stream | No history | 360 saved rows |
| --- | ---: | ---: |
| Primary Git graph and changing diff, CPU 10 | +12.11% | +8.75% |
| Second Git graph and diff, CPU 14 | +11.76% | +6.35% |
| Colored Git word-diff, CPU 10 | +11.48% | +20.12% |

The ordinary release rates below are median feed MiB per process CPU second.
The primary Git matrix interleaved ten trials per build on CPU 4. The
word-diff matrix interleaved ten 76-replay trials per build on CPU 8.
[Signed Ghostty tip](../ghostty-tip-20261212/README.md)

| Corpus and history regime | Preceding Jterm | Integrated Jterm | libvte 0.84.1 | Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Primary, zero saved rows | 339.75 | 367.35 | 185.04 | 288.34 |
| Primary, 360 saved rows on each engine | 196.33 | 211.42 | 112.22 | 366.43 |
| Word-diff, zero saved rows | 371.09 | 409.60 | 143.54 | 411.05 |
| Word-diff, retained control | 229.12 | 272.92 | 112.69 | 460.49 |

The primary comparison matches final text, column heads and cursor on all
engines. Jterm and Ghostty also match styles, decorated blanks and backgrounds.
For word-diff, Jterm and libvte finish with 360 rows and match text, column
heads and cursor. Ghostty finishes with 291 rows and matches Jterm's styles
on the shared suffix and live grid. The prior calibration on this exact
capture found close input-byte-weighted retained depth for request 550.
Jterm's two builds
match on all 360 saved rows, including full style projections and a history
charge of 132,110 bytes. libvte timing includes GTK widget scheduling.
[Word-diff depth calibration](../worddiff-combined-certification-20261212/README.md)

The integrated engine passes 1,476 engine tests, seven doctests, all-target
Rust 1.86 checks and strict Clippy. The runtime passes 214 library tests and 29
Linux PTY tests. GTK embedding and all nine live Vim peer checkpoints pass.

On the 29-workload E-core panel, the final build matches all checked cursor
states and checksums. Retained scroll, retained styled spans and retained CJK
change by −0.02%, −0.35% and −0.88%. Sustained history with changing unstyled
UTF-8 declines 7.42% and sustained mixed emoji declines 3.26%. The panel keeps
those slower fixtures alongside the real Git improvements. An intermediate
build lost up to 6.56% on a purely ASCII styled stream. Applying the complete
RGB pair directly and moving the content-bound check before template dispatch
restored that control in the measured final build.
[Intermediate composition controls](../emoji-composition-controls-20261212/README.md)

## Profile and reproduction

An ordinary-release intermediate with the new patch limit and content-bound
check was sampled on the word-diff stream with 360 saved rows. The complete
state and styles match the preceding ordinary build over the same 8,192
repetitions. The resulting 1,668 samples attribute 2.5% cumulatively to fresh
compression, 14.9% to template reuse and 16.8% to UTF-8 dispatch. These are
sample shares within that intermediate build. The raw feed-window profile,
scope receipt, untimed admission counts and isolated timing pairs are included.

The input and original capture metadata can be reproduced from the primary
capture ZIP, archived second capture, and Git word-diff evidence. The paired
runner measures process CPU inside the feed interval with the bundled adapter
and asserts exact styled projections. Run it from the repository root with
the payload, two adapters, target MiB, pair count and output path. For a native
release specify `-C target-cpu=native` during both Cargo and adapter builds.
[Primary Git capture](../git-styled-history-20261211/application-capture.zip)
[Second Git capture](../archive-rgb-scan-20261212/second-git-output.bin.gz)
[Word-diff capture](../git-worddiff-20261212/README.md)
