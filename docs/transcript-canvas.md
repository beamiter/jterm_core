# Continuous Block and Chat canvas

Block and Chat use a continuous vertical surface inside each tab/pane. The
terminal remains the source of commands, output, cursor, selection and shell
state. The canvas changes how that source is presented and moved.

## Interaction contract

- A precision touchpad movement is a logical-pixel movement, including its
  fractional part. It must not wait until enough input has accumulated for a
  whole terminal row. Do not add another inertia multiplier to operating-system
  pixel events. GTK may use its controller's own gesture-end velocity when it
  owns the scrolling gesture.
- Discrete wheel steps and explicit return-to-latest actions have a short,
  continuous trajectory. New wheel input extends the existing destination;
  reversing the wheel responds from the pixels currently on screen.
- Streaming output retargets the live edge without resetting a scroll animation
  on every chunk. Reading history disables follow. New output below a reader
  does not move their position, and stopping input never rounds back to a row.
- A short history begins at the top of the canvas and grows downward from a
  stable origin. Chat's unused space is between the history and fixed composer;
  adding a second short command does not push the first command upwards.
- Content inserted, removed or remeasured above a reading anchor preserves that
  anchor's screen position. Existing stable command/raw-row identities remain
  the authority; an index in a temporary visible list is not a durable anchor.
- Text, card backgrounds, search/selection highlights, clipping and pointer
  mapping use the same presented offset. A terminal-row projection paints an
  extra edge row while fractional movement reveals it, avoiding a blank strip.
- Chat's prompt composer stays docked. Scrolling the transcript does not move
  the editable prompt or change its existing PTY/IME route. Interactive and
  alternate-screen applications retain their existing terminal ownership.
- Each pane owns its motion. Switching tabs, closing panes or changing surface
  ownership must retire stale callbacks and must not transfer momentum to the
  next session. Hidden and settled canvases do not request animation frames.
- Respect the desktop reduced-motion preference: continuous precision movement
  still works, while programmatic easing completes immediately.

The surface feels continuous across a long history; it does not allocate an
unbounded bitmap or remove the existing bounded scrollback policy. Retained
GTK cards and bounded GPU projections remain responsible for visible content.

## Shared motion

`jterm_core::transcript_canvas::CanvasMotion` stores a presented position, a
destination, a velocity and valid bounds, all in logical pixels. It has no GUI
dependency, allocation, timer, terminal text or input buffer.

The host calls `advance(elapsed_seconds)` from its native frame callback and
uses the returned position for both painting and hit testing. A critically
damped spring is solved analytically for each elapsed interval. A 60 Hz and a
144 Hz display therefore follow the same trajectory at the same time, rather
than applying an arbitrary decay once per frame. A scheduling gap over 250 ms
settles the old destination instead of replaying a hidden tab's motion.

| Situation | Motion operation | Host responsibility |
| --- | --- | --- |
| Discrete wheel | `scroll_by(pixel_delta)` | Convert line/notch units once; disable follow when reading |
| Precision touchpad or scrollbar | `jump_to(position + pixel_delta)` | Deliver exact pixels; do not double-apply native momentum |
| New live output | `set_target(live_edge)` | Retarget only while following; publish changed layout |
| Reading interruption | `cancel()` or direct input | Keep the current anchor; do not infer follow from animation lag |
| Content above the anchor changes | `rebase(lower, upper, delta)` | Translate the stable reading anchor before clamping to the new bounds |
| Resize or bounded-history trimming | `set_bounds(lower, upper)` | Preserve the existing semantic anchor before clamping |
| Desktop reduced motion | `set_reduced_motion(true)` | Observe the toolkit's preference |
| Native frame | `advance(dt)` | Request another frame only if `is_animating()` |

`set_target` retains position and velocity during ongoing output, and an
unchanged target never extends the animation. `jump_to` and `cancel` retain
fractional pixels. A reversed discrete wheel discards movement that was queued
in the opposite direction but has not been presented. Collapsing content and
rewritten progress lines cannot make a fast spring overshoot its new target.

When trimming a prefix, retain the pre-mutation reading coordinates and call
`rebase` with the new bounds and removed-height delta. Calling `set_bounds`
before `shift` can clamp a reader near the old bottom and then subtract the
removed height again. A native adjustment may already have clamped itself by
the time widgets are removed, so adapters must capture the motion before that
mutation. `shift` remains suitable when the bounds are unchanged.

