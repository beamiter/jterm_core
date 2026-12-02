# Actual GUI creation crash acceptance

`run.py` drives an actual Eva question, proposal approval, reviewed task composer,
and one Save click in each terminal. It runs three fresh private sessions per
app: `before_forward`, `after_success_reply`, and `after_created`. The default
`--restart-mode both` kills the actual GUI and coordinator with `SIGKILL`, retires
the per-GUI relay, restarts the coordinator, then reopens the same profile. Saved
cases select the actual saved task through the existing native task UI. The
pre-persistence case must keep an empty Native catalog and an unbound, unknown
operation. The two saved cases must keep exactly one Created task with its
original UUID and complete Eva binding, and no successful operation receipt.

Each source fact comes from a real harmless command that exits with status 7 in
the private terminal. GTK uses its existing Bash Block integration; Ember, Frost,
and Aether use the frozen real `jsh` binary, built without AI features. The runner
reads the coordinator's resulting fact and configures the existing local mock
transport to offer a task for that exact fact. It never writes a shell fact,
operation, Save request, or Created receipt on the frontend's behalf.

One app invocation, using build artifacts and the frozen source checkouts:

```sh
python3 tests/terminal-family/eva-draft/creation/run.py \
  --app anvil --repo /path/to/family/anvil \
  --binary /path/to/family/anvil/target/debug/anvil \
  --build-receipt /path/to/anvil-desktop-build.jsonl \
  --workspace /path/to/services/jterm-sessiond \
  --daemon /path/to/services/jcompaniond \
  --coordinator-source /path/to/family/jcompanion \
  --workspace-source /path/to/runtime-jterm-core \
  --shell /path/to/services/jsh \
  --shell-source /path/to/family/jsh \
  --shell-build-receipt /path/to/services/jsh-build.jsonl \
  --wm /path/to/services/jwm \
  --wm-source /path/to/family/jwm \
  --wm-build-receipt /path/to/services/jwm-build.jsonl \
  --inputs tests/terminal-family/eva-draft/inputs.json \
  --output /path/to/new-evidence/anvil
```

The shell Cargo JSONL must retain its adjacent `.identity.json` generated on the
build runner by `native.write_shell_build_identity`. That sidecar binds the
original Cargo executable path, actual binary hash, Cargo log hash, and source
identity; downloading the binary does not require rewriting Cargo's original
output. The frozen real JWM uses the same receipt mechanism with
`native.write_wm_build_identity`; its Cargo root features must be exactly
`backend-x11rb` and `x11-backends`. The private JWM runs GLX and real X11 frame
sync, with its own Eva, desktop shell and status bar disabled. Evidence records
the live compositor process, executable hash, private configuration and original
X11 frame-feedback advertisements. These are real presentation services, not
injected frontend facts. Aether also takes `--aether-source`; `--bridge` defaults to that source
tree's `bridge/target/debug/aether-terminal-host`. Rust task row selection uses
Tesseract (`--ocr` can select its executable). The UI adapters also require the
existing private desktop dependencies: Xvfb, the frozen JWM, D-Bus, ImageMagick,
xdotool, and the relevant GTK accessibility or WebKit driver packages. Ember and
Frost use Tesseract/Pillow and the private X11 clipboard through `xclip`.

GTK session setup exports the real frozen app's `--shell-integration bash`,
checks its exit code, binary identity and Bash syntax, then sources it only from
the private HOME's `.bashrc`. The original script, startup text and export
receipt are archived under `ui/shell-bootstrap/`. The shared TextView is located
by its exact accessible label, GUI PID and focus, not by a terminal widget role.
The xclip writer records stderr to a private file so its background clipboard
owner cannot hold a launcher stderr pipe open; fresh sentinel and exact Copy
readback checks remain required.

Output contains one `<case>/<app>-creation-case.json` and raw evidence directory
per case, plus `<app>-creation.json`. `--case` can select a diagnostic subset.
`--restart-mode gui` performs GUI-only diagnosis; it does not satisfy the default
complete matrix, which requires both processes to be restarted in every case.

Validate the complete five-app, three-cut matrix with:

