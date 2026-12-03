# Five-host terminal roundtrip baseline

This Linux standard-library probe runs **inside an actual Aether, Ember, Frost,
Forge or Anvil terminal**. It emits a fixed public scrolling log workload (ASCII, SGR color,
UTF-8) and requests cursor position after each batch. A DSR response is a
PTY/parser processing barrier, **not a GPU-present fence**. This is not a parser-only
microbenchmark, but is also not a complete application benchmark or a Vim workload.

The PTY test responder validates the measuring harness. Native product runs
provide the roundtrip performance results.

## Run protocol

Use the same otherwise-idle Linux host, kernel/boot, display backend, monitor,
window grid (e.g. 120x40), scale, font, history limit, release build profile and
shell integration setting. Start a fresh, single-window process per sample run;
close other terminal workloads. Do not compile while collecting. Record these
settings, CPU model/governor, system RAM and display/compositor versions with the
results. Use the exact executable built from the declared full commit, verify that
build separately, and pass its actual process PID (not the shell or probe PID).
The executable digest and PID start time are recorded; the declared revision is
operator metadata, **not automatically proven source provenance**. Pass the
expected digest with `--binary-sha256` to check the running executable before
timing. For a candidate built from a working tree, supply that digest and omit
`--revision`. The default `--rss-scope single-process` excludes renderer/helper RSS.
Use `--rss-scope process-tree` for the explicitly limited descendant accounting
below; neither mode measures total physical memory or a high-water mark.

Within that terminal, run (replace all example values):

```sh
python3 terminal-baseline.py --host ember --host-pid 12345 \
  --revision FULL_40_HEX_COMMIT --samples 100 --output ember-round1.json
```

Repeat for all five hosts in rotating order for at least ten rounds, with each
host starting the round twice. Retain failed runs;
never count a timeout as zero latency or rerun until lucky. Do not type, paste or
resize during measurement. An unsupported DSR is a blocked measurement, not poor
performance. Probe timeout includes output-write backpressure; terminal settings
are restored on Python-handled errors and KeyboardInterrupt. SIGTERM/SIGKILL do
not run that cleanup; use `stty sane` in the affected terminal if necessary. Failed
reports retain status/error, not partial timing samples or a successful summary.
The probe does not enter alternate screen: it deliberately exercises scrolling
and bounded history. It visibly fills the terminal and changes cursor position.

## Metrics and noise

* One warm-up batch is excluded; 100 recorded batches follow.
* Each latency encloses the complete output write and matching DSR read. P95 and P99
  use nearest rank, preserving every raw sample. It is **batch barrier
  latency**, not keystroke latency, frame latency, startup, or a responsiveness SLA.
* Throughput is sum of public payload bytes / sum of measured intervals, MiB/s.
  DSR query/response bytes are excluded from the numerator, included in elapsed
  time. Backpressure, terminal processing, scheduling and PTY roundtrip are included.
* `host_cpu_ms` measures user and system CPU time for the desktop host process
  from the end of warm-up through the last measurement boundary. It includes
  work between batches and excludes other processes, including WebKit helpers.
* RSS is sampled immediately before/after each batch from the actual host PID.
  `rss_sampled_max_kib` is **not peak RSS**, allocation accounting, or a hard memory
  ceiling. Transient peaks and helper processes are missed. Sampling overhead is
  outside each timed interval, but perturbs inter-batch pacing. Executable hashing
  is outside timing and can warm file cache.
* Load averages and boot ID help identify incompatible runs, not eliminate noise.
  Report per-round medians, p95 and ranges; don't pool away between-round variation.
  Compare only matched configuration/revision/binary/source identities. Shared-cloud
  CPU contention and DVFS remain possible. No absolute performance CI gate yet.

## X11 key-to-pixel companion probe

`terminal-key-to-pixel.py` measures XTEST key injection through the application's
PTY to a visible color change read with `XGetImage`. Run it in a separate Xvfb
display with a fresh instance of the application. It requires Python Pillow,
ImageMagick `import`, `xprop`, `libX11` and `libXtst`. Keep the same grid, screen,
scale, software renderer, terminal profile and font for each baseline and
candidate. The grid is fixed at 120 columns by 40 rows.

