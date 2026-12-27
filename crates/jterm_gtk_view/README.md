# Shared GTK terminal candidates

Forge and Anvil use this crate for the native text view and its input,
clipboard, viewport and frame handling. Each application supplies its
existing owned PTY transport and makes the **New shared terminal tab**
action available in the local candidate build. A shared tab uses `TERM=dumb`
and lasts for the current window. Candidate builds inject dependencies in a
private manifest and preserve the published application pins.

### Inline media and emoji

Anvil and Forge share the GTK renderer for active blocks and PTY sessions.
Both paths enable Kitty graphics, SIXEL and OSC 1337 `File=inline=1`.
The OSC file limit is 4 MiB before base64 encoding. The
[media decoder](../jterm_media/README.md) also limits decoded frames and
retained memory. On Linux install `ffmpeg` and `ffprobe` for MP4 and AV1
video. For color emoji install a font such as Noto Color Emoji. The view
uses Pango font fallback for grapheme clusters.

The canvas samples active video once during each GDK frame's update phase.
It chooses the nearest refresh using the GDK presentation estimate, with a
maximum lead of half a refresh or 8 ms, whichever is smaller. Without a
prediction it uses that bounded lead. A distant deadline uses a single GLib
timeout to wake the frame clock 50 ms before the frame is due. Finished clips
need no wakeups.
The default streaming path gives GDK ownership of the current decoded RGBA
allocation. The decoder can advance without modifying outstanding snapshots.
The GPU renderer may still upload that memory.
Selection, text updates and resizing use the same immutable raster.
Unmapping a pane cancels animation wakeups and stops audio. Sound is
muted by default. Set `JTERM_MEDIA_AUDIO=1` before launching the application
to let the live owner play decoded PCM with `ffplay`. History and read-only
observers stay silent. Opening or copying an animation captures the
current frame.

On local Linux X11 displays without visible DRM or other GPU devices,
Anvil and Forge prefer GTK's Cairo renderer to avoid compiling GPU shaders
on the CPU at startup. The choice happens after saving the environment
for terminal children. Wayland, forwarded displays, explicit renderer or
driver selections and ambiguous device probes leave the choice to GTK.
Set `GSK_RENDERER` before launch to choose a renderer explicitly.

From the core repository root use `python3 scripts/stream_media.py movie.mp4`
inside the terminal to play a long clip. The sender transcodes to bounded JTS
packets. For a mapped 60 fps scheduler measurement, run the following command
in `crates/jterm_gtk_view`. The test compares the media deadline with the
first GDK after-paint event showing that frame. Compare the absolute error
percentiles across builds. The test also reports lateness, early frames,
maximum lead and skipped frames. Panel scanout is outside this measurement.

```sh
GDK_BACKEND=x11 GSK_RENDERER=cairo xvfb-run -a \
  cargo test --locked --lib media_after_paint_latency -- --ignored --nocapture
```

### Native GStreamer display on Linux

Anvil and Forge both offer a `gstreamer` Cargo feature. Enable it in the chosen
application with `cargo build --locked --features gstreamer`. This requires
the GStreamer core and base development packages. Install the Matroska,
videoparsersbad, Opus, volume and GTK4 paintable sink plugins at runtime. In the
launching environment set `JTERM_MEDIA_GTK` to select the video path.

| Value | Video path |
| --- | --- |
| Unset | Shared FFmpeg decoder and immutable RGBA memory textures |
| `auto` or `dmabuf` | Try VA, then stateless V4L2, then fall back to FFmpeg if no compatible hardware pipeline opens |
| `gl` | Software decoder, GL upload and shader conversion, then shared `memory:GLMemory` textures |
| `system` | Software decoder and system-memory RGBA through the same clocked GStreamer sink |

