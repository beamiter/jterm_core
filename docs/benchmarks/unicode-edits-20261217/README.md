# Unicode editing, CSI scanning and readback costs, 17 December 2026

## Editing after a colored prompt

The [previous GTK optimization](../styled-prompts-20261217/README.md)
kept an unchanged multicolor prefix and required ASCII in the editable
suffix. Anvil and Forge can now also keep the prompt when the command
contains multi-column glyphs or combining characters.

The [edit calculation](../../../crates/jterm_gtk_view/src/view.rs) works
in GTK character offsets. It independently checks which text can be
removed and inserted on each side of a tagged block cursor. Typing a
Han character replaces two grid blanks with one Unicode scalar. Adding
a combining mark can extend the previous character without consuming
a blank. The command and the blank tail may have different colors.
The last uniform run under a beam or underline cursor uses a scalar
prefix and suffix comparison. Changes to the surrounding text, unknown
style boundaries or untrusted buffer contents retain the full repair
path. Tests compare the text, tags, column mapping, copy suffix and
caret with a complete rebuild.

The [Linux PTY fixture](../../../crates/jterm_gtk_view/src/view/pty_offscreen.rs)
sends one byte through the production worker and waits for the expected
line and cursor. It verifies the wide continuation cells, the cluster
for an e with a combining acute accent and the foreground of a cyan
command. Both builds in this comparison used the preceding scanner.
This isolates the GTK change. The final combined build was checked
separately against the same pixels.

The test uses a 120 × 40 grid, a 900 × 720 offscreen texture and a
12 px monospace font. The host has an i9-14900K, a shared RTX 4090 D
with driver 570.153.02 and Xorg. GTK 4.20.3, Pango 1.57.0 and Rust
1.97.1 were used with test optimization level 2 and debug info off.
The table lists logical CPU masks. Each of eight pairs alternates build
order. Every two pairs rotate the case order. Each case records 24
updates after five warmups. Medians and nearest-rank P95s are summarized
per process, then by the median of the eight processes. Values are
**prior → current** in milliseconds. Paired change is the median of
the within-pair total P50 ratios minus one. Wins count faster pairs.

| Backend and CPUs | Operation | Prepare | Snapshot | Total P50 | Total P95 | Paired change | Wins |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Vulkan · 6 | Han append | 0.133 → 0.048 | 1.360 → 0.167 | 4.172 → 2.659 | 6.867 → 5.211 | -34.8% | 8/8 |
| Vulkan · 6 | Han erase | 0.128 → 0.052 | 1.327 → 0.188 | 4.101 → 2.789 | 5.986 → 5.037 | -30.7% | 7/8 |
| Vulkan · 6 | Combining mark | 0.121 → 0.048 | 1.311 → 0.142 | 4.087 → 2.710 | 7.155 → 4.865 | -34.8% | 8/8 |
| Vulkan · 6 | Colored input | 0.127 → 0.052 | 1.317 → 0.179 | 4.063 → 2.842 | 6.775 → 5.291 | -30.5% | 7/8 |
| Vulkan · 8, 10, 12, 14 | Han append | 0.293 → 0.120 | 2.289 → 0.405 | 6.355 → 4.462 | 8.204 → 6.508 | -36.7% | 8/8 |
| Vulkan · 8, 10, 12, 14 | Han erase | 0.287 → 0.110 | 2.267 → 0.378 | 6.238 → 4.148 | 8.452 → 5.980 | -34.6% | 7/8 |
| Vulkan · 8, 10, 12, 14 | Combining mark | 0.276 → 0.118 | 2.125 → 0.300 | 5.833 → 4.223 | 7.602 → 7.236 | -31.5% | 8/8 |
| Vulkan · 8, 10, 12, 14 | Colored input | 0.301 → 0.109 | 2.220 → 0.355 | 6.222 → 4.360 | 7.365 → 6.996 | -36.2% | 8/8 |
| GL · 6 | Han append | 0.269 → 0.101 | 2.337 → 0.345 | 13.536 → 8.756 | 18.566 → 16.499 | -34.5% | 8/8 |
| GL · 6 | Han erase | 0.281 → 0.108 | 2.727 → 0.367 | 14.020 → 10.625 | 23.027 → 14.307 | -14.2% | 7/8 |
| GL · 6 | Combining mark | 0.254 → 0.109 | 2.538 → 0.283 | 13.341 → 10.169 | 19.727 → 16.115 | -24.3% | 7/8 |
| GL · 6 | Colored input | 0.278 → 0.148 | 2.595 → 0.495 | 13.793 → 8.840 | 19.777 → 14.201 | -37.0% | 8/8 |

