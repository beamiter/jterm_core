# Styled prompt edits and short CSI parameters, 17 December 2026

## Changes and scope

The [previous prompt comparison](../interactive-edits-20261217/README.md)
covered a plain row. A colored prefix could still trigger deletion and
reinsertion of the whole row when the user typed a single character.
The GTK view shared by Anvil and Forge now remembers the style boundaries
of the active prompt. It checks both the prefix text and the identities
and lengths of its style runs before reusing them. These boundaries use
GTK character offsets. Byte slicing begins only after finding the
corresponding UTF-8 boundary.

A wide character or a combining sequence can remain in the fixed prefix.
The editable suffix must be ASCII. A one-character style beside a wide
glyph does not qualify as a block cursor by itself. The view consults the
actual cursor shape. Uncertain ranges, host mutations and incompatible
style changes retain the existing repair behavior. The regression test
compares text, native tags, column mapping, cursor, copy suffix and blank
tail with a forced rebuild, and counts deleted characters.

The shared engine also recognizes short numeric parameters directly
when recycling CSI storage. Both parser profiles use the same recognizer
for one- or two-digit fields separated by a semicolon. Empty fields,
colon lists, overflow and longer parameters keep their general decoder.
The scanner test compares all 100 single values and 10,000 ordered pairs
under each profile with the generic decoder and checks storage reuse.

## Colored prompts on the hardware renderers

Input travels through the shared runtime and a real Linux PTY. A Python
child draws a multicolor shell prefix and a default-color command.
Append uses a steady block cursor. Erase sends backspace and erase-to-end.
Overwrite changes an existing character with a steady beam cursor.
Wide append includes two Han glyphs and an e with a combining acute
accent. The test checks the entire edited line and cursor before rendering,
then checks geometry and the pixel fingerprint. The other 39 rows
remain blank.

Each of eight pairs uses fresh processes in alternating order. The four
cases rotate after each two pairs so every case runs first with both
build orders. Each case has five warmups and 24 recorded updates.
Times below are milliseconds, **previous → current**. Each time is the
median of the eight per-process medians or nearest-rank P95s. Paired
change is the median of the eight within-pair ratios minus one.
A negative value means less elapsed time. Wins count lower total P50
in individual pairs.

| Renderer and CPU mask | Case | Preparation P50 | Snapshot P50 | Total P50 | Total P95 | Paired change | Wins |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Vulkan · 6 | Append | 0.313 → 0.139 | 2.370 → 0.399 | 7.980 → 5.521 | 13.980 → 12.824 | -27.5% | 8/8 |
| Vulkan · 6 | Erase | 0.318 → 0.145 | 2.293 → 0.351 | 7.793 → 5.027 | 15.509 → 11.205 | -32.4% | 8/8 |
| Vulkan · 6 | Overwrite | 0.345 → 0.138 | 2.256 → 0.408 | 8.064 → 5.686 | 14.048 → 11.682 | -24.6% | 7/8 |
| Vulkan · 6 | Wide append | 0.407 → 0.139 | 2.525 → 0.481 | 8.583 → 5.757 | 14.700 → 11.183 | -30.2% | 7/8 |
| Vulkan · 8, 10, 12, 14 | Append | 0.277 → 0.091 | 2.201 → 0.267 | 5.843 → 3.440 | 7.206 → 5.409 | -44.9% | 8/8 |
| Vulkan · 8, 10, 12, 14 | Erase | 0.277 → 0.100 | 2.205 → 0.265 | 5.965 → 3.528 | 7.665 → 4.824 | -40.7% | 8/8 |
| Vulkan · 8, 10, 12, 14 | Overwrite | 0.243 → 0.093 | 2.200 → 0.316 | 5.905 → 3.913 | 7.206 → 4.990 | -37.8% | 7/8 |
| Vulkan · 8, 10, 12, 14 | Wide append | 0.262 → 0.093 | 2.118 → 0.311 | 5.408 → 3.538 | 6.507 → 4.453 | -39.1% | 8/8 |
| GL · 6 | Append | 0.305 → 0.131 | 2.372 → 0.368 | 13.546 → 10.751 | 30.691 → 22.716 | -22.2% | 7/8 |
| GL · 6 | Erase | 0.314 → 0.144 | 2.288 → 0.345 | 13.155 → 15.302 | 30.580 → 27.585 | -19.9% | 7/8 |
| GL · 6 | Overwrite | 0.329 → 0.133 | 2.379 → 0.427 | 13.293 → 10.912 | 29.410 → 16.972 | -30.0% | 8/8 |
| GL · 6 | Wide append | 0.379 → 0.136 | 2.368 → 0.451 | 13.262 → 12.880 | 25.261 → 25.336 | -19.8% | 7/8 |

