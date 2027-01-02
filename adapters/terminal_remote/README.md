# JTerm Remote adapter

This is the source shared by the five Linux frontends and the JWM phone
broker. The adapter is compiled by each frontend. The toolkit-independent
jterm_core library gains no GTK, Tauri, browser, server or relay dependencies.

## Ownership

* `wire.rs` defines a bounded, length-prefixed JSON protocol for a local Unix
  stream and the matching JWM relay records. Operations cover discovery,
  conditional frame reads, history pages and typed input. Up to 4000 UTF-8 bytes and the
  optional Enter sequence fit in a single PTY admission. A label is opt-in. The title, working
  directory, shell environment and OSC metadata are never catalog fields.
* `mod.rs` registers one random ID per live PTY. One discovery worker per
  process checks a same-UID socket in the private runtime directory. A weak
  slot expires with its owner. The worker wakes that specific owner and waits
  up to 900 ms. Only the owner can inspect a frame or submit input.
  A timed-out read reports a busy terminal. If the owner already took
  a write, a timeout leaves the result unconfirmed.
  Each pane exposes a generation that changes when its broker connection,
  native attachment generation or published write permission changes.
  The UUID stays stable across reconnects. A write needs a matching frame
  from the current connection even if a relay missed the interruption.
* `screen.rs` limits work to 512 columns, 160 rows and at most 48 rows of
  recent physical history when provided by the owning backend. Concealed
  graphemes and display control characters are masked before serialization.
  Plain ASCII rows without a cursor can be copied as a single trimmed run.
  The adapter checks the entire row for style, color, geometry and retained
  grapheme clusters before spending any frame budget. Other rows use the
  full grapheme renderer.
  The change detector is a cache validator, never a secret or an input grant.
* `history.rs` pages through already retained physical rows. Native terminals
  use stable row IDs and hosted terminals use absolute history coordinates.
  Reading these rows never changes the desktop viewport, resizes the PTY,
  sends wheel input or simulates an arrow key.
* `codex.rs` projects optional controls for a foreground Codex with bracketed
  paste enabled. Screen-bound input still requires a write grant. Native
  toggles and bounded wheel steps (1–16 lines) additionally require the
  alternate screen, SGR mouse mode and an unclipped grid outside a dialog.
  Each marker is validated against its current row, geometry and text by
  the owner. Clients cannot supply coordinates or raw terminal bytes.
  Only an explicit return-to-bottom hint allows the Latest action.
  A visible prompt with a cursor is required for a multi-line paste, `/`
  or `@`. The paste and optional submit are one PTY admission. Standard
  text input remains single-line. Inline folds only affect a phone's
  rendering and do not reach the PTY.
* `gtk.rs` supplies the GTK main-context handoff for Anvil and Forge.
  The shell runtime uses a temporary observer of the published grid.
  `cards.rs` handles Block and Chat when the host clears the grid after a
  command. During a local broker connection it retains at most 384 masked
  rows, 128 KiB of text, 3072 runs and 48 cards per pane. A command can
  contribute up to three additional page captures before the reset. A
  collapsed or removed card is excluded. No disk archive is opened.
* Ember and Frost wake their native event loops and encode keys with the
  terminal's keyboard modes. Aether services jobs on the local sessions
  worker. A normal tab switch can retain a healthy local writer. Explicit
  detach, recovery or a retired generation cannot reuse it.
  Frost receives phone requests and PTY output on separate Iced streams.
  A write waits for the batches already published when the UI first sees
  the request. Later batches cannot extend the wait. An expired request
  can still be cancelled in the pending slot before the parser catches up.
  A PTY write that the reader has yet to publish can race a phone key.
  In a visible Ember window, phone writes first let the normal parser
  consume bytes already queued at dispatch. A screen or keyboard mode
  change in that batch therefore precedes the key. This check uses the
  same 450 ms limit as a covered window and never waits for future output.
  When Wayland stops painting a covered Ember window, one request can wait
  for its own session to parse the bytes already observed at dispatch.
  After releasing space in a full channel the reader gets one chance to
  publish a second, fixed batch. The owner uses normal parser budgets,
  even across the first visible frame. It returns busy after 450 ms and
  refuses input to a retired writer even if the final screen is available.
  Once a frame has been read, a covered Wayland tab with pending output
  can keep parsing in bounded turns while its local broker connection and
  attachment generation remain the same. Listing tabs does not enable
  this path. A new connection must read a new frame.

