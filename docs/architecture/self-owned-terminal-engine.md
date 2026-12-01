# Self-owned terminal engine: incremental migration

This work follows the revised architecture: Rust owns terminal semantics and a
future Tauri frontend draws Rust-produced views with a custom renderer. There is
no xterm.js dependency or alternative VT parser in the WebView.

## Baseline and ownership

The [current terminal capability inventory](../terminal-plan/README.md) records
production routes and profiles at the December 1 source baseline. The
migration notes below preserve earlier execution phases.

`family-baseline.json` records the inspected source revisions, not a claim that
new candidates are releasable together. Preserve each consumer's release pin
until the shared candidate is published and the exact consumer revision passes.

`family-release-2026-11-22.json` captures the post-plan Git baseline, all
tracked Cargo lock hashes and the seven production lock graphs. Verify the
baseline with `python3 scripts/terminal-family-release.py --verify
docs/architecture/family-release-2026-11-22.json`. Run with
`--require-common-core` to require every production lock graph to resolve to
the recorded core commit. The checker reads committed Git objects. Native
tests, platform coverage and upgrade evidence are separate release inputs.

For the published 2026-11-26 release, fetch the six exact public revisions
named in `family-release-2026-11-26.json` into sibling checkouts called
`jterm_core`, `aether`, `anvil`, `ember`, `forge` and `frost`. No branch
checkout is required. Run:

```sh
python3 scripts/terminal-family-release.py --root /path/to/checkouts \
  --verify docs/architecture/family-release-2026-11-26.json
```

This verifies the six release trees and all seven production lock pins against
the published shared core. It does not fetch Git objects, load native
acceptance receipts, compare binaries, verify the NAR hash, or run native
scenarios. It reports each validation candidate's separate local availability
and never labels the recorded acceptance as verified. Keep the original
acceptance record, not the verifier's source-only output, as the release
attestation.

### Eva family baseline

`family-eva-baseline-2026-11-30.json` captures the five hosts, coordinator,
core and jagent from immutable Git objects. It records every locked Eva and
jagent source separately, hashes vendored crate trees and adapter entry
files, and lists the features requested by each host. The capability matrix
records source wiring. Native and live API acceptance need their own receipts.

Capture a candidate from clean sibling checkouts at the intended revisions.
The target selects Cargo's default resolved graph for that platform, including
its test dependencies. These checks resolve packages without compiling apps.

```sh
python3 scripts/terminal-family-release.py --eva \
  --resolve-for x86_64-unknown-linux-gnu > eva-candidate.json
python3 scripts/terminal-family-release.py --verify eva-candidate.json
```

Use `--require-common-core` when verifying a candidate with a common core
pin. The historical baseline contains four older Rust frontend pins, so
verify it without this option. The **Verify Eva family release inputs**
workflow checks out the candidate's recorded commits and compares the
locked graph and vendor digests before a coordinated pin promotion.

### Joint candidate from working trees

Freeze current tracked and unignored source files in an isolated sibling
checkout directory. The freeze records both the existing Git revisions and the
exact working trees, including uncommitted source. Candidate Git state and
build artifacts live inside that isolated directory. Run all seven terminal
targets through the effective-graph check.

```sh
candidate="$PWD/../target/eva-plan-evidence/family-candidate"
python3 scripts/terminal-family-eva-candidate.py freeze "$candidate" --root ..
for target in anvil forge ember frost aether aether-session aether-bridge; do
  python3 scripts/terminal-family-eva-candidate.py build "$candidate" "$target"
done
python3 scripts/terminal-family-eva-candidate.py verify "$candidate"
```

The Cargo runner substitutes every shared core package in each private lock
graph. It rejects Git or duplicate core packages in the effective graph and
runs the recorded check with that graph locked. The receipt retains the
effective lock, resolved core features, output log and any executable hashes.
GTK checks use the app's Nix development environment. The same command accepts
`jcompaniond`, `jterm-sessiond` and `jwm` as support targets. Build release and
fixture artifacts from the same frozen inputs as needed by each probe.

```sh
python3 scripts/terminal-family-eva-candidate.py build "$candidate" forge \
  --variant production --action build
python3 scripts/terminal-family-eva-candidate.py build "$candidate" jcompaniond \
  --variant fixture --action build
```