For the colored cases, the largest consistent change was GTK snapshot
construction. It includes layout validation. The two timing summaries
can disagree when the load shifts across pairs. GL erase improved in
seven pairs and the median paired time fell 19.9%, but the two aggregate
medians rose from 13.155 to 15.302 ms. The raw results retain all samples.

## Rechecking plain echo and overwrite

We reran the two earlier regressions with three versions. **Earlier**
precedes the plain prompt optimization. **Prior** includes that change.
**Current** adds styled prompts and the scanner changes above. A fourth
process duplicates the prior executable. The order reverses after each
block. Each process runs all four ordinary editing cases. A separate
warmup precedes the eight blocks. Within each backend the three reports
share observations.

| Backend | Case | Comparison | Preparation P50 | Snapshot P50 | Total P50 | Paired change | Wins |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| GL | echo | Earlier → prior | 0.166 → 0.141 | 0.439 → 0.446 | 12.648 → 11.627 | -3.4% | 4/8 |
| GL | echo | Prior → current | 0.141 → 0.140 | 0.446 → 0.433 | 11.627 → 18.307 | +10.5% | 1/8 |
| GL | echo | Prior → same binary | 0.141 → 0.129 | 0.446 → 0.411 | 11.627 → 9.278 | -4.9% | 5/8 |
| Vulkan | overwrite | Earlier → prior | 0.077 → 0.069 | 0.283 → 0.271 | 3.267 → 3.502 | +6.1% | 3/8 |
| Vulkan | overwrite | Prior → current | 0.069 → 0.066 | 0.271 → 0.285 | 3.502 → 3.411 | -3.7% | 5/8 |
| Vulkan | overwrite | Prior → same binary | 0.069 → 0.068 | 0.271 → 0.285 | 3.502 → 3.399 | +5.1% | 4/8 |

The old GL echo change was not consistent under rotation. The current
build still ran slower than the prior build in seven GL echo pairs.
Preparation and snapshot medians barely moved. The GL series ran during
a rise in machine load and varied GPU clocks. Such variation also
affected the identical-binary control. This does not isolate a root cause
or demonstrate that the GL echo issue is fixed. On four logical CPUs,
Vulkan overwrite won five pairs against the prior build. Its total P95
rose from 4.477 to 5.754 ms. A general latency gain for the plain cases
has not been established.

## Separating CPU work from download

A second experiment used GTK's Cairo renderer on private Xvfb displays.
Each process alternated two views receiving the same frame. One updated
incrementally and the other rebuilt from scratch. The timer included
`present`, measure, allocation and snapshot construction. Parsing, PTY
transport, texture rendering and download were outside the interval.
The table gives the median of six process medians on CPU 6, in milliseconds.

| Case | Earlier | Prior | Current | Current forced rebuild |
| --- | ---: | ---: | ---: | ---: |
| Plain echo | 0.143 | 0.138 | 0.140 | 1.693 |
| Plain overwrite | 0.097 | 0.094 | 0.096 | 1.686 |
| Colored overwrite | 1.526 | 1.529 | 0.114 | 1.718 |

All 72 final-round serialized GSK scene fingerprints agreed across the
three versions and both update paths. The two ordinary CPU medians
differed by about 2 µs from the prior version. The much larger GL echo
difference did not reproduce in this part of the pipeline. The offscreen
test still includes driver work and synchronization.

To repeat, append the archived `cpu/viewport.rs` to a temporary
`crates/jterm_gtk_view/src/view/repaint_probe.rs` in each checkout. Build
the GTK test binary as below. Run only
`view::repaint_probe::cpu_viewport_edits` using
`--ignored --exact` and `--nocapture` under Xvfb with
`GDK_BACKEND=x11 GTK_A11Y=none GSK_RENDERER=cairo`. Reverse the order of
the three executables on alternating rounds. Each case discards one full
cycle and five updates in each subsequent cycle, leaving 96 timings per
view. Each `cpu` line ends in preparation and snapshot times in nanoseconds.
The file labels `prior`, `old` and `current` correspond to the three
incremental columns in order.

## Shared parser measurements

The scanner-only release experiment used logical CPU 10. Each process
ran 200 warmup batches and 1,000 recorded batches of 100 packets for each
case, with six alternating process pairs. The table gives the median
across processes of the 501st sorted batch in microseconds. The first
Ember baseline had a large outlier. All six short-command pairs improved
for both profiles.