Create a private directory with `mktemp -d` and run the witness in the terminal
being measured. Enter the directory's absolute path and leave the terminal focused.

```sh
python3 terminal-key-to-pixel.py witness /path/to/witness-dir --samples 100
```

From the process driving the same X11 display, run the observer. Supply the
actual focused top-level window ID, its desktop process PID and the SHA-256 of
the executable under test.

```sh
python3 terminal-key-to-pixel.py measure /path/to/witness-dir --samples 100 \
  --window-id 0x400001 --host-pid 12345 --binary-sha256 EXPECTED_64_HEX_DIGEST \
  --output key-to-pixel-round1.json
```

The witness acknowledges each exact input byte by alternating two background
colors, checks the grid at both ends, and records successful consumption of the
entire input sequence. The observer checks process identity and focus, excludes
five warm-up inputs, and retains all intervals and P50, P95 and P99. The intervals
include X11 readback sampling and are scoped to Xvfb. The fixed 60 Hz device,
compositor presentation timing, real Vim workloads, process-tree high-water
memory and sustained flood response require separate measurements.

## Optional descendant RSS census (schema 2)

Pass `--rss-scope process-tree` to sample the host and its current descendants
before/after each DSR batch. The default remains `single-process`. Each successful
sample retains PID, parent PID, start ticks and RSS for every selected process,
alongside the sum. The measurement process and its descendants are excluded; its
shell and other host descendants are included. Compare only the same scope and
matching shell/workload setup. The host PID must not be this measuring process.

This is **summed RSS**, not distinct physical memory: shared pages can be counted
  in multiple processes. It does not include a helper launched by a pre-existing
external service or a daemon reparented away from the host, and cannot observe
short-lived children entirely between scans. It is not peak RSS, process-tree
high-water memory, PSS, or proof of a resource ceiling.

The census checks parent/start identity around each RSS read, then rescans tree
membership. Observed PID reuse, reparenting, child birth/exit during a census,
missing RSS and access errors fail the entire run rather than fabricate zero or
publish a partial success. `/proc` must expose the same host PID namespace and
readable process metadata; hidden processes can invalidate the declared scope.
These checks detect observable races, not an atomic OS snapshot. A new child
between completed samples is allowed and recorded in the next sample. Persistent
process churn can make this conservative mode unusable; retain the failure rather
than silently fall back to a smaller memory scope.

The census is outside timed intervals but can perturb pacing; it scans `/proc`
twice per sample boundary and has safety caps of 65,536 census records and 4,096
selected processes. Keep raw membership in reports and report these limits.

## Harness verification

```sh
python3 -m unittest discover -s . -p 'test_terminal_baseline.py' -v
```

Tests cover descendant selection, real parent/child sampling, PID reuse, census
churn, missing RSS, full payload/backpressure, fragmented replies, timeout, extraneous
input, terminal restoration, PID reuse, RSS and metric sample plumbing. They install
nothing and do not launch or impersonate any of the five terminal applications.

## Shared engine frame publication

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example frame_publication_baseline > frame-publication.csv
```

This component probe records separate feed, capture and delta timings for
query-only input, cursor movement, a single edited row, full and regional scrolling,
palette and hyperlink changes, grapheme changes and alternate-screen switching. It warms up each
workload and then records 400 observations at 120×40 and 256×128, with styled
rows and grapheme annotations already present. For revision comparisons use
the same example source, CPU, Rust toolchain and release profile on both
source revisions. The CSV records a skipped delta as `changed_rows=-1` and identifies
screen/layout changes with `full_frame=1`. Outside the timed intervals it checks
that applying each delta reconstructs the complete captured frame. `shared_rows`
counts immutable cell allocations reused across any row relocation.
`retained_delivery_bytes` is frame delivery accounting. Native pixel, selection,
and history viewport evidence have separate probes.

## Repeated component experiments and source identity

`experiments.json` defines E01 through E08, their scopes, workloads, proposed
targets, preconditions and missing probe dependencies. Catalog entries begin with
`not_run`. Individual execution reports carry their own status.

`engine-experiments.py` builds the standalone engine example from each declared
checkout, locates the executable from Cargo's artifact messages, and verifies
the source tree and binary before each process trial. It retains commit, dirty
state, source tree digest, manifest/lock hashes, example and runner hashes,
toolchain, selected build environment, build logs, raw CSV, stderr and each
trial's failure. Working-tree builds are identified by their actual source hash.
The output directory must be outside the measured source trees.

```sh
python3 scripts/terminal-performance/engine-experiments.py \
  --source baseline=/path/to/baseline-checkout \
  --source candidate=/path/to/candidate-checkout \
  --experiment E01 --trials 10 --output /tmp/parser-comparison

