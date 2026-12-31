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

The shared GTK pane used by Anvil and Forge has a second path for the running
terminal. Its wheel controller keeps a fractional row relative to the requested
source anchor. A discrete notch targets three rows. Surface events and thumb
drags interrupt the animation directly. The native frame clock advances the
same spring as the outer transcript, now shared through the runtime and
re-exported at the existing Core API. Crossing a whole row requests a new
projection. Between crossings, GTK translates a clipped child containing the
text view, selection, highlights and images. The parent still sizes the PTY.

The canvas capture includes a lower edge row on historical frames, which can
come from the archive or the live grid. At the 128-row grid limit this is a
129-row display-only page. The terminal and ordinary history page limits stay
at 128. Reference hits outside the 128-bit certainty mask are refused. A
separate window identity keeps cached normal and overscanned pages distinct.

Aether's inline Codex reader uses a frozen live frame plus retained history.
Precise wheel deltas move the canvas and selection together. Discrete wheel
steps use the browser frame clock. A page key or pointer press interrupts the
animation, and hiding the document cancels pending movement. Reduced motion
selects the direct path.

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

### Linux desktop regression suite

Run the same cases against any subset of the five built executables.
The runner gives each case a private display, profile, PTY and clipboard.
Use Python 3.10 or later with Pillow, fonts that cover CJK and a working
software renderer such as Mesa lavapipe. The default X11 backend uses Xvfb,
xauth, dbus-run-session, xdotool, xclip, ImageMagick import, xset, libXi and
libXtst.

```sh
python3 scripts/native-desktop-smoke.py --output /path/to/new-evidence \
  --codex /path/to/codex --jvide-root ../JVide \
  forge=/path/to/forge anvil=/path/to/anvil ember=/path/to/ember \
  frost=/path/to/frost aether=/path/to/tauri-terminal-lab
```

The default Quick Select check covers all 36 clipboard cases and sends
one PTY byte before the first dialog and after each dismissal. Add
`--extended-quick-select` to check six completed-history cases and six
held shortcuts. The history check requires `jsh` on PATH for Aether.
The hold check first verifies ordinary key repeat, then releases modifiers
early and checks the exact bytes delivered after a fresh press.
Add `--job-control` to verify two interrupts and resumed input in both
Block and Chat. Aether runs the foreground fixture through `jsh`.
Use `--ember-renderer glow` to run Ember’s native probes with OpenGL.

For native Wayland, run as a regular user with Sway, grim, wtype,
wl-clipboard, dbus-daemon and xkb-data. Build the input clients once with
a C compiler, pkg-config, wayland-scanner, Wayland and xkbcommon development
headers and the wlroots protocol XML files. Keep the clients together.

```sh
bash crates/jterm_gtk_view/tests/build-wayland-fixtures.sh \
  /path/to/wlroots-0.17.1/protocol /path/to/clients
python3 scripts/native-desktop-smoke.py --backend wayland \
  --pointer-client /path/to/clients/native-pointer --output /path/to/new-wayland-evidence \
  --codex /path/to/codex --jvide-root ../JVide --terminal-ime \
  forge=/path/to/forge anvil=/path/to/anvil ember=/path/to/ember \
  frost=/path/to/frost aether=/path/to/tauri-terminal-lab
```

Each Wayland case starts headless Sway with Xwayland disabled. The keyboard,
Quick Select and sidebar drivers record the output in `wayland-session.json`
and the frontend's native surface in `NAME/wayland-surface.json`. The runner
checks the shell type, process and window against the case report. JVide
starts its own compositor and records its checks in `result.json`.

- The default checks compare keystrokes with raw PTY bytes and exercise
  Quick Select with the system clipboard. The latter checks filtering, exact
  copies of paths with spaces, mixed URL and path results, invalid links,
  focus after dismissal and the frozen snapshot across a PTY redraw. The
  driver waits for a new color marker behind the dialog before testing
  stale-copy protection and a second redraw before F5. Only the new
  filtered value can be copied after refresh. Line filters exercise
  compiler diagnostics, grep results with attached text, overlapping URL
  anchors, JSON copy and an incomplete exclusion that must survive F5 and
  leave the clipboard untouched. The address filter must also extract an
  IPv4 address and port immediately following a grep location.
  On the alternate screen the grid source must preserve slot numbers.
  History and invalid source filters must yield no copies. Wayland
  verifies 1,092 fixed bytes and separately checks key repeat and release.
- Add `--codex` for the file sidebar. Use a CLI with the file path toggle,
  Vim 9.1+ and the local Responses fixture from the Frost checkout. Override
  its location with `--responses-fixture`. The merge case verifies that
  `0` preserves the original excerpts and `9` frees a slot without copying.
  The cold edit case checks that plain `e` opens the selected file and the
  next message reaches the original CLI session.
  Add `--require-visible-followup` for an additional strict OCR witness.
  Install Tesseract with English language data. The disposable fixture sends
  a unique marker only in the second response; it must be absent in the native
  window before submission and read exactly in a screenshot after the HTTP
  response completes. The runner retains both images and the distinct
  `followup_visible` receipt. An OCR miss fails this opt-in check rather than
  certifying a visible response from transport evidence alone. The default
  transport-only check does not claim that the reply was drawn.
