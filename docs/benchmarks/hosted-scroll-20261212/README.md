# Hosted scroll and transcript measurements, 12 December 2026

The standalone Jterm engine at `5da163d8` processed all 62 sampled
configurations faster by median process CPU time than `7012bef0` on
this machine. It took less CPU time in 494 of the 496 individual pairs.
The two reversals occurred in the 400-column panel on logical CPU 10.
These numbers compare two revisions of Jterm. They cover ingestion with
terminal features enabled and exclude frame extraction, rendering and
interactive latency.

## What changed

A physical batch can now cross a screenful while preserving hard line
ends, soft wraps, tracked spaces and transcript IDs. It sends transient
rows straight to retained history. A bounded cache of at most 128 bytes
per row on at most 128 rows can prove an unchanged span. Default ASCII
stores use eight-cell groups on AVX2. A retained slot can be reused
only at an identical storage charge. Long runs of consecutive IDs occupy
a single index range. Sparse and reordered entries keep individual
lookups. An active command recorder receives logical lines.

## Results

Each cell shows the geometric mean of the candidate-to-baseline throughput
ratios across the cases in that panel. The range in parentheses gives the
smallest and largest case ratio. Trials within a case use the median
of each build's eight process CPU samples.

| Workload | Cases | CPU 10, performance core | CPU 26, efficiency core |
| --- | ---: | ---: | ---: |
| Scroll with transcript anchors | 17 | 3.221× (1.377–5.625) | 2.772× (1.210–3.970) |
| Active OSC 133 commands with anchors | 5 | 2.936× (2.091–4.141) | 2.468× (1.845–3.337) |
| Hosted features without anchors | 5 | 2.973× (2.008–5.256) | 2.498× (1.797–3.719) |
| 400 columns with anchors | 4 | 1.616× (1.070–2.735) | 1.638× (1.141–2.545) |

Selected cases from the first panel, in MiB per process CPU second.

| Input | CPU 10 before | CPU 10 after | CPU 26 before | CPU 26 after |
| --- | ---: | ---: | ---: | ---: |
| Last field changes | 437.9 | 1,475.9 | 286.9 | 912.9 |
| Random lengths | 391.4 | 945.8 | 248.0 | 472.3 |
| Short ASCII | 136.6 | 507.5 | 90.2 | 257.1 |
| Full column | 628.9 | 1,533.8 | 411.3 | 876.3 |
| 190 bytes in 120 columns | 239.7 | 1,348.2 | 183.3 | 727.6 |
| Mixed text and color changes | 225.2 | 310.1 | 133.2 | 161.1 |
| Continuous text without line ends | 334.0 | 1,319.8 | 228.5 | 770.2 |

## Scope and verification

The runner used an Intel Core i9-14900K, Linux x86-64, rustc 1.97.1
(`8bab26f4f`), release libraries and one common Rust adapter compiled
with `-C opt-level=3`. Python 3.12.13 launched each run in its own pinned
process. CPUs 10 and 26 are different core types on the same host.
The machine was shared. The panels include workloads used during tuning
and do not establish a universal throughput ranking. One discarded run
per executable captured its projection. The eight measured repeats
alternated in balanced groups of four. Each processed at least 8 MiB in
4096-byte feed calls on a 40-row viewport with 360 retained rows.

Both builds had to match on the rendered text projection, nonblank column
heads, style records, background columns, cursor and pending wrap.
The transcript panels additionally compare 400 physical identities and
independently resolve each one back to its coordinate after timing.
A changed projection in any trial aborts that run. This projection trims
ASCII line-end spaces. Separate Rust tests compare raw cells, space maps,
frame deltas, archived bytes, source offsets and reflow against ordinary
dispatch. The measurements do not count draw calls or test peer terminals.

Run `python3.12 verify.py` in this directory to regenerate payloads and
check the byte counts, reported digests, history depths, sample order,
times, dispersion and ratios in [the raw measurements](measurements.zip).
The verifier checks the recorded projection hashes. Replaying the adapters
is necessary to recheck the underlying states.
The ZIP SHA-256 is `28f317caf22ab602dad85b33d5eb3ff3452eb7140e53a8d6a971e458fb59957c`.

To repeat, use engine trees at `7012bef0a4ec66827f62b1167c6b5c3a9b8c0a60`
and `5da163d880029b457f27902708290cbf8d3eb1ea` and the common adapter
and scripts from `ceb704f27d554047f9242c8851e2d99117a4f875`.
Follow the [hosted build instructions](../../../scripts/terminal-performance/README.md#hosted-ingestion-controls-and-transcript-anchors).
For each CPU use the runner array from those instructions with eight
trials and 8 MiB, then run the following commands.

```bash
"${run[@]}" --suite scroll --transcript --output "$work/scroll-$cpu.json"
"${run[@]}" --suite commands --transcript --output "$work/commands-$cpu.json"
"${run[@]}" --suite scroll --tracked --case random-fixed --case short-ascii \
    --case wide-ascii --case wrap-plain --case full-column \
    --output "$work/tracked-$cpu.json"
"${run[@]}" --suite scroll --transcript --columns 400 --case random-fixed \
    --case wide-ascii --case wrap-plain --case full-column --output "$work/width-$cpu.json"
```