The broker enables only selected applications. It validates peer credentials,
connection ownership, ID, view, generation and sequence before dispatch.
The host and gateway each default to read-only. Only the browser's current
view can submit input. Missing acknowledgements are ambiguous and cannot
be retried automatically. One foreground service can publish a given app
in a user runtime directory. No process starts a network service on its own.

## Synchronizing pinned applications

The five releases pin a published revision of the shared Rust crates.
Checked-in copies keep each checkout independently buildable with its existing
lockfile. Edit the sources here and run the following commands with the
six other repositories as siblings. The sync script also accepts `--root DIR`.

```bash
rustfmt --edition 2021 adapters/terminal_remote/{mod,gtk}.rs
rustfmt --edition 2024 --check adapters/terminal_remote/wire.rs
python3 scripts/sync-terminal-remote.py
python3 scripts/sync-terminal-remote.py --check
```

The copies live under `vendor/terminal_remote`. Only the two GTK frontends
need `gtk.rs` and `cards.rs`. JWM consumes just the wire definitions under
`src/remote/relay/terminal/wire.rs`. The shared `wire.rs` must pass both
the terminal apps' Rust 2021 and JWM's Rust 2024 formatting checks. The phone
UI and the HTTPS, pairing and broker code are in JWM's `tools/phone/terminal` directory.

## Building GTK Shell history and Frost text resize locally

The current Anvil, Forge and Frost locks pin jterm_core at
`d509e59b7ce65097f976fb7180fffb2fb7045609`. That GTK observer exposes only
the current Shell grid. A regular locked build keeps this fallback. The
embedded Block, Chat and Unified terminals already own the APIs for paging.
The pinned Frost engine supports paging but drops combining marks and
joined emoji from the live rows when the desktop window is resized.

To include the new GTK Shell observer, its live Codex checks and Frost
text resize before a pin update,
use a local build directory and cached Cargo dependencies. These commands
run from the jterm_core checkout with Python 3.11 or later.

```bash
BIN=$(mktemp -d)
python3 scripts/sync-terminal-remote.py --check
python3 scripts/build-phone-apps.py --check
python3 scripts/build-phone-apps.py --output "$BIN" -j 4
python3 scripts/build-phone-apps.py --locked-only --output "$BIN/locked" -j 4
```

For each application the helper extracts a single locked crate into a
temporary directory. Anvil and Forge use `runtime_observer.rs`,
`runtime_shell.rs` and `pane.rs` in `crates/jterm_gtk_view/src`,
with all siblings resolved at the original Git pin. Frost uses
`crates/jterm_engine/src/grid.rs` and `screen.rs`. Its native text path
preserves complete clusters when moving primary rows to history and resizing
both grids. Cropped wide glyphs are discarded with their annotations.
The original scalar mode keeps its previous behavior.

The helper compares package identities, dependency edges and features
from Cargo metadata. Each path override is scoped to that Cargo command.
The source checkouts and lockfiles are unchanged. The binaries `$BIN/anvil`,
`$BIN/forge` and `$BIN/frost` have matching `*.build.json` receipts with
commits, source, patch, adapter and lockfile hashes, and the exact binary
paths and hashes. Select individual applications with repeated `--app`
arguments. To verify both the engine and the Iced renderer during a local
Frost build, add `--test-frost`. The renderer check needs the new engine
and is excluded from a regular locked test run.

## Measuring frame projection

Run the following command from Ember to compare both paths in one process.
It reports median time per 96×240 frame, including the revision calculation,
for short prompts and dense ASCII logs. It excludes networking and UI work.

```bash
cargo test --release --locked --lib compare_plain_projection -- --ignored --nocapture
```