The DMA-BUF path needs GTK 4.14+, a GPU renderer, a compatible graphics
device, driver and compositor, and a GTK4 sink built with DMA-BUF support.
The chooser tests the installed H.264 or AV1 decoder factories in the
GStreamer `va` and `v4l2codecs` plugins. It opens each candidate in READY
and intersects decoder and GTK sink caps with the requested geometry and
`video/x-raw(memory:DMABuf),format=DMA_DRM`. A matching DRM format and
modifier must be explicit on both pads. The link is restricted to this common
set for playback. A wildcard on one pad cannot qualify a format from the other.
Only then can a decoder claim the compressed stream.
The GL path needs GStreamer OpenGL. The two software options use
`avdec_h264` from libav or `av1dec` from aom.

For a device run, launch the terminal with `JTERM_MEDIA_GTK=auto` and
`JTERM_MEDIA_TRACE=1`. Stream a trusted video, then check the application's
stderr for the selected decoder, negotiated `memory:DMABuf` caps,
`texture=GdkDmabufTexture` and the summary printed when the player closes.
Require matching nonzero decoded, delivered and matched counts,
`same-dmabuf=true` and `all-imported=true`. For each buffer the probes
compare timestamps and every plane's GstMemory identity without mapping
pixels. Only one pending buffer is held. Texture counts cover the GSK nodes
observed at draw time. They can differ from buffer counts when GTK repeats
or skips a picture. These checks cannot detect driver-internal copies or prove
direct scanout. GLMemory shares the final texture with GTK but still uploads
decoded software frames.

Only the live owner can claim a native stream. Native audio follows the same
`JTERM_MEDIA_AUDIO=1` policy and uses Opus and the system audio sink on the
pipeline clock. The native path runs its demuxer and decoders in process.
Use this option only with trusted terminal output. The pipeline accepts
compressed bytes through an appsrc, with a fixed Matroska demuxer and
explicit decoder selection. No URI, path or pipeline description comes
from the PTY. If plugins are missing at setup, the input remains available
to FFmpeg. A later negotiation or decoder failure stops that stream because
its compressed input cannot be replayed. Hiding the pane mutes the native
audio branch and suppresses redraw requests. The pipeline keeps consuming packets on its live clock,
so returning to the pane restores sound without replaying buffered history.
Hidden playback still uses decoder resources until EOS or removal.

To check both codecs, Opus timestamps and the frozen frame at end of
stream, run the native fixture with an isolated GStreamer audio sink.
This needs FFmpeg with libopus and the GStreamer `fakeaudiosink` plugin.
The fixture disables late-frame dropping so even a busy test host must
deliver all ten frames. Applications keep the 40 ms lateness limit.
This checks media timestamps and pixels, without measuring a display or
speaker's physical latency.

For a hardware check, run the same test on the actual GPU display with
`JTERM_MEDIA_GTK=auto` and tracing enabled. The fixture uses FFmpeg's
`libx264` and `libsvtav1` encoders to scale both clips to 640×360. The
test requires unchanged DMA-BUF planes and a GDK DMA-BUF texture for each
codec. It fails on a software fallback.

```sh
GST_PLUGIN_FEATURE_RANK=fakeaudiosink:MAX JTERM_MEDIA_AUDIO=1 \
  JTERM_MEDIA_GTK=gl JTERM_MEDIA_TRACE=1 GSK_RENDERER=opengl \
  xvfb-run -a cargo test --locked --features gstreamer --lib \
  native_paintable_keeps_last_valid_frame_on_eos -- --ignored --nocapture

# Check video progress and PCM mute / unmute without pausing the stream.
GST_PLUGIN_FEATURE_RANK=fakeaudiosink:MAX JTERM_MEDIA_AUDIO=1 \
  JTERM_MEDIA_GTK=gl GSK_RENDERER=opengl \
  xvfb-run -a cargo test --locked --features gstreamer --lib \
  hidden_native_stream_mutes_pcm_and_keeps_the_live_clock -- --ignored --nocapture

# Exercise FFmpeg fallback for both codecs with an incompatible renderer.
JTERM_MEDIA_GTK=auto JTERM_MEDIA_TRACE=1 GSK_RENDERER=cairo \
  xvfb-run -a cargo test --locked --features gstreamer --lib \
  unsupported_renderer_preserves_input_for_ffmpeg -- --ignored --nocapture

# Run on a hardware display with H.264 and AV1 decoder support.
JTERM_MEDIA_GTK=auto JTERM_MEDIA_TRACE=1 \
  cargo test --locked --features gstreamer --lib \
  native_paintable_keeps_last_valid_frame_on_eos -- --ignored --nocapture
```