python3 scripts/terminal-performance/engine-experiments.py \
  --source candidate=/path/to/candidate-checkout \
  --experiment E01 --instrumented --trials 10 --output /tmp/parser-allocations

python3 scripts/terminal-performance/engine-experiments.py \
  --source baseline=/path/to/baseline-checkout \
  --source candidate=/path/to/candidate-checkout \
  --experiment E06 --trials 10 --output /tmp/frame-comparison
```

For a comparison, use the identical example source on both engine revisions.
The runner suppresses comparison ratios when example, toolchain or selected build
environment identities differ. It alternates source order per trial and summarizes
each process trial before summarizing trial statistics. Ratios compare the median
of trial statistics. Timing values use nanoseconds. A zero measured denominator
produces a null ratio. Failed trials remain in the report and make the execution
fail. Incomplete sample/workload coverage also fails. `--smoke` uses reduced
inputs and samples and records `acceptance_run=false`. At least ten full process
trials are required for `acceptance_run=true`, which identifies the requested
component protocol and does not establish a native performance target.

`--instrumented` builds `parser_allocation_baseline` as a separate executable.
Its single-threaded system allocator wrapper counts successful allocation and
reallocation calls, total requested bytes, maximum simultaneously live requested
bytes and remaining bytes after replay. Each parser step samples retained scanner
carry. Input corpus construction and printing are outside this accounting.
Allocated bytes include complete reallocation requests. These are requested byte
counts and exclude allocator metadata, capacity rounding and process RSS.
Instrumented timing includes counter and carry sampling overhead. Compare it only
against the same instrumented probe. The ordinary parser baseline retains its
uninstrumented allocator and timing path.

The runner obtains CPU and maximum RSS from `wait4` for the exact benchmark child
on Linux. The examples launch no subprocesses. Builds and other trials are outside
that resource scope. Source hashing, child polling and raw output collection are
outside the Rust component intervals and can still affect shared-host scheduling.
Keep host load and trial distributions with the result. Significant regressions
require interpretation per workload. The proposed targets remain outside an
automatic percentage-based CI gate.

## Flood fixture

Use a separate pane for the public E04 fixture. Measure its sustainable rate first,
then choose 25%, 50%, 90% and saturation runs while the controlled input witness is
active in another pane.

```sh
python3 scripts/terminal-performance/flood-fixture.py \
  --workload unicode --bytes-per-second 1000000 --seconds 60 \
  --report /tmp/unicode-flood.json
