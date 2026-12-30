# JTerm Remote adapter

This is the source shared by the five Linux frontends and the JWM phone
broker. The adapter is compiled by each frontend. The toolkit-independent
jterm_core library gains no GTK, Tauri, browser, server or relay dependencies.

## Ownership

* `wire.rs` defines a bounded, length-prefixed JSON protocol for a local Unix
  stream and the matching JWM relay records. Only list, conditional frame
  read and typed input operations exist. Up to 4000 UTF-8 bytes and the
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
* `gtk.rs` supplies the GTK main-context handoff for Anvil and Forge.
  The shell runtime uses a temporary observer of the published grid. Block
  and Chat also retain a small masked tail of visible, recently completed
  cards during the current broker connection. No archive is reopened.
* Ember and Frost wake their native event loops and encode keys with the
  terminal's keyboard modes. Aether services jobs on the local sessions
  worker. A normal tab switch can retain a healthy local writer. Explicit
  detach, recovery or a retired generation cannot reuse it.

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
python3 scripts/sync-terminal-remote.py
python3 scripts/sync-terminal-remote.py --check
```

The copies live under `vendor/terminal_remote`. Only the two GTK frontends
need `gtk.rs`. JWM consumes just the wire definitions under
`src/remote/relay/terminal/wire.rs`. Keep the copied sources valid under both
Rust 2021 and 2024 formatting. The phone UI and the HTTPS, pairing and broker
code are in JWM's `tools/phone/terminal` directory.

## Measuring frame projection

Run the following command from Ember to compare both paths in one process.
It reports median time per 96×240 frame, including the revision calculation,
for short prompts and dense ASCII logs. It excludes networking and UI work.

```bash
cargo test --release --locked --lib compare_plain_projection -- --ignored --nocapture
```

## Phone page and incremental frames

The browser opts into row references only when the gateway advertises
`delta` at pairing. The gateway stores one index of row fingerprints for
the current view. A delta carries the previous revision and all new frame
metadata. Each row is either a full run array or an index into the previous
frame. Reuse requires matching owner, view, revision and generation. A
missing base requires a fresh read. The local and relay v1 protocols stay
unchanged. The browser can freeze this bounded projection for local search.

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
python3 "$test_script" --bin-dir "$BIN"
python3 "$test_script" --bin-dir "$BIN" --browser
python3 "$test_script" --bin-dir "$BIN" --browser --latency-samples 30
python3 "$test_script" --bin-dir "$BIN" --webkit
python3 "$test_script" --bin-dir "$BIN" --tabs
python3 "$test_script" --bin-dir "$BIN" --backend wayland
python3 "$test_script" --bin-dir "$BIN" --netns --browser
for mode in shell block chat unified; do
  python3 "$test_script" --bin-dir "$BIN" --mode "$mode" || exit 1
done
```

Pass `--relay-binary PATH` to use an existing phone-capable JWM relay server.
The optional Xvfb `--netns` test uses unprivileged user and network namespaces,
Python 3.12+, iproute2 and util-linux. The phone, the gateway, each of the
three hosts and the relay get separate networks. There is no default route
or direct client route. Only the relay has access to both the registration
and HTTPS networks. No network configuration of the real machine is changed.

Raw tests compare the exact PTY bytes at each destination, including all 24
named keys and, without `--browser`, maximum-length input. They reconstruct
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