Viewport resize and font zoom retain a reading anchor's fractional row
position, not only its integer projection. A reader less than one row above
the live edge still owns history; a zero integer offset must not silently
restore live following. Reflow retires obsolete wheel destinations rather
than applying old geometry's queued movement to the new layout.

## Native adapters

Anvil and Forge own a retained GTK history tree and a `GtkAdjustment`. Their
adapter uses GTK's frame clock, distinguishes surface pixels from wheel units,
and treats externally moved adjustments as direct user control. Existing card
virtualization keeps the full history's layout height while mounting content
near the viewport.

Ember and Frost keep their existing terminal-backed row/provenance projection.
Each session adds a continuous pixel coordinate. Only crossing a whole-row
boundary changes the projected row window; the remainder is a shared render
and input translation. The extra visible edge row is overscan, not additional
terminal history. Live following and history anchor corrections use the same
session-owned motion state.

This change does not turn every terminal row into an independent rich-text
widget. It establishes continuous canvas geometry without replacing terminal
semantics or introducing a separate command editor.

## Verification

Core behavior is exercised with `cargo test --lib transcript_canvas`:

- exact fractional precision input and final positions;
- identical trajectories at 30/60/90/120/144/240 Hz;
- immediate wheel reversal and no accumulated overscroll at document edges;
- continuous retargeting during output and eventual idle after unchanged output;
- reading-position stability, interruption and anchor rebasing;
- independent panes, reduced motion and suspended-frame recovery;
- bounded geometry, collapsing content and non-finite input rejection.

Each frontend must additionally check its native frame scheduling, fractional
paint/input alignment, output-follow interruption, tab isolation and Chat
composer docking. A software-rendered/Xvfb check establishes only that runtime
and display path. Physical touchpad, monitor refresh rate and hardware GPU
feel require an actual desktop acceptance run; controller tests alone are not
a frame-time benchmark.

`scripts/native-transcript-canvas-smoke.py` additionally opens a built frontend
in a private Xvfb display with a synthetic Bash/OSC profile, creates 18 real
command/output pairs and injects an X11 wheel event over transcript text. It
paces real keyboard input and waits for the shell's command sequence to finish,
so a slow software renderer cannot silently turn the fixture into partial
commands. Wheel press/release is dispatched without a post-event delay, keeping
the initial animation frames inside the sampling window. It
first checks that the first output keeps the same screen Y when the second
short command is added, with separate screenshots of both states. It then
samples actual displayed marker pixels through the motion, checks for at least
four different intermediate positions and a stable final position, and retains
screenshots, a short GIF, binary SHA-256 and the sample timing in its output
directory. It needs Python with Pillow/NumPy, Xvfb and xdotool:

```sh
python3 scripts/native-transcript-canvas-smoke.py anvil chat \
  --binary ../anvil/target/debug/anvil --output /tmp/anvil-chat-canvas
```

Run separately for each frontend and `block`/`chat`. The output directory must
be new. This pixel test does not certify hardware latency, physical touchpad
momentum or all selection/IME interactions; the native adapter tests cover
their own coordinate and event contracts.

## Active Codex and Claude sessions

The inline CLI retains native PTY input, cursor addressing and screen redraws.
Its main-screen history uses the same pixel-motion contract while it is still
running. PageUp/PageDown belong exclusively to the reading viewport, retain
context between pages, and never also reach the child keyboard protocol.
Alternate-screen applications retain their own plain page keys. Reading above
the live edge holds a stable raw-row anchor during new output; returning the
scrollbar to the bottom restores following. Dragging uses fractional positions
and immediately replaces any pending wheel or page destination.

This requires a CLI that emits its transcript to the primary screen. Codex
uses its own screen configuration by default, so it can open its interactive
sidebar and display inline image previews. In Anvil, Ember, Forge and Frost,
`JTERM_AGENT_SCROLLBACK=1` opts in to adding `--no-alt-screen` on launch.
You can also pass `codex --no-alt-screen` directly for a single session.
Claude defaults to its classic renderer for ordinary terminal launches.
The workspace host's API-to-CLI continuation can use its own trusted launcher.

