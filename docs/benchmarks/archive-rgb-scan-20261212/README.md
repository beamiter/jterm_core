# RGB history templates and wide palettes

The archive template compares two fully initialized RGB cells at a time on
x86-64 with AVX2. Equality skips both cells. A pen change rejects the template,
and more than eight changed scalars returns to the existing scalar logic.
Layout, color tags, suffix, occupancy and UTF-8 length checks still apply.
Tests compare the encoded bytes, decoded cells, geometry and retained charge.

The wide palette admits up to twelve pens within the existing process-local
record format. Values and flags keep their original encoding. The first eight
keys use a fixed-size comparison and the decoder holds all twelve inline.
Tests cover the prior records, rejected counts and selectors, and a twelve-pen
row compared to legacy decoding, search, continuation and printed-space
metadata. The fallback still handles larger palettes and smaller legacy rows.

Retained ASCII scrolls without command observation now group up to 32 complete
lines below the screen height. Differential tests cover narrow and tall screens,
multiple history limits, command observers, decorated rows, transcript source
identities and byte-at-a-time input.
[Isolated scrolling measurements](../retained-ascii-batch32-20261212/README.md)

## Real Git output

The native release used AVX2 through the production entry point. Each number is
the median of 16 paired feed CPU throughput ratios versus the preceding engine
freeze. The captures use 120×40 grids and 4,096-byte feeds. The paired script
requires exact text, style, cursor and history projections on every run.

| Captured stream | No saved rows | 360 saved rows |
| --- | ---: | ---: |
| Primary Git graph and changing diff | −0.36% | +2.41% |
| Second Git graph and diff | −0.42% | +2.30% |
| Colored Git word-diff | −1.34% | +27.90% |

The isolated sparse RGB scan measured +4.60% with 360 saved rows on the
primary stream. An untimed replay counted 4,002 vector matches among 4,718
template hits. Word-diff had zero vector matches and a different archive cost.
Its original encoder exhausted the eight-entry palette in 359 of 431 calls.
The twelve-entry inline decoder and encoder improved this stream by +26.42%
with history in an isolated run. The 8-entry decoder with a spill and a
16-entry alternative also improved this stream, but the production decoder
keeps its palette inline and bounds it at twelve. Direct legacy writes improved
retained word-diff by 7.90% and regressed retained primary Git by 1.74%.
The experimental pairs and admission counts are included here.
[Word-diff profile](../git-worddiff-profile-20261212/README.md)

The ordinary release matrix used ten interleaved trials per build on logical
CPU 4. Throughput is feed MiB per CPU second for the exact primary Git capture
repeated to 8,784,375 bytes. The Ghostty VT source matches the signed 1.1.0
tag and the signed `1.1.1-dev+90c6085` artifact.
[Ghostty identity](../ghostty-tip-20261212/README.md)

| Saved rows | Preceding Jterm | Integrated Jterm | libvte 0.84.1 | Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| 0 | 345.46 | 344.99 | 185.64 | 291.01 |
| 360 | 194.20 | 197.46 | 112.50 | 367.58 |

Text, column heads and cursor match all builds at both final depths. Jterm and
Ghostty also match styled heads, decorated blanks and physical backgrounds.
The Ghostty request of 550 yields 360 final rows on this capture, with a prior
calibration of 358.31 average retained rows versus 359.23 for Jterm.
[Retention calibration](../git-retention-trajectory-20261212/README.md)

A separate ordinary release comparison on 76 repetitions of real colored
word-diff measured 224.91 MiB/s for Jterm with 360 saved rows, versus 178.85 for
the preceding Jterm. Saved-history charge fell from 296,135 to 132,110 bytes
with equal full Jterm state and styles. Ghostty ended at 291 saved rows and
matched their styled suffix and live grid. Its throughput was 457.23 MiB/s
with the sampled depth close to Jterm. Without history the integrated ordinary
build measured 376.32 MiB/s versus the preceding build's 387.05.
[Word-diff peer certification](../worddiff-combined-certification-20261212/README.md)

## Post-integration CPU profiles

The ordinary peer executable was sampled within the feed window at 1 kHz.
Each replay retains 360 rows and matches the preceding build's full text,
styles and cursor at the same repeat count. Word-diff uses 8,192 repetitions
on CPU 8 and yields 1,857 samples. The primary capture uses 768 repetitions
on CPU 12 and yields 2,207 samples. Rates come from the paired measurements
above. These profiles attribute work within the final build.

| Cumulative sample share | Primary capture | Word-diff |
| --- | ---: | ---: |
| Archive policy | 25.2% | 27.1% |
| Fresh compression | 4.2% | 9.4% |
| Template reuse | 15.2% | 14.6% |
| UTF-8 dispatch | 28.8% | 15.3% |
| Grid row shifts | 10.5% | 5.9% |

In the preceding word-diff profile fresh compression accounted for 37.3% of
samples and template reuse for 2.9%. The final profile reflects higher template
admission and a smaller compression share. Cumulative shares include callees.
[Feed-window instrumentation](../git-feed-profile-20261211/complete-tip/README.md)

## Controls and test evidence

The integrated native controls pin both builds to logical CPU 28. They cover
29 workloads with ten alternating pairs and at least 16 MiB per sample. The
checksums and cursor states match throughout. Retained ASCII improves by
8.68%, sustained history ASCII by 10.52%, retained styled spans by 3.34%,
and sustained changing UTF-8 with history by 22.85%. Styled redraw declines
3.33% and styled scroll declines 1.95%. The control script measures child
CPU and captures wall throughput and peak resident memory separately.

The engine passes 1,473 tests and seven doctests, all-target Rust 1.86 checking,
and all-target Clippy with warnings denied. The runtime passes 214 library
tests and 29 Linux PTY tests with one pre-existing ignored runtime case. The
GTK/X11 embedding test passes. All nine captured live Vim checkpoints match
the peer projections for raw text, column heads and cursor.

The integrated build also includes Hosted Kitty graphics feature queries. Native
replays verify capability fields, quiet mode, identifiers and completion of
uploads that receive a feature query while pending.
[Graphics feature-query evidence](../kitty-feature-query-20261212/README.md)

The bundled source archives capture both standalone engine trees. The JSON
receipts name their binary and corpus SHA-256 hashes. Rebuild each tree with
`cargo build --locked --release --lib` and link `adapter.rs` against the
resulting engine rlib. For native builds pass `-C target-cpu=native` to both
Cargo's Rust compiler and the separate adapter build. Run `git-cpu-ab.py`
from the repository root with the payload, two adapters, MiB, pair count and
output path. The raw ordinary peer matrix and Vim evidence are compressed.
The primary payload and its capture metadata are in the original capture ZIP.
The second payload and its own metadata are included here. The word-diff corpus
has a separate capture record.
[Primary Git capture](../git-styled-history-20261211/application-capture.zip)
[Word-diff capture](../git-worddiff-20261212/README.md)
