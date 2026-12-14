# Hosted terminal ingestion and screen refresh, 14 December 2026

This checkpoint compares the published engine at `fa340b28` with the
[measured source tree](engine.sha256). It covers the 182 × 50 desktop
geometry and the existing 120 × 40 controls. The inputs were available
during development. These are same-machine results for specific VT entry
points. They exclude PTY transport, the compositor and GPU presentation.

Each cell below gives the number of higher candidate medians and the
geometric mean of candidate-to-reference CPU throughput ratios. A value
above 1 means higher throughput. Each eligible workload has equal weight.

## Matched ingestion

| CPU | Grid | Pass | Earlier Jterm | libghostty-vt | GTK3 VTE |
| --- | ---: | ---: | ---: | ---: | ---: |
| 6 | 182 × 50 | Initial | 17/17 · 1.817× | 10/17 · 1.112× | 17/17 · 8.345× |
| 6 | 182 × 50 | Sensitivity | 17/17 · 1.860× | 10/17 · 1.139× | 17/17 · 8.493× |
| 6 | 120 × 40 | Initial | 44/73 · 1.109× | 58/73 · 1.569× | 51/51 · 6.648× |
| 6 | 120 × 40 | Sensitivity | 43/73 · 1.115× | 61/73 · 1.594× | 51/51 · 6.391× |
| 28 | 182 × 50 | Initial | 17/17 · 1.822× | 13/17 · 1.248× | 17/17 · 9.287× |
| 28 | 182 × 50 | Sensitivity | 17/17 · 1.826× | 13/17 · 1.253× | 17/17 · 8.960× |
| 28 | 120 × 40 | Initial | 45/73 · 1.126× | 63/73 · 1.664× | 51/51 · 6.490× |
| 28 | 120 × 40 | Sensitivity | 44/73 · 1.121× | 63/73 · 1.657× | 51/51 · 6.310× |

All primary runs have eight trials per input, at least 8 MiB per trial
and 4,096-byte input chunks. The driver rotates the start and reverses
alternate groups. One separate untimed sample supplies the state hash.
The sensitivity pass repeats all 17 wide inputs with 16 trials. At
120 × 40 it replaces only measurements for which at least one eligible
adapter exceeded 5% median absolute deviation relative to median CPU
time. This selected 19 cases on CPU 6 and 4 on CPU 28.
The original samples remain available in [measurements.zip](measurements.zip).

The P and E cores belong to one shared Intel Core i9-14900K. The cores
were pinned by the driver, with no reservation or frequency control.
Small rate differences can move with host load. The raw samples include
wall times. Run the verifier to reproduce the CPU ratios.

## Selected cases

The table uses sensitivity medians in MiB per process CPU second. A dash
denotes a comparison rejected by the projection gate.