## Phone key combinations

The phone can send **Shift+Left** as `{"kind":"chord","key":"left","shift":true}`.
The three optional boolean fields `shift`, `ctrl` and `alt` describe one
press. The base is a navigation or editing key, `space`, `f1` through
`f12`, or one unshifted ASCII key on a US keyboard. The adapter resolves
Shift and retains the physical base for Kitty. The owner chooses the bytes
for its current mode, including application cursor, backarrow, Kitty and
xterm modifyOtherKeys. Each chord uses one PTY admission. There is no
remote modifier latch, arbitrary escape payload or retry after a lost reply.

Each controlling broker probes `jterm-chords-v1` with the original v1
Read grammar. Only that probe may return the optional `chords` list of
writable pane IDs alongside the existing Workspace fields. The list is
independent of permission to launch windows or tabs. Brokers recheck
ownership and capability before dispatch. The phone request must include
the current `alternate` value, view, generation and sequence. Older peers
can continue using `Input::Key` with their existing preset keys.

## Native windows and tabs

The `jterm-open-v1` catalog probe uses a legacy-compatible Read. An owner
answers with a Workspace containing its ordinary panes and the IDs of panes
that can serve as native tab anchors. The host supplies the installed,
selected applications for new windows even when no panes are running.
Old peers keep their normal catalog and never receive Open. Both sides
of a standalone relay require `--allow-input --allow-open`. Managed access
uses `jterm-phone open on` for the current writable pairing only.

Open selects either an application for a new window or an existing pane
for a new tab in that owner. Start is one of Shell, Block, Unified, Chat,
Codex or Agy. No browser path, command line or synthetic input is accepted.
The host starts windows in the user's home directory. A native owner
resolves the selected local directory when adding a tab. Check the live
connection, write permission and deadline again before committing the
request on the UI thread, including callbacks from a web renderer.

The browser submits the latest catalog revision and shares a sequence
counter with input. Opened identifies the exact fresh pane. Started
identifies the app and PID whose first pane will appear in the catalog.
Unconfirmed never triggers an automatic retry. A late acknowledgment
cannot redirect the browser after the sheet has closed.

To run all 60 combinations with real apps and two CLI fixtures, follow
the setup in JWM's `scripts/test-remote-terminal-pty.py` and run
`python3 ../jwm/scripts/test-remote-terminal-open.py --bin-dir "$BIN" --matrix`.
Keep `jsh` in PATH for Aether's integrated modes. Add `--jwm PATH --lock`
to exercise the lock on the isolated X11 display.

## Codex activity and touch checks

The broker tries `jterm-chords-v1`, `jterm-open-v1` and `jterm-codex-v1` before falling back
to paged or legacy catalogs. Only a negotiated Read asks for Codex controls. Full and delta
frames carry the same optional metadata and revision. The gateway checks
the seen view before dispatch. The owner rechecks the live grid and
foreground program when admitting the input. Without these capabilities,
ordinary viewing, single-line input and PgUp/PgDn remain available.

JWM's `scripts/test-remote-terminal-pty.py` accepts `--codex PATH` and
`--jwm PATH` together with `--bin-dir DIR`. The real CLI uses a fresh home
and a loopback-only fixture inside a private namespace. Add the following
options in separate runs with a local Chromium and Python Playwright.

* `--codex-activity --codex-view fullscreen` expands nested native activity,
  collapses it, sends one multi-line prompt and opens the slash menu.
* `--codex-activity --codex-view inline` checks a phone-only fold and
  verifies that the fold submits no input.
* `--codex-swipe --codex-lines 512` checks that each numbered line enters
  the phone viewport in both directions in the original layout.
* `--codex-swipe wrap --codex-lines 188` repeats the check with mixed
  line heights, repeated continuation text and abrupt changes in wrapping.
* `--codex-view inline --codex-lines 512 --aether-scrollback 4096` reads
  retained primary-screen history with narrow desktop splits.

## Phone page and incremental frames