Preparation and GTK scene construction both improve. Total time
includes the PTY, worker scheduling, parsing, GTK, GPU submission and
the first synchronous download. It excludes keyboard dispatch, a
mapped pane's frame clock, compositor presentation and scanout. The
three comparisons contain 4,608 timed frames and 288 forced rebuilds.
Full-area fingerprints matched for every case and index.

## Where the OpenGL time goes

The [fixed-scene probe](../../../crates/jterm_gtk_view/src/view/offscreen.rs)
constructs the previous two-line echo scene once. The text at the top
and the completion marker near the bottom are both present. There are
no PTY requests or layout changes in the timed loop. A realized,
unmapped GTK window supplies the renderer and only its own texture
is read.

Each backend ran three processes pinned to CPU 6. Each process used
12 warmup cycles and 48 measured cycles. The three cases rotate and
reverse order within each process. Every operation starts with a new
texture. The second read uses that same texture, after the first read
has completed and the pixels have been checked. GTK can retain
host-side copies, so the second measurement cannot be interpreted
as a pure bus transfer.

* **full** uses GTK's byte-returning downloader for the whole texture.
* **buffer** uses caller-owned storage for the same pixels.
* **strip** renders and downloads just the top 900 × 64 pixels into
  caller-owned storage. It omits the marker and measures a smaller
  operation. It does not replace the complete output check.

Each result is compared byte for byte with the full reference or its
corresponding crop. Caller-owned buffers are overwritten with a
sentinel before each download. The renderer and texture types were
GskGLRenderer with GdkGLTexture and GskVulkanRenderer with
GdkDmabufTexture. The numbers below are medians of process summaries
in milliseconds. The total runs from render submission through the
first download. The columns summarize different distributions, so
individual medians need not add to the total.

| Backend | Case | Render call P50 | First read P50 | Total P50 | Second read P50 | Total P95 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| GL | full | 0.666 | 7.384 | 9.117 | 4.493 | 13.715 |
| GL | buffer | 0.933 | 6.611 | 8.461 | 4.281 | 14.002 |
| GL | strip | 1.656 | 3.486 | 5.139 | 0.290 | 9.811 |
| Vulkan | full | 0.388 | 1.549 | 1.985 | 1.440 | 2.841 |
| Vulkan | buffer | 0.545 | 1.657 | 2.251 | 1.553 | 3.217 |
| Vulkan | strip | 0.471 | 0.073 | 0.543 | 0.065 | 1.202 |

A second full GL read still took 4.493 ms at the median without a new
render. A smaller rectangle reduced the second read to 0.290 ms. This
demonstrates a substantial readback cost even with constant content.
The first download also includes any outstanding GPU work. These
measurements cannot identify the cause of all variation in the earlier
GL echo results or predict onscreen latency. They do not change the
renderer selected by either application.

## Shared parser

The [scanner](../../../crates/jterm_engine/src/parser.rs) searches for the
first byte outside the range from 0x30 to 0x3b. At least 16 available
bytes enable eight-byte scans with explicit little-endian order. This
threshold measures the available lookahead, which can include bytes
after the command. The scanner still examines at most 65 bytes to find
the boundary for a sequence with at most 64 parameter bytes. Short
tails use the scalar scan. Field decoding, profile policy, overflow
handling and consumption of following commands are unchanged.

The test compares all 256 byte values in each position for lengths
through 65 and checks private prefixes, intermediate bytes and the
length limit for both profiles. Attempts to specialize RGB decoding
itself either slowed other controls or produced inconsistent results.
The retained change targets boundary detection.