| Profile | Short SGR and CUP | RGB plus colon underline | Empty fields |
| --- | ---: | ---: | ---: |
| Ember | 8.760 → 8.523 | 6.831 → 7.006 | 6.104 → 6.120 |
| Frost legacy | 11.591 → 11.358 | 9.441 → 9.509 | 8.289 → 8.193 |

This is a small optimization with a trade-off. The mixed RGB control
took 2.6% longer on Ember and 0.7% longer on Frost. An additional
experiment also admitted colon-separated pairs. It helped that control
but increased short and empty packet times, so it was left out.
These scanner figures describe both profiles on synthetic inputs.
The five applications have different dispatch and rendering paths.

## Boundaries and verification

The shared host used an i9-14900K, one NVIDIA GeForce RTX 4090 D,
driver 570.153.02, Xorg, GTK 4.20.3, Pango 1.57.0 and Rust 1.97.1.
The test profile used optimization level 2 with debug information off.
GDK reported NVIDIA GL or selected the discrete NVIDIA Vulkan device.
An unmapped window supplied the native surface. Only the test's own
900 × 720 texture was read. The total interval ends after synchronous
download. It excludes physical keyboard dispatch, frame-clock scheduling,
compositor presentation and display scanout. GPU completion can occur
during download. The render call alone is not a completion timestamp.

The three styled-prompt comparisons contain 4,608 timed frames and
288 forced rebuilds. They agreed by case and sample index. The ordinary
comparisons matched earlier reference fingerprints. A separate replay
also matched the previous 384 scene and PTY reference frames.

For a later checkout, the [Unicode editing checkpoint](../unicode-edits-20261217/README.md#verification-and-replay)
contains the reverse patches for these source checksums. The offline
timing verification works directly from both checkouts.

Extract the [data, source deltas and measurement helpers](measurements.zip)
and run the following at the repository root. These commands use the
standard library and do not require a GPU.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/styled-prompts-20261217/measurements.zip -d "$work"
runner=scripts/terminal-performance/gtk-gpu-panel.py
for mask in prompt multi; do
  python3 "$runner" --verify "$work/$mask-vulkan.json" "$work/prompt-gl.json" --paired-summary
done
for report in previous current control; do
  python3 "$runner" --verify "$work/rotate-vulkan/$report.json" "$work/rotate-gl/$report.json" --paired-summary
done
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/baseline.patch"
```

For a fresh run, use the [GTK build helper](../hardware-gsk-20261217/README.md#repeating-the-measurement)
and this archive's `baseline.patch`. In the temporary copy, copy the
`jterm_engine` source and manifest alongside `jterm_gtk_view` so the
patch can also reverse the parser change. Only `jterm_protocol` and
`jterm_runtime` should use links to the current checkout. In a second
copy apply `prior.patch` after `baseline.patch` to obtain the earlier
build. All three builds need the new probe. To recover the previous
checkpoint's source checksums instead, apply `restore-probe.patch`
after `baseline.patch`.

On the same NVIDIA X11 host, with the runner and binary paths prepared,
use these commands. Adjust CPU numbers for other machines.

```sh
export GDK_BACKEND=x11 __GLX_VENDOR_LIBRARY_NAME=nvidia
for backend in vulkan gl; do
  if [ "$backend" = gl ]; then export GDK_DISABLE=vulkan; else unset GDK_DISABLE; fi
  taskset -c 6 python3 "$runner" --pty --prompt --rotate --paired-summary \
    --backend "$backend" --trials 8 --baseline "$work/baseline" \
    --candidate "$work/candidate" --output "$work/fresh-$backend.json"
done
unset GDK_DISABLE
taskset -c 8,10,12,14 python3 "$runner" --pty --prompt --rotate --backend vulkan \
  --trials 8 --baseline "$work/baseline" --candidate "$work/candidate" \
  --output "$work/fresh-multi.json"
taskset -c 8,10,12,14 python3 "$work/paired.py" "$work/earlier" "$work/baseline" \
  "$work/candidate" "$work/fresh-vk-control" --backend vulkan
GDK_DISABLE=vulkan taskset -c 6 python3 "$work/paired.py" "$work/earlier" "$work/baseline" \
  "$work/candidate" "$work/fresh-gl-control" --backend gl
```

For the scanner comparison, append `scanner/bench.txt` to a disposable
copy of each engine's `src/parser.rs` and run its release library test
`parser::csi9_timing` with `--exact --nocapture`. Alternate the resulting
executables on one CPU. The archive includes per-process results, a
summary, executable digests and the counts from the engine test suite.
