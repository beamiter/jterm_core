# Ordinary native text and Hosted erase, 17 December 2026

This pass compares the new engine with the exact binaries from the
[previous redraw pass](../native-and-hosted-redraw-20261217/README.md).
The same Rust 1.97.1 release drivers, byte streams and comparison rules
were used on an i9-14900K. Logical CPUs 6 and 28 were pinned separately
without core reservation or frequency control. Other work on the machine,
including some integration tests, overlapped measurements.

## Hosted results

Each adapter received 4096-byte feeds at 120 × 40. The Jterm builds used
tracked mode. The external peer was
[libghostty-vt 1.1.1-dev+90c6085](../ghostty-tip-20261212/provenance.json)
in grapheme mode. Numbers below are MiB per process CPU second from the
median of 12 trials of at least 6 MiB. One extra projection run preceded
timing. The harness rotates and reverses execution order.

| Case | CPU 6 prior | Current | Ghostty | CPU 28 prior | Current | Ghostty |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sparse cursor | 453.5 | 466.9 | 330.8 | 263.5 | 283.4 | 182.7 |
| Relative motion | 385.3 | 389.0 | 324.0 | 180.8 | 199.0 | 161.6 |
| Chinese dashboard | 312.7 | 318.0 | 250.1 | 206.3 | 225.1 | 169.6 |
| Mixed Han blocks | 613.5 | 643.5 | 66.2 | 407.6 | 410.4 | 44.0 |
| Status and queue | 664.6 | 817.9 | 723.8 | 402.8 | 496.0 | 411.4 |
| Colored list | 487.8 | 571.4 | 421.9 | 300.1 | 348.1 | 257.9 |
| Space overwrites | 790.5 | 815.1 | 682.3 | 451.5 | 466.1 | 346.6 |
| Wide labels and accents | 157.9 | 160.2 | 115.4 | 113.0 | 119.1 | 74.7 |
| Progress bar | 786.0 | 939.4 | 754.7 | 479.9 | 549.1 | 455.8 |

All nine synthetic inputs were available during development. Each peer
matched final text, nonblank column heads, cursor, nonblank styles, styled
blanks and background columns. Both Jterm builds additionally matched
pending wrap. The current build had higher median throughput than Ghostty
on every row on both CPUs. These cases do not measure PTY transport,
presentation, interaction latency or the native Ember and Frost paths.

The status row gained 23% over the previous build on both CPUs. Ordinary
EL0 now breaks the wrap and erases the suffix directly, avoiding a list of
host row notifications. It still repairs a wide left edge and updates
selection padding on fresh or resized rows. Selective erase keeps the
protected-run logic.

The 16 controls used eight trials of at least 4 MiB without the external
peer. Matching default ASCII prefixes now reuse grid paint evidence
directly. ASCII redraw rose 11.8% and 21.2% respectively. Variable-length
random text remained within 0.3% of parity. The largest reductions were
1.4% on styled redraw on CPU 6 and 3.0% on retained styled spans on CPU 28.
The 16-case geometric mean rose about 0.7% on both CPUs. Across all Hosted
measurements the largest relative median absolute deviation was 2.63%.
Small differences may be noise.

## Native feeds

The existing [native redraw probe](../../../scripts/terminal-performance/native-redraw.rs)
drives both default entrypoints with ASCII, mixed Chinese and ASCII, and
Han-heavy frames. It checks final glyphs, wide partners, cursor coordinates
and parser completion. It consumes callbacks without a GUI. The table gives
prior median elapsed time divided by current median elapsed time for the
8 MiB ordinary-only run, with eight alternating process pairs per CPU.

| CPU | Profile | ASCII | Mixed | Han | Geometric mean |
| ---: | --- | ---: | ---: | ---: | ---: |
| 6 | Ember | 1.112× | 1.437× | 1.452× | 1.324× |
| 28 | Ember | 1.163× | 1.502× | 1.368× | 1.337× |
| 6 | FrostLegacy | 1.249× | 1.498× | 1.462× | 1.399× |
| 28 | FrostLegacy | 1.147× | 1.350× | 1.336× | 1.274× |

The separate 1 MiB runs include the optional grapheme feeds. Their geometric
means were 0.999× and 0.998× for Ember, 0.985× and 0.996× for FrostLegacy.
The direct path applies only to ordinary native feeds. It consumes one
printable ASCII run or complete Unicode scalar at a time, leaving incomplete
input, interruptions, capture carry and negotiated C1 controls to the
ordinary scanner. Frost still checks idle capture on both sides of graphic
dispatch. Both profiles reacquire VT state before reading the next token.

Tests in [parser.rs](../../../crates/jterm_engine/src/parser.rs) and
[vt_state.rs](../../../crates/jterm_engine/src/vt_state.rs) compare direct
and ordinary dispatch across every cut of mixed inputs. The [Hosted tests](../../../crates/jterm_engine/src/terminal/tests.rs)
also compare the physical grid, retained copy text, right-margin behavior
and row metadata through resize, erase and repaint.

## Verification and reproduction

Run from the repository root to regenerate the Hosted streams and check the
[raw samples](measurements.zip), native CSV pairings and prior binary identities.

```sh
report=docs/benchmarks/native-print-and-erase-20261217
python3 -B "$report/check.py"
sha256sum -c "$report/sources.sha256"
```

For new runs use the [preceding build and replay commands](../native-and-hosted-redraw-20261217/README.md#verification)
with the `report` variable above. Its [baseline patch](baseline.patch.gz)
reconstructs the prior engine source from `4f0b4c84debda24e44ee8372414fa51460ae07ed`
in an isolated directory. The two baseline executables match the prior
candidate [binary digests](binaries.sha256). The control runs use the same
16 case names recorded in the archive.