The release scanner experiment compares six pairs on CPU 10. Each
process discards 200 batches and records 1,000 batches of 100 packets.
The table reports the median across processes of the 501st sorted
batch in microseconds. The first Ember baseline contained a timing
outlier that remains in the data.

| Profile | Short CSI | RGB + underline | Varied RGB | Indexed | Mixed TUI | Empty |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Ember | 8.557 → 8.519 | 7.105 → 6.955 | 8.638 → 8.412 | 6.915 → 6.889 | 21.563 → 20.878 | 6.077 → 6.026 |
| Frost legacy | 11.430 → 11.246 | 9.603 → 9.227 | 12.154 → 11.792 | 9.256 → 9.010 | 28.835 → 28.000 | 8.030 → 8.137 |

The mixed packets improved in five of six Ember pairs and all six
Frost pairs. Frost's empty-parameter median increased by 1.34%, with
three wins. These are synthetic parser timings. The five frontends
do not necessarily dispatch the same commands through identical paths.

## Verification and replay

The [mapped Wayland follow-up](../mapped-and-search-20261217/README.md)
contains a reverse patch for the previous source checksums. Its timing
ends at compositor feedback and omits the readback used here.

The [archive](measurements.zip) includes raw observations, per-process
summaries, binary identities, the scanner probe and reverse patches.
The combined build matched 960 prior reference frames across both
renderers in the Unicode, interactive, prompt, scene and PTY suites.
Its replay data were collected during other checks and are for pixel
verification only.

From the repository root the following offline checks require Python
and the standard library.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/unicode-edits-20261217/measurements.zip -d "$work"
runner=scripts/terminal-performance/gtk-gpu-panel.py
for mask in unicode multi; do
  python3 "$runner" --verify "$work/$mask-vulkan.json" "$work/unicode-gl.json" --paired-summary
done
python3 "$runner" --verify "$work/static-gl.json" "$work/static-vulkan.json"
python3 "$work/check.py"
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/previous-parser.patch"
git apply --check "$work/previous-view.patch"
```

Build test executables in disposable copies using the [GTK build
helper](../hardware-gsk-20261217/README.md#repeating-the-measurement).
Copy the engine instead of linking it when applying the parser patch.
For the timed comparison apply `previous-parser.patch` to both copies
and `previous-view.patch` only to the baseline. Both keep the added
test fixtures. For the preceding checkpoint's source checksums also
apply `restore-probes.patch` in the baseline copy. For the final
combined check build directly from the current checkout.

To compare the executables on an NVIDIA X11 system, choose CPU masks
appropriate for the host and ensure that the test processes can find
the GTK and driver libraries. A separate loader path can be passed via
`--library-path`.

```sh
export GDK_BACKEND=x11 __GLX_VENDOR_LIBRARY_NAME=nvidia
for backend in vulkan gl; do
  if [ "$backend" = gl ]; then export GDK_DISABLE=vulkan; else unset GDK_DISABLE; fi
  taskset -c 6 python3 "$runner" --pty --unicode --rotate --paired-summary \
    --trials 8 --backend "$backend" --baseline "$work/baseline" \
    --candidate "$work/candidate" --output "$work/fresh-$backend.json"
  taskset -c 6 python3 "$runner" --fixed --trials 3 --backend "$backend" \
    --candidate "$work/candidate" --output "$work/fixed-$backend.json"
done
unset GDK_DISABLE
taskset -c 8,10,12,14 python3 "$runner" --pty --unicode --rotate --trials 8 \
  --backend vulkan --baseline "$work/baseline" --candidate "$work/candidate" \
  --output "$work/fresh-multi.json"
```

To repeat the scanner comparison append `scanner/probe.rs` to each
temporary engine's `src/parser.rs` and compile its release library tests.
Use `--exact parser::csi9_timing --nocapture` for the two executables
in alternating order. The measured production algorithm is the same as
the final source. Helper naming, comments and the final expanded
boundary test differ from the timing build.
