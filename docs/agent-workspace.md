# Agent Workspace

Agent Workspace is the shared conversation layer used by Anvil, Forge, Ember
and Frost. The desktop has a permanent conversation sidebar and one central
work surface. CLI conversations open in a real terminal; API chats and native
tasks use their own central views. The inspector is secondary. Inspecting a
result does not start an Agent. Explicit activation opens that exact source.

The shared v2 contracts, deployment requirements and evidence boundaries are
documented in [Agent Workspace v2](agent-workspace-v2.md).

## User workflow

1. Search the sidebar or scope it to a project, running work, or work needing
   attention. Pins precede recent conversations. Provider names, runtime facts
   and recorded history remain separate.
2. Activate a Codex or Claude CLI row. An existing pane for the same source is
   reused. Otherwise the frontend attaches an ordinary terminal pane to the
   shared session host.
3. Use the provider's terminal input directly. There is no second outer
   composer around a CLI TUI.
4. Close the attachment or press **Ctrl+]** to detach. The managed CLI keeps
   running. Activate its row again to reconnect. **Stop** explicitly terminates
   the managed process group.
5. Open an API chat or native task to use its real structured view. The
   composers preserve multiline input: Enter inserts a newline and Ctrl+Enter
   submits. Task creation, execution, validation and acceptance remain distinct.

One attachment owns CLI input at a time. A second application cannot start
another provider for the same managed session. Detach the existing attachment
before attaching elsewhere. Unmanaged CLIs are reported as conflicts when their
exact source can be established; they are not silently killed or adopted.

## Ownership and data model

| Object | Meaning | Owner |
| --- | --- | --- |
| Conversation | Identity, title, pins, tags, draft, API history | Shared SQLite store |
| Provider history | Original transcript and native session ID | Provider CLI |
| Runtime | An executing process and its lifecycle | PTY host or native task runtime |
| Attachment | Terminal client authorized to send input | Host input lease |
| View | Selection, reading position, displayed history, local edits | Frontend |
| Task | Goal, isolated worktree, validation, acceptance | Existing TaskManager |

A source identity includes provider, host, canonical provider home and native
session ID. A UUID alone is insufficient: two accounts can contain the same ID.
Normal and archived copies within one home still identify one conversation.
Catalog discovery preserves equal IDs from different homes. Sidebar activation
and new organization writes use this identity, including older management
dialogs.

The API store uses a different namespace. Shared numeric ChatStore IDs begin at
`1 << 48`; legacy local allocation stays below that boundary. Legacy snapshots
are imported idempotently with durable mappings. An already-shared chat is not
reimported when another window saves it.

The older SessionLibraryStore file remains a compatibility input. New workspace
metadata is authoritative in SQLite. Index refresh updates source facts without
overwriting a shared alias, tags, archive or pin. Organization batches validate
all targets before a transaction begins.

## Modules and deployment

| Module in `agent_workspace` | Responsibility |
| --- | --- |
| `model` | Source identities, sidebar rows, runtime facts, chat records, receipts |
| `client` | Bounded worker queues, requests, embedded host and attachment entry points |
| `protocol` | Versioned Unix-socket messages and frame limits |
| `store` | Single-writer SQLite transactions, migrations, history and draft ownership |
| `ownership` | Private paths, process start identity, inherited kernel leases |
| `host` | Persistent PTYs, terminal snapshots, attachment ownership, cleanup |
| `projection` / `query` / `actions` | Shared status, attention, capabilities, structured queries and shortcut scope contracts |
| `search` / `context` / `result` | Indexed text, explicit context handoffs and worktree validation evidence |
| `queue` / `overview` | Durable dependency intent and read-only observed resource counts |

Each frontend calls `run_embedded_if_requested()` before GUI initialization.
Its installed executable can launch the host and attachment without a separately
installed helper. The standalone `jterm-sessiond` binary is available for
packaging and integration tests.

This release uses **workspace protocol 2** and **SQLite schema 5**. Install the
shared core, embedded host and all four frontend builds together. A protocol
mismatch fails explicitly; updating a GUI does not authorize killing an older
host, taking over its leases or replaying an uncertain request. Finish or stop
active work through the currently installed version before a planned host
restart. Closing a GUI alone does not stop a hosted provider. Older binaries
must not open a database after its schema has been upgraded. Back up the private
state directory before a planned downgrade; schema rollback is not automatic.

`WorkspaceClient::new()` performs no filesystem/socket I/O on the UI thread.
Its worker handles commands with bounded queues: 32 requests and 64 replies.
Frontends correlate replies with the request ID and selected conversation epoch.
Queue admission is not a durability receipt.