Development checks have separate receipts. Production uses Cargo's release
profile with debug assertions off. Fixture builds use the dev profile with
debug assertions on and omit debug symbols and incremental state so identical
runtime inputs can reproduce the same executable across checkout paths. Each
observation still binds to the executable's original SHA-256. Native
observations bind to the production terminal
and WM binaries and the fixture coordinator. Local IPC observations bind to
fixture binaries. Live API observations bind to production binaries.
The runner preserves executables next to their receipts under `bin/`. Use
`--target-cache` to reuse a scratch Cargo cache when freezing a later candidate.
Use `--disposable-target` for sequential builds with limited disk space. It
removes each build's private cache after preserving its binaries, lock and receipt.
Keep the candidate and observation paths on persistent storage for measurements
that outlive an interactive shell.

`verify` writes `joint-release.json` and exits nonzero until every required
scenario is accepted. It checks the frozen inputs and evidence bytes. Add
`--live-root ..` to require the active checkouts to still match the freeze.
Use `record-case` with a matching named structured report. The generic
report schema is `eva-candidate-probe/v1`. It includes a `scope`, a `cases`
map of exact IDs to `passed` or `failed`, and `binary_sha256` keyed by the
target labels above. The verifier validates the scope for each case.
The Aether X11 reports also support their directly observed sizing, input and
presentation results. A report from a different executable can be retained
for comparison and leaves the requested scenario unaccepted.
The GTK Wayland layout probe supplies native width and primary-output scale
cases plus the two-output round trip. The gate retains the physical output
PNGs next to the report and checks their dimensions and hashes. Run the
probe with `--grim` to capture them. For Sway geometry and output moves, the
gate binds the production frontend and fixture daemon and checks the observed
Sway process identity, executable hash and native `xdg_shell` display.
The [graphical relogin probe](../../../jcompanion/tests/native_eva_graphical_relogin.py)
closes Forge with a native retirement receipt and starts a new X11 server, JWM,
session bus and coordinator with the retained private profile. It checks the
companion identity, new authority epoch, and the saved provider mode through
the graphical controls. JWM process re-exec has its own native probe.
The [graphical API probe](../../../jcompanion/tests/native_eva_graphical_api.py)
checks one native Responses dialogue with the production Forge, JWM and daemon.
It uses an existing owner-only credential file reference and a private $0.002
local budget. The report retains the visible reply proof and settled usage.

### Aether production assets and five native hosts

Aether production builds stage the frozen `package-lock.json` with `npm ci
--offline --ignore-scripts`, then run the same `scripts/bundle-frontend.mjs`
as Aether's `scripts/build-release.sh`. The returned `TAURI_CONFIG` is passed
to the locked Cargo build so the official bundled `index.html` and `aether.js`
reach the Tauri asset context. The production receipt records the Node lock
digest, Tauri config, asset hashes and executable SHA-256. The bridge's release
executable is built separately.

```sh
python3 scripts/terminal-family-eva-candidate.py build "$candidate" aether \
  --variant production --action build --disposable-target
python3 scripts/terminal-family-eva-candidate.py build "$candidate" aether-bridge \
  --variant production --action build --disposable-target
sha256sum "$candidate/builds/aether/production/bin/tauri-terminal-lab" \
  "$candidate/builds/aether-bridge/production/bin/aether-terminal-host"
```

Run the five native executables in one isolated X11 session. Set `jsh` to the
real shell executable used by the fixture. The probe uses the frozen Aether
WebKit browser fixture to load the embedded page and open a real local shell.
It verifies sampled native frames, distinct window bounds, the prior owner's
exact retirement token and the same companion ID throughout the round trip.

```sh
XDG_SESSION_ID=eva-native-test python3 "$candidate/source/jcompanion/tests/native_windows.py" \
  --family --frame-sync --shell "$jsh" \
  --wm "$candidate/builds/jwm/production/bin/jwm" \
  --daemon "$candidate/builds/jcompaniond/fixture/bin/jcompaniond" \
  --host "forge=$candidate/builds/forge/production/bin/forge" \
  --host "aether=$candidate/builds/aether/production/bin/tauri-terminal-lab" \
  --host "anvil=$candidate/builds/anvil/production/bin/anvil" \
  --host "ember=$candidate/builds/ember/production/bin/ember" \
  --host "frost=$candidate/builds/frost/production/bin/frost"
python3 scripts/terminal-family-eva-candidate.py record-case "$candidate" \
  native.five_hosts_unique_body_and_frozen_owner /tmp/eva-native-EXACT_RUN/report.json
```

