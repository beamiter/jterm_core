# Hosted Unicode controls, 12 December 2026

This directory records two changes separately. The emoji experiment
compares Jterm revisions under two feature profiles. The combining-mark
experiment also compares libghostty-vt and GTK3 VTE after checking the
visible and saved projections. These synthetic controls were used during
development. They cannot establish a general terminal ranking.

## Emoji and observer behavior

The baseline is `5da163d8`, the candidate is `a2a6f898`, and the common
measurement scripts come from `ceb704f2`. The native profile enables
grapheme handling. The transcript profile enables the same handling plus
primary reflow, underline colors, hyperlinks, command observation, hosted
device answers and physical row identities. Each transcript anchor must
resolve back to the original coordinate.

| Profile | Logical CPU | Faster cases | Geometric mean ratio | Range |
| --- | ---: | ---: | ---: | ---: |
| Native | 10 | 8/12 | 1.084× | 0.906–1.621× |
| Native | 26 | 7/12 | 1.063× | 0.956–1.623× |
| Transcript | 10 | 12/12 | 1.441× | 1.019–2.196× |
| Transcript | 26 | 12/12 | 1.441× | 1.018–2.180× |

Selected before and after medians in MiB per process CPU second.

| Profile | Input | CPU 10 before | CPU 10 after | CPU 26 before | CPU 26 after |
| --- | --- | ---: | ---: | ---: | ---: |
| Native | Mixed emoji redraw | 148.1 | 204.1 | 97.9 | 135.3 |
| Native | Changing emoji redraw | 85.3 | 138.3 | 65.1 | 105.6 |
| Native | Mixed emoji history | 144.1 | 139.6 | 98.1 | 93.8 |
| Transcript | Mixed emoji redraw | 90.3 | 198.4 | 64.7 | 131.4 |
| Transcript | Changing emoji redraw | 67.8 | 139.2 | 45.8 | 99.8 |
| Transcript | Mixed emoji history | 68.7 | 134.4 | 45.4 | 88.4 |

The native mixed emoji history rate fell on both cores. Native
`unicode-redraw` on CPU 10 fell by 9.4% with a median absolute deviation of
10.2% of the candidate median. The machine was shared. Inspect the samples
before interpreting small changes. The larger transcript gains include
skipping per-scalar observer work when no primary command output needs it.

A separate regression test added in `d3121040` covers a leading combining
mark after a cached SGR tail and CRLF. The earlier revisions in this report
could retain the prior grapheme anchor at that boundary. None of the
measurements here exercises that specific boundary. The fix is tested
against ordinary dispatch at each input split.

## Combining marks with equal final history depths

The baseline is `a2a6f898`, the candidate is `b3085b56`, and the matched
runner is `f46b8e3a`. These inputs use ASCII letters followed by one to
four combining marks from U+0300 through U+036F. The mixed input varies
the count from one to three. Each row changes length. All 20 CPU and case
pairs matched the applicable state projections, and Jterm had the higher
median process CPU rate in each pair against both peers.

| Core | Versus preceding Jterm | Versus libghostty-vt | Versus GTK3 VTE |
| --- | ---: | ---: | ---: |
| Performance, CPU 10 | 1.962× | 1.786× | 5.602× |
| Efficiency, CPU 26 | 1.973× | 1.792× | 4.938× |

The table gives geometric means of per-case throughput ratios, with ten
cases per core. Individual rates below use MiB per process CPU second.
The saved row count applies to all four adapters in that case.

