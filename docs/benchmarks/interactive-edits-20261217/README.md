# GTK prompt editing and input latency, 17 December 2026

The [previous checkpoint](../glyph-reuse-20261217/README.md) found
inconsistent results for the echo workload. This follow-up separates
the existing echo fixture from editing at a prompt, counts busy retries
and compares the same executable against itself.

Anvil and Forge use the changed GTK adapter. For a matching native ASCII
row with a one-character block between identical runs, an append consumes
cells after the block and inserts before it. An erase consumes cells before
the block and replenishes the tail. The block keeps its tag. Metadata
for copy, selection and cursor placement comes from the new frame.
A uniform native run can also inherit its tags on an interior replacement.
A host edit invalidates the private buffer evidence. Extra changes during
deletion or insertion invalidate the iterators and abort incremental reuse.
The ordinary runtime input path now releases the session mutex before it
wakes the PTY worker.

## Results on the final build

The test submitted one byte through `RuntimeShell` to a raw-mode Python
child. The probe waited for the numbered reply or the exact expected
text and cursor, then drove a GTK snapshot and downloaded its pixels.
The unmapped X11 window never reads desktop contents. This interval
includes PTY transport, worker scheduling, parsing, GTK and synchronous
GPU readback. It excludes real keyboard dispatch, the mapped pane's
frame clock, the compositor and monitor scanout.

* **Echo** updates a short label on row 1 and a completion marker on row 40.
  It preserves the previous test for comparison. Its cursor is hidden.
* **Append** writes one ASCII letter at the end of a prompt with a steady
  block cursor. **Erase** sends backspace and erase-to-end under that cursor.
* **Overwrite** replaces one character at successive positions with a
  steady beam cursor. These three cases leave the other 39 rows blank
  and do not print a completion marker.

Each cell shows **previous → final** in milliseconds. Preparation covers
`TerminalView::present`. Snapshot includes measurement, allocation and
GSK scene construction. Totals include input through pixel download.
Each summary gives the median across eight fresh processes of each
process's own P50 or nearest-rank P95. Each process records 24 samples
per case after five warmups. Build order alternates across pairs.
Wins count lower total medians within individual pairs. Busy counts
samples in either build where the viewport lock required a retry.

| Backend and logical CPUs | Case | Preparation | Snapshot | Total P50 | Total P95 | Wins | Busy |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Vulkan · 6 | Echo | 0.076 → 0.059 | 0.208 → 0.213 | 3.364 → 3.329 | 4.513 → 4.058 | 5/8 | 0 |
| Vulkan · 6 | Append | 0.118 → 0.053 | 1.335 → 0.196 | 4.185 → 3.194 | 6.822 → 6.121 | 8/8 | 0 |
| Vulkan · 6 | Erase | 0.096 → 0.036 | 1.304 → 0.112 | 4.277 → 2.467 | 7.176 → 3.543 | 8/8 | 0 |
| Vulkan · 6 | Overwrite | 0.037 → 0.027 | 0.130 → 0.117 | 2.621 → 2.455 | 6.551 → 5.809 | 6/8 | 0 |
| Vulkan · 8, 10, 12, 14 | Echo | 0.193 → 0.139 | 0.540 → 0.472 | 5.990 → 4.920 | 8.566 → 8.009 | 3/8 | 0 |
| Vulkan · 8, 10, 12, 14 | Append | 0.329 → 0.174 | 4.069 → 0.651 | 8.598 → 6.997 | 16.658 → 9.177 | 5/8 | 0 |
| Vulkan · 8, 10, 12, 14 | Erase | 0.303 → 0.149 | 3.992 → 0.418 | 8.446 → 6.002 | 16.430 → 9.076 | 5/8 | 0 |
| Vulkan · 8, 10, 12, 14 | Overwrite | 0.144 → 0.145 | 0.486 → 0.589 | 5.957 → 7.557 | 9.730 → 9.569 | 2/8 | 0 |
| GL · 6 | Echo | 0.221 → 0.123 | 0.612 → 0.410 | 6.911 → 8.377 | 11.531 → 13.388 | 2/8 | 0 |
| GL · 6 | Append | 0.272 → 0.106 | 2.894 → 0.374 | 13.782 → 8.311 | 28.839 → 17.271 | 8/8 | 0 |
| GL · 6 | Erase | 0.206 → 0.109 | 2.377 → 0.292 | 13.255 → 8.251 | 21.921 → 14.659 | 8/8 | 0 |
| GL · 6 | Overwrite | 0.090 → 0.089 | 0.287 → 0.350 | 9.922 → 8.429 | 16.401 → 14.569 | 7/8 | 0 |