- Add `--jvide-root` for the ordinary shell test from a JVide checkout.
  On X11 the Vim launcher uses `xmodmap` inside the private Xvfb session to keep the
  two Chinese characters mapped until the frontend processes their key events.
  Wayland also checks pointer positioning and dragging across blank rows.
  Use `--terminal-ime` on Wayland to exercise a native test input method,
  candidate placement, visible preedit, a single Chinese commit and undo.
  Both backends verify title and focus support, the pane background, editing and
  saving Chinese text, reopening at the requested line and column, and
  returning to the same shell.

The output directory must be new. Read `summary.json` for case status and
binary hashes. Each frontend directory contains logs, screenshots and the
individual test reports. A failed case leaves its evidence intact and the
remaining cases still run. The runner exits nonzero if any check fails.
For a focused rerun, use `scripts/native-quick-select-smoke.py` or
`scripts/native-codex-sidebar-smoke.py --merge-excerpts` with a fresh
`--output` directory and one `NAME=PATH` pair.

Run `scripts/native-quick-select-smoke.py --history` separately to check
completed commands in Block mode. The driver installs a Bash profile only in
the disposable home. Aether uses `jsh` from `PATH`. A fixture prints a Unicode
source location and a line with a concealed segment. After a second command
scrolls both off the screen, the driver checks the exact history copy, an
empty screen-only result, and that neither the concealed text nor fragments
of its line can be copied. A final shell command verifies that focus returned.
This exercise uses the same private display options as the grid test.

Run `scripts/native-quick-select-hold-smoke.py` with the same frontend
arguments to check keyboard repeat when Quick Select closes. On X11,
install `xset` as well. On Wayland, build `native-keyboard` beside
`native-pointer` so the compositor sees one stable physical key throughout
each gesture. The test verifies that bare keys repeat, then holds each
shortcut while releasing its modifiers first. It checks the exact clipboard
contents, zero PTY input during dismissal and a fresh press of the same key
after release. Use `--case slot` for Alt+1, `--case names` for Alt+N or
`--case paths` for Ctrl+Shift+Enter. The default also covers Enter,
Shift+Enter and Ctrl+Enter. The private seat records only synthetic keys.

## Active Codex and Claude sessions

### Inspect a completed Codex turn

In Aether, Anvil, Ember, Forge and Frost, the fullscreen Codex CLI owns
history paging and the expanding rows. To use this view with Codex CLI
0.179.0, merge these keys into the existing `[tui]` section of
`~/.codex/config.toml` and start a new CLI process.

```toml
[tui]
alternate_screen = "auto"
fullscreen_transcript = true
collapse_turn_details = true
```

After `codex resume`, scroll up to the prompt or press PageUp. Click
**▸ Worked for …** above the final reply to reveal progress messages and
tool groups. Expand a group, then a command, to inspect its saved output.
Click the duration again to fold the turn. Some subagent status lines
remain visible when folded.

Use F4 and the arrow keys to select an activity, Enter to toggle it and
Esc to leave inspection. F3 searches the full transcript. A project can
set `alternate_screen = "always"` to force fullscreen. The inline options
below switch to terminal scrollback for that launch.

### Inline scrollback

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
sidebar and display inline image previews. For a single inline session, run
`codex --no-alt-screen`. To request inline mode on launch, start Aether,
Anvil, Ember, Forge or Frost with `JTERM_AGENT_SCROLLBACK=1`. Leave it unset
or set it to `0` to retain Codex's screen preference.

In Aether the opt-in applies to `codex` found on a local interactive shell's
`PATH` and to explicit local launches such as
`JTERM_AGENT_SCROLLBACK=1 aether -e codex resume --last`. Safe mode, SSH,
managed Workspace sessions and the Codex IDE app-server keep their existing
launch settings. Anvil, Ember, Forge and Frost default to Claude's classic
renderer for ordinary terminal launches. The workspace host's API-to-CLI
continuation can use its own trusted launcher.

For Command Center and file sidebar alignment, run the divider test from
the root of this repository with the five built frontends. Use a new
output directory for each run. Add `--file-only` for a single divider.

```sh
python3 scripts/native-codex-divider-smoke.py --output /tmp/codex-dividers \
  anvil="$HOME/.local/bin/anvil" forge="$HOME/.local/bin/forge" \
  ember="$HOME/.local/bin/ember" frost="$HOME/.local/bin/frost" \
  aether="$HOME/.local/bin/aether"
```

The Xvfb test launches a local fixture named `codex`. It positions each
divider at a fixed terminal column next to ASCII, Chinese, bold text and
emoji. It measures all 20 rows, leaves the alternate screen, then reopens
it with different row contents and measures again. A hidden prompt, a
missing row or a horizontal spread above one pixel fails the check.
The screenshots and `results.json` record measurements for each binary.