The browser opts into row references only when the gateway advertises
`delta` at pairing. The gateway stores one index of row fingerprints for
the current view. A delta carries the previous revision and all new frame
metadata. Each row is either a full run array or an index into the previous
frame. Reuse requires matching owner, view, revision and generation. A
missing base requires a fresh read. The browser can freeze this bounded
projection for local search.

When pairing advertises `history`, the primary screen can include a
`history_cursor` in a full or delta frame. To read older rows, freeze that
frame and send `POST /history` with its `machine`, `pane`, `view`,
`generation` and `cursor`. A `history` response holds up to 96 rows,
oldest first, in the same masked text and color format. Prepend those rows
without moving the visible line. Use its next `cursor` to continue, or
stop on an empty value. A page may be shorter when a text or paint budget
fills. The terminal's own row and byte limits determine how far back the
phone can read. The alternate screen never exposes primary history.

The gateway keeps only issued continuation tokens for the current view.
It accepts a visible live cursor and one overlapping poll, then retains
up to 1024 recent page tokens for re-reading. Entering history discards
the live write lease. A late conditional live poll for a view in history
returns `busy` and leaves the walk intact. To resume, use a new view or
an explicit full read with an empty `known` before enabling input. A
`busy` page can be retried. After `expired`
or a lost owner, start from a new live view.

Each process or relay hop negotiates paging independently. A v1-compatible
catalog probe gets the initial catalog from a current peer. An old peer
returns `invalid`, then receives a normal list and its existing frame
grammar. It never receives a page request or the new frame field.

When the pairing response advertises `catalog`, the phone includes
`X-JTerm-Catalog: 0` in its first `POST /list`. It sends the returned
revision on subsequent polls in the same session. A matching revision
returns HTTP 204 with no body. An owner change, new label, different write
permission or a different set of panes invalidates the snapshot. The gateway
authenticates every request and checks the live owner before every write.
Omitting the header preserves the original full-list response.

For a GUI-independent UI check with Python Playwright and Chromium, run
`python3 ../jwm/scripts/test-remote-phone-terminal.py` from the core root.

## End-to-end tests

Point `BIN` at a flat directory of actual Linux executables named `anvil`,
`forge`, `ember`, `frost`, `aether` (or `tauri-terminal-lab`) and `jwm-remote`.
The harness starts and stops the workspace host for each terminal. It uses
a private D-Bus without activation, fresh home and runtime directories, a
private display and loopback-only ports by default. The X11 suite needs
Xvfb and xauth. The tab suite uses xdotool on its own Xvfb. The Wayland suite
uses headless Sway with Xwayland disabled. It uses `swaymsg` on the private
IPC socket to hide one Ember window before connecting the writable broker,
so reading and sending input must work without compositor frame callbacks.
The optional browser suite uses
Node, a locally installed Playwright and its Chromium build. The independent
WebKit test needs Python GObject introspection for GTK 3 and WebKit2 4.1.

```bash
test_script=scripts/native-terminal-remote-smoke.py
python3 scripts/terminal-history-smoke.py --bin-dir "$BIN"
python3 scripts/terminal-history-smoke.py --bin-dir "$BIN" --cards --gtk-locked-dir "$BIN/locked"
python3 scripts/terminal-history-smoke.py --bin-dir "$BIN" --resize-frost
python3 scripts/terminal-history-smoke.py --bin-dir "$BIN" --exit --cards-eviction
python3 scripts/terminal-history-smoke.py --bin-dir "$BIN" --wayland-hidden
python3 "$test_script" --bin-dir "$BIN"
python3 "$test_script" --bin-dir "$BIN" --browser
python3 "$test_script" --bin-dir "$BIN" --keyboard-modes --browser
python3 "$test_script" --bin-dir "$BIN" --browser --latency-samples 30
python3 "$test_script" --bin-dir "$BIN" --webkit
python3 "$test_script" --bin-dir "$BIN" --tabs
python3 "$test_script" --bin-dir "$BIN" --backend wayland
python3 "$test_script" --bin-dir "$BIN" --netns --browser
for mode in shell block chat unified; do
  python3 "$test_script" --bin-dir "$BIN" --mode "$mode" || exit 1
done
```

