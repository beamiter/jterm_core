# GTK refresh, Vulkan correctness and input feedback, 17 December 2026

The candidate changes the GTK adapter shared by Anvil and Forge. Both
builds used the same [engine snapshot](../visible-and-history-20261217/README.md),
Rust 1.97.1, GTK 4.20.3 and a shared i9-14900K. The host and test profiles
used optimization level 2 without debug information. [Executable hashes](binaries.sha256)
identify the measured builds. The [raw samples](measurements.zip) cover
two different operations.

## Preparing a 40-row refresh

The test calls `TerminalView::present` on a 120 × 40 view, with parsing
and frame capture outside the timer. The widget has a real GTK buffer
but no mapped window. Each process runs 10 warmups and 100 recorded
updates per case. Six process pairs alternate order on each pinned CPU.
Values are medians of process medians, in microseconds.

| Workload | CPU 6 prior | Current | CPU 28 prior | Current |
| --- | ---: | ---: | ---: | ---: |
| Background colors | 551 | 215 | 931 | 358 |
| Colored labels | 720 | 274 | 1200 | 442 |
| Wide and combining text | 1056 | 653 | 1764 | 1077 |
| Changing text | 592 | 592 | 998 | 973 |
| Dense colors repeated in groups of four rows | 2230 | 741 | 3539 | 1197 |
| Distinct adjacent dense rows | 2237 | 2242 | 3567 | 3584 |

The three ordinary recolor cases emitted 8000 text changes per process
before the change and zero afterwards. The changing-text control still
emitted 8000. Repeated dense rows now share layout and scene construction
within a presentation. Distinct adjacent dense rows cost 0.3–0.5% more.
These intervals exclude GTK layout validation during a later paint, GPU
execution and presentation. They cannot be read as a frame rate.

## Key to pixel

Each of eight alternating pairs used new private Xvfb displays and the
same GTK RuntimeShell/TerminalPane host with Cairo. The foreground PTY
reported 120 × 40. The observer verifies the host digest and window focus,
injects a key and waits for its alternating color on the root image.
Five warmups and 50 recorded keys per process produced 800 measured keys.
The following values are medians across the eight per-process summaries,
in milliseconds. The component medians need not add to the total.

| Stage | Prior | Current |
| --- | ---: | ---: |
| Injection to PTY key receipt | 0.734 | 0.740 |
| Key receipt to response write | 0.052 | 0.050 |
| Response write to visible pixel | 10.904 | 9.797 |
| Total median | 11.687 | 10.691 |
| Total P95 | 16.662 | 15.822 |

Prior run medians ranged from 3.51 to 13.90 ms. Current medians ranged
from 3.98 to 14.57 ms. In particular, output can arrive at different
points of the GTK frame cycle. The measured differences do not establish
a guaranteed latency reduction or isolate the scheduling change. These
measurements stop at X11 readback and exclude physical display scanout.

## Renderer checks and limitations

On private headless Weston with Mesa llvmpipe, the previous build failed
the dense/native pixel comparison during mixed-script selection. One
reference pixel had alpha 211 where the dense version had 255. A
full-opacity node now protects the terminal paper on GTK 4.20 Vulkan.
The original exact pixel test passed twice following the fix. Vulkan
also passed the incremental-versus-rebuilt comparison, palette reuse
and rendition storage tests. The block cursor test now checks the actual
head and neighbor backgrounds and caret instead of requiring a text
delete/insert for a paint-only change. The previous build already
failed that text-mutation requirement.

[Renderer diagnostics](renderers.txt) identify the Vulkan device as a CPU.
NVIDIA Vulkan initialization on the isolated Xvfb probe crashed. The
headless Weston NVIDIA probe fell back to Cairo and reported heap
corruption on exit. There is no hardware GPU performance result here.
The renderer selection workaround is scoped to the observed GTK 4.20
Vulkan path and retains the existing GTK 4.18 GL handling.

## Verification and replay

From the repository root, recompute the measurement summaries and
check the recorded source files.

```sh
report=docs/benchmarks/gtk-refresh-20261217
python3 -B "$report/check.py"
sha256sum -c "$report/sources.sha256"
```

Build the adapter in separate source and target directories for each
version. Keep the engine and other dependencies fixed. The prior
production GTK sources are from `4f0b4c84debda24e44ee8372414fa51460ae07ed`.
Use the current focused `native_rectangle_probe.rs` for both hosts.
For the prior test binary, add the same `measure_style_refresh` function
and imports from `src/view/repaint_probe.rs` to a test-only
`view::repaint_probe` module. Omit the two regression tests that depend
on the new implementation. Use the GTK toolchain and system libraries
appropriate to the machine.

```sh
manifest=crates/jterm_gtk_view/Cargo.toml
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_OPT_LEVEL=2 CARGO_PROFILE_DEV_OPT_LEVEL=2
cargo test --locked --manifest-path "$manifest" --lib --no-run
cargo build --locked --manifest-path "$manifest" --example native_rectangle_probe
```

Set `prior_tests` and `current_tests` to the resulting test executables.
Use CPU 6 and 28 separately. For input replay, set `host` to the example
executable and choose a fresh output path for each process.

```sh
scripts=scripts/terminal-performance
python3 -B "$scripts/gtk-refresh-panel.py" --cpu 6 --trials 6 \
  --baseline "$prior_tests" --candidate "$current_tests" --output refresh-6.json
python3 -B "$scripts/gtk-pane-readback.py" --host "$host" --samples 50 \
  --stage-timing --output "$output"
```

For the software Vulkan comparison, use a private Wayland compositor,
the Mesa Lavapipe ICD and `GDK_BACKEND=wayland GSK_RENDERER=vulkan`.
Run each display test in a separate process. The incremental test
checks the actual GTK renderer so a Cairo fallback cannot pass as Vulkan.

```sh
"$current_tests" --ignored --exact view::repaint_probe::incremental_recolor_matches_rebuilt_pixels_and_shares_dense_nodes --nocapture
"$current_tests" --ignored --exact view::dense_rows_match_native_selection_find_and_scroll
```