| CPU | Grid | Input | Earlier | Candidate | Ghostty | VTE | Change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 6 | 182 × 50 | `wrap-plain` | 526.6 | 2285.3 | 2325.8 | 211.3 | 4.340× |
| 6 | 182 × 50 | `wrap-long` | 527.9 | 2601.4 | 2304.0 | 242.1 | 4.928× |
| 6 | 182 × 50 | `wrap-odd` | 517.5 | 1896.5 | 2313.2 | 235.9 | 3.665× |
| 6 | 182 × 50 | `wrap-half` | 521.5 | 1503.5 | 2228.9 | 225.0 | 2.883× |
| 6 | 182 × 50 | `wide-ascii` | 499.0 | 1538.9 | 1762.6 | 217.9 | 3.084× |
| 6 | 182 × 50 | `full-column` | 1515.9 | 2492.4 | 2008.7 | 217.0 | 1.644× |
| 6 | 182 × 50 | `short-ascii` | 680.7 | 716.5 | 345.4 | 99.2 | 1.053× |
| 6 | 182 × 50 | `midstream` | 677.8 | 687.7 | 758.2 | 144.5 | 1.015× |
| 6 | 120 × 40 | `ascii-redraw` | 2920.0 | 3184.7 | 2605.8 | 590.8 | 1.091× |
| 6 | 120 × 40 | `styled-redraw` | 753.8 | 2227.3 | 965.7 | 310.0 | 2.955× |
| 6 | 120 × 40 | `unicode-redraw` | 177.7 | 832.5 | 171.1 | 164.8 | 4.685× |
| 6 | 120 × 40 | `cjk-redraw` | 1020.0 | 2269.5 | 111.6 | 185.3 | 2.225× |
| 6 | 120 × 40 | `changing-emoji-redraw` | 161.5 | 156.0 | 105.3 | — | 0.966× |
| 6 | 120 × 40 | `styled-scroll` | 2196.6 | 2121.7 | 757.3 | 317.1 | 0.966× |
| 28 | 182 × 50 | `wrap-plain` | 368.3 | 1643.4 | 1541.6 | 123.1 | 4.463× |
| 28 | 182 × 50 | `wrap-long` | 366.9 | 1725.8 | 1498.1 | 144.2 | 4.704× |
| 28 | 182 × 50 | `wrap-odd` | 349.7 | 1186.4 | 1493.7 | 145.5 | 3.393× |
| 28 | 182 × 50 | `wrap-half` | 366.1 | 965.6 | 1398.9 | 134.6 | 2.637× |
| 28 | 182 × 50 | `wide-ascii` | 340.9 | 970.0 | 992.8 | 125.8 | 2.846× |
| 28 | 182 × 50 | `full-column` | 1052.6 | 1571.1 | 1147.2 | 132.8 | 1.493× |
| 28 | 182 × 50 | `short-ascii` | 384.9 | 421.4 | 172.8 | 69.5 | 1.095× |
| 28 | 182 × 50 | `midstream` | 417.1 | 434.6 | 459.3 | 85.0 | 1.042× |
| 28 | 120 × 40 | `ascii-redraw` | 1376.3 | 1512.8 | 1399.0 | 269.3 | 1.099× |
| 28 | 120 × 40 | `styled-redraw` | 613.3 | 1428.4 | 569.0 | 201.7 | 2.329× |
| 28 | 120 × 40 | `unicode-redraw` | 130.5 | 607.1 | 107.8 | 66.8 | 4.651× |
| 28 | 120 × 40 | `cjk-redraw` | 612.8 | 1572.8 | 69.0 | 101.1 | 2.567× |
| 28 | 120 × 40 | `changing-emoji-redraw` | 113.1 | 106.6 | 73.4 | — | 0.943× |
| 28 | 120 × 40 | `styled-scroll` | 1285.6 | 1274.8 | 424.8 | 178.6 | 0.992× |

The largest improvements come from long printable runs and regular
numbered redraws. A partial first row can finish before a batch scroll.
Eligible full rows use the existing 16 KiB per-grid repaint byte budget
until a reader needs typed cells. The budget covers the byte payload only.
Descriptors, the physical grid and captured rows have separate costs.
An edit detaches previously delivered cells, and the final partial line
continues through normal grapheme and right-margin handling.

Numbered redraws require matching body bytes, complete lines, a literal
space after a decimal field, compatible annotations, no active command
capture and no wide cell across the overwrite boundary. Varied emoji,
changing styles and irregular wraps do not all benefit. Narrow captures
and the slower cases are included below to expose the tradeoffs.

* The three lowest ratios on CPU 6 were `sustained-history-changing-styled-utf8` (0.949×), `singleton-annotation-redraw` (0.955×), `styled-scroll` (0.966×).
* The three lowest ratios on CPU 28 were `accents-2-redraw` (0.927×), `accents-3-redraw` (0.941×), `singleton-annotation-redraw` (0.942×).

## Controls without external peers

All use 182 × 50 and eight trials. The transcript lane tracks physical
row identities and validates both lookup directions. The command lane
uses OSC 133 markers. The history-disabled lane requests zero saved rows.

| CPU | Transcript | Commands | No history |
| --- | ---: | ---: | ---: |
| 6 | 17/17 · 1.949× | 4/5 · 1.808× | 10/17 · 1.018× |
| 28 | 17/17 · 1.869× | 4/5 · 1.707× | 6/17 · 1.009× |

## Reading while output arrives

At 120 × 40 each of 12 streams was read with five schedules. Each run used
eight paired trials of at least 4 MiB. Total throughput includes the entire
feed and read loop. The final column is the geometric mean change in
per-input median P95 read time. Positive percentages mean longer reads.

| CPU | Consumer | Packets per read | Total speed | P95 read cost |
| --- | ---: | ---: | ---: | ---: |
| 6 | feed | — | 1.298× | — |
| 6 | visible | 1 | 1.259× | -17.2% |
| 6 | visible | 16 | 1.269× | -8.8% |
| 6 | export | 8 | 1.196× | -2.2% |
| 6 | delta | 8 | 1.174× | +5.6% |
| 28 | feed | — | 1.235× | — |
| 28 | visible | 1 | 1.186× | -3.4% |
| 28 | visible | 16 | 1.228× | -3.4% |
| 28 | export | 8 | 1.198× | -2.0% |
| 28 | delta | 8 | 1.172× | +9.0% |