```

Workloads are `ascii`, `sgr` and `unicode`. A rate of zero uses available output
capacity. Writes preserve every admitted byte and finish an already started
payload after the requested duration. A blocked destination can extend that
completion. Ctrl-C interrupts the fixture and records any partially written
payload. The receipt records accepted bytes, write calls and readiness wait.
Downstream parser effects, pane fairness and input presentation need their own
observations and receipts.

## Clock and presentation scope

The DSR report records its process-local monotonic clock implementation. The X11
probe records `measurement_scope=x11_root_readback` and unavailable platform
presentation feedback as null. Pass `--display-kind xvfb` or `desktop` to identify
the display. An optional positive `--refresh-interval-ns` adds readback intervals
in refresh cycles. These values preserve their X11 readback scope.

When `--stage-timing` joins the observer and witness timestamps, both processes
must report matching Linux boot and monotonic clock identities. This check runs
before sample joining. Separate hosts require a calibrated clock conversion and
cannot use this join directly.

Run all performance harness regression checks with

```sh
python3 -m unittest discover -s scripts/terminal-performance -p 'test_*.py' -v
```

## Actor input queue diagnostics

Set `JTERM_RUNTIME_TIMING=1` before starting a process to enable a fixed-size
numeric diagnostic ledger for each shared `SessionActor` FIFO. This switch is
independent of the GTK rendering timing switch `JTERM_GTK_TIMING=1`. The default
keeps the ledger absent and skips its timing samples.

`SessionActor::input_timing()` returns a live snapshot. The actor's final queue
release emits one JSON record through the `jterm_runtime::timing` log target at
info level, using the application's existing log sink. The schema is
`jterm-runtime-input-timing/1`. The diagnostic ID belongs to the process and
provides log correlation. No terminal content is stored.

Admission calls and bytes are ordered as user, parser reply and paste. Rejection
counts are ordered as full, too large and closed. Empty writes and advisory
capacity checks are excluded. Coalesced input keeps the earliest record timestamp.
Queue wait ends when the writer removes that record. Record residence ends when
the writer finishes or abandons it. A live snapshot also includes the oldest
pending record's age, with null for an empty queue. The final detached aggregate
reports null for that live observation.

The ledger records maximum accounted queue bytes and records, discarded pending
bytes, FIFO syscall accepted bytes, partial writes, would-block outcomes and
invalid-count or transport-error outcomes. Recovery-marker writes, immediate
one-byte controls, and the owner-driven native `pty_session::Session` input queue
have separate paths and are outside this FIFO ledger. Aether consumes that native
Session API, so actor FIFO metrics alone do not describe Aether input admission.

The transport lock wait histogram spans acquisition of the FIFO writer's PTY
mutex. Its critical-section histogram spans successful mutex acquisition through
the transport write call and excludes diagnostic recording and unlock overhead.
Histograms use 32 fixed buckets with upper bounds of `2^i` microseconds, with the
last bucket also collecting overflow. Counters saturate at `u64::MAX`. Live atomic
snapshots are approximate across fields. These observations identify queue and
kernel-write work. Child processing, PTY echo and display presentation retain
their separate witness scopes.

## History and Unicode operation experiments

E05 and E07 use Linux `CLOCK_THREAD_CPUTIME_ID` alongside Rust `Instant`. Each
operation records thread CPU nanoseconds and elapsed wall nanoseconds. The CPU
clock calls add small measurement overhead. Wall time also includes scheduling.
These examples have separate scopes from the ordinary parser timing baseline.

```sh
python3 scripts/terminal-performance/engine-experiments.py \
  --source candidate=/path/to/frozen-checkout \
  --experiment E05 --trials 10 --timeout 600 --output /tmp/history-operations

python3 scripts/terminal-performance/engine-experiments.py \
  --source candidate=/path/to/frozen-checkout \
  --experiment E07 --trials 10 --output /tmp/unicode-operations
```

E05 generates 10,000, 100,000 and 1,000,000 logical input lines in each process
trial. The fixed mixed public corpus includes line identities, written trailing
spaces, Chinese, combining marks, variation selectors, ZWJ emoji, flags, styles,
hyperlinks and long soft wraps. It keeps the production 8 MiB per-terminal
compressed-history budget and records actual retained physical rows, absolute
extent, charged bytes and process history current/peak. Configured row capacity
can exceed retained capacity. Input generation and setup have their own CPU and
wall fields, repeated as dataset metadata in operation rows.

Each dataset performs 100 operations in a fixed ten-operation cycle. Each cycle
captures a cold projection, a primed cached viewport, an alternating 120/80-column
resize with anchor mapping, a present search, a complete absent search, cursor
drop and replacement, two exact soft-wrap copies, one bounded search step and
one anchor mapping. Eight operation groups contain ten samples each, and the
copy group contains twenty samples. The raw `sequence` column preserves
interleaving. Copy bytes are checked against the independently generated newest
long-line string, including its original combining characters and written
trailing spaces. Search hits validate exact matched bytes. Full absent searches
continue to their end. Each search step also records CPU duration, retaining the
maximum step as `max_search_slice_cpu_ns`. Compare that observation with the
proposed 4 ms cancellable-work target.

Cold projection releases retained viewport storage before capture. Hot projection
primes and retains the same index/window before timing. Resize uses the existing
primary reflow policy and checks that the saved physical anchor remains retained.
Cancellation here drops a component cursor before constructing a new one. UI query
generation and asynchronous callback rejection retain their native test scope.
The final fixture release must return process history charges to zero.

E07 runs seven corpora at 120×40, with approximately 4 KiB of original text per
corpus. Each corpus records 100 samples of cold feed, first frame capture, repeated
frame capture, exact copy and warm feed. Terminal construction and clearing before
warm feed are outside those feed intervals. The original expected scalar bytes
are checked after both feeds. Repeated frames must share cell storage. Workloads
cover ASCII code, Chinese, combining accents, emoji presentation selectors, ZWJ
and skin tone, regional flags and mixed styles. The fixture fits the live grid
and verifies that it produces no archived history.

These E07 measurements cover parser/grid, immutable frame and copy work.
Font fallback, shape/layout caches, scaling, GPU submit, IME geometry and actual
presentation require renderer and native measurements. A warm engine feed does
not establish a font-cache hit. Both operation probes include the supporting
clock source digest in the comparison identity.

## Real-runtime resource rounds and soak

`runtime-resources.py` builds the `session_resource_baseline` example from an
explicit source checkout with the standalone runtime's locked dependencies and
`linux-pty` feature. It preserves the source tree, engine and runtime manifest and
lock hashes, exact Cargo executable, build logs, per-trial raw samples, process
resource summary, binary digest and driver/helper hashes.

```sh
python3 scripts/terminal-performance/runtime-resources.py \
  --source /path/to/frozen-checkout --trials 10 --seconds 60 --lifecycle 100 \
  --output /tmp/session-resource-rounds