The probe prints its report path, including the Aether page URI, module entry,
and observed local shell transport. `record-case` preserves that report and its
sampled PNGs alongside their hashes. The binary hashes in the structured probe
must match the selected candidate profiles before the case can be accepted.

The initial freeze's Aether production receipt is at
`/tmp/eva-family-candidate-2026-11-30-initial/builds/aether/production/receipt.json`.
Its `tauri-terminal-lab` SHA-256 is
`36a5bc77845a5df98b7db3118b6f898db0818681375bddc4058561c8f0ce4145`.
A private X11 run loaded `tauri://localhost/aether.js` and opened a writable
local PTY even with the build's frontend directory temporarily unavailable.
The five-window evidence is `/tmp/eva-native-o3ezweun/report.json` and its
23 PNG samples. The other four frontends and JWM in that run used historical
binaries, so this evidence has limited candidate coverage.

The staging directory for Debian packaging needs the frozen Aether checkout
and its Node dependencies. Keep the official CLI isolated from the source
fingerprint by creating a private copy. `test-linux-deb.py` requires Python
3.11 or newer, `fakeroot`, and the runtime GTK/WebKit libraries.

```sh
packager=$(mktemp -d)
cp -a "$candidate/source/aether/." "$packager/"
(cd "$packager" && npm ci --offline --ignore-scripts --no-audit --no-fund)
package=$(bash "$packager/scripts/package-linux-deb.sh" \
  "$candidate/builds/aether/production/bin/tauri-terminal-lab" \
  "$candidate/builds/aether-bridge/production/bin/aether-terminal-host" \
  "$candidate/packages/aether/production" PACKAGE_VERSION)
sha256sum "$package"
python3.12 "$packager/scripts/test-linux-deb.py" "$previous_deb" "$package" > deb-rehearsal.jsonl
tail -n 1 deb-rehearsal.jsonl > deb-rehearsal.json
python3 scripts/terminal-family-eva-candidate.py record-case "$candidate" \
  distribution.aether_linux_deb_install_rollback deb-rehearsal.json
```

Keep the baseline Debian archive in `$candidate/packages/aether/historical`.
The joint verifier matches both Debian SHA values and the installed binaries
from the private `dpkg` rehearsal to the preserved build artifacts. The
initial freeze passed the test with local versions `0.0.1` and `0.0.2+eva.1`.
Its `production/` package SHA-256 is
`e46072f18fd38d2d8b4ff2bba1576e08c053724eafe7d9c2ffbec44f3abf36d2`.

### Remaining measurements and release evidence