Building a frame can move work from ingestion to the first read. Inspect
both total throughput and the individual latency samples before choosing
a frame cadence. A witness checks every packet against visible text and
reapplies frame deltas. Timed runs must match the expected output hashes,
packet counts and observation counts.

## Captured application output

The [capture driver](../../../scripts/terminal-performance/styled-captures.py)
uses eight stored GNU grep, ripgrep, jq, Cargo and Git streams. Each of
the six adapters ran 12 trials per input per history setting. These ratios
compare the candidate with the earlier build at the same tracking setting.
This lane checks the same saved suffix. Ghostty may retain additional rows.

| CPU | Saved suffix | Tracking | Mean | Lowest | Highest |
| --- | ---: | ---: | ---: | ---: | ---: |
| 14 | 0 | off | 0.969× | `word-diff` 0.953× | `rg-context` 0.992× |
| 14 | 0 | on | 0.974× | `word-diff` 0.949× | `rg-context` 1.021× |
| 14 | 360 | off | 0.988× | `word-diff` 0.962× | `ripgrep` 1.015× |
| 14 | 360 | on | 0.988× | `word-diff` 0.965× | `ripgrep` 1.010× |
| 24 | 0 | off | 0.980× | `git` 0.944× | `jq` 1.022× |
| 24 | 0 | on | 0.986× | `word-diff` 0.953× | `jq` 1.038× |
| 24 | 360 | off | 0.996× | `git` 0.986× | `grep-ne` 1.004× |
| 24 | 360 | on | 0.996× | `git` 0.986× | `ripgrep` 1.008× |

## Comparability

Both native builds used Rust 1.97.1 with the same driver. All samples
must match their own reference state. Both Jterm builds also match one
another, including pending wrap. The common projection covers dimensions,
cursor, physical text after trimming trailing ASCII spaces and nonblank
character heads. Ghostty additionally matches nonblank styles, styled
blanks and background columns. The matched ingestion panels calibrate a
minimum of 360 saved rows for history workloads and require the same final
depth. Equal depth does not guarantee equal allocation or eviction work.

The controls are [libghostty-vt 1.1.1-dev+90c6085](../ghostty-tip-20261212/provenance.json)
in grapheme mode and [GTK3 VTE 0.84.1](../libvte-unicode-20261211/provenance.json)
in a realized Xvfb widget. The GTK adapter includes an ordered completion
barrier. The 120 × 40 VTE comparisons exclude 22 cases with different
state or disagreement between cursor observations. The 182 × 50 panel
admits all 17 inputs for both external adapters.

## Reproduction

The [provenance](provenance.json) records adapter and source hashes.
From the repository root, verify the archived samples independently of
the installed terminal applications.

```sh
python3 -B docs/benchmarks/hosted-wide-20261214/check.py
```

To compare the local sources with this particular checkpoint, run
`sha256sum -c ../../docs/benchmarks/hosted-wide-20261214/engine.sha256`
from `crates/jterm_engine`. A later engine revision will differ.

For fresh runs, use the [control panel build instructions](../../../scripts/terminal-performance/README.md).
Build both native adapters from the same checkout of the driver.
Compile the two wide C peers with `-DPANEL_COLS=182 -DPANEL_ROWS=50`
and run VTE in an Xvfb display of at least 2600 × 1800. The standard
peers keep the default constants. For each logical CPU 6 and 28 run the
following with the `run` array and executable paths from the build instructions.

```bash
xvfb-run -a "${run[@]}" --suite all --match-history \
    --ghostty "$ghostty" --libvte "$libvte" --output "peers-$cpu.json"
wide=(--suite scroll --columns 182 --rows 50)
xvfb-run -a -s '-screen 0 2600x1800x24' "${run[@]}" "${wide[@]}" \
    --match-history --ghostty "$wide_ghostty" --libvte "$wide_libvte" \
    --output "wide-$cpu.json"
"${run[@]}" "${wide[@]}" --saved-rows 0 --output "nohistory-$cpu.json"
"${run[@]}" "${wide[@]}" --transcript --output "transcript-$cpu.json"
"${run[@]}" --suite commands --columns 182 --rows 50 --tracked \
    --output "commands-$cpu.json"
python3 -B "$scripts/observe-panel.py" --cpu "$cpu" --trials 8 --mib 4 \
    --baseline "$work/baseline/observer" --candidate "$work/candidate/observer" \
    --output "reads-$cpu.json"
```

Use `observe-native.rs` for both observer executables. For sensitivity
runs change the trial count to 16 and the output path. Use one `--case`
per selected standard input. On CPUs 14 and 24 run
`styled-captures.py` under Xvfb with `--trials 12`, the same standard
peers, and the native executable paths as `--baseline` and `--jterm`.