```sh
python3 tests/terminal-family/eva-draft/creation/validate_creation.py \
  --inputs tests/terminal-family/eva-draft/inputs.json \
  --evidence /path/to/all-five-app-evidence \
  --output /path/to/creation-matrix.json
```

The validator exports `validate_matrix(evidence_dirs, inputs_path,
require_restart_mode="both")`. It requires exactly 15 distinct successful cases,
the frozen source/build identities, matching artifact hashes, the actual UI and
transport sequence, independent backend reads, real commit traces, identified
process crashes and replacements, and raw provider logs. Missing, duplicate,
foreign, or unsuccessful evidence cannot produce a complete matrix. A successful
mock count is `0→1→1` and task provider starts remain zero. The provider budget
allows eight requests, so an erroneous extra request remains observable instead
of being hidden by a one-request budget.

The `after_created` case additionally replays the exact original AgentHandoff to
the same GUI, observes at least 1.2 seconds, and checks unchanged composer
visibility, one task, one Created frame, one mock request, and zero task provider
starts. It does not claim old-context replay after a GUI replacement. The shared
IPC suite retains its separate replay, project-isolation and coordinator-only
coverage.

## Transport fault relay

`relay.py` is test infrastructure for driving the real Eva proposal, task composer,
and Save path in an isolated GUI. It does not create tasks or synthesize a successful
Workspace response. The existing [`native.py`](../native.py) remains a separate
test of reopening an already saved draft.

## Runtime requirements

- Linux, Python 3.11 or newer, `pidfd_open`, and permission to create Unix sockets.
- A private display/session/profile and already running real Workspace and Eva
  coordinator processes. Use the same isolated environment for the relay and GUI.
- Workspace `host.sock` and the real Eva socket must be owned by the current user,
  with socket mode `0600`; their immediate directories must be owned, nonsymlink
  directories with mode `0700`.
- A new short `output_dir` under an existing private parent. The Eva socket path
  must fit Linux's 108-byte Unix socket address limit.
- Start Workspace with `JTERM_WORKSPACE_NATIVE_TIMING=1` and preserve its stderr
  when the scenario needs commit evidence. This uses the existing
  [`JTERM_WORKSPACE_NATIVE_COMMIT` trace](../../../../src/agent_workspace/store/hosted_native.rs).

The local execution environment for this change denies `AF_UNIX` creation with
`EPERM`. The pure tests below ran locally. They do not establish a successful
Unix socket relay, real frontend creation, or GUI crash recovery run; those need
the isolated Linux integration job and its actual artifacts.

## API and fault cuts

Import `CreationRelay` from this file. Start it before the GUI so every Workspace
connection for that GUI uses the relay. The real Workspace socket is renamed in
its own private directory, and the relay listens at the original `host.sock` path.
Pass `str(relay.eva_socket)` as the GUI's Eva socket setting. The real coordinator
keeps listening at the original `eva_socket` supplied to the constructor.

```python
relay = CreationRelay(
    workspace_socket=workspace_state / "run/host.sock",
    eva_socket=session_root / "eva.sock",
    output_dir=session_root / "relay-1",  # Must not already exist.
    env=private_session_env,
    commit_log=workspace_stderr,
).start()
try:
    # Launch the actual GUI using relay.eva_socket, then identify its window PID.
    relay.set_gui(actual_gui_pid)
    # Use the observed original AgentHandoff operation_id when available.
    relay.arm("after_success_reply", operation_id=operation_id)
    ui.click_save()  # Return after clicking; do not wait for the held Save reply.
    held = relay.wait_event("workspace_gate_held", timeout=5)
    native = relay.inspect_native(held["workspace_id"])
    commit = relay.commit_trace(held["task_id"])
    # Assert exact binding, created/unstarted state, and commit timing here.
    # Kill the actual GUI using its pidfd; leave the held reply unreleased.
finally:
    closed = relay.close()
    assert closed["relay_exit_observed"]
    assert closed["workspace_socket_restored"]
# Inspect the real backend for released view leases before opening another GUI.
```