Run `scripts/native-codex-wheel-smoke.py --sidebar --cjk` with the same
arguments for the real CLI. Add `--command-center` to open all three panes
and check that the session list stays fixed during file and conversation
scrolling. Use `--rapid` for five notches spaced 32 ms apart and a reversal
at 48 ms intervals. Use `--interrupt` without Command Center to verify that
typing a draft stops motion without submitting it.

The wheel test records first movement and settling times separately. Keep
the display size and `--render-threads` setting equal when comparing runs.
Xvfb uses software rendering with two Mesa workers by default. The test
requires four distinct positions per gesture unless `--allow-step` is set
to record a baseline. The baseline still checks direction, travel distance,
round trips and fixed panes.

`scripts/native-codex-sidebar-smoke.py` checks regular `codex` launches with
the frontend's PTY identity and a loopback Responses fixture. Use
`--inline-image` to test a Markdown image embedded directly in a Codex reply.
A single left click must send a private PNG to the desktop opener with
the same pixels as the Codex upload. Clicking beside the image must leave
the viewer closed. On X11 the fixture also checks that a drag ending at
its starting point does not launch the viewer.

Use `--sandbox-links` to test single-click desktop opens for Codex artifacts
on Linux. The test needs a writable `/mnt/data`. It creates a temporary
directory there, launches the real CLI with a loopback reply and clicks
visible paths after Chinese link labels. A private `xdg-open` records the
exact JPG, Markdown, CSV and ZIP paths, including a percent-encoded space.
Clicks on adjacent text, a drag that returns to its starting point and
a missing file must produce no extra opens.

Use `--sandbox-hover` for the same test with pointer checks. It requires
python-xlib and XFIXES. The test compares actual cursor pixels and hotspots
before, over and after each link, verifies that moving along the path keeps
the same pointer, and checks that hover alone never launches the viewer.

```sh
python3 scripts/native-codex-sidebar-smoke.py --sandbox-hover \
  --output /tmp/codex-artifacts \
  anvil="$HOME/.local/bin/anvil" forge="$HOME/.local/bin/forge" \
  ember="$HOME/.local/bin/ember" frost="$HOME/.local/bin/frost" \
  aether="$HOME/.local/bin/aether"
```

Use `--enter-files` with Vim 9 and `xclip` to check **Open in sidebar** in
local fullscreen Codex CLI 0.180.0. On a private Xvfb desktop the test opens
the chooser with `Ctrl+X` then `t`, moves past New side chat and presses
Enter on a Rust file with Chinese characters and a space in its name.
The preview must stay open without launching Vim or a desktop viewer.
The test presses `e` in the preview, checks the Vim project and path, saves
an edit and verifies the return to the same conversation and preview. It
then presses `e` directly on an uppercase TSX file in the chooser with the
previous tab present. The clipboard must stay unchanged.

Enter belongs to Codex. When the user presses `e` on a selected text file,
the terminal asks Codex to open the preview and waits through any
`Opening…` frame. Only a focused file reader on the same local foreground
job can start the path lookup. The terminal checks the path against the
selection before launching Vim. It skips media and incomplete paths.

Use the separate `--cold-edit-files` case with a fresh private X11 display
and the same pinned CLI. Before any preview tab exists, open the Files chooser
and press plain `e` directly on the Rust file; it must open exactly that file
in project Vim. Quit without changes, verify the original conversation and
preview, then focus the composer and press ordinary `e`, type the rest of a
fixed synthetic prompt, and press Enter. The loopback fixture must accept
exactly that second turn, and the PID, process start time, executable and
PTY device must still match the original CLI. No extra editor/viewer, source
change, or clipboard change is allowed. This opt-in fixture does not alter
the existing one-turn checks or enter any real user conversation. Run
`python3 scripts/test-native-codex-sidebar-cold-edit.py` for its protocol and
process witness controls; they are **not** a native GUI result.

Use `--open-files` with Vim 9 and `xclip`. The test starts a private Xvfb
desktop with a disposable Vim profile, runs Codex in the foreground and
records the arguments to a private `xdg-open`. A single click previews a
Rust source file with spaces and Chinese characters in its path. Lowercase
`y` copies the Markdown reference including `#L42-L45` and `o` opens the
original file in the terminal's Vim workbench. After Vim's first resize the
test checks the cursor, highlighted range, filename and project directory.
It then appends a comment to line 42 and verifies that inserting clears the
highlight, saving edits the intended line and quitting returns to the
original Codex session. Both `o` and a double-click on the active TSX
tab must send the original file to the desktop
viewer exactly once per action. The test checks that `f` opens the parent
directory, `e` recognizes uppercase TSX in Vim, and typing the shortcuts in
search or the conversation composer leaves the file and clipboard alone.

