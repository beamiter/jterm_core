# Shared terminal acceptance: engine slice

Use the pinned checkout, Python 3.11+, Git, Cargo, and the engine lock's dependencies:

    python3 scripts/terminal-family-evidence.py --offline --output /tmp/engine-acceptance

Omit `--offline` to use Cargo's otherwise configured sources. Use a new output
directory. `--case TERM.QUERY.001` repeats for selected stable IDs, and
`--expected-core <full-SHA>` is required for later commits that change the core
baseline. Checkout identity and engine cleanliness are checked before and after
the suite. Each row records its test selector, Rust source, exact command and raw
log. A zero-test, skipped or unsuccessful Cargo run does not pass. The existing
independent-engine CI job still runs all engine tests and its boundary checker.

Literal probes use separate, hand-authored expectations. The historical resize
probe compares against a deliberately labeled historical Ember algorithm; it is
not an independent protocol oracle. The two parser profiles share the TUI stream
fixture but intentionally have different CSI storage limits. The Ember-only
query policy is not generalized to other profiles. These rows describe engine
behavior, not current frontend compatibility.

The frontend entries record immutable comparison revisions only. Aether,
Anvil, Ember, Forge and Frost are all `not-run` in this suite. This first lane
does not execute frontend PTYs, product services, GUI/IME, host transport or
performance. Add separate cases and platform-specific evidence before assigning
those lanes acceptance; a passing engine row must not promote them.

## Open a tab in a specific mode

In a normal desktop session, press **Ctrl+Shift+P** and choose one of the
following actions. Each opens a fresh local terminal, even if the selected
tab already has that mode. The old shell stays alive. The saved default
still controls **Ctrl+Shift+T**. No extra shortcuts are assigned by default.

| Palette title | Anvil and Forge config key | Aether, Ember and Frost action ID |
| --- | --- | --- |
| New Shell tab | `new_shell_tab` | `session:new_shell` |
| New Block tab | `new_block_tab` | `session:new_block` |
| New Unified tab | `new_unified_tab` | `session:new_unified` |
| New Chat tab | `new_chat_tab` | `session:new_chat` |

Anvil and Forge keep explicit mode choices out of safe mode. Aether
disables explicit integrated launches in safe mode or without jsh. Header
buttons have product-specific behavior. Aether, Ember and Frost can change
the active presentation in place. The GTK frontends open a separate tab
when selecting a different backend.

The five checkouts each include a `new_tab_mode_palette_contract` test for
the action mapping. To exercise the desktop path on Linux, use Python 3.11+,
Xvfb, Openbox, xprop, xdotool, ImageMagick's `import` and `convert`, and a working jsh.
Point the commands at the builds under test. Aether needs its matching
`aether-terminal-host` beside the desktop executable.

```sh
output=$(mktemp -d)
for app in anvil forge ember frost aether; do
    binary="../$app/target/debug/$app"
    if [ "$app" = aether ]; then
        binary=../aether/src-tauri/target/debug/tauri-terminal-lab
    fi
    python3 -B tests/terminal-family/new_tab_modes.py "$app" "$binary" \
        "$output/$app" --jsh "$(command -v jsh)" || exit 1
done
```

Each invocation starts a private display, profile and workspace host. It
opens a Block session, runs the four palette actions, then presses
Ctrl+Shift+T. Six distinct shell PIDs and PTYs must remain live. Five
Ctrl+PageUp steps must deliver new input to the original shells in reverse
order. Each `report.json` includes executable hashes, shell start times and
PTY names. The driver calibrates the selected button against the four
explicit actions using the family theme accents. Check the PNGs alongside
the receipts.

Use fresh output directories for the following scenarios.

* `--restart` closes the mixed session, waits for the old shells to stop,
  changes the configured default to Unified, then checks each restored
  presentation and the new Ctrl+Shift+T tab. Aether uses **Restore shell tabs**.
  The new shells must own separate PTYs.
* `--restart --split` also moves focus left and right in the restored split.
  Aether groups an existing Block tab with Chat. The other apps open a
  second Chat pane. Both sides must accept input in their own shells.
* `--launch-mode chat` launches the frontend with `--mode chat --no-restore`.
  Repeat for `shell`, `block` and `unified`. Anvil and Forge apply the
  override to this window. Aether, Ember and Frost apply it to the initial
  tab. The driver also checks the saved TOML default on shutdown for the
  four native frontends. The Aether fixture sets its default through the
  environment.