| Mode | Last completed transport action | Required independent evidence |
|---|---|---|
| `before_forward` | Real GUI Save frame received and archived; no Save bytes sent to Workspace | `inspect_handoff(binding)` returns no association; no matching task commit trace; coordinator has no Created |
| `after_success_reply` | Original Save sent once; real Workspace returned the exact successful unstarted Native draft; its reply remains withheld from GUI | `inspect_native(workspace_id)` and `inspect_handoff(binding, task_id)` prove the durable association; `commit_trace(task_id)` identifies the real commit |
| After Created | No Save gate, or explicitly release the Save gate and wait for the actual GUI Created frame | Match the coordinator's durable operation record to the captured Created task ID before killing processes |

`before_forward` is a deterministic pre-persistence cut at the service boundary.
It does not claim that SQLite was interrupted in the middle of a transaction.
The existing core process tests cover storage failure/recovery separately.

Both Save commands are supported. Four native hosts use `SaveEvaDraft` with
`saved_draft=false`; Aether uses `SaveNativeDraft` with `saved_draft=true`. A plain
unbound draft, wrong operation, different task/binding/namespace, or started task
cannot satisfy the successful Eva draft gate.

The relay permits one GUI identity and one armed fault per process. The default
hold is eight seconds, with an eight-second maximum, so collect proof and kill
the GUI promptly. A hold timeout fails and closes the relay; it never releases
the original bytes automatically. `release()` is explicit; wait for
`workspace_reply_forwarded` afterward. Overall relay lifetime defaults to 300
seconds and is capped at 600 seconds.

## Independent reads, Created receipts, and exact replay

`inspect(command)` accepts only `NativeCatalog`, `InspectNative`,
`InspectEvaHandoff`, and `InspectEvaHandoffByOperation`. It connects directly to
the moved real backend socket using a new connection, verifies the backend PID,
and archives the original response. `inspect_native(id)` returns the complete
`{"snapshot": ..., "control": ...}` wrapper. `inspect_handoff(binding, task_id=None)`
returns the full response plus its evidence event. These reads never attach a
view or request a provider invocation. `control=None` describes this independent
observer; it is not evidence of the GUI's view lease. Relay process exit and the
backend's unchanged execution-ownership fields are recorded separately.

`commit_trace(task_id)` requires exactly one matching real backend trace row and
validates its `CLOCK_MONOTONIC` interval. Compare its incarnation and sequence
with the saved snapshot and check that `after_ns` precedes the held reply event.
Keep the backend stderr itself in the final evidence bundle; this API does not
turn a trace alone into proof of correct task association.

`read()` returns complete JSONL events. `wait_event(name, after=event_id,
timeout=seconds, predicate=callable)` first rejects a relay error and then waits
for a matching observed event. For the actual Created frame:

```python
created = relay.wait_event(
    "eva_frame", timeout=5,
    predicate=lambda row: row["direction"] == "client"
        and row["kind"] == "agent_handoff_receipt"
        and row["outcome"]["outcome"] == "task_created",
)
```

`eva_frame` with `action="forward"` is written after `sendall` succeeds. It proves
that the original frame was forwarded, not that the coordinator durably applied
it. Poll the real coordinator operation record for that second assertion.

`replay_handoff(original_event, source_dir=None)` injects only an original server
`AgentHandoff` frame whose event occurs exactly once in the source JSONL and whose
archived bytes still match its length and SHA-256. `source_dir` can identify an
earlier relay run after a GUI restart. The bytes, including framing, are copied
unchanged to the one active Eva connection of the bound GUI. Replay is separately
marked `eva_exact_replay`, `injected=true`, `bytes_changed=false`. Client Created
receipts and synthetic provider replies cannot be replayed through this API.

## Peer identity, shutdown, and evidence scope

The services see the relay process's `SO_PEERCRED`, not the GUI PID. The relay
records the actual GUI-side kernel peer, the bound GUI executable hash/start
ticks, its own PID/executable identity, and the service peer PID. Events explicitly
record `kernel_peer_identity_preserved=false`. This test does not prove that
kernel peer identity survived proxying.