On Linux, run each mapped pixel test in a fresh GTK process with the
dependencies above. Set `JTERM_TEST_ARTIFACT_DIR` to retain PNG snapshots.

```sh
for test in embedded_media_renders runtime_media_renders
do
  GDK_BACKEND=x11 GSK_RENDERER=cairo xvfb-run -a \
    cargo test --locked --lib "$test" -- --ignored --test-threads=1
done
```

### Live paint and input feedback

The runtime can notify a pane about output before the worker publishes its
viewport. For the focused live pane, either notification can trigger an
early paint once output has followed a local input. A pending or busy poll
leaves that opportunity available. Only a captured viewport consumes the
opportunity for the current GDK frame. Selection and scrollback keep their
normal presentation guards.

After focused input on a visible live grid, a second output packet can
replace the unconsumed prefetched viewport. Further input can renew this
permission, up to two replacements per occupied slot. The last paint
must fit the existing half-refresh budget. The worker preserves the
previous delivery if a replacement cannot be admitted.

For sustained output, the first GTK refresh of a stale live viewport
is immediate. Subsequent requests for the same occupied slot coalesce
until 2 ms after the last replacement. Taking the slot, scrolling or
closing the session bypasses this delay. Delivery budget retries keep
their own deadline. The [split reply experiment](../../docs/benchmarks/interactive-scheduling-20261217/README.md)
and [burst and stream measurements](../../docs/benchmarks/live-viewport-20261217/README.md)
cover the input latency and capture costs of both policies.

When the GTK buffer still contains the expected text and its tag ranges
are private, ordinary style changes can replace just the affected tag runs.
A host edit, an image or concealed text keeps the conservative repair path.
A dense row can share a Pango layout and GSK nodes with one of the last
eight rows prepared in the same continuous update. Text, style identities,
run lengths, context and font map must match. Printable ASCII rows with
different text can share color attributes when the run boundaries match.
For unwrapped ASCII with private tag ranges, consecutive equal backgrounds
need a single fill across the extra line spacing. Selection and copy
metadata remain per row. See the [GTK refresh measurements](../../docs/benchmarks/gtk-refresh-20261217/README.md)
and [NVIDIA GL and Vulkan results](../../docs/benchmarks/hardware-gsk-20261217/README.md).

On GTK 4.14, the offscreen test panel also accepts `--backend ngl`.
It checks for `GskNglRenderer` with desktop OpenGL and compares the
result with Vulkan using the usual exact pixel checks. This option
affects only the test process. The application keeps its normal renderer
selection. On GTK 4.14.5 with NVIDIA, ngl and Vulkan agreed in all six
panel modes. With the older GL renderer, the scene, PTY, Unicode and
prompt comparisons showed color or glyph placement differences on both
the reference and updated builds. The verifier still reports those
differences as failures.

For dense live ASCII rows whose text and style boundaries stay fixed,
the view can reuse the previous frame's glyphs. Unchanged runs retain
their GSK node identity. A different font, a new Pango context serial or
an unexpected node structure sends the row through normal shaping.
See the [glyph reuse and real PTY measurements](../../docs/benchmarks/glyph-reuse-20261217/README.md)
for the hardware results and the single-line echo limitation.