The history test populates all five PTYs before the brokers start, reads
each through the private relay, then appends output during review. It checks
exact row order, colors, combining characters, concealment, alternate-screen
boundaries, write isolation, late polling, full native scrollback rings and
a walk that outlives the GTK observer and input lease. Pass
`--legacy-dir DIR` to add cross-version checks against a previous release
of `jwm-remote` and `ember`, plus `frost` if present. With `--cards`, the test starts Block, Chat and
Unified shells in both GTK applications. The phone freezes the first
command's output, waits for its grid reset, reads those exact rows, then
reads the completed command and the next one together. With
`--gtk-locked-dir DIR` it repeats those command checks against the
`--locked-only` builds and verifies the live-only Shell fallback.
The optional `--resize-frost` test uses xdotool on its own Xvfb window.
It checks the same numbered, styled rows and joined emoji across three
physical desktop resizes with a read-only phone.
With `--exit`, the test ends each private PTY during a history read. It
checks that the old cursor and write lease stop working, that a closed
pane disappears and that Aether's retained transcript stays read-only.
With `--cards-eviction`, it also runs the GTK command checks, exceeds
the cache with one long command and 52 small ones, and reconnects the
workspace host. Block and Chat drop old cards. Unified retains its live
terminal scrollback across the reconnect.
The optional `--wayland-hidden` test first queues eight screen switches
each in visible Ember and Frost windows on X11. An Enter from the previous
screen must be refused after each switch, even before a fresh frame request.
The test then keeps the primary screen and changes only the cursor-key mode.
It waits for a cursor position report after each mode change, then sends Up
without requesting another frame. The PTY must receive exactly one correctly
encoded arrow in each mode.
The test then moves Ember to a hidden Sway workspace.
It checks the first successful frame after new output and alternate-screen
transitions and reads back 2036 numbered rows including a large burst.
While the phone is frozen, another 65,536 lines must complete without
further polls and invalidate the old cursor. The test then sends Up
after short, spaced writes ending in a cursor-key mode change.
It verifies both PTY byte sequences and that a final key is refused after
the child exits.

Pass `--relay-binary PATH` to use an existing phone-capable JWM relay server.
The optional Xvfb `--netns` test uses unprivileged user and network namespaces,
Python 3.12+, iproute2 and util-linux. The phone, the gateway, each of the
three hosts and the relay get separate networks. There is no default route
or direct client route. Only the relay has access to both the registration
and HTTPS networks. No network configuration of the real machine is changed.

Raw tests compare the exact PTY bytes at each destination, including all 24
named keys and, without `--browser`, maximum-length input. With
`--keyboard-modes` they also check Shift+Left, stacked modifiers, function
keys, printable keys and negotiated mode changes. Add `--browser` to tap
the chord controls and verify the bytes at each receiving PTY. They reconstruct
incremental frames and check that a reconnect keeps the PTY but invalidates
the original input generation. Bash tests wait for the native prompt before
submitting a command once and check its output after the next prompt.
For Aether's integrated modes the fixture provides a private `jsh` launcher
that starts Bash with the same OSC 133 markers as the other four terminals.
It does not modify the user's shell or test jsh itself.
Browser tests cover paused search, UTF-8 byte counts, pinned navigation,
a deliberately lost acknowledgement, a full-screen application, a narrow
viewport, a read-only host, a complete relay restart and revocation.
WebKit additionally checks gateway restart with a saved browser and
re-pairing when the permission scope changes.
Use `--screenshots DIR` with `--browser` to save the isolated test pages.

With `--latency-samples`, the touch-enabled Chromium client sends a unique
line per sample and verifies the exact total bytes received by each PTY.
It reports per-app p50/p95 times from the send button's click event to the
end of the input HTTP response and to the echoed text reaching the DOM.
Both use the browser's monotonic clock. These measurements cover the test
relay and native applications. They exclude the handset keyboard, physical
display, and real Wi-Fi or mobile network conditions.