python3 scripts/terminal-performance/runtime-resources.py \
  --source /path/to/frozen-checkout --trials 1 --soak-only --soak-seconds 1800 \
  --output /tmp/session-resource-soak
```

Ten full rounds take at least 80 minutes, with setup and cleanup in addition.
The separate soak uses sixteen real PTYs for at least thirty minutes, with one
continuous producer and fifteen idle fixtures. The process and raw CSV remain
live while a report says `running`. Every raw sample flushes to its trial CSV.
`--smoke` uses brief phases and three lifecycle repetitions and records
`acceptance_run=false`.

If a surrounding exec session terminates a long-running driver, inspect the
original probe PID before recovering. A separately session-owned probe can remain
live and continue writing raw samples. Preserve it through completion. A complete
raw protocol with an unavailable process exit status retains that limitation.

`--resume-from /path/to/earlier/report.json` writes a new execution directory and
reuses the exact measured executable. It verifies source commit/tree, binary
digest and protocol, then revalidates each previously successful round against
its raw digest and observed zero exit status. Unverified rounds are excluded.
The final `completed_rounds` counts the linked verified earlier rounds and new
successful rounds. Earlier reports and samples retain their original bytes.
Run long recovery drivers in a detached process with preserved stdout/stderr and
PID/start identity, or use shorter supervised execution chunks. Retain the
driver and helper source bytes with each execution.

Each normal round requests 1, 4, 16 and 64 simultaneous real `pty_session::Session`
instances at 120×40 with a fixed 1,000-row history preference. The existing byte
ceilings remain active, and the row preference can bound retention earlier.
The pinned runtime has 32 cleanup leases. The 64-request case verifies
32 created sessions and 32 explicit capacity refusals. Each case observes idle
and continuous public ASCII/Unicode output with old decoded frames retained.
The same source-identified executable runs as each PTY child. A raw-input control
protocol starts and stops output. The fixture reports its accepted payload byte
count after stopping, and the owner verifies it against the runtime's complete
read-byte count plus known marker bytes.

Published old frames use the process frame-retention ledger. After release, every
session also exercises a local mailbox budget sized from its actual old/latest
frames. An outstanding loan prevents replacement and a second reservation,
then releasing it permits the latest revision. Local pressure and process-wide
frame charges retain separate scopes. Shutdown waits for the actual exit tail,
zero exit status, asynchronous cleanup completion and disappearance of the owned
child PID. Each round then performs 100 additional create-close cycles.

Samples record the probe process's RSS/PSS, its thread count and FD census, plus
a separate sum of exact live fixture PID RSS/PSS. Process identity is checked
before and after each memory read. Missing procfs memory evidence fails the
experiment. The FD census includes its transient `/proc/self/fd` directory
descriptor. `WakeSink` counts reflect published callbacks and include initial
registration. The probe's 5 ms polling loop and uninstrumented internal worker
poll wakeups have separate scopes. These counts cannot establish frontend idle
paint or energy behavior.

The probe initializes the intentional process-wide cleanup worker before its
baseline. Closed snapshots must restore baseline thread/FD counts and zero
history, frame and input charges. Peak charges and RSS/PSS are preserved. Allocator
retention can keep RSS above the initial value while ownership ledgers release.
The live runtime process has no window or renderer. Foreground/background window
policies, minimized behavior, shape and paint counts, glyph cache resources and
display presentation require frontend evidence.

## Native frontend window resources

`gtk-resource-experiment.py` measures one native Anvil, Forge, Ember, Frost or
Aether window through idle, mapped output, hidden output and restored idle
phases. Use a private X11/DBus session with a fresh outer HOME and XDG tree
for display helpers. Supply the executable and source digests, and a successful
build receipt when available.

```sh
python3 scripts/terminal-performance/gtk-resource-experiment.py measure \
  --app anvil --binary /path/to/anvil --binary-sha256 FULL_SHA256 \
  --source-revision FULL_APP_COMMIT --core-revision FULL_CORE_COMMIT \
  --build-receipt /path/to/build.json --cycles 2 --output /tmp/gtk-resource-profile \
  --prepare-only