The frontends capture the source position before requesting the path. A
double-click on a dim line number takes precedence over a highlighted line
or the first visible line after scrolling. When Codex hides the gutter, the
viewer can resolve consecutive lines in a local UTF-8 file up to 1 MiB.
With neither numbers nor a highlight, `x`, `r` and `a` require a unique
match at the beginning of the file with at least two nonblank screen
rows. A clipped last line leaves the clipboard and collection unchanged.
Ambiguous text leaves Vim's own initial position intact. When a line is
known, the editor receives a numeric `+line` and centers the source on
`VimEnter` before any requested plugin splits the window. A temporary
window match marks the visible range until `InsertEnter` or `BufLeave`.
Only the selected command is run, if present in the user's configuration.
The keys `v`, `t`, `s`, `b` and `d` invoke VimrcActions, SimpleTree,
SimpleFinderFiles, SimpleGitBlame and SimpleGitDiff respectively. The
filename remains a literal argument after `--` and ordinary Vim shell
launches keep their original arguments.

Use `--collection` to check the focused sidebar with two files and a
private clipboard. The test collects the highlighted Rust and TSX ranges,
checks full Markdown (`w`), links (`l`), merged Markdown (`0`) and an
individual excerpt (`1`), then edits the inactive Rust file. A stale
first excerpt blocks all three whole-collection formats, `1` and the
local merge (`9`). The test checks that `2` still copies the second excerpt
and that restoring the file makes both original slots usable again without
another Add. Empty slots preserve the clipboard. It drops invalid excerpts with
`g` and checks the remaining TSX link and quote, removal of the last item,
clearing, and typing in search and the composer. Screenshots record the
count and first invalid position reported by `i`. The local checks never
send a path toggle, paste text or submit a prompt.

To test type-ahead, use the same executables and fixture with
`scripts/native-codex-burst-smoke.py --intervals 0,5,30 --rounds 3`,
omitting `--collection`. It needs libXtst and a new output directory.
The X11 driver sends individual key presses and releases. After each
sequence it checks both the clipboard and the retained collection with
a separate copy command. For example, `azl` should leave the clipboard
unchanged and a later `w` should still find an empty collection.
`a0` should immediately include the new selection. A requested delay of
zero means no intentional gap. The log records the observed send spacing.
Clipboard timing includes the cost of reading back through xclip.

Use `--guards-only` to check the queue, a stale file next to a live file,
and input isolation. The driver starts with a Rust excerpt, adds a TSX
excerpt and sends 60 checks followed by `9u1` with no deliberate gaps.
The final copy and a separate `w` must each contain only the Rust excerpt.
This 64-key guard stays outside the latency samples. The driver also
compares typed `0123456789` with a paste in search and the composer,
checking that a missing or substituted final digit fails the comparison.
Use `--short-only` for just the ten short sequences at each selected gap.
Use `--repeat-add` to also exercise three 64-key runs of repeated Adds,
including Clear followed by a fresh Add and Clear followed by an empty
copy. Use `--repeat-add-only` to isolate these three cases.

To check delivery independently of the CLI, run
`python3 scripts/native-pty-burst-smoke.py --output /tmp/pty-check anvil=/path/to/anvil`
with a fresh output directory. This fixture uses a raw PTY and an isolated
X11 desktop. It compares the actual bytes with the expected stream for
rapid text, cursor movement, Backspace, repeated taps and a held key.
The byte check can catch a missing Return even if a later screen redraw
would hide the error.

To reproduce a background launch, run the driver separately with
`--job-control --mode block --rounds 3`. Its private launcher ignores and
blocks SIGINT and SIGQUIT before starting the terminal. The PTY fixture
checks its foreground process group, signal state and canonical line
discipline. Each round types a numbered line, presses Ctrl+C, and sends
another line to the same process. The output directory includes the
launcher and child states and each round’s input and interrupt receipts.
Use `--mode chat` or `--mode vte` to check the other views. Aether needs
`jsh` on PATH for its integrated views.

For an interactive output test, use the same driver with `--stream-lines`.
This mode clicks the primary screen and sends keys while an independent
writer produces colored rows. A separate reader timestamps PTY input even
when the writer is blocked. Run the fixed bursts separately. Aether needs
`jsh` on PATH for Block, Chat and Unified. The driver checks the selected
mode in the ready and completed frames using the default theme at 1×.

```bash
python3 scripts/native-pty-burst-smoke.py --output /tmp/pty-stream \
  --stream-lines 65536 --timeout 90 --ember-renderer glow \
  "anvil=$ANVIL_BIN" "forge=$FORGE_BIN" "ember=$EMBER_BIN" \
  "frost=$FROST_BIN" "aether=$AETHER_BIN"
```

Add `--backend wayland --pointer-client /path/to/native-pointer` for the
private Wayland seat. Each round requires the final orange marker on
screen and an exact byte match, including a final key after the last row.
The per-frontend `trials.jsonl` reports `write_ms`, `total_visible_ms`,
`flush_to_visible_ms` and individual `key_ms` samples. The last verification
key is excluded from latency samples. Check `keys_during_write` and
`arrivals_during_write` for actual overlap. A short run can finish writing
before the first key is sent or received. Increase the line count in that
case. Compare the total time as well as the delay after writing.
A bounded output queue can shift waiting from the
display to the writer. Timings include scheduling and screenshot overhead.