Run the same driver with `--theme light`, `--theme dark` or `--theme dracula`
and a new output directory to compare all four presentations. Omitting the
flag exercises a fresh profile. The fixture prints the same mixed-language
text and ANSI sample in each tab. The driver samples the terminal body away
from the header and sidebars. At least 80% of the 5,002 samples must have
the exact expected background. Review the glyphs, ANSI text, active
mode and status colors independently from that check. The default
dark terminal uses `WIRE_COLOR_DEFAULTS` from `jterm_protocol`. Use sibling
core builds when validating edits to the shared theme or selection code.

## Desktop keyboard and live session checks

Build Anvil, Forge, Ember and Frost from their respective checkouts. Run the
following commands from the core checkout on Linux. For debug or shared Cargo
targets, adjust the four executable paths in the first loop.

```sh
output=$(mktemp -d)
mkdir "$output/bin"
for app in anvil forge ember frost; do
    ln -s "$PWD/../$app/target/release/$app" "$output/bin/$app" || exit 1
done
```

### Kitty keyboard reporting

The driver needs Python 3.11+. Each invocation creates a private display,
home, XDG directories, session host and foreground PTY witness. Use a fresh
output directory for each run. The X11 driver needs Xvfb, xmodmap, xdotool
and xclip.

```sh
for mode in block chat; do
    for app in anvil forge ember frost; do
        python3 tests/terminal-family/native_keyboard.py \
            "$app" "$output/bin/$app" "$output/$app-$mode-x11" --mode "$mode" || exit 1
    done
done
```

For native Wayland, install Sway, swaymsg, wl-copy and wl-paste. Building
the fixture clients needs a C compiler, pkg-config, wayland-scanner and the
Wayland client and xkbcommon development libraries. Use the wlroots protocol
files pinned in [the Wayland workflow](../../.github/workflows/alternate-wayland.yml).

```sh
bash crates/jterm_gtk_view/tests/build-wayland-fixtures.sh \
    wlroots-0.17.1/protocol "$output/clients"
for mode in block chat; do
    for app in anvil forge ember frost; do
        python3 tests/terminal-family/native_keyboard.py \
            "$app" "$output/bin/$app" "$output/$app-$mode-wayland" --mode "$mode" \
            --wayland-keyboard "$output/clients/native-keyboard" || exit 1
    done
done
```

The full Linux matrix runs both modes for all four frontends, including
keyboard reports, layouts, Wayland IME, paste order and rejected pastes.
Pass `--app ember` to both commands to limit the run to one frontend.
The runner needs a new output directory. Set up both displays' dependencies
and build the Wayland clients above first.

```sh
python3 -B tests/terminal-family/native_matrix.py run "$output/native" \
    --bin "$output/bin" --clients "$output/clients"
python3 -B tests/terminal-family/native_matrix.py verify "$output/native" \
    --bin "$output/bin" --clients "$output/clients"
python3 -B -m unittest discover -s tests/terminal-family -p test_native_matrix.py
```

The keyboard driver also accepts `--mode shell` and `--mode unified`.
The matrix keeps Block and Chat as its default. Repeat `--mode` to select
presentations explicitly, using the same selection for `run` and `verify`.
For all four presentations, append these options to each matrix command:

```sh
--mode shell --mode block --mode unified --mode chat
```

Each selected presentation has its own evidence directory and the verifier
checks both the report mode and the foreground PTY witness profile. These
cases verify the requested presentation's input path. They do not verify
the visible layout or switching a running tab between presentations.

`verify` reads existing records without launching a display. It regenerates
the expected PTY bytes from the same driver and checks the raw case records,
key repeats, IME stages, keyboard maps and rejection observation intervals.
Omit `--bin` and `--clients` to check consistency of recorded hashes when
executables are unavailable. Keep a copy of the exact driver and vector
files with archived results, since the verifier checks their hashes too.

Each run verifies window focus and starts with an ordinary `z`. X11 uses
XTEST. Wayland uses a persistent virtual keyboard on headless Sway with
Xwayland disabled and checks the focused xdg-shell client PID. Anvil and
Forge launch the witness via `--execute`. Ember and Frost use the witness as
their configured shell. Their private compose tables exercise winit's XKB
path without Xlib taking the same sequence first.

