# Reusing shaped glyphs during GTK recoloring, 17 December 2026

Anvil and Forge can reuse glyphs in live ASCII rows when an application
only changes colors. The GTK view retains the existing GSK nodes for
unchanged runs. A changed text node uses the original font, glyphs,
advances and offset. A background change uses the existing rectangle.
The lookup uses only the previous row at the same index. It adds no
persistent collection of past frames.

Reuse requires matching text, run lengths, Pango context, font map, font
description and layout serial. Both rows must qualify for the dense path.
The code checks the sequence of background and text nodes, glyph counts
and color glyph flags. Ambiguous cases go through Pango. The new layout
still carries the current color attributes for context changes and for
neighboring rows that borrow attributes. The [regression test](../../../crates/jterm_gtk_view/src/view/repaint_probe.rs)
checks object identity for unchanged glyphs, then compares pixels with
fresh shaping through multiple foreground and background changes, a
Pango context change, a final character change and non-ASCII text.

## Rendering a 120 × 40 frame

The baseline includes the [previous GPU work](../hardware-gsk-20261217/README.md).
These intervals begin at `TerminalView::present` and include scene construction,
GPU submission and synchronous readback of a 900 × 720 texture. Parsing and
frame capture precede the timer. Each pair below gives **prior → current**
in milliseconds. P50 is the median of six process medians and P95 is the
median of six process P95s. A process has five warmups per case and 20
recorded updates. The order alternates between builds.

| Scene | Vulkan preparation | Vulkan total P50 | Vulkan total P95 | GL preparation | GL total P50 | GL total P95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Status labels | 0.474 → 0.477 | 4.985 → 5.151 | 6.198 → 5.992 | 0.960 → 0.937 | 17.098 → 17.811 | 22.841 → 23.515 |
| Four equal adjacent rows per group | 0.953 → 0.486 | 3.518 → 2.969 | 4.014 → 3.904 | 2.302 → 1.223 | 13.906 → 11.609 | 19.964 → 15.689 |
| Four alternating rows | 0.690 → 0.487 | 3.362 → 3.279 | 4.183 → 3.827 | 1.364 → 0.800 | 13.533 → 13.521 | 18.288 → 17.807 |
| Distinct rows | 2.863 → 1.165 | 5.496 → 4.094 | 6.411 → 4.658 | 6.085 → 2.149 | 19.932 → 13.577 | 24.902 → 18.591 |
| Highlighted rows | 3.432 → 1.542 | 8.038 → 6.445 | 9.159 → 7.398 | 5.836 → 2.247 | 36.657 → 32.674 | 41.570 → 40.306 |
| Changing Unicode text | 1.426 → 1.423 | 7.174 → 7.065 | 8.077 → 7.922 | 2.922 → 2.815 | 21.084 → 22.526 | 27.775 → 26.066 |

All six pairs on each renderer improved the total median for 40 distinct
dense rows. The existing groups-of-four optimization leaves less work
to remove from the two repeating cases. Status labels and changing
Unicode text use native GTK text. Their total times moved in both
directions. GL status and Unicode medians increased by 4.2% and 6.8%.

## PTY input through GPU readback

The [Linux PTY test](../../../crates/jterm_gtk_view/src/view/pty_offscreen.rs)
starts an isolated raw-mode Python child through the production
`RuntimeShell`. It submits one byte, waits for the worker's viewport
notification and requires the complete numbered response on row 40.
The live viewport hint is enabled. A busy owner gets a 1 ms retry.
A 10 s deadline rejects missing replies. The timer includes child work,
PTY transport, parsing, frame capture, GTK and GPU readback. Both
renderers use a realized window that never maps, focuses or reads the
desktop. The probe supplies input directly and drives the GTK snapshot
explicitly. It excludes OS keyboard dispatch, frame-clock scheduling,
compositor and scanout.

Each case has five warmups and 24 samples per process. Echo updates a
short response. Recolor changes the foreground of all 36 characters on
16 distinct rows. Column changes just the seventh foreground on each of
those rows. Each response also updates the completion marker. The first
set and a second set with a larger CPU affinity mask are reported separately.
The CPU numbers are logical processors, with the same mask inherited
by the worker and child. All values are milliseconds.