```

Preparation gives the app child a fresh HOME, an empty working directory, scoped
XDG directories, an explicit product configuration and GTK settings with
animations/cursor blink disabled. The operator's environment and home stay unchanged.
The Anvil and Forge profiles enable bounded GTK timing. Each frontend uses the
same public PTY witness with a hidden terminal cursor. Omit `--prepare-only`
to execute. Each phase defaults to 60 seconds after settling. Monotonic PTY
checkpoints count successful public-payload writes during both output phases.
Use `--final-idle-seconds 300` to extend the last restored-idle phase and
observe memory for five minutes after the public output stops.
The fixture stops output before remapping and verifies a distinct latest-frame
color after restoration. It retains the observed image at each color check
and the last unmatched image on timeout. It requests `WM_DELETE_WINDOW` only
after its controlled command has exited.
A forced close is recorded as failed cleanup.

Raw JSONL retains live descendant PID and birth identities, per-process
RSS/PSS, summed scopes, witness checkpoints, and host thread/FD counts. The
collector records each observed executable basename when available, omitting
executable paths and process arguments.
Each phase reports PSS and RSS summaries, with restored-idle comparisons
across repeated cycles. The collector records reparented helpers separately.
After the GUI exits, it records any owned survivors and then reaps them as
fixture cleanup. Observable census churn fails the execution. XDamage counts
coalesced dirty notifications separately for the
owned window and the private display root. Registration and known application
marker transitions have separate records from the settled phases. Frame counts,
presentation and font cache allocations require other measurements. Missing
extension or timing data stays unavailable. Graceful application teardown
preserves any emitted `JTERM_GTK_TIMING` summaries.

Verify completed native resource recordings separately from collection:

```sh
python3 scripts/terminal-performance/e08-verify-native-resources.py \
  /tmp/anvil-resource-recording /tmp/forge-resource-recording