The 30 default cases cover [F13–F35](../../crates/jterm_gtk_view/tests/keyboard_functions.py),
[PrintScreen, Pause and Menu](../../crates/jterm_gtk_view/tests/keyboard_system.py),
[printable keys](../../crates/jterm_gtk_view/tests/keyboard_plain_release.py)
and accented text with Shift and Caps Lock. Each case checks the keyboard
mode query reply before sending input, then compares exact PTY bytes.
The driver waits for a real PTY repeat before releasing a held key. The
witness requires one press, one or more repeats and exactly one release.
A private clipboard marker checks that Ctrl+Alt+V sends the chord without
pasting text. Ctrl+Alt+C must reach the PTY and Ctrl+Shift+C stays with
the host.
A trailing `z` delimits otherwise silent cases so delayed input cannot be
mistaken for a successful check. Use `--suite functions`, `--suite system` or
`--suite plain_release` to isolate a failure. The default mode is `block`.

Run both loops with `--suite paste` and fresh output directories to exercise
clipboard ordering. Each private clipboard contains `中文`. The driver sends
Ctrl+Shift+V once, twice, and twice with an intervening `a`, followed by
`z` without any deliberate delay. The foreground PTY checks all three
sequences with bracketed paste enabled and disabled. Four further cases
check the single and interleaved sequences with Kitty flags 3 and 31,
including letter releases and, for flag set 31, the physical Ctrl and
Shift events around each paste. X11 batches the key
events with libXtst. Wayland waits for compositor acknowledgments but does
not wait for the clipboard read between keys.

Use `--suite paste-refusal` on Linux to test Return immediately after
Ctrl+Shift+V. The fixture checks that the original foreground process still
owns a raw PTY before sending each sequence. It waits at least 4.1 seconds
for late input when the clipboard is empty or contains only a control
character. A preceding `a` must survive. Valid Chinese paste followed by
Return and standalone Return are tested on both sides of these cases.
Six more cases enable Kitty flags 31 or 3. Only previously admitted
keys may generate release reports after a rejection, including physical
Ctrl and Shift when reporting all keys. Each display and mode therefore
runs 14 refusal-suite cases including the initial ordinary key.
Use a new private output directory for each run.

With setxkbmap installed, run the X11 loop again with `--suite layout` and
fresh output directories to exercise Russian and US layouts. The private
Ember and Frost configs unbind Ctrl+Shift+C for these protocol vectors.
Two additional cases for these apps bind Ctrl+Shift+ф to Clear and Ctrl+Shift+A
to Send EOF, verifying distinct PTY bytes at the same physical position.

For an input method check, run the Wayland loop with a fresh output directory
and add `--wayland-ime "$output/clients/native-ime-client"`. With all five
Kitty flags enabled, the fixture offers the preedit `ni`. The foreground
PTY must stay quiet for 400 ms before it authorizes the commit. It then
expects exactly one UTF-8 `你` and checks ordinary input again. This tests
the Wayland input method protocol with a controlled client.

`report.json` records the mode, display, executable and vector digests, and
passed IDs. Wayland adds the keyboard client and keymap digests.
`pty/case-*.json` records expected and observed input. The tests use synthetic
keymaps. Desktop IME products and physical keyboards need separate checks.

### Mouse double-click and word dragging

The shared X11 driver checks exact clipboard text after double-clicking paths,
URL queries, flags, dotfiles, CJK wide-cell continuations and punctuation.
It checks the same path from both sides of a soft wrap and a wide character
that could not fit in the last column. That wrap must not insert a space or
newline into the copied word. A printed space in the same position must
separate words and survive a drag across the wrap. The driver also drags
a double-click selection forward and backward across word boundaries.
Use Python 3.11+, Xvfb, Openbox, xprop, xdotool, xclip and ImageMagick. Aether
integrated modes require jsh in `PATH` and its sibling `aether-terminal-host`.

```sh
python3.12 -B tests/terminal-family/word_selection.py \
    anvil /path/to/anvil /fresh/evidence/anvil-shell --mode shell
```