With `--async-capture`, a worker takes each screenshot and checks its
pixels while the driver keeps sending keys. Every entry in `frame_samples`
records screenshot completion (`capture_ns`), pixel check completion
(`checked_ns`) and receipt of the result by the driver (`observed_ns`).
The trial repeats these timestamps for the first matching image as
`first_match_capture_ns`, `first_match_checked_ns` and
`first_match_observed_ns`. They are null if no image matched. By default,
`capture_ns` includes the time spent saving the screenshot. These timestamps
measure the probe's work and cannot establish when a display presented the frame.

On private X11, add `--memory-capture` to `--stream-lines` and
`--async-capture` to defer PNG encoding. This requires Pillow with XCB.
The worker reads the private display, crops to the application window's
fixed bounds and records `capture_ns` before checking the same orange bar.
It keeps only the latest sample. After the final key and PTY drain, the
driver saves those exact pixels as `stream-N.png`, including late or failed
samples when available. The ready check still uses the regular screenshot
command. Check both `memory_capture` and `async_capture` in each trial and
`summary.json` when comparing timings.

The deadline and `visible_ns` use screenshot completion in synchronous mode
and driver receipt in asynchronous mode. Compare runs using the same mode.
A late match remains in the trace with `visible_ns` set to null.
`post_capture_keys` counts data keys dispatched after the first matching
screenshot completed, excluding the final verification key. It is null
when there was no match.

`capture_key_ms` in each trial and in `summary.json` reports the count,
nearest-rank p50, p95, p99 and maximum dispatch-to-PTY latency for keys
sent from the start of writing through `first_match_capture_ns`, inclusive.
The summary pools keys from successful rounds. Later PTY reads still count.
The final verification key, invalid receipts and rounds missing the frame
deadline contribute no samples. Compare with `all_key_ms` to see how
additional keys sent during pixel checking and scheduling affect the result.

`post_write_key_ms` uses the same successful samples and includes only
dispatches strictly after `write_finished_ns`. A key sent exactly when the
writer finishes belongs to `write_key_ms`, even if the PTY reads it later.
This separates typing during the write from typing while the terminal and
the observer catch up. The latter window can include parsing, painting,
readback and scheduling time. An empty interval has a count of zero and
null latencies. Check the counts before comparing percentiles.

To check input while the cost of parsing each row changes, use
`--stream-lines 1024,65536,4096 --workload mixed --cadence-ms 25`.
This runs three sizes in one window. A single size with `--rounds N`
repeats that size. If both a list and a round count are supplied, they
must agree. The default `rgb` workload uses true color. The `plain`
and `wide` controls produce the same number of bytes per row using
English and Chinese respectively. The Unicode rows include a keycap,
an emoji sequence and a decomposed accent. Each `mixed` round alternates
these two controls in four nearly equal segments starting with English.
`phase_started_ns` marks when the writer began each nonempty segment.

`--cadence-ms` requests a key interval in milliseconds. By default the
driver waits 150 ms between probes. Check the actual dispatch timestamps
in `sent_ns`, especially when the desktop is busy. The `write_key_ms`
object in each trial and in `summary.json` reports the sample count,
nearest-rank p50, p95, p99 and maximum. It measures from native dispatch
to the raw PTY read for keys sent during writing, including keys received
after writing stopped. The summary pools individual samples. The final
probe and rounds with invalid input receipts contribute no samples.
An empty sample set has null latencies. Compare the sample count and
byte checks alongside the percentiles before interpreting the tail.

For a simultaneous five-terminal check, supply all five executables to
the following driver on a Linux desktop with the same X11 test dependencies.

```bash
out=$(mktemp -d)
python3 scripts/native-pty-parallel-smoke.py --output "$out/parallel" \
  "anvil=$ANVIL_BIN" "forge=$FORGE_BIN" "ember=$EMBER_BIN" \
  "frost=$FROST_BIN" "aether=$AETHER_BIN"
```

Use a fresh directory, and select five unused X display numbers with
`--display-start` (default 203). Each independent display must pass the
visible marker and the one-byte input calibration before the first case.
The driver synchronizes each case on a shared monotonic clock and reports
the actual spread of the first key times. It verifies the raw bytes,
including any trailing input, before exporting the data. This exercise
measures concurrent PTY delivery. Run the latency benchmark separately.

To run either parallel test on native Wayland, build the private seat
clients as above and add `--backend wayland --pointer-client /path/to/native-pointer`.
Keep `native-keyboard` next to `native-pointer`. Each worker starts a separate
headless Sway compositor and session bus with Xwayland disabled. The collector
checks each socket against the session record and the xdg-shell surface against
the running frontend. Four fixed input cases require exact key counts and PTY
bytes. For the hold case, each seat sends one press, waits at least 650 ms,
then releases it. Client repeats can vary. A separate `z` after release must
arrive on its own and is included in the independent byte log. The hold
intervals must overlap by at least 100 ms across all five seats.