| Gate | Reproducible entry and evidence needed |
| --- | --- |
| Terminal input P95 increment below 1 ms | Run the [X11 key-to-pixel witness and observer](../../scripts/terminal-performance/README.md#x11-key-to-pixel-companion-probe) on the same machine and fixed 120×40 grid for each production frontend with Eva enabled and disabled. Preserve raw samples and executable SHA values. The Aether ABBA experiment collected 150 samples per arm and measured +9.435 ms pooled P95. The failed observation is bound to the binaries used in that experiment. |
| Provider latency by role | `python3 tests/live_model_timing.py --binary PRODUCTION_DAEMON --profile PRIVATE_PROFILE --samples 5 --roles fast work deep --report TIMING.json --live` in jcompanion records first non-empty SSE text and completed transport P50 and P95. Register `api.fast_latency_p50_p95`, `api.work_latency_p50_p95`, and `api.deep_latency_p50_p95` individually. Earlier builds yielded five Quick and Work samples and one successful Deep sample. Deep and the exact candidate still need complete samples. Larger inputs, warm cache and varied network conditions need their own measurements. |
| Desktop restart | `XDG_SESSION_ID=eva-native-test python3 tests/native_jwm_startup.py --restart-only` in jcompanion exercises a private real JWM re-exec with explicit `--daemon`, `--wm`, `--shell` and one `--host`. Forge and Anvil recovered with real retirement and new epochs. `--restart` exercises the four Rust hosts and then re-execs JWM. The graphical-session restart and credential result remain separate acceptance evidence. [JWM X11 probe and observations](../../../jwm/docs/x11-frame-feedback.md#reproduce-the-native-smoke) |
| Native feedback and static drawing | Measure click and cancellation through the first locally presented feedback frame at P95 ≤100 ms, and local fact delivery through presentation at P95 ≤150 ms both at idle and during compilation output. Count additional animation frame submissions with the body static or hidden. Full paired timing and static-frame counts remain open. |
| Idle CPU and daemon memory | Run jcompanion's `tests/native_eva_idle.py --seconds 600` for each Rust frontend and Aether's `scripts/test-x11-companion.py --idle-sample 600` with and without Eva. The CPU target is below 0.5 percentage points of one core. Run `tests/eva_daemon_soak.py --seconds 28800` with the exact fixture daemon. The memory gate applies the 100 MiB peak increment limit and the soak probe's 1 MiB jitter tolerance between the last two quartile medians. Prior observations and their limits are in the [Eva evidence log](../../../jcompanion/docs/evidence/eva-plan-2026-11-30.md). |
| Dependency and trust boundaries | Run `bash scripts/security-audit.sh` in jterm_core with its pinned `cargo-audit` and current advisory/index data, and check each candidate `effective.Cargo.lock`. Associate the daemon credential, strict protocol, scope, revocation and Aether WebView negative cases with the candidate SHA through the [local evaluation entry](../../../jcompanion/tests/eva_plan_evaluation.py). Static supply-chain results, simulated tests and live credential observations retain their distinct scopes. |
| Distribution | Preserve the candidate `joint-release.json`, production artifact SHA values and package receipts. For Debian testing, Aether's `scripts/package-linux-deb.sh DESKTOP_BINARY SSH_HOST_BINARY OUTPUT_DIRECTORY` packages the two preserved binaries and `scripts/test-linux-deb.py PREVIOUS CANDIDATE` exercises private install, upgrade and rollback. Published pins, packages and deployment are separate from the working-tree gate. |

The performance gate recomputes the result from observations.

- Terminal input uses scope `paired_native_performance`. Place two raw witness
  reports in `eva_off` and `eva_on`, or set `input_runs` to the ordered arms.
  Each arm has `eva_enabled` and the original witness report in `probe`.
  ABBA preserves four runs and pools the two runs of each mode.
- Rust idle CPU uses the direct output of `tests/native_eva_idle.py`. For
  Aether, use scope `paired_native_performance` with the two full X11 idle
  results in `idle_runs`. CPU evidence includes clock ticks, exact process
  SHA and start identity, and at least 600 seconds in each arm. The verifier
  calculates the increase from raw counters for the measured frontend PID.
- Daemon memory accepts the complete direct report from `tests/eva_daemon_soak.py`.
  It checks observed timestamps, sustained synthetic dialogue and memory
  samples on the exact fixture binary.
- Native feedback timing uses scope `native_timing`, `clock` set to
  `CLOCK_MONOTONIC`, `event_kind` set to `click`, `local_fact` or `cancel`,
  and `workload.kind` set to `idle` or `compile_output`. For compiler output
  preserve `started_ns`, `ended_ns` and `output_lines`. Each `native_samples`
  item contains `event_id`, `event_ns` and a correlated `frame` with `event_id`,
  `presented_ns`, `surface_id`, `serial` and the actual presentation protocol.
  Cancellation timing uses the candidate fixture coordinator with the native
  production frontend. First-response API timing has its own scope.
- Animation uses scope `native_animation`, `clock` set to `CLOCK_MONOTONIC`
  and an `animation_sample` with `mode` set to `static` or `hidden`. It carries
  `counter` set to `eva_animation_submissions`, the observation's `started_ns`
  and `ended_ns`, and `submissions_before` and `submissions_after`.

`jcompanion/tests/native_eva_latency.py` drives the six GTK cases once the
candidate frontends include the opt-in native latency observer. It checks
the receipt for the exact state and frame in a private JWM X11 session.

```sh
XDG_SESSION_ID=eva-native-test python3 -B "$candidate/source/jcompanion/tests/native_eva_latency.py" \
  --app forge --case fact-compile --samples 20 --fact-clock workspace_commit_return \
  --binary "$candidate/builds/forge/production/bin/forge" \
  --wm "$candidate/builds/jwm/production/bin/jwm" \
  --daemon "$candidate/builds/jcompaniond/production/bin/jcompaniond" \
  --workspace-binary "$candidate/builds/jterm-sessiond/production/bin/jterm-sessiond" \
  --report fact-compile.json
python3 scripts/terminal-family-eva-candidate.py record-case "$candidate" \
  performance.forge.fact_visible_compile_output_p95_at_most_150ms fact-compile.json
```

The task probe sends a prepared draft to the real local workspace host and
uses the first native frame of the changed attention badge.
`--fact-clock workspace_commit_return` starts the measurement when the host
returns from the successful SQLite commit and can serve the fact. The gate
requires the matching Workspace commit trace and original task identity and
sequence. The report retains the request time and both commit bounds. Reports
without this selector retain the existing bounds-based decision. The stress case
forwards real compiler diagnostics into the terminal PTY during sampling.
Use the fixture daemon for `--case cancel`. Each run emits one independent
case result or a diagnostic with the evidence it was able to collect.

### Early migration responsibility snapshot

| Component | Retained responsibility |
| --- | --- |
| jterm_engine | Extracted pure terminal primitives; eventually incremental VT state, modes, input encoding and ordered effects |
| jterm_runtime | Wake, process observation, and Unix termination and reaping primitives |
| jterm_core | Product policy, application records, Agent Workspace, persistence, Vim9 |
| Ember/Frost adapters | Current live parser and business integration until each extracted lane is verified |
| Forge/Anvil adapters | Existing GTK/VTE path until a shared-view GTK widget is separately validated |
| Frontend renderer | Paint, platform input, IME placement, focus and UI-local caches |

Do not make jterm_engine depend on jterm_core: that would pull Agent, companion,
storage and runtime dependencies into the bottom layer. Moving a type is not the
same as moving ownership of the state machine.

## Initial candidate

1. Introduce a shared scheduling-only `runtime_wake::WakeSink`.
2. Ember's shell I/O workers receive that handle, not an egui context. Only the
   frontend adapter knows how to call `request_repaint`. Queue capacity, blocking
   send behavior, exit-tail ordering and single-child-reaper behavior stay as-is.
3. Forge wraps its existing coalesced eventfd notifier in the same handle. The
   descriptor-pressure polling fallback remains timer-driven with a no-op sink.
   This is a wake boundary, not extraction of the complete GTK-owned PTY class.
4. Extract existing pure terminal primitives incrementally into jterm_engine and
   re-export into production adapters. Retain actual producer/parser tests; a
   new parallel toy parser cannot establish behavior parity.

Wake callbacks must be nonblocking, thread-safe and non-panicking. Publish data
before waking and do not hold queue locks while calling the sink. Wakes may
coalesce; payloads may not. The sink does not own cancellation or a process.

## Native PTY startup ownership

The Unix runtime owns the master and child wait from PTY allocation through
the exec handshake. Ember and Frost prepare their own command and restore
policy before starting this launcher. Aether and GTK standalone sessions use
the same handshake and adopt the owned master into the existing kernel-bound
session reaper before starting I/O workers.

The child reports the failing setup stage and errno on a private pipe. A
program that execs and exits immediately retains its actual exit status.
Registration failures retain the exec-confirmed phase because the command
may have had effects. Ember and Frost retry a saved session in the default
directory after a confirmed directory failure.
An external fatal signal can close the pipe between the exec marker and the
syscall. The recovery policy treats an unclassified launch failure as
ineligible for a directory retry.

The ordinary standalone profile preserves argv, the supplied environment and
relative PATH resolution against the child directory. It closes ambient
descriptors and resets the inherited signal mask. Anvil's bundled Bash
explicitly inherits its sealed startup script and private identity channel.
Both profiles use the same standalone transport with an owned native master.
GTK hosted attachments use that transport for the local relay. The Session
Host launches provider and validation PTYs through the same allocator and exec
handshake. It admits the runtime leases and any native handoff grant descriptors
explicitly, then gives its existing supervisor the exclusive child wait.
Validation enters the pinned directory by descriptor. The Host registers the
lease after the I/O worker starts and drains the bounded exit tail before
publishing the terminal result.

### Persistent session I/O

The Session Host gives the native master and exclusive child wait to
`SessionActor`. Its Workspace coordinator owns the durable lease, attachment
epoch, raw capture and recovery screen. The actor handles the PTY reads,
nonblocking writes, window size and group supervision. Detach releases the
view while admitted input and background output continue. Stop retires input,
sends TERM to the owned group and escalates after two seconds.

The hosted FIFO admits 64 KiB of user input and 64 KiB of protocol replies,
with 16 of its 128 entries reserved for replies. Each attachment can have one
decoded input awaiting admission. User and paste frames are capped at 16 KiB.
An input expires after ten seconds in the FIFO, and a write without progress
expires after ten seconds. Reviewed Aether paste is one logical frame.
If it has started when Stop retires it, the writer gets a bounded attempt
to send the remainder of the closing marker. The Host reports an incomplete
paste when that attempt fails.

The Session Host applies output to the shared engine and owns replies while
detached or serving an Aether viewport. It encodes key, text and paste requests
using the same live terminal modes. Aether receives an immutable paint
snapshot or exact-base delta, with one frame in flight until acknowledgement.
An outstanding frame can be acknowledged after the provider exits, before
the Host offers the final viewport.

Raw terminal attachments receive a bounded ANSI compatibility snapshot and
the live PTY stream. The attached legacy terminal answers its queries through
that stream. The Host retains the compatibility replay and the raw output
budget for these consumers and for task verification output.

## Initial host-context seam (Ember)

`TerminalState::new_with_host_context` accepts an owned hostname and trusted
notification application name. The existing `new` constructor resolves local
host inputs once at construction; OSC 7 and OSC 9/777 parsing no longer reads
the environment, filesystem or global application identity. RIS carries the
same context into the reset state. Explicit context tests exercise two hosts,
local/remote OSC 7 behavior, title fallback, notification sanitization and caps.

This remains a seam in Ember's application-owned composite state, not relocation
of the full live terminal state into the engine. Clipboard policy and command
bookkeeping still belong to the application layer.

## Initial synchronized-output clock seam (Ember)

`SyncOutputClock` is constructor-supplied and used only for DEC 2026 start and
watchdog expiry. The existing constructors supply the real monotonic clock.
The explicit combined constructor accepts host context and clock; RIS preserves
both while clearing synchronized-output state. The timeout remains strictly
more than one second; backwards test readings conservatively count as zero.

This is not a universal terminal clock. Clipboard authorization still expires
against real time with its existing `>=` boundary. Command timestamps, command
durations and search deadlines are unchanged. No-sleep tests cover restart,
explicit cancellation, idle expiry, resize, reset, fragmentation, independent
instances, snapshot/dirty-row effects and separation from clipboard expiry.

## Live protocol state and input encoding (Ember)

`ProtocolState` is the single live owner of Ember mode bits, active/inactive
Kitty keyboard flags and bounded stacks, and global xterm keyboard settings.
Parser mutations, queries, reset and screen swaps use it directly. The engine
preserves Ember's all-u16 flags and 32-entry stack; the narrower existing GTK
keyboard policy in core remains distinct rather than being silently substituted.

Mouse encoding and GUI-neutral logical key/modifier encoding are engine
operations used by Ember. Platform command aliases, shortcut routing, page
ownership, IME key/text pairing and text spoof filtering stay at the GUI edge.
Production fragmentation snapshots retain separately named protocol lanes.

This completes that narrow protocol/input slice, not full VT parsing, live
screen/history ownership or a cross-frontend renderer.

## Live screen state in Ember and Frost

Ember stores its only live active/hidden grids and drawing state in ScreenState.
Engine row writes, wide edits, erasure and cursor operations return immediate
row effects with identity and distinct changed/printed spans. Host retains
structural scrolling/history/resize, graphics, row allocation and provenance.
Pre-extraction row goldens establish compatibility independently of new code.

The Frost candidate also stores both live grids and their drawing state in
`ScreenState`. Its grid adapter travels with the row identity revision when
the screens swap. The shared state holds cursor and saved cursor positions,
margins, deferred wrap, tab stops, charset, pen, and the current hyperlink.
Renderers read this state directly. Frost keeps its live DECAWM flag when it
restores the cursor drawing. The host owns Frost's alternate-screen settings,
projection, history admission, and effect delivery.

## Incremental parser ownership

Ember pulls one event at a time from the sole engine Parser and immediately
applies existing semantic handlers. UTF-8/ESC/CSI/string carry exists only in
engine. Independent original-scanner fingerprints cover 916 partition cases
across 69 lanes; references and capture provenance are kept with tests.
Semantic dispatch, width, graphics, clipboard and command ownership remain
host responsibilities. Completed direct OSC/DCS payloads retain existing cap
exceptions and oversized pending strings retain batch-dependent recovery.

## Acceptance gates

- Build and run jterm_engine tests without a GUI/display, PTY or Agent dependency.
- Run Ember production fragmentation, grid, scrollback, projection, selection and
  reflow tests after import changes. Compare bytewise and arbitrary chunk splits.
- Run Frost production parser fragmentation/cancellation tests after replacing
  any duplicated parser primitive. Differences in full engines remain explicit.
- Run core WakeSink tests and Ember shell event-publication tests.
- Run Forge PTY tests covering eventfd coalescing, shutdown, child reaping,
  descriptor-pressure fallback and tail output ordering.
- Use the family Cargo runner for local overrides, then separately validate
  released pins/locks after an explicitly authorized publication.
- GUI smoke tests still require the native dependencies and a real display.
  Vim/tmux, Chinese IME, pane switches during composition, mass output, resize,
  paste/backpressure and mode changes cannot be certified by pure unit tests.

Suggested local commands (dependencies must already be cached; runner is offline):

```
python scripts/family-cargo.py jterm_engine test
python scripts/family-cargo.py jterm_runtime test --features linux-pty,session-actor
python scripts/family-cargo.py aether-session test
python scripts/family-cargo.py aether-bridge test
python scripts/family-cargo.py aether test
python scripts/family-cargo.py jterm_core test --lib runtime_wake
python scripts/family-cargo.py ember test --lib terminal
python scripts/family-cargo.py ember test --lib shell
python scripts/family-cargo.py frost test --bin frost
python scripts/family-cargo.py forge test --lib pty
```

Check the actual targets available in each manifest before extending filters.
The runner uses private manifests/locks and requires sibling jagent for runtime
consumers. It must also mirror the engine sibling for consumers with path deps.

## Remaining milestones

1. Inject host identity and monotonic time; separate application command records
   and policy effects from live VT state.
2. Move live parser/grid/history/modes/input encoding under one engine authority;
   switch Ember production ownership and prove unchanged adapter behavior.
3. Resolve Frost differences with shared corpus and migrate its production path.
4. Add Tauri custom Canvas renderer: Rust controls cell spans, snapshots and
   deltas. Verify epochs, revision bases, bounded in-flight frames and resync.
5. Bind normalized key/text/paste/mouse/IME events to current view/focus identity.
6. Integrate existing Block/Chat, Workspace and Vim9 authority without duplication.
7. Replace GTK/VTE terminal areas with a common GTK renderer only after parity
   and real display tests. Anvil remains unchanged in this initial candidate.

Do not describe steps 2–7 as complete merely because initial primitives compile.

## Ember reset/query ownership

`semantics::dispatch_local` now owns Ember DECSTR and DECRQSS, with ordered
`GlobalBackground` and `Reply` effects applied before the next parser event.
Only no-prefix CSI with exactly `!` and final `p`, and DCS beginning exactly
`$q`, enter these handlers; other events retain transactional fallback. Legacy
DECSTR parameters remain ignored. The Ember policy retains cursor/grids/alternate
state, unrelated modes, Kitty state and host synchronized-output lifecycle.
Frost's distinct soft reset is not migrated and parser profile choice does not
make this dispatcher safe for Frost. RIS and host policy remain in the adapter.
Independent pre-extraction production snapshots remain immutable, including
per-partition search revisions; engine differential tests supplement them.

## Ember mode-query ownership

The same Ember-compatible dispatcher now handles DECRQM: final `p`, exactly `$`
as intermediate, and no prefix or `?`. It reads the original first/default-zero
parameter and emits the existing ordered `Reply` effect. Origin/insert booleans,
permanently-reset ANSI 20, and the legacy private-mode recognition table remain
unchanged. Other prefixes/intermediates/finals remain transactional fallback.
Frost policy is not selected implicitly, and no other consumer needs a repin.

Before extraction, Ember captured 67,944 actual production per-feed snapshots
from 75 inputs and four rich primary/alternate, sync-active/inactive seeds. The
immutable lossless golden, exact raw-byte hash, original lookup bodies and source
provenance are retained in its tests. Engine tests independently compare every
u16 mode and mutation controls exercise real candidate source. Host lifecycle,
clipboard authorization, graphics, RIS and mode effects stay with the adapter.
The unchanged original reset/query fixtures remain part of the acceptance gates.

## Ember dynamic-color ownership

The next narrow Ember lane is `colors::ColorState`: theme RGB defaults,
foreground/background/cursor overrides, and the full 256-entry dynamic palette
have one live owner. It implements the existing OSC 4/104/10/11/12/110/111/112
behavior, color parsing, palette fallback and effective-background classification.
The host pushes `TerminalDefaultColors`, borrows owner overrides for rendering,
and does not retain a second mutable terminal-color mirror. Host GUI theme
objects and application-wide theme configuration remain host concerns.

OSC 4 pairs execute in input order, including queries between mutations.
Replies reuse `semantics::Effect::Reply` and are appended at the original
dispatch point before subsequent parser events. BEL/ST is supplied for each
OSC, not cached again inside the color owner. The existing host OSC terminator
also serves non-color protocols and remains in the adapter.

Mode 2031 remains owned by `ProtocolState`. A host theme update supplies the
current subscription bit and emits a notice only when the effective background
changes dark/light classification. OSC 11 sets and OSC 111 resets do not emit
that notice, nor does merely enabling 2031. DSR 996 reads current classification.
RIS clears dynamic overrides while preserving theme defaults without invoking
theme-update notification; DECSTR and primary/alternate switching do not clear
color state.

This lane is Ember-only. Frost policy is not implicitly changed, and Forge and
Anvil are not claimed migrated. Clipboard authorization, graphics, command
metadata/lifecycle, non-color OSC behavior, renderer presentation and other host
effects remain adapter-owned. Standalone unit tests supplement, not replace,
Ember's immutable pre-extraction per-feed full-state golden and frontend tests.

### Profiled title-owner boundary

`jterm_engine::titles::TitleState` is the concrete Ember alias of
`ProfiledTitleState<200>`; `FrostTitleState` selects `<256>`. These aliases keep
existing Ember inference, struct literals and methods intact. The shared owner
preserves field names, optional stack pairs and the original `TitleState` Debug
representation, without duplicate host storage.

OSC 0/1/2 setters cap host-admitted text by Unicode scalar count. Both profiles
share the 16-entry oldest-eviction stack and unconditional pop before selective
restore: target 1 icon, 2 window, all others both. Restored values are not
re-filtered. Only the Ember profile exposes XTWINOPS query helpers, preserving
ordered reply effects, fixed ST and its existing control/bidi filter. No default
Ember query filter is available to the Frost profile.

The host still owns admission, outbound policy, reset lifecycle, parser framing,
effect delivery, title display and geometry. Frost rejects U+FFFD after its own
256-scalar sanitization, applies its own outbound sanitizer, and retains titles
and stack on RIS. Ember's existing admission/reset policy is unchanged. Geometry
operations 11/13/14/16/18/19 are not owner methods. No GUI, `jterm_core` or host
security-policy dependency is added to the engine.

Rust 1.86 and 1.89 each pass 126 runtime tests and one compile-fail doc test;
formatting and strict Clippy pass. The unchanged Ember title golden and all 493
terminal tests pass with this profile candidate. Frost must separately seal its
original production observations and replay them against the consumer candidate
before publication. Forge and Anvil are not title-owner consumers in this slice;
shared titles do not establish complete four-application runtime migration.

### Ember ASCII-run step candidate

The engine's `AsciiWriteStep` exposes one live operation boundary, not an effect
queue or another cursor owner. `step_ascii_write` checks empty input first, then
uses the existing pending-wrap and ASCII row writer without modifying either
primitive. The host completes each `NeedsWrap` through its existing vertical
motion/history/rebase chain; after `Written` it applies the exact `RowMutation`
before consuming more input. Autowrap is one run-level read of the protocol owner.

No row batching is replaced by per-character output and no parser takeover
observations are inserted between row steps. Only printable ASCII under ASCII
charset without insert mode uses the seam. Unicode/combining, translated charset,
insert and REP keep their original paths. Nonempty DECAWM-off admission still
clears a pending latch; empty admission leaves it untouched. The original
no-progress cursor behavior is retained, not silently clamped or generalized to
zero-sized grids. Differential core tests compare the explicit original
orchestration at every immediate host wrap/row checkpoint; they supplement, not
replace, immutable original-production consumer evidence. Other terminals are
not claimed migrated by this candidate.