Choose `aether`, `anvil`, `forge`, `ember` or `frost`, with that frontend's built
binary. Repeat with fresh output directories for `block`, `unified` and `chat`.
The driver starts a private X server, workspace host and foreground PTY in
isolated home and XDG directories. Screenshot pixels calibrate the actual cell
positions. `report.json` retains expected and copied text, executable and driver
digests, PTY identity and geometry, alongside per-case screenshots and logs.
A failed case returns a nonzero exit status. This covers live foreground output.
Finished cards, auto-scroll, physical devices and Wayland need separate checks.

### Transfer a live session between frontends

```sh
JTERM_TEST_FRONTENDS="$output/bin" cargo test --locked --test agent_workspace_host \
    five_frontends_transfer_one_live_terminal_without_restarting_it -- --ignored --exact
```

Provide distinct binaries or symlinks named `anvil`, `forge`, `ember`,
`frost` and `aether` in the same directory. For Aether, point at the
frontend binary (`tauri-terminal-lab`), not the separate PTY helper.
Each executable takes a turn as the session host. All five clients write
to the same live PTY in each run. The 25 handoffs cover all 20 ordered
pairs. Each final return to the host also checks the human-readable list
and chooses the session by number. The original `four_frontends_transfer_one_live_terminal_without_restarting_it`
test still works with a four-binary native build.
The test checks exclusive input, output replay, session identity, runtime
epoch, process continuity and shutdown. It launches a local provider fixture
once per host and uses a private workspace state directory. No provider
account or network connection is needed for the fixture.

## Product journey inventory

`product-cases.json` records 15 user journeys and six exact
comparison revisions. A source observation only points at a concrete code or
document anchor; it is not proof the user journey works. A partial observation
explains the missing relationship. An unestablished lane is an open work
target, not an assertion that a feature cannot exist. For example, a Vim PTY
smoke is not a native Vim9 GUI and fallback acceptance, and local preview
does not demonstrate remote-file handling. Forge and Anvil notebook routes
are observed; Ember, Frost and Aether are explicitly tracked as open on that
journey. The future native test IDs describe behavior still to be executed.

Run schema checks without any repository access:

    python3 scripts/terminal-family-product-catalog.py
    python3 scripts/test-terminal-family-product-catalog.py

To also confirm the catalog anchors, supply all six local Git checkouts
containing the listed immutable commits. Dirty working files are not read.
The verifier never fetches and never executes a terminal or a provider:

    python3 scripts/terminal-family-product-catalog.py \
      --repo jterm_core=. --repo aether=../aether --repo anvil=../anvil \
      --repo ember=../ember --repo forge=../forge --repo frost=../frost

Both modes report all five native lanes as `not-run`. The evidence fixture
and schema validation do not replace actual native tests.

For a development build of Aether, run its
`scripts/test-remote-project-webkit.py` with the built desktop and SSH helper
on both X11 and Wayland. Each successful run emits
`PRODUCT.REMOTE.001.NATIVE.001` with the display backend and both SHA-256
digests. The driver compares actual local and remote bytes, replaces a file
and a Workspace record while they are selected, and checks that stale
versions cannot open as the current source. The frozen comparison revisions
above keep their original results.

### Alternate screen, history copy and live applications

The `alternate/` fixtures record the original bytes, 1-based cursor reports,
and expected reference differences. Run `alternate/compare.py OUTPUT --engine
PATH_TO_alternate_reference` inside an isolated X server with UTF-8 xterm and
GTK3 VTE 0.80 installed. It compares 31 sequential checkpoints in three fresh
sessions and full text grids for the 16 mixed-mode checkpoints. The two explicit
VTE overrides cover DECSTR with horizontal margins. NFC is used only for
view-text comparison. Raw exports and exact clipboard bytes remain available.

The engine catalog covers active-buffer copy and resizing the hidden primary.
The CI job also runs a libvte system-clipboard test, real editor writes, a live
Neovim terminal reply loop, tmux inner-pane inspection, and attached clients.
Run `in_window.py --host PRODUCT --output NEW_FILE` on the shell in a disposable
product window to collect that host's observations. This command clears the test
pane. It runs Vim, Neovim, less, less -X, htop and tmux, forwards queries to
the containing terminal, verifies edited files, and records cursor positions.
The resize in this probe targets the child PTY. Compositor window resizing,
pointer selection and clipboard ownership require the corresponding product's
native display tests. Results identify the tested layer and executable.