For a plain prompt with a block cursor, compatible appends and erases
can move the existing cursor tag with the text. Changes made by host
callbacks invalidate partial edits. See the [interactive PTY measurements](../../docs/benchmarks/interactive-edits-20261217/README.md)
for the paired timings, identical-binary control and remaining variability.

The view can keep the text and tags of an unchanged multicolor prefix
while editing Unicode input. It measures removed and inserted text
independently. A wide character and a combining mark consume different
numbers of terminal cells and GTK characters. Source and tail colors
are also checked separately. See the [styled prompt comparison](../../docs/benchmarks/styled-prompts-20261217/README.md)
and [Unicode and fixed-scene measurements](../../docs/benchmarks/unicode-edits-20261217/README.md).

The Linux [mapped presentation test](../../docs/benchmarks/mapped-and-search-20261217/README.md)
uses the production pane and worker on a private Wayland output. It
requests compositor feedback for the first snapshot containing each
expected reply. The timing includes the GTK frame clock and avoids
synchronous texture downloads. Physical scanout remains unmeasured.

### Clipboard and keyboard ordering

The shared Shell pane reserves a place for each asynchronous text paste.
Keyboard and IME input wait behind those reads. Each pane permits eight
outstanding pastes and 512 queued steps. A read times out after three seconds.
An empty or rejected paste discards following input, including Return, while
preserving release reports for keys the PTY already received. Losing focus or
detaching the view cancels pending reads and their waiting keys. The terminal
continues to answer protocol queries while the clipboard is busy.