| CPU affinity | Renderer | Response | Input to frame P50 | Preparation P50 | Total P50 | Total P95 |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 6 | Vulkan | Echo | 0.470 → 0.532 | 0.215 → 0.222 | 8.117 → 9.066 | 11.009 → 12.945 |
| 6 | Vulkan | Recolor | 0.917 → 0.897 | 2.409 → 0.970 | 12.402 → 10.895 | 26.356 → 17.321 |
| 6 | Vulkan | Column | 0.511 → 0.631 | 2.297 → 0.631 | 11.225 → 11.171 | 16.873 → 17.375 |
| 6 | GL | Echo | 0.705 → 0.664 | 0.333 → 0.314 | 18.935 → 14.847 | 35.193 → 27.547 |
| 6 | GL | Recolor | 1.099 → 1.007 | 3.436 → 0.983 | 26.245 → 21.263 | 51.664 → 40.141 |
| 6 | GL | Column | 0.837 → 0.701 | 4.050 → 0.782 | 31.282 → 20.541 | 50.796 → 41.340 |
| 8, 10, 12, 14 | Vulkan | Echo | 0.418 → 0.505 | 0.237 → 0.284 | 7.767 → 9.621 | 11.095 → 14.003 |
| 8, 10, 12, 14 | Vulkan | Recolor | 1.042 → 0.853 | 3.134 → 1.077 | 12.744 → 9.619 | 17.540 → 12.312 |
| 8, 10, 12, 14 | Vulkan | Column | 0.560 → 0.426 | 2.891 → 0.639 | 11.582 → 9.314 | 14.206 → 12.188 |
| 8, 10, 12, 14 | GL | Echo | 0.679 → 0.705 | 0.373 → 0.329 | 17.489 → 16.091 | 28.238 → 38.161 |
| 8, 10, 12, 14 | GL | Recolor | 0.981 → 1.213 | 3.565 → 1.013 | 25.982 → 20.962 | 49.750 → 35.658 |
| 8, 10, 12, 14 | GL | Column | 0.748 → 0.680 | 3.500 → 0.739 | 29.901 → 19.925 | 68.014 → 31.029 |

Every paired run in both affinity sets reduced preparation time for the
two dense responses. Total time varied much more. Vulkan echo increased
on CPU 6 and on the four-CPU mask. GL echo decreased in both sets, while
its four-CPU P95 increased. The echo scene never enters the glyph reuse
path. A separate CPU 6 Vulkan control ran the same candidate executable on
both sides. Its echo medians were 8.000 and 6.921 ms, a 13.5% difference.
These measurements leave the Vulkan echo regression unresolved. They do
not establish a general input latency improvement.

The archive also preserves the earlier PTY pilot with a 100 µs polling
interval and no live prefetch. Its Vulkan echo median rose from 4.052 to
4.426 ms. The notification test replaces that polling model. Differences
between experiments include changes in concurrent host load and cannot
isolate the effect of the notification mechanism.

## Measurement boundaries and verification

The shared host used an i9-14900K, an RTX 4090 D, driver 570.153.02,
Xorg, GTK 4.20.3, Pango 1.57.0 and Rust 1.97.1. The scene and polling
runs used CPU 6. GDK diagnostics identified NVIDIA GL and the selected
discrete Vulkan device. GPU work may complete during download. The
`render` field alone cannot quantify GPU time. No production renderer
preference or dependency pins changed.

Across the eight A/B reports, 8,064 timed readbacks and 672 forced rebuilds
matched by workload and sample index using the full-area 64-bit pixel
fingerprint. The ninth report contains 936 additional A/A control frames.
Scene fingerprints also match the previous hardware checkpoint. The
runner checks per-record SHA-256 digests, sample coverage, actual renderer,
device diagnostics and summaries. Each backend pair must use identical
executable digests. The polling and notification probes were built at
different times, with the same production delta.

The [prompt editing checkpoint](../interactive-edits-20261217/README.md#verify-and-replay)
includes patches to recover this version's source files from the later
checkout. The JSON checks work directly on both versions.

From the repository root, verify the [raw measurements](measurements.zip)
offline. The reports use nearest-rank P95 within each process.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/glyph-reuse-20261217/measurements.zip -d "$work"
runner=scripts/terminal-performance/gtk-gpu-panel.py
for group in scene pty notice multi; do
  python3 "$runner" --verify "$work/$group-gl.json" "$work/$group-vulkan.json"
done
python3 "$runner" --verify "$work/control-vulkan.json"
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/baseline.patch"
```

For a fresh measurement use the [previous build recipe](../hardware-gsk-20261217/README.md#repeating-the-measurement)
with **this** archive and the extracted `baseline.patch`. It removes only
the new production changes from the temporary copy and keeps the probes.
The scene command is unchanged. To exercise the notification path, run
the following with those two executables and the NVIDIA X11 environment.
Use CPU indices suitable for the host. A separate driver library path
can be supplied with `--library-path`.

```sh
for backend in vulkan gl; do
  if [ "$backend" = gl ]; then export GDK_DISABLE=vulkan; else unset GDK_DISABLE; fi
  for cpus in 6 8,10,12,14; do
    taskset -c "$cpus" python3 "$runner" --pty --backend "$backend" \
      --baseline "$work/baseline" --candidate "$work/candidate" --trials 6 \
      --output "$work/fresh-$cpus-$backend.json"
  done
done
```

To reproduce the polling pilot, apply `polling.patch` to both temporary
source copies before compiling. For the previous checkpoint's source
checks, apply `previous-hardware.patch` after `baseline.patch` in a copy
and use the previous archive's checksums.

## Rejected frame capture experiment

A separate engine experiment compared up to eight recently captured
rows before allocating a new immutable cell slice. Four alternating
release-build pairs on CPU 8 put capture of alternating rows at 3.129 µs
before and 6.025 µs after. Distinct rows went from 3.133 to 4.127 µs.
The shared engine retains its original capture path. The archive's
`capture/` folder contains the discarded patch, isolated probe and
per-process order statistics after 200 warmups and 1,000 measured calls.