For simultaneous colored output and keyboard input, add
`--stream-lines 131072 --rounds 3 --require-live-input` to that command.
Put `jsh` on PATH for Aether. The driver keeps the same five terminals
open, clears the previous frame before each barrier and requires a fresh
final marker and an exact byte transcript, including a post-paint probe.
`pty-parallel-timing.json` reports the intersection of the five writer
intervals. Each frontend must dispatch a key during that interval.
`--require-live-input` also requires the same key to arrive at its PTY
inside that interval. Compare `deliveries_during_overlap` with the separate
dispatch and arrival counts. The post-paint probe never counts towards
this check. If a short stream yields no overlap, increase the line count.

For a changing load, use `--stream-lines 65536,131072,65536 --workload mixed
--cadence-ms 25 --require-live-input`. The three rounds run in the same
five PTYs. All participants must use the requested sizes, content and key
interval. The driver checks the per-round writer records, including the
start times of all nonempty phases, against the keyboard trials.

`shared_write_key_ms` in `pty-parallel-timing.json` measures keys dispatched
while all five writers were active. The distribution includes late arrivals
so slow deliveries remain visible. In `pty-parallel.json` the same field
pools the observed keys across rounds and reports their count, median,
95th percentile, 99th percentile and maximum. Missing samples yield null
latencies. Use the separate byte and timing verdicts to interpret a run.

For a separate comparison of PTY input, sampled pixel changes and exact
Codex submissions across terminals, run the
[local X11 benchmark](../scripts/terminal-performance/codex-cli/README.md).
It uses a local Responses fixture and records each executable's digest.
Run it with compilation and other desktop workloads stopped.
With `--rapid`, separate windows compare immediate Return at the default
CLI setting and with `-c disable_paste_burst=true`. Each attempt presses
Return exactly once. Codex can treat a fast sequence as a paste and keep
the newline in the draft, so a missing HTTP request alone cannot establish
that a terminal dropped a key. Keep the timing heuristic enabled for
unmarked multiline pastes to avoid submitting part of the input.

The reader may still display the path after accepting its second toggle.
Queued collection commands wait for a focused file preview on the same
foreground job and attachment. The adapters never infer an editor or
viewer request from a queued text payload.

The `0` export groups files in first-seen order, sorts their ranges and
merges overlapping or adjacent lines. Gaps are never included. The original
slots remain available with `1`–`8`. Numeric exports omit parent directories
from headings. Filenames and code can still contain sensitive information.

Press `9` to merge those ranges in memory and free slots. Groups keep
the order of their earliest additions and the remaining slots are renumbered.
The clipboard stays unchanged. A stale excerpt, a merged range longer
than 256 lines or a collection exceeding 64 KiB leaves every slot intact.

The local integration recognizes the focused sidebar in Codex CLI 0.179.0.
The footer below the blank separator must show both `c copy path` and
`p show path`. The CLI keeps its keys in search, selection, the composer
and older previews without these hints.
It reads the absolute path from the temporary `p` view and toggles it back
without reading the clipboard. Only `y`, `x`, `r`, `l`, `w` and `0`–`8` write to it
among these file actions. A foreground change,
inconsistent tab or clipped path cancels the open. Changes to Codex's
path view or footer can require updating the recognizer. Use the same
binaries as in the example below and replace `--switch-image` with
`--open-files`.

Use `--image-clipboard` to check Ctrl+click and keyboard input. This case
starts its own private Xvfb desktop and needs `xclip`. It compares the
clipboard PNG against the actual Codex upload, attaches it twice using
Ctrl+Shift+V and Shift+Insert, switches to English and Chinese text, and
checks that Shift+Enter keeps the next line in the unsent draft. On a
fullscreen Codex screen, an exact OSC 7501 state can identify the image
paste shortcut. An OSC message alone never requests a clipboard read.

The default mode checks the same single click in the sidebar and verifies
that the image follows a window resize and disappears when closed.
With `--switch-image`, it opens two images of different heights,
switches tabs with the arrow keys, resizes the active image, and closes each
tab with Escape. Each capture checks that only the active image contributes
pixels. Use `--large-image` in place of `--switch-image` to switch between a
300×200 image and a 2560×1600 image. After a window resize, the large
preview's column span on the PTY must change and its painted width must
change in the same direction. Codex can place an existing image or upload
a rescaled PNG in one or more packets.
With `--switch-terminal`, it opens two independent Codex sessions in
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
The sidebar modes verify that exiting Codex restores the original primary
screen and returns keyboard input to the originating PTY. The inline and
large-image checks were verified with Codex CLI 0.179.0. The fixture uses
Python with Pillow and util-linux `script`.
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


## Five-frontend long-history regression

Run the same generated primary-screen workload in Block and Chat. Use the
actual local binary paths, including tauri-terminal-lab for Aether. Each run
opens an isolated Xvfb server, a new home and a synthetic foreground process.
The output directory must be new. Aether needs `jsh` on `PATH` for Block and
Chat. The driver opens the requested mode and waits for the integrated prompt
before starting the local fixture. No provider is contacted.

