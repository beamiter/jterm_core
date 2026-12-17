# NVIDIA offscreen terminal rendering, 17 December 2026

This comparison covers the GTK view shared by Anvil and Forge. It uses the
same engine and test scene on both sides. The baseline includes the
[previous GTK refresh work](../gtk-refresh-20261217/README.md). The new
view checks up to eight recently prepared rows for an identical layout,
reuses compatible ASCII color ranges and combines solid background fills
in the extra line spacing. No device or backend selection changed in the
applications.

## Results

The interval begins immediately before `TerminalView::present` and ends
when GTK has downloaded the rendered texture. Values are milliseconds.
Each cell gives the median of process medians followed by the median of
process P95s. The order of builds alternated over six process pairs per
backend. All samples contribute, including slow runs.

| 120 × 40 workload | Vulkan prior | Vulkan current | GL prior | GL current |
| --- | ---: | ---: | ---: | ---: |
| Status labels | 5.039 / 6.137 | 5.061 / 6.126 | 16.107 / 20.310 | 15.579 / 19.621 |
| Groups of four equal rows | 3.978 / 4.601 | 3.957 / 4.639 | 14.029 / 19.710 | 13.114 / 18.455 |
| Four alternating rows | 5.500 / 6.404 | 3.666 / 4.372 | 16.684 / 21.994 | 13.917 / 19.576 |
| Distinct rows | 5.550 / 6.274 | 5.239 / 6.275 | 18.402 / 23.819 | 15.829 / 19.638 |
| Highlighted rows at 1.2 line height | 10.614 / 11.392 | 7.945 / 8.630 | 33.043 / 44.686 | 30.867 / 42.407 |
| Changing text with Han and combining marks | 7.119 / 8.060 | 7.108 / 7.904 | 19.248 / 24.746 | 18.718 / 24.761 |

The most consistent differences were in two CPU stages of the GPU path.

* Four alternating rows reduced preparation from 2.896 to 0.704 ms on
  Vulkan and from 4.477 to 1.396 ms on GL. The full interval improved in
  all six pairs on each backend.
* With two solid highlights and a foreground change per character, scene
  construction fell from 2.356 to 0.267 ms on Vulkan and from 2.363 to
  0.282 ms on GL. The full interval improved in all six Vulkan pairs and
  five GL pairs. In the other GL pair it increased by 12.4%.

The host and GPU were shared. GL readback in particular varied across
processes. Small differences in control cases are inconclusive. The two
backends ran at different times. These data do not establish a preferred
renderer, physical frame rate or keyboard latency.

## What was measured

The host had an i9-14900K, one NVIDIA GeForce RTX 4090 D with driver
570.153.02, Xorg, GTK 4.20.3, Pango 1.57.0 and Rust 1.97.1. Processes
were pinned to CPU 6 with test optimization level 2 and debug info off.
The probe realized a GTK window without mapping it. This supplies a
native surface for GSK on X11. It never reads the desktop or injects
input. GL recorded the NVIDIA GLX vendor and GLSL version. Vulkan selected
the discrete NVIDIA device with vendor ID 0x10de. The test requires the
requested GSK renderer and the runner rejects missing hardware evidence.

Each process feeds the engine, captures a frame, then measures four
consecutive intervals. They cover view preparation, widget measurement
and scene construction, `render_texture`, and readback to CPU memory.
Rendering can complete during download. The third interval alone cannot
measure GPU completion time. Parsing, capture, checksum calculation,
compositor presentation and scanout lie outside the timer.

The [probe](../../../crates/jterm_gtk_view/src/view/offscreen.rs) draws a
900 × 720 texture using Monospace 12px. Each of six cases has five warmups
and twenty measured updates. Per-process P95 uses the nineteenth sorted
sample. An extra candidate process on each backend forces a fresh
presentation on every update and contributes no timings to the summary.
All 2,880 timed frames and 240 rebuilt references agreed by case and
sample index across both builds and both backends. Each fingerprint
covers the full pixel area with a 64-bit rolling hash, excluding stride
padding. The test also rejects blank or unchanged consecutive frames.

## Offline verification

The [next checkpoint](../glyph-reuse-20261217/README.md#measurement-boundaries-and-verification)
adds a PTY probe and changes the view. Use its two reverse patches in a
disposable copy to check the original source digests on that version.
The JSON verification works directly on either version.

From the repository root, extract the [measurements](measurements.zip)
and recompute the summaries, device checks, record digests, binary
identity comparison and pixel checks.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/hardware-gsk-20261217/measurements.zip -d "$work"
python3 scripts/terminal-performance/gtk-gpu-panel.py \
  --verify "$work/gl.json" "$work/vulkan.json"
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/baseline.patch"
```

The source checks refer to the measured view and probe. The baseline
patch reverses the production changes in a disposable copy of this
working tree while keeping the same probe. The host-tag regression test and
idle-test isolation were added after timing. The final test binary reproduced all 120
reference fingerprints on each backend.

## Repeating the measurement

Use a copy of the candidate checkout, including local changes, on a
working NVIDIA X11 display with GTK development libraries. Run these
commands from the original checkout with the same `work` directory.
Only the copy receives the patch.

```sh
mkdir -p "$work/prior/crates"
cp -R crates/jterm_gtk_view "$work/prior/crates/"
for crate in jterm_engine jterm_protocol jterm_runtime; do
  ln -s "$PWD/crates/$crate" "$work/prior/crates/$crate"
done
(cd "$work/prior" && git apply "$work/baseline.patch")
export CARGO_PROFILE_TEST_OPT_LEVEL=2 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_TARGET_DIR="$work/target"
build_probe() {
  cargo test --locked --no-run --lib --manifest-path "$1" \
    --message-format=json > "$work/build.jsonl" || return 1
  python3 - "$work/build.jsonl" "$2" <<'PY'
import json, shutil, sys
with open(sys.argv[1]) as stream:
    binaries = [line["executable"] for line in map(json.loads, stream)
                if line.get("executable") and line["target"]["name"] == "jterm_gtk_view"]
binary, = binaries
shutil.copy2(binary, sys.argv[2])
PY
}
build_probe "$work/prior/crates/jterm_gtk_view/Cargo.toml" "$work/baseline"
build_probe crates/jterm_gtk_view/Cargo.toml "$work/candidate"
export GDK_BACKEND=x11 __GLX_VENDOR_LIBRARY_NAME=nvidia
for backend in vulkan gl; do
  if [ "$backend" = gl ]; then export GDK_DISABLE=vulkan; else unset GDK_DISABLE; fi
  taskset -c 6 python3 scripts/terminal-performance/gtk-gpu-panel.py \
    --backend "$backend" --baseline "$work/baseline" \
    --candidate "$work/candidate" --trials 6 --output "$work/new-$backend.json"
done
python3 scripts/terminal-performance/gtk-gpu-panel.py \
  --verify "$work/new-gl.json" "$work/new-vulkan.json"
```

Adjust the CPU index for the machine. The measured GL process used
`GDK_DISABLE=vulkan` and the NVIDIA GLX vendor. The Vulkan process used
the NVIDIA ICD. On a mixed library installation, pass the GTK and driver
library search path via `--library-path` to the test processes.