```

Replay recomputes phase timing, PTY byte progress, process census totals,
restored-idle PSS and compares captured window pixels with the expected marker.
Each restored-idle phase also lists per-process RSS/PSS medians, the number
of samples for that PID and birth, and any observed executable basenames.
When the kernel rollup supplies them, the replay includes private clean and
dirty bytes and proportional anonymous, file and shared-memory bytes.
Earlier recordings still yield the medians with an empty basename list.
It checks the final desktop exit, witness and owned helper receipts. New
successful recordings seal the sampled artifacts in `artifact-manifest.json`.
Replay emits digests for the artifacts it checked and reports whether it found
and matched a recording-time manifest.

For E03, set `JTERM_GTK_PRESENTATION_TRACE=1` on the exact GTK product
process running the controlled PTY witness. On graceful teardown each
runtime owner emits a bounded JSON trace. It records accepted
input revisions and GDK frame counters with the VT epoch, layout, revision,
screen and last admitted input revision. A nonzero completed presentation
timestamp and refresh interval use the GLib monotonic microsecond clock.
Unavailable feedback is emitted with a null timestamp and an explicit status.
[GDK completed timing and timestamp contract](https://docs.gtk.org/gdk4/method.FrameTimings.get_presentation_time.html)

The input revision stored with a frame is an admission watermark. Use the
controlled visual witness to establish which response the frame contains.
Each trace has an 8,192-event capacity and reports overflow. Discard a
truncated capture when computing percentiles for a full requested cohort.

On older GTK Wayland releases, a completed GDK timing value can be filled
from the frame callback before the compositor receipt arrives. The raw
trace labels that value `gdk_timestamp`. Use a separate private Wayland
client trace and `wayland-presentation-evidence.py TRACE --surface ID` to
retain compositor `presented` and `discarded` outcomes by surface commit.
The helper preserves an unavailable clock ID as null. Verify the clock and
controlled visual marker before pairing compositor timestamps with input.

The private Forge marker fixture validates one foreground PTY key, one VT
revision, one GDK frame, decoded pixels in the submitted shared-memory
buffer, and the matching compositor outcome for each input. Replay the
archived `run` directory with `python3 scripts/terminal-performance/e03-verify-wayland-markers.py /path/to/run`.
The result retains the feedback flags and reported refresh duration. It reports
nearest-rank P50, P95 and P99 in nanoseconds for each observed output, with
sample counts and separate input-request, admission, PTY-read and buffer-commit
starting points. Request timing includes the fixture's input delivery path.
Admission starts at the application's observed input watermark. Output object
IDs belong to a single client recording.

Use `--require-hardware-timing` when the evaluation requires both a hardware
timestamp and hardware completion for every matched frame. The archived
software run passes the marker and presentation checks. Its feedback carries
neither hardware flag. Hardware timing, the physical output used for the
recording, and calibrated optical timing are separate evidence.
[Wayland presentation feedback flags](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/stable/presentation-time/presentation-time.xml)
[Reproducible fixture, protocol records and verifier inputs](../../docs/terminal-plan/evidence/e03-forge-native-key-feedback-2026-12-01.tar.gz)

## Native GTK keyboard on X11

Run the keyboard oracle inside a private X11 session. It focuses the native
terminal and sets that isolated server's autorepeat to 250 ms delay and 40 ms
interval. The output includes the actual foreground PTY's negotiation replies
and received bytes for all 16 cases.

```sh
xvfb-run -a dbus-run-session -- python3 scripts/terminal-performance/gtk-x11-keyboard.py \
  --build-receipt /path/to/build.json --output /tmp/gtk-x11-keyboard
```
[GTK 4.14 frame callback](https://github.com/GNOME/gtk/blob/4.14.5/gdk/wayland/gdksurface-wayland.c)
[GTK 4.14 presentation callback](https://github.com/GNOME/gtk/blob/4.14.5/gdk/wayland/gdkwaylandpresentationtime.c)

GTK timing samples the output backlog after each runtime drive. The sample
covers reader events and the unread suffix in the owner’s current chunk,
with separate counts for drives blocked by reply reservations. It also
reports frontend input and inspection lock timing buckets. Queue peaks in
this summary are sampled and use their recorded units.

To verify and retain a completed E04 controller run, pass its root to
`e04-verify-series.py DIRECTORY --output NEW_DIRECTORY`. This recalculates
the native software-pixel quantiles and preserves the original trial bytes
and frozen tool sources. `gtk-e04-interactions.py measure --build-receipt
RECEIPT --output NEW_DIRECTORY --workload unicode --rate 0` exercises the
separate live two-PTY focus, resize, history and stop path in private X11.
The recorded stop phases use the trigger timestamp, the producer's observed
SIGINT and the producer's finish timestamp.

Seven unit checks cover profile isolation, exact build identity, PID/census changes,
the X11 close packet, memory fields, damage-event attribution and the controlled PTY witness.
They launch no frontend measurement workload. Resource acceptance jobs should
finish first when no disjoint CPU affinity is available.

## Production GTK shaping and glyph paint

Use an isolated X11/DBus software-display session with an exact Anvil or
Forge production-build receipt. Build the opt-in counter shim against
the platform Cairo, Pango and HarfBuzz headers.

```sh
cc -std=c11 -O2 -fPIC -shared -Wall -Wextra -Werror -pthread \
  $(pkg-config --cflags pangocairo cairo-ft harfbuzz) \
  scripts/terminal-performance/e07-renderer-counters.c -ldl \
  -o /tmp/jterm-renderer-counters.so