One separate relay process is required per GUI lifetime. It watches pidfds for
both the driver and GUI; GUI death closes the sockets, stops workers, restores
the exact original Workspace socket inode, and ends the relay process. Call
`close()` and check its exit/restoration receipt before relaunching a GUI. Then
independently inspect the backend for released native view leases. In Aether,
use the actual GUI window PID, not the WebDriver PID, and retire the old WebDriver
before reopening. Restore the original Eva setting or start a fresh relay for
the new GUI. Stop the relay before restarting Workspace itself; the moved socket
belongs to one unchanged Workspace process. Coordinator restarts may reconnect
through the same Eva endpoint while that GUI remains alive.

`events.jsonl` gives ordered event IDs and monotonic timestamps. Target original
frames live under `frames/` with SHA-256 and byte length in their event. `ready.json`
records the original/proxy inode identities; `closed.json` records process exit
and socket restoration. The orchestrator still owns source/build identities,
provider counters, screenshots, real operation/catalog assertions, and pass/fail.
For actual proposal creation the expected coordinator mock count is initially
`0→1`, then remains `1` through crash/restart/replay; task provider starts remain
zero. This is different from the seeded native reopen test's `0→0` counter.

Run the local framing/evidence/fault-boundary regressions with:

```sh
python3 -m unittest discover -s tests/terminal-family/eva-draft/creation -p test_relay.py -v
```

## Proving a new coordinator recovered the ledger

For `both` mode at either persisted cut, a connectable socket is insufficient: the listener can exist before the replacement coordinator loads `operations.json`. After confirming the old process has exited from SIGKILL, and before launching its replacement, the driver archives the exact ledger bytes as `operations/coordinator-killed.json`. Both subsequent checkpoints must retain the same task and complete binding, remain `Running` with no success receipt, and have a report count strictly greater than this post-exit baseline. The independent validator checks the original ledger digest and the exit/capture/launch timestamp order. A stale `Running` row cannot establish recovery. This additional condition does not apply to the unpersisted cut or the `gui` diagnostic mode.

## Cross-terminal adoption

A saved-cut run can additionally open its exact task in another product with
`--resume-app aether --resume-binary PATH --resume-repo PATH
--resume-build-receipt PATH`. Supply `--aether-source`, `--bridge` and the frozen
jsh inputs when Aether is either product. Source and target binaries must have
real recovery-enabled Cargo receipts and match the frozen input source set.
The lane selects each product’s existing creation adapter. Ember and Frost require
the frozen real jsh auxiliary, as Aether does. Select saved cuts
explicitly with `--case after_created` or `--case after_success_reply`.

After the original approval, Save, crash and same-product recovery, the runner
kills the source GUI and opens the target product on the same Workspace service.
The existing target UI selects the saved task. The gate checks the original
Workspace ID, namespace, full authored task UUID/content and Eva approval binding,
an unchanged Created state, no execution ownership and the original provider
counters. A separate screenshot and read-only backend checkpoint retain the
cross-product evidence. The validator rejects a different task, a recreated UUID,
a changed origin or a provider invocation. This extension leaves Start unpressed.

The optional lane adds a `cross_adapter` record to each creation report. A saved
cut run remains a subset of the original three-cut acceptance matrix. Tool unit
fixtures exercise rejection rules and do not constitute a native UI result.

Validate a single saved-cut lane independently of the full fifteen-case matrix.

```sh
python3 tests/terminal-family/eva-draft/creation/validate_cross_adapter.py \
  --report /path/to/forge/after_created/forge-creation-case.json \
  --inputs /path/to/frozen-inputs.json --source forge --target aether \
  --output /path/to/cross-adapter-result.json
```

This command requires coordinator restart, both exact production build receipts,
and the target adoption record. It rejects unit-only fixtures and historical
single-product reports that lack a cross-adapter step.

GTK saved-task OCR captures the private root and retains a pixel-exact client
crop with its actual X11 PID, window ID and absolute geometry. Matched input
coordinates are translated to that verified client and rejected outside it.
This retains the actual composited pixels when a small client crop changes OCR
segmentation. Each capture and translation is archived under
`saved-task-captures/`.

GTK Start readiness is read from the exact owned accessible button. Ember and
Frost use their existing rendered-control driver, retaining the actual window
PNG, OCR TSV and selected provider’s exact Start label under
`saved-task-controls/`. These readiness probes leave Start uninvoked.