Run the [family input checks](../../tests/terminal-family/README.md#desktop-keyboard-and-live-session-checks)
with `--mode shell --suite paste` and `--mode shell --suite paste-refusal` on
each GTK frontend built with this core. The Block, Unified and Chat views use
the applications' existing PTY adapters.

### Find terminal history

Open **Find in retained history** from the terminal context menu. Enter a
literal query and press Enter. **Older match** or F3 moves toward the start
of the archive. **Newer match** or Shift+F3 retraces previously visited
matches. Overlapping matches stay distinct, even across a soft wrap.
The dialog remembers up to 256 matches within 512 KiB of shared window
text. Use **Find** to start again at the latest output.

Each scan yields to the main loop between windows of up to 64 rows. A
single action can request up to 4,096 rows and scan up to 512 KiB. If the
dialog pauses, choose **Continue search** to resume from that point.
Navigating a visited match does not spend the remaining scan allowance.
An append leaves the original results available. Clearing or evicting part
of the search archive invalidates navigation and clears the old selection.
Editing the query or closing the dialog cancels the search.
The [history measurements](../../docs/benchmarks/history-navigation-20261227/README.md)
cover the engine and the view's scheduling costs.

Run the headless navigation checks with
`cargo test --locked --lib history_search::navigation` in this crate.
Add `--shared-runtime --ordinary-panes --history-search` to the native X11
checks below to exercise both directions with keyboard and clipboard input.

### Native X11 checks

Run the real X11 shell journey from the `jterm_core` checkout. It uses
PyGObject AT-SPI, `xdotool`, `xclip`, `xvfb-run` and a D-Bus session.

```sh
python3 scripts/family-cargo.py --forge-shared-terminal forge build --release --bin forge
dbus-run-session -- xvfb-run -a /usr/bin/python3 crates/jterm_gtk_view/tests/native.py forge ../forge/target/release/forge
python3 scripts/family-cargo.py --anvil-shared-terminal anvil build --release --bin anvil
dbus-run-session -- xvfb-run -a /usr/bin/python3 crates/jterm_gtk_view/tests/native.py anvil ../anvil/target/release/anvil
```

The journey opens two live tabs through the application action, reads their
native accessible text, checks the kernel PTY resize, verifies that clipboard
text waits for an explicit Enter, and verifies hidden output and shell exit.
Scrollback uses the terminal's retained, styled physical rows. Use the scroll
wheel or scrollbar, Shift+Page Up and Shift+Page Down to move by page, or
Shift+Home and Shift+End to reach the oldest page or live screen. Each tab
keeps its reading position when output arrives or its viewport resizes while
the anchored row remains in history.
Typing resumes following the live screen. The journey verifies keyboard and
wheel navigation, resize while reading, and returning to a tab that emitted
output in the background. History reflow and full TUI support remain separate
gates.

The standalone shared terminal paints explicit SGR 58 underline colors in
live cells and retained history. Add `--underline-colors` to each X11 command
to check the rendered pixels with ImageMagick `import`. The fixture sends
RGB and indexed colors through the real shell, compares the underline with
unchanged glyph pixels, and reads back the indexed color from scrollback.

Ctrl+click opens an accepted OSC 8 HTTPS or HTTP link from the live screen
or history through the application's existing opener. The gesture validates
the same rendered text and target at press and release. Add `--osc8-links`
to the X11 commands to locate link text with ImageMagick `import` and verify
both clicks with an isolated local GIO handler.

### Shared local session owner

Linux Forge and Anvil builds with the `shared-terminal` feature use
`jterm_runtime` by default for ordinary tabs and splits configured with
`terminal_mode = "vte"` and a direct local sh or Bash argv. The runtime
owns the PTY, terminal state, bounded input queue, replies, resize and exit.
GTK renders its frames and history and keeps draining output when the tab is
hidden. Configured shells, explicit commands and the local endpoints of
host-bridged shells use the shared runtime.
The native probes verify that the same owner runs with the old override
variables set. Supply `--legacy-binary` to compare with a separate older or
featureless build.

Ordinary local jsh panes configured with `terminal_mode = "vte"` also default
to the shared runtime. The application passes its pane's saved session ID to
jsh as a separate argv value. The Bash startup wrapper keeps the same process
and terminal while it changes its executable to jsh.

Use `--ordinary-panes` for the X11 fixture and `--ordinary-pane` for the
Wayland fixture to check the default. For the standalone tab action, use
`--shared-runtime` to verify ordered PTY replies and interactive input.
The native checks also cover resizing, clipboard, history and hidden output.

Run the jsh fixture with an installed jsh executable. It opens a real split,
closes the window, and verifies the saved jsh session ID, working directory
and exported variable after restarting the application.

```sh
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B crates/jterm_gtk_view/tests/native_jsh.py \
  forge ../forge/target/release/forge --jsh "$(command -v jsh)"
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B crates/jterm_gtk_view/tests/native_jsh.py \
  anvil ../anvil/target/release/anvil --jsh "$(command -v jsh)"
```

### Wayland input method

The shared terminal displays GTK input method preedit at the painted cursor
and exposes the composition through accessibility. Only committed text enters
the PTY. Ordinary and embedded panes negotiate Kitty disambiguation, event
types, alternate keys, full reporting and associated key text. An input
method composition delivers its committed string as UTF-8. Leaving the tab
or scrolling into history cancels composition.

The native fixture needs Sway, `wtype`, `wl-copy`, `wl-paste`, PyGObject
AT-SPI and the input-method-v2 test client from the sibling Frost checkout.
It starts its own compositor with XWayland disabled and records compositor,
application and PTY evidence in the output directory.

```sh
test_tools=$(mktemp -d)
ime_protocol=../frost/scripts/protocols/input-method-unstable-v2.xml
wayland-scanner client-header "$ime_protocol" "$test_tools/input-method-unstable-v2-client-protocol.h"
wayland-scanner private-code "$ime_protocol" "$test_tools/input-method-unstable-v2-protocol.c"
cc -I"$test_tools" ../frost/scripts/native-ime-client.c \
  "$test_tools/input-method-unstable-v2-protocol.c" -lwayland-client -o "$test_tools/native-ime-client"
pointer_protocol=../frost/scripts/protocols/wlr-virtual-pointer-unstable-v1.xml
wayland-scanner client-header "$pointer_protocol" "$test_tools/wlr-virtual-pointer-unstable-v1-client-protocol.h"
wayland-scanner private-code "$pointer_protocol" "$test_tools/wlr-virtual-pointer-unstable-v1-protocol.c"
cc -I"$test_tools" ../frost/scripts/native-pointer.c \
  "$test_tools/wlr-virtual-pointer-unstable-v1-protocol.c" -lwayland-client -o "$test_tools/native-pointer"
dbus-run-session -- /usr/bin/python3 -B crates/jterm_gtk_view/tests/native_wayland.py \
  forge ../forge/target/release/forge --ime-client "$test_tools/native-ime-client" \
  --pointer-client "$test_tools/native-pointer" --output "$test_tools/forge-evidence"
dbus-run-session -- /usr/bin/python3 -B crates/jterm_gtk_view/tests/native_wayland.py \
  anvil ../anvil/target/release/anvil --ime-client "$test_tools/native-ime-client" \
  --pointer-client "$test_tools/native-pointer" --output "$test_tools/anvil-evidence"
```

The fixture checks terminal and preedit text through AT-SPI, nonzero
text-input-v3 cursor geometry, exact committed UTF-8 captured by the live
PTY, and a Wayland clipboard paste with a trailing newline. The pointer
option verifies native double-click selection and external clipboard copy.
Use `--structured-pane block`, `--structured-pane chat`, or
`--structured-pane unified` with `--keyboard-disambiguation` to verify the
default structured pane's keyboard negotiation and PTY key bytes. Use
`--keyboard-events` to check press and release reports alongside composition.

### Retained output

Background cards in both applications have no command terminal. Unified's
retained **Output Snapshot** dialog uses the shared `DocumentView` in
candidate builds. It accepts the same already-bounded output from each app,
exposes GTK's read-only text selection and clipboard, and searches within
that snapshot without opening or attaching to a shell.

Verify the mapped document's UTF-8 selection, clipboard, and find/wrap:

```sh
dbus-run-session -- xvfb-run -a cargo test --offline --locked --release \
  --manifest-path crates/jterm_gtk_view/Cargo.toml \
  document::tests::retained_output_is_read_only_searchable_and_selectable -- --ignored --exact
```

## Completed command rows

Forge and Anvil builds with `shared-terminal` use a shared command view for
completed Block, Chat and Unified card headings. Matching shell markup
provides syntax colors. Other headings preserve their bounded display text,
selection, per-card search and cross-card copying. Control-click on an
allowed HTTP or HTTPS link uses the host opener.

## Completed output rows

Shared production builds display finalized output in a read-only GTK
document. Supported ANSI styles, grapheme clusters and links are retained.
The common replay projects cursor edits using the captured geometry. The
preview is bounded independently of the retained output used for copy and
export. A separate label describes clipped previews and omitted terminal
effects. Filtering and selection use the displayed document.

Run the native GTK card fixture from either application checkout against
its locked core. It also exercises legacy render settings in the explicitly
enabled test oracle.

```sh
core=$(python3 scripts/shared-core-path.py)
bash "$core/crates/jterm_gtk_view/tests/test-native-cards.sh" forge /tmp/forge-card-evidence
```

Use `anvil` as the first argument in an Anvil checkout. The fixtures feed OSC
133 completion data through the PTY readers and check mapped styled lines,
fold-aware search, filtering and mixed clipboard selection.

## Running command output

Native Linux `shared-terminal` builds use the shared runtime and GTK renderer
for new Block, Chat and Unified panes. The local endpoint also owns PTY reads,
writes and cleanup when a Flatpak host bridge launches the configured program.

Find navigates the mapped GTK screen, including the active alternate screen.

The native card fixture above launches a shell through each product's pane
constructor in all three modes. It checks distinct Unicode output rows, Find
navigation, alternate-screen entry and exit, and completed records for
consecutive commands with the same terminal view and PTY.