python3 scripts/terminal-performance/gtk-e07-renderer-experiment.py measure \
  --build-receipt /path/to/build-receipt.json \
  --shim /tmp/jterm-renderer-counters.so --output /tmp/jterm-e07-trial \
  --font 'JetBrainsMono Nerd Font Mono 12' \
  --font-file /path/to/JetBrainsMonoNerdFontMono-Regular.ttf \
  --font-file /path/to/NotoSansCJK-Regular.ttc
```

The first font file identifies the requested primary face. Later files
are scoped fallbacks. Retain the recorded resolved face and source
digest for both primary and CJK requests. The hexadecimal family counter
labels observed FreeType family metadata. Glyph text stays private to
the application.

Keep the shim's results separate from normal release timing. The counter
records interposed whole-process calls and distinguishes same-text
suppression, actual glyph painting under forced repaint, ink changes
and font-only changes. The alternate foreground fixture rewrites text.
An unstable optional descendant census is recorded as unavailable while
loss of the production identity fails the run. A symbol that records no
calls is marked as an unobserved entry. Pango's private cache counts and GPU submission or
physical presentation require separate measurements.

Run `gtk-e07-palette-control.py measure` with the same arguments in a new output
directory to measure pure palette changes. Each corpus is preloaded using the
indexed color. The measured write updates only OSC 4 index 200 and adds a DSR
for acknowledgement. The driver checks the real window pixels, unchanged PTY
geometry and counter identities. Its reference background strip makes the color
change observable alongside intrinsic color emoji.

## Matched native GTK trials

`gtk-native-experiments.py` opens the real Anvil or Forge executable from each
successful production-build receipt. It verifies the binary digest and native
window owner, puts the witness in a 120×40 PTY and runs inside a private X11
display. Use a Docker runtime that provides Xvfb, GTK, xdotool and ImageMagick,
plus a Python virtual environment with Pillow. The Python installation backing
that environment must be visible in the container at the same path.

```sh
python3 scripts/terminal-performance/gtk-native-experiments.py matrix \
  --app forge --probe dsr --rounds 10 --samples 1000 \
  --baseline /path/to/baseline/receipt.json --candidate /path/to/candidate/receipt.json \
  --venv /path/to/observer-venv --python-root /path/to/observer-python \
  --image GTK_TEST_RUNTIME --output /tmp/forge-dsr-comparison
```

For software input-to-pixel trials use `--probe pixel`. For the two-pane
witness use `--probe flood --workloads ascii sgr unicode --rate 1048576
--seconds 15`. Adjust rate and duration to the experiment. The foreground
witness receives input in one pane while the second pane writes public output.
The driver confirms both PTYs belong to the same native GUI process and
calibrates the foreground geometry before taking samples.

Each matrix records the build receipts, exact container identity, trial order,
native window coordinates, raw sample files and the observed failure. Restart
with the same inputs to keep successful trials and append a separate attempt
for each failed cell. Use `--round-offset` with a fresh output directory to
continue the alternating order across separate series. DSR measures the
PTY response. Pixel and flood probes observe software X11 readback.

Use `--rate 0` to measure available producer throughput for each corpus before
selecting paced fractions. Flood reports publish atomically and retain the
producer's monotonic start and finish. When the producer and observer clock
identities match, the trial records how many measured foreground keys were
fully observed inside the active producer interval.

For a calibration against one release, add `--variants candidate --rate 0`.
The matrix records the controller and active container identities during execution.
Use `--cpu-set 0-15` to bind the compositor, app and observer to the same Docker CPU set.
A trial's timing overlap distinguishes foreground samples observed during the
producer interval from samples observed after its output ended.

The GTK matrix v2 holds an exclusive output-directory lock and freezes its
four Python tools in the matrix directory. A restarted operator recovers a
journaled trial by checking the named Docker container and its trial identity.
Successful attempts are reused after their raw digests are checked. If Docker
no longer has the recorded container, the matrix preserves that attempt as
interrupted and gives a retry its own directory. Existing v1 runs retain
their original frozen driver and output path.