For Ember and Frost on Linux, `alternate/native_tmux_x11.py` starts an
isolated Xvfb display, Openbox, a private clipboard and a dedicated tmux
server. It needs Python with Pillow and python-xlib, plus Xvfb, Openbox,
xdotool, xclip, Vim, and the `xterm-256color` and `tmux-256color` terminfo
entries. Use the exact build receipt and a short, unused output path.
The recorded runs used tmux 3.2a.

```sh
python3 tests/terminal-family/alternate/native_tmux_x11.py \
  ember /path/to/ember/receipt.json /tmp/ember-tmux-test --tmux /usr/bin/tmux
```

Use `frost` with its own build receipt. Pass `--vulkan-icd` with the
software Vulkan ICD JSON when the display requires that renderer. The
output keeps the independent outside and inside PTY byte streams, native
screenshots, the Vim file and a JSON report tied to the executable digest.

### Exact query replies against xterm398

The [wire corpus](alternate/query-wire.json) checks the reply order and bytes for
cursor and status reports, ANSI and DEC mode queries, margin and rendition
queries, palette and background queries, saved modes around RIS, alternate
screen transitions, wide-glyph partner repair, and cancelled queries. Each
vector starts a fresh `XTerm(398)` at 40 × 10 under Xvfb. xterm's `boldColors`
resource is disabled so SGR's bold and ANSI color stay independent, matching
the Hosted profile.
[XTerm manual](https://invisible-island.net/xterm/manpage/xterm.html)

A final query for an unrecognized DEC mode marks the end of the same PTY
stream. The harness compares the full reply against the literal expectation
and the Hosted engine's replies from both whole and bytewise feeds.

The HPR and VPR vectors compare relative addresses with CUF and CUD
at scrolling margins, including origin mode and a wide pending-wrap cursor.

The DECBI and DECFI vectors cover the physical page edges outside partial
margins, including reverse wrapping, wide pending-wrap and origin mode.

The extended reverse-wrap vectors exercise the page and scroll-region row
cycles, origin mode, large CUB counts and the pending-wrap count on ASCII
and wide cells.

The classic reverse-wrap vectors exercise movement from above the vertical
region, full-width soft-wrap evidence under active horizontal margins, and
pending ASCII and wide cursor positions.

The wide-glyph vectors address the repaired cell with `XTREPORTSGR` after
overwriting either half of a wide glyph. They cover narrow and wide replacement
text, and verify that the cleared partner keeps the current foreground and
background while the inverse attribute applies to the replacement glyph.
The Han run vectors check the cursor and rendition after REP and right-margin
wrapping. The RGB vector checks the explicit foreground and background on a
printed cell. The `DECRQSS` SGR vectors check grouped RGB and indexed
foreground and background colors, including after switching to the alternate
screen and resetting both color planes. The `DECFRA` vectors check that both
default pen colors preserve each cell's existing pair and that clipping a
wide glyph preserves the untouched partner's paint. The `DECSERA` vectors
check the independent rendition of both wide cells after selective erase,
including a continuation whose rendition was explicitly removed. They also
verify that erased blanks participate in stream attributes while neighboring
tab padding retains its original state.
The `DECCARA` and `DECRARA` vectors check that single-underline edits preserve
the double underline on ordinary and wide text, including compound edits in
stream and rectangle extent. Conceal vectors cover setting, clearing and
reversing conceal on ordinary text, protected wide pairs and tab padding.
They also check active pen and cursor reports with origin mode and pending wrap.
The `XTREPORTSGR` wide-cell vectors check inherited and explicitly edited
tail styles, shared rendition when the rectangle contains an entire glyph,
and cursor reports before and after pending wrap.
The `DECCRA` vectors check clipped source and destination pairs, the paint of
resulting blanks, overlapping copies, and whether copied spaces participate
in later stream attribute edits.
[XTerm control sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.pdf#page=33)

```sh
cargo build --manifest-path crates/jterm_engine/Cargo.toml --locked --example pty_replay
xvfb-run -a python3 tests/terminal-family/alternate/query_wire.py \
  /tmp/jterm-query-wire --engine crates/jterm_engine/target/debug/examples/pty_replay
```

Use an unused output directory. Pass `--xterm PATH` for an xterm398 outside
`PATH`. The output saves the raw xterm replies and reports exact input, expected
and observed bytes with digests for the executables, harness and corpus. The
alternate-screen CI job retains these files in its evidence artifact.