```sh
for mode in block chat; do
  for app in aether anvil ember forge frost; do
    binary="$app"
    if [ "$app" = aether ]; then binary=tauri-terminal-lab; fi
    python3 scripts/native-long-history-smoke.py "$app" "$mode" \
      --binary "../$app/target/release/$binary" \
      --output "/tmp/reading-$app-$mode" --lines 100000
  done
done
```

The probe checks arrival at the live edge, page overlap, contiguous markers,
a stable reading position during a 24-line append, and at least four distinct
positions during a wheel event. It also tracks a middle marker through each
frame and rejects backward jumps larger than one raster pixel. Captures
are timed before marker decoding so image processing cannot block the next
sample. The marker sequence wraps every 1,024 lines. Two extra green cells
distinguish the last initial row from an older row with the same number.
`python3 scripts/test-native-cli-reading-smoke.py` checks the marker and
row sequence across two wraps using a raw PTY and synthetic pixels. The
writer buffers at most 1,024 rows at a time, including in million-line runs.
`write_seconds` includes generating and flushing the workload. The separate
`flush_to_observed_edge_ms` value includes pending terminal work, polling and
pixel decoding. A successful flush alone cannot establish that the last
row was displayed.

The page check records `page_overlap_ids` for markers present at full
height in both images. A few pixels of a clipped marker at the edge do
not qualify. Run each reading or transcript probe in its own process.
The driver adopts only its own fixture descendants, waits for the GUI and
Xvfb to exit, and records the remaining helper count and any forced stops
in `fixture_helper_teardown`, including when the visual check fails.

Generated line count measures traffic through the terminal. Each frontend
keeps its configured retention budget. A position count includes sampled
endpoints and is sensitive to capture timing. Use it as a continuity check
only. It cannot establish display frame rate or touchpad latency.

For the four hosts with the standard shell fixture, also run
`scripts/native-cli-reading-smoke.py --session-scope` as described above.
That longer protocol checks scrollbar movement, the session boundary and
application input ownership. The short-history origin check remains in
`scripts/native-transcript-canvas-smoke.py`.

### Codex reader and terminal history

On Ember and Frost, verify that paging out of the conversation exposes the
original rows and that returning to the live edge restores the reader. Run
the private Xvfb probe in both `block` and `chat` with release binaries.

```sh
python3 scripts/native-reader-transition-smoke.py ember block --surface reply \
  --binary ../ember/target/release/ember --output /tmp/ember-reader-reply
python3 scripts/native-reader-transition-smoke.py frost chat --surface activity \
  --binary ../frost/target/release/frost --output /tmp/frost-reader-activity
```

The default 4,096-line fixture places a Codex marker 128 lines before the
end. The `reply` and `question` cases include a local reference in an
explicit message. The `activity` case uses a command heading. No file
preview or external provider is needed. The test checks a complete shared
row during individual page transitions, repeated key presses, a wheel
return from between pages, and both manual reader controls. In raw mode
it checks that a page still uses the full viewport. It also checks that
these page keys stayed out of the CLI input before appending output.

Each step saves a PNG and records its marker range under
`reader_transition.steps` in `result.json`. The usual long-history checks
then exercise a fresh Page Up, 24 new lines and wheel motion. Check the
overall status as well as the transition status. A slow software display
can miss intermediate wheel frames. This probe uses the long-history
scope and leaves scrollbar dragging, session boundaries and the
post-append Page Down and input checks to the full CLI suite.

### Terminal Find and active highlights

On Ember and Frost, verify that a Find jump shows the selected text and
that the query field keeps navigation keys out of a running program.

```sh
python3 scripts/native-terminal-find-smoke.py ember block \
  --binary ../ember/target/release/ember --output /tmp/ember-find
python3 scripts/native-terminal-find-smoke.py frost chat \
  --binary ../frost/target/release/frost --output /tmp/frost-find
```

The private Xvfb check also accepts `unified`, `shell` (alias `vte`),
`--workload plain` and `--lines 100000`. Its default fixture prints
4,096 mixed rows. Four include the query and one includes it twice.
The test decodes each target row and samples the orange background on
the requested occurrence. A row number alone cannot show whether a search
bar covers the hit or which occurrence is active. The color checks use
the default theme and the probe's fixed window size.

The test covers first and last, forward and reverse row jumps, repeated
matches, wraparound, an append of 24 rows and three rapid F3 presses.
After Escape it requires the child to receive exactly one plain `k`.
Each settled step saves a PNG and records the row position and observed
highlight under `find.steps` in `result.json`. The settling time includes
a second confirming frame. The dedicated `terminal-find` scope leaves
paging, wheel, scrollbar and session-boundary tests to the CLI suite.

For builds with both numbered jumps and clipboard actions, add
`--actions`. This requires `xclip`. The driver uses its private Xvfb
clipboard and saves the eight expected and observed synthetic strings
under `find.copies`. It checks case-preserving copies, repeated matches,
one entry per matching row and no trailing newline. The driver also
releases Ctrl before Y and Alt before G, enters an oversized match
number, cancels and tries a rapid numbered jump.