The strongest repeatable gains were on append and erase. The previous
implementation rewrote the entire GTK row, causing layout work at
snapshot time. On logical CPU 6 the new code reduced both total medians
in every pair on both backends. On CPUs 8, 10, 12 and 14, each won five
of eight pairs. The two regressions worth watching are GL echo
(+21.2%) and Vulkan overwrite on four CPUs (+26.9%). The GL echo label
took less CPU time to prepare and snapshot, while render and download
increased. The total interval still rose. Four-CPU Vulkan echo had a
lower aggregate P50 with only three paired wins. These data do not
support a broad latency improvement for short overwrites or echo.

The host was a shared i9-14900K with one NVIDIA GeForce RTX 4090 D,
driver 570.153.02, GTK 4.20.3, Pango 1.57.0 and Rust 1.97.1.
All processes inherited the indicated CPU mask. The renderer type and
NVIDIA provider were checked for each run. The probe used 120 × 40
cells, Monospace 12px and a 900 × 720 texture. No backend preference
changed. The three final reports cover 4,608 timed frames and 288
forced rebuild references. Their full-area pixel hashes match by sample
and workload across builds and backends. A separate replay matched all
384 scene and PTY reference hashes from the preceding checkpoint.

## Investigating the earlier Vulkan echo result

An exploratory run interleaved four processes per block. The order was
the pre-glyph-reuse version, the previous version, the initial edit
optimization and a second copy of the previous binary. The next block
reversed the order. Eight blocks were run on each mask. The archive
keeps the sequence, device clock and host load observed before each
process, and three reports referencing the shared observations. Do not
sum their sample counts. The final runs above also include the later
insert-callback protection.

| CPU mask | Before glyph reuse → previous | Previous → identical binary | Previous → initial edits |
| --- | ---: | ---: | ---: |
| 6 | 3.737 → 3.282 | 3.282 → 3.450 | 3.282 → 3.213 |
| 8, 10, 12, 14 | 3.195 → 3.434 | 3.434 → 3.361 | 3.434 → 3.461 |

The historical comparison changed direction across CPU masks. The
echo fixture never enters dense glyph reuse. The final comparisons
recorded no busy retries, so the probe's 1 ms timeout did not explain
their medians. A separate diagnostic compared rendering the same
Vulkan scene with and without the full-opacity wrapper in alternating
order. Each won 30 of 60 echo pairs. All pixels agreed in that probe.
The workaround for fractional background fills remains enabled. The
earlier echo slowdown has no isolated, reproducible cause yet.

## Verify and replay

The [next checkpoint](../styled-prompts-20261217/README.md#boundaries-and-verification)
provides reverse patches to check this version's source hashes in a
disposable copy. The JSON checks can run on the later checkout directly.

Extract the [measurements and patches](measurements.zip) in a fresh
directory. Run these commands at the repository root.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/interactive-edits-20261217/measurements.zip -d "$work"
runner=scripts/terminal-performance/gtk-gpu-panel.py
for mask in single multi; do
  python3 "$runner" --verify "$work/$mask-vulkan.json" "$work/single-gl.json" --paired-summary
done
for group in blocks-out blocks-multi; do
  tests="$work/exploratory/$group"
  python3 "$runner" --verify "$tests/current.json" "$work/exploratory/paired-gl.json"
  python3 "$runner" --verify "$tests/historical.json"
  python3 "$runner" --verify "$tests/control.json"
done
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/baseline.patch"
```

Use the [GTK build recipe](../hardware-gsk-20261217/README.md#repeating-the-measurement)
with this archive's `baseline.patch` in a disposable copy. The baseline
keeps the same new PTY fixtures. Run the binaries on an NVIDIA X11 display
with Linux PTYs and `/usr/bin/python3`. Adjust the CPU masks as needed.

```sh
for backend in vulkan gl; do
  if [ "$backend" = gl ]; then export GDK_DISABLE=vulkan; else unset GDK_DISABLE; fi
  taskset -c 6 python3 "$runner" --pty --interactive --paired-summary \
    --backend "$backend" --trials 8 --baseline "$work/baseline" \
    --candidate "$work/candidate" --output "$work/fresh-$backend.json"
done
unset GDK_DISABLE
taskset -c 8,10,12,14 python3 "$runner" --pty --interactive --paired-summary \
  --backend vulkan --trials 8 --baseline "$work/baseline" \
  --candidate "$work/candidate" --output "$work/fresh-multi.json"
```

To reproduce the exploratory comparison, apply `historical.patch`
after `baseline.patch` to obtain the pre-glyph version. In another copy
apply only `exploratory.patch` to the final version. Build each and use
`blocks.py PRIOR BASELINE EXPLORATORY OUTPUT_DIR` with the target affinity
mask. For the previous checkpoint's source checks instead apply
`restore-probe.patch` after `baseline.patch`. The archive includes the
two reverse patches and SHA-256 identities for the measured sources.