State lives at `$XDG_STATE_HOME/jterm/agent-workspace`, falling back to
`~/.local/state/jterm/agent-workspace`. `JTERM_WORKSPACE_STATE_DIR` selects an
explicit absolute root, including isolated test deployments. State/runtime
directories must belong to the current user and have mode 0700. Existing
insecure directories are rejected instead of changing permissions on an
unrelated user-selected path. Long paths use a shorter private endpoint derived
from the state root.

## Shared API conversations

The daemon serializes database writes. SQLite schema version 5 retains verified submission-owner process identity,
per-view reading positions, durable API and native execution snapshots, and
replay-proof native operation identities, and adds shared search documents,
context revisions and dependency intent; unsupported
future schemas fail explicitly.

A bounded snapshot feeds ChatStore and model context. A separate message table
retains completed exchanges for older-history paging. Draft revisions are
independent of conversation revisions so typing can continue while an answer
streams. Reading positions belong to an identity and view, not a row index.

Submission is an acknowledged transaction:

1. Save the exact snapshot and wait for its revision.
2. Request `BeginSubmission` with conversation revision, draft revision and text.
3. Send `StartApi` with that receipt and the resolved provider configuration.
   The host records admission before releasing its supervised API worker.
4. Observe sequenced previews and the result. The host commits the complete
   user/assistant pair and terminal execution state in one SQLite transaction.
   A lost acknowledgement is resolved by receipt; it never repeats HTTP.

Closing a view drops its observation and releases its control lease. The host
continues the request. Reopening the conversation restores the pending user
turn and current preview without creating another submission. A live view's
control lease cannot be taken by a second view; read-only observation is allowed.
Stop keeps the submission reserved until transport cleanup is acknowledged.
Controller identity includes PID, process start identity and a fresh generation.

The inherited conversation lock survives in worker descendants. After a host
crash the persisted execution is marked Interrupted with an unknown outcome;
it is never automatically replayed. A surviving descendant keeps new execution
locked. Historical execution state cannot activate live controls. Older hosts
advertise no background API capability, so updated frontends retain the draft
and request a host update before beginning a submission.

An old response cannot complete a newer submission, clear a later draft, or
write into another selected chat. The database verifies the real client PID
and start identity through Unix peer credentials. A dead GUI owner can be
recovered while the host remains alive; PID reuse alone grants no ownership.

Older-history pages contain complete user/assistant pairs. Cursors are returned
only when more history exists. Reading older pages does not enlarge model
context. Rename, pin, tag, archive and delete are shared operations. Deleting a
CLI session removes its local workspace entry, context and indexed history. A
source-qualified removal keeps it out of future discovery in all four
frontends. Its original Codex or Claude history remains on disk. A live
session or a retained runtime lease must be stopped before deletion.

API credentials remain in each frontend's existing API configuration. The
resolved request configuration crosses the private same-user socket and worker
stdin only; it is absent from argv, Debug output and SQLite execution records.
API credentials are not read from CLI login files. An HTTP chat is not
presented as a consumer ChatGPT or Claude web conversation.

## Persistent CLI runtime

`managed_launch()` builds an argv plan for an ordinary terminal pane without
shell interpolation. The daemon revalidates the original cwd, transcript and
provider home before spawning.

The host owns the PTY, controlling terminal and process supervision.
The handshake returns a terminal snapshot and sequence boundary, followed
by sequenced output from that runtime incarnation.

A runtime keeps its epoch across reconnects. The host checks the client
name and epoch on incoming requests. Queued input, resize and viewport
operations also have to come from the socket that currently owns the PTY.
Reusing a client name does not transfer pending operations to the new
connection. A late detach can release only its original attachment.