The default action check expects a complete search. Use
`--expect-partial` when the fixture exceeds the search budget.
For example, Frost scans up to 8,192 rows. This run checks that
both batch shortcuts leave a known single-row copy untouched.
It navigates between clipboard reads to confirm input is still active.

```sh
python3 scripts/native-terminal-find-smoke.py frost unified \
  --binary ../frost/target/release/frost --output /tmp/frost-partial-find \
  --actions --lines 100000 --expect-partial
```

### After an idle interval

A new discrete wheel gesture begins with up to 8.333 ms of the analytic
trajectory. The GTK controller records how much time was integrated, so an
early callback cannot advance twice. An input arriving during existing travel
retargets the motion without starting a new interval. Direct surface movement,
selection, navigation, reduced motion and unmap still interrupt motion.

For a focused, visible embedded GTK screen, the first output after admitted
input can prepare its response before GTK layout. A single high-priority idle
callback lets the host finish the current parser and widget callbacks first.
A second output fragment shares that opportunity. A held selection, reading
history, a hidden pane or an already serviced frame prevents an extra paint.
Ordinary output continues to use the frame clock.

To reproduce the idle wheel check, install python-xlib in the test environment
and add `--wheel-trials 8` to the long-history probe. It waits at least 400 ms
between notches, uses XTEST and samples a small strip of the private Xvfb root
at a requested 4 ms interval. The target is one specific numbered row.
The result includes the delay to the first changed pixel, first displacement,
settled distance, changed positions and individual traces. A movement that
jumps straight to the destination can have a low delay, so inspect both
distance and elapsed time. These numbers include compositor and capture work.
Only reads completed strictly before 720 ms count. If the sampled row stays
at zero displacement throughout the on-time reads, the trial fails. A separate
`after_deadline` list then records observations targeted at 1.2 and 2 seconds
from dispatch, stopping at the first displacement or read error. No further
notch is sent. These observations never change the failed result or contribute
to a median. Use the actual read timestamps when interpreting a late paint.

### Finger travel on a native Wayland connection

Run `native-wayland-scroll-smoke.py` on Linux with a private output. The
probe starts a headless Sway instance and injects only into that instance.
It uses the GTK fixtures' virtual keyboard and pointer clients, a local raw
PTY with numbered rows, and grim readback. It requires Sway, wtype, grim,
Pillow, NumPy and the build dependencies of the fixture builder. The protocol
directory must contain the wlroots virtual pointer and virtual keyboard XML
files as well as the input method protocol used by that builder.

```sh
bash crates/jterm_gtk_view/tests/build-wayland-fixtures.sh "$protocols" "$clients"
python3 scripts/native-wayland-scroll-smoke.py ember chat \
  --clients "$clients" --binary ../ember/target/release/ember \
  --scale 1.5 --append-during-scroll \
  --output /tmp/ember-chat-finger --drm-device /dev/dri/renderD128
```

Use a fresh output directory for each run. The probe supports 1× (default),
1.5× and 2× while keeping the logical desktop at 1280×960. It reads row
coordinates at the physical output resolution and divides their displacement
by the reported compositor scale. The chosen middle row must move by the
cumulative logical distance within one logical pixel at each checkpoint.
The first 3-pixel movement is delivered alone. Later batches
include fractional movements, a direction reversal and the 10-pixel case that
can carry the same legacy browser wheel value as a mouse notch. A separate
notch and its inverse must still move history and return to the original row.
With `--append-during-scroll` the foreground fixture prints 24 more rows
before the gesture reverses. The same row must stay in place while that
output arrives and still return to its original position on reversal.

The test uses an emulated finger axis. It does not reproduce hardware gesture
recognition, physical panel timing, or operating system kinetic scrolling.
The renderer choice for the private compositor is independent of the
rendering backend actually used by each application.

Forge Block and Chat start from the first typed command alone. This is
the default and can be requested explicitly with `--require-startup-focus`.
On timeout, inspect `launch-failure.png` for a lost leading character.
Use `--focus-composer` only to diagnose older Forge Chat builds. That
setup click is recorded separately from unaided startup.
Frost also supports `--window-size 1260x930` to exercise a large viewport.
Its timing runs verify the requested logical dimensions after the initial
Wayland configure, retrying the resize once if the first request raced
with the initial layout.

### Finger response time

To build the optional `native-row` reader, place
`wlr-screencopy-unstable-v1.xml` in the same protocol directory before
running the fixture builder. Pass `--measure-finger` to the Wayland probe
for a separate latency run. Keep the ordinary travel test as well.

The reader decodes one numbered row inside a 210×84 logical pixel crop.
Five initial samples must be stationary. Every input starts from a verified
position. The probe requests new captures until that row reaches its expected
position within half a logical pixel. It alternates 3, 8 and 10 pixel moves
with their inverses twice, then verifies the final finger stop.

The elapsed time starts before input dispatch and ends on the local
monotonic clock after decoding the matching frame. This includes compositor
and readback overhead. The protocol timestamp is retained separately.
Use serial runs at matching scale, refresh rate and window size to compare
versions. Check the individual observations as well as the median.