| Marks and operation | Saved | Jterm 10 | Ghostty 10 | VTE 10 | Jterm 26 | Ghostty 26 | VTE 26 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 redraw | 0 | 112.0 | 68.4 | 22.2 | 79.3 | 44.7 | 17.0 |
| 1 history | 683 | 91.5 | 55.9 | 13.2 | 51.1 | 36.4 | 10.3 |
| 2 redraw | 0 | 149.1 | 57.3 | 21.4 | 106.7 | 47.5 | 16.8 |
| 2 history | 713 | 121.0 | 63.0 | 16.6 | 69.5 | 42.9 | 13.2 |
| 3 redraw | 0 | 171.2 | 83.0 | 29.4 | 118.2 | 50.3 | 21.1 |
| 3 history | 398 | 143.4 | 71.4 | 22.3 | 85.9 | 45.4 | 16.0 |
| Mixed redraw | 0 | 120.7 | 63.1 | 22.3 | 95.8 | 44.3 | 17.8 |
| Mixed history | 522 | 105.8 | 60.3 | 17.0 | 67.3 | 39.7 | 12.8 |
| 4 redraw | 0 | 115.7 | 83.7 | 33.5 | 85.0 | 49.8 | 23.5 |
| 4 history | 421 | 93.4 | 73.0 | 23.7 | 60.1 | 44.4 | 16.5 |

A discarded calibration run read Ghostty's retained depth at the first
preset meeting the 360-row minimum. The runner used this final count
for both Jterm builds and added the 40 live rows for VTE's argument.
The actual counts were checked before ranking. An earlier fixed-suffix
experiment using the runner at `b3085b56` checked just the latest 360
saved rows while Ghostty held between 398 and 713. It measured 1.771×
and 1.796× against Ghostty on CPUs 10 and 26 respectively. Both series
are preserved. Equal final depths do not imply equal memory limits or
identical intermediate eviction work.

## Measurement and replay

The host was an Intel Core i9-14900K running Linux x86-64. Builds used
Rust 1.97.1, release libraries and the same adapter compiled at optimization
level 3. Python 3.12.13 pinned each fresh process to the specified CPU.
The grid was 120 by 40. Each of eight measured trials fed at least 8 MiB
in 4096-byte chunks, after an untimed projection pass. The runner rotates
engine order and reverses alternate rounds. It compares the median CPU
rate for each executable and also records wall-clock samples.

Jterm and libghostty-vt 1.1.1-dev+90c6085 use synchronous grapheme-aware
feeds. GTK3 VTE 0.84.1 uses a realized Xvfb widget through an ordered
GLib completion barrier. Cursor position, physical text with trailing ASCII
spaces trimmed, and nonblank column heads are common. Jterm and Ghostty
also expose nonblank styles, decorated blank styles and background columns.
The Jterm-to-Jterm comparison requires identical adapter records including
pending wrap. This scope excludes rendering, keyboard latency, memory
accounting and interchangeability on arbitrary Unicode input.

[Raw measurements](measurements.zip) include schedules, samples, input
digests, executable hashes, script hashes and per-field state hashes.
The archive SHA-256 is
`b1d6b75db41a123cdf6e0d0b0362f747fb6f769109ce0ed43d4bd11694c506a2`.
Run the following in the repository root to check the stored results.

```bash
python3.12 scripts/terminal-performance/check-hosted-panel.py \
    docs/benchmarks/hosted-clusters-20261212/measurements.zip
```

To recheck the state observations, build the indicated baseline and
candidate with the [hosted adapter instructions](../../../scripts/terminal-performance/README.md#hosted-ingestion-controls-and-transcript-anchors).
Use the matching runner revision for each series, and run on each CPU.
For the emoji experiment use the following case selection.

```bash
cases=()
for name in mixed-emoji-redraw changing-emoji-redraw high-cardinality-emoji-redraw \
    singleton-annotation-redraw unicode-redraw cjk-redraw styled-redraw \
    cluster-entropy-history mixed-emoji-history sustained-history-clusters \
    non-cjk-history retained-dense-styles; do
    cases+=(--case "$name")
done
"${run[@]}" --suite standard "${cases[@]}" --output "$work/native-$cpu.json"
"${run[@]}" --suite standard "${cases[@]}" --transcript --output "$work/transcript-$cpu.json"
```

For combining marks use the corresponding revisions and both peer adapters.

```bash
xvfb-run -a "${run[@]}" --suite accents --ghostty "$ghostty" \
    --libvte "$libvte" --output "$work/accents-$cpu.json"
xvfb-run -a "${run[@]}" --suite accents --match-history --ghostty "$ghostty" \
    --libvte "$libvte" --output "$work/matched-$cpu.json"
```