`scripts/native-codex-sidebar-smoke.py` checks regular `codex` launches with
the frontend's PTY identity and a loopback Responses fixture. It verifies
that a sidebar image appears, follows a window resize, and disappears when
closed. With `--switch-image`, it opens two images of different heights,
switches tabs with the arrow keys, resizes the active image, and closes each
tab with Escape. Each capture checks that only the active image contributes
pixels. With `--switch-terminal`, it opens two independent Codex sessions in
native terminal tabs, switches with Ctrl+Page Up and Ctrl+Page Down, and
checks that only the selected terminal's image is visible. It resizes the
window while one terminal is active and checks that each image follows its
own updated placement when its terminal is selected. Escape closes the
selected sidebar while the other tab retains its image.
With `--split-terminal`, it opens two Codex sessions in a side-by-side native
split. It checks both palettes in the same frame before and after a window
resize, then clicks each image and checks that only that pane's PTY receives
Escape. Run this mode on an output of at least 2560 by 1200 pixels.
`--split-stacked` exercises the same checks with one native pane above the
other. Run it on an output of at least 1800 by 1900 pixels.
Each mode verifies that exiting Codex restores the original primary screen
and returns keyboard input to the originating PTY. The fixture was verified
with Codex CLI 0.172.0. It uses Python with Pillow and util-linux `script`.
The X11 backend uses Xvfb, `dbus-run-session`, `xdotool`, and ImageMagick
`import`.

```sh
xvfb-run -a -s '-screen 0 1600x1000x24' dbus-run-session -- \
  scripts/native-codex-sidebar-smoke.py --switch-image --output /tmp/sidebar-evidence \
  aether=../aether/target/release/tauri-terminal-lab \
  anvil=../anvil/target/release/anvil ember=../ember/target/release/ember \
  forge=../forge/target/release/forge frost=../frost/target/release/frost
```

For native Wayland, run the same probe inside a private Sway session with one
headless scale-1 output with `DISPLAY` unset. Set `xwayland disable` and
`for_window [all] floating enable` in the private compositor configuration so
test windows map with a single floating size. The probe requires `swaymsg`,
`grim`, and `wtype`. Build the virtual pointer client with
`crates/jterm_gtk_view/tests/build-wayland-fixtures.sh` using the wlroots
protocol XML directory.

```sh
scripts/native-codex-sidebar-smoke.py --backend wayland \
  --pointer-client /tmp/wayland-fixtures/native-pointer \
  --split-stacked --output /tmp/wayland-sidebar-evidence \
  frost=../frost/target/release/frost
```

`scripts/native-cli-reading-smoke.py` tests that running-session path on a
private Xvfb display. A synthetic raw-TTY executable named `codex` or `claude`
renders numbered color bars and records received input; no provider account or
network request is involved. The diagnostic decodes actual displayed rows in
every captured frame, checks ordered adjacent content, overlapping pages,
intermediate wheel positions, an unmoved reading anchor during appended output,
scrollbar dragging in both directions, and absence of page-key PTY leakage.
It retains PNGs, motion GIFs, timestamped row positions and a binary digest.
The fixed 1100-by-760 fixture workspace has an empty sidebar; Ember's first
terminal is selected using that fixture's visible sidebar label.

```sh
python3 scripts/native-cli-reading-smoke.py frost chat --provider claude \
  --binary ../frost/target/debug/frost --output /tmp/frost-claude-reading
```

Run separately for each frontend and both `block` and `chat`; the output
directory must be new. Dependencies are Python with Pillow/NumPy, Xvfb and
xdotool. Add `--direct` to check a CLI launched without an OSC-integrated shell,
as used by direct task and resume launchers. The probe establishes the
software-rendered native event path, not physical touchpad latency or arbitrary
provider-version compatibility.

Use `--session-scope` when validating a frontend's active-CLI document boundary.
The shell path first emits an independent command with numbered pre-session
rows, then the CLI emits its own row sequence, synchronized transient UI
repaints, a temporary alternate-screen overlay (including its clear-history
request) and mouse-reporting requests.
The diagnostic additionally requires
the scrollbar's upper bound to reveal CLI row zero, excludes the earlier shell
rows, checks that page/wheel input remains at that same boundary, and rejects
mouse-wheel reports sent to a second child-side pager. This opt-in semantic
check is separate from whether a scrollbar follows the pointer accurately.

Anvil and Forge also exercise their conventional VTE attachment view with the
display-backed `conventional_vte_pages_locally_preserves_streaming_reader_and_yields_to_alt_screen`
test. It uses the production opt-in adapter with a real VTE and scrollbar,
including output before the first motion frame, anchor retention, direct
adjustment interruption and actual alternate-screen transitions.