A read-only [live preview](benchmarks/search-media-20261227/round-24.md#live-viewport-observations)
writes a space for each concealed character or grapheme without copying
its original text into the reply. This also covers a
[concealed continuation cell](benchmarks/search-media-20261227/round-25.md#ssh-frames-and-read-only-previews)
in a custom frame. Cell widths and the position of later text stay
the same. Ordinary attached terminal updates still
carry the underlying text and its concealment flag.

After the provider exits, the host keeps one read-only terminal frame.
A viewport poll returns the exit status and includes the final frame
only when no acknowledgement is pending and the client has yet to
accept that revision. While waiting for an acknowledgement the host
reports `finished: false`. It [checks the frame revision](benchmarks/search-media-20261227/round-23.md#workspace-viewport-polls)
before converting cells for delivery.

The host keeps the most recent 128 KiB of raw output for validation.
When the buffer fills, it discards the oldest bytes before adding a new
chunk and marks the capture as truncated. This limit is independent of
the reconnect snapshot.

Snapshots preserve primary/alternate screens, incomplete UTF-8/CSI input,
margins, pending wrap, SGR, tab stops, cursor style, application keypad and the
Kitty keyboard stack. Tests reconnect at every byte boundary in a representative
terminal stream. This bounded recovery surface does not replace the provider's
full transcript.

Kernel file locks are inherited by provider processes. Closing a GUI does not
release runtime ownership. If the host dies while a descendant survives, another
host fails closed rather than starting a duplicate. A recorded PID or elapsed
timeout alone is never enough to steal a lease.

The shared native PTY launcher establishes the controlling terminal. The host
registers the runtime after it confirms exec and starts the I/O worker.
Registration errors retain the exec-confirmed phase and reap the child before
releasing its leases. Attachment uses the registered runtime and its epoch.
Explicit Stop and abnormal cleanup terminate the group and delay leader reaping
until supervision finishes. The host reads the bounded final output before
recording exit and publishing the terminal result.

## Native providers

### Codex

Native Codex requires the audited **0.147.0** app-server protocol. Preparation
pins the task worktree and executable, validates empty private configuration,
and supplies an in-memory ChatGPT access grant. User trust, refresh tokens,
hooks, plugins, MCP configuration and marketplace state are not copied.

New threads use durable application-owned profiles under `native-profiles`.
A private marker records task, worktree, relative cwd, branch, title and exact
thread ID, with no login material. Provider history survives Finish and restart.

After a clean Finish with verified cleanup, **Resume native** can reopen the
same task in the current application. Preparation checks the original
task/worktree/branch, acquires the profile lease and reads a fresh access grant.
Changed config, linked files and identity changes are refused. `thread/resume`
rebinds persisted cwd/runtime roots to fresh pinned descriptors. It does not
resubmit the original goal.

History uses `thread/turns/list` pages of eight. Bounded historical
user/assistant text is separate from live events. Old tools, approvals and file
changes never become current actions. The view keeps at most 64 turns / 1 MiB;
the provider retains full history. **Load earlier** follows its cursor and
refresh starts at the latest page. A history-read error is shown without
making the loaded thread unusable.

Resume installs a new local stream epoch. Old worker events cannot affect it.
Prior validation is invalidated and a new turn requires an explicit send.
Existing containment and approval gates remain enforced.

Native profiles also appear in the CLI sidebar. The marker supplies durable
cwd instead of the obsolete `/proc/self/fd/N` from provider history. Terminal
launch uses the same `CODEX_HOME` and explicit `--cd`. The profile lease
excludes simultaneous native and CLI runtimes. The explicit handoff reuses
an access-token-only credential grant in a sealed Linux memfd. The profile
contains a descriptor link while that CLI runs; no token or refresh credential
is written there. A guarded marker permits cleanup after a host crash without
overwriting replacement credentials. Expired grants fail without new login or
automatic operation replay. Native profile CLI rows require this task handoff
when no matching managed PTY is already running.

An Eva-authored draft can record its approved operation and origin when the
composer creates the task or binds its exact original context. The workspace
enforces one hosted task per Eva operation. `InspectEvaHandoff` resolves the
stable task ID with an optional exact workspace ID, and compares the handoff
operation, original host, project and revision against the stored binding.

After the original window disconnects, `jcompaniond` can query that evidence
from the private local workspace socket. Recovery only publishes the proved
lifecycle. An interrupted execution, an unavailable host or a mismatched
binding leaves the outcome unknown. Launch and control still follow ordinary
task actions and leases.

The immutable release pins currently predate the workspace evidence request.
Check the integration using the updated sibling core sources.

```sh
python3 scripts/family-cargo.py forge check --features eva-handoff-recovery
```

Use the corresponding application name for Anvil, Aether, Ember or Frost. Run
the updated workspace host and coordinator for end-to-end recovery. The Aether
composer persists the binding with its saved draft. The other four persist it
with the first explicit hosted launch. A draft or a PTY-only task outside the
workspace host retains its last locally proved state until its window closes.

Protocol source:
[Codex rust-v0.147.0 thread protocol](https://github.com/openai/codex/blob/rust-v0.147.0/codex-rs/app-server-protocol/src/protocol/v2/thread.rs).

### Claude

The native conversation driver supports sequential turns. First use reserves
one UUID with `--session-id`. Later turns use `--resume` with that UUID and
the original provider home. Each turn owns a real child process; its predecessor
must be stopped and reaped first. The session lease stays held while idle.

One SessionStarted covers the conversation; each turn has its own start and
completion. SessionEnded occurs only on Finish, cancellation or failure.
Duplicate sends are atomically rejected, and a mismatched provider ID fails.

The print protocol has no interactive approval channel. It uses
`--permission-mode dontAsk` and reports permission denials with an actionable
terminal-continuation message. It does not enable
`--dangerously-skip-permissions`. Text and retained turns use the existing
bounded structured view.

Provider flags follow the official
[Claude Code CLI reference](https://code.claude.com/docs/en/cli-reference).
Kimi remains one-shot; different capabilities are not hidden behind a universal
resume button.

## Lifecycle boundaries

The persistent host owns managed CLI PTYs, supervised API HTTP requests, and
structured native Task runtimes. All four GUI adapters use hosted native
views. Closing a view detaches control; the provider and its bounded event
reducer continue in the host. A second frontend reads the same task/view and
may obtain a fresh control generation after the previous view detaches or its
PID/start identity dies. Another live controller is reported as a conflict.

Native launch captures the requesting process's provider profile and PATH.
Authentication overrides cross only the private same-user socket and remain
in memory. Durable task/view snapshots contain neither that environment nor
API keys. Initial native admission and every control operation are reserved
before dispatch; uncertain operations are never automatically retried. Event
snapshots are bounded, and replay does not reactivate historical approvals.
A host restart records an interrupted outcome. Surviving descendants retain
the inherited kernel lease and exclude a replacement writer. An explicit
Codex restore verifies profile provenance and the exact recorded thread, with
no initial prompt or repeated turn.

**Continue in Terminal** requires stopped native authority and verified cleanup.
The host discovers that exact provider ID in its original profile, acquires
its CLI lease, and starts the managed PTY before the requesting GUI attaches.
It retains task ownership until CLI cleanup is verified. Missing history,
changed profile/cwd, another live owner, and unconfirmed descendant cleanup
remain readable conflicts rather than starting a new task goal.

Task validation is also owned by the host: preparation verifies the original
worktree and shell, then a supervised PTY retains the task lease through
verified cleanup. Closing its terminal only detaches the output view. Reopening
attaches the recorded validation ID and epoch; it cannot create a replacement
command. A completed output view stays readable until closed. Host crashes mark
unconfirmed validation inconclusive and never repeat it. Complete, accept,
archive and restore require a current control lease and a checked state version.
An arbitrary frontend task snapshot cannot overwrite the authoritative reducer.
Redacted command evidence stays readable but cannot become executable after the
original in-memory evidence has been lost.

Each frontend has a persistent Agent Workspace group toggle, enabled by default.
Hiding the group keeps terminal navigation, selected conversations, drafts,
width and scroll position, and leaves background work running. Expanding it
restores the same navigation state.

Consumer ChatGPT/Claude desktop/web histories are not automatically imported or
synchronized. Providers retain their own authentication, transcript formats and
session IDs. Changing provider creates a new conversation identity.

## Verification

Coverage includes real host/PTY startup, killed attachment recovery to the same
PID, duplicate writer rejection, detach and descendant cleanup; two API clients
with exact receipts, stale owners and newer drafts; real localhost HTTP workers
surviving frontend exit, controller handover, Drop-detach, cancellation cleanup,
unknown outcomes after host crash, receipt resolution and credential nonpersistence;
idempotent migration,
source identities, complete-pair history, atomic metadata, private paths; screen
reconstruction across partial input; actual fake-Claude processes across turns;
and Codex resume/provenance/history/stale-stream protocol checks. Native host
integration tests use actual fake-Claude processes and independent frontend
processes: close/reconnect, stale controllers, exact second turns, durable
operation deduplication, explicit CLI handoff, host-crash surviving-owner
exclusion, and remote-view Drop without provider cancellation. Sealed access
grant tests verify token nonpersistence and preservation of replacement auth.
The managed cloud GUI evidence uses Xvfb/software rendering and local HTTP
fixtures; it does not establish real-model, Wayland/GPU or physical IME results.

Process, `/proc` and Unix-socket tests need an environment permitting those
operations. Sandbox denial is not evidence of product success or failure. The
pre-existing cgroup test requires a functioning user cgroup manager. Environment restrictions are recorded separately from feature regressions.

Real provider authentication and network requests need a smoke test with the
user's supported CLI/login. Fake-provider tests verify process/protocol behavior
without paid requests or claims of live account access.
