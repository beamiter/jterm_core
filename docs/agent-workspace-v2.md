# Agent Workspace v2

This release extends the existing hosted CLI, API and native runtimes. Hosted
execution already existed before v2. A GUI view detaches from that execution;
the host and provider lifecycle is separate. A host crash still produces an
interrupted or unconfirmed outcome, and surviving kernel leases prevent a
second writer. No new catalog, query, result or queue operation grants runtime
control or replays a provider request.

## Deployment

Use **workspace protocol 2** and **SQLite schema 5** as one release across the
shared core, the embedded host and Anvil, Forge, Ember and Frost. A protocol
mismatch is an explicit error. The client does not kill an older host, steal
its ownership or retry an uncertain operation to make an upgrade succeed.
Finish or stop active work with the currently installed build before a planned
host restart. Closing a GUI is not a host restart.

The new host upgrades an older supported database through the single writer.
An older binary must refuse the new schema. Back up the private state directory
before a planned downgrade; a schema rollback is not supplied. No protocol
version implies that SSH or DLC execution adapters are installed.

## One presentation and query contract

`WorkspaceRow::presentation()` separates runtime, task lifecycle, validation,
recorded history, attention and provider capabilities. Source-qualified
`ConversationId` values are stable across sorting and filtering. A displayed
row or a suggested primary action does not authorize approval, submission,
start, stop, resume, acceptance or owner takeover. Primary actions navigate to
the exact conversation and its evidence.

The authoritative inputs are current host catalog rows and
`AgentRuntimeManager::workspace_row(task_id)`. A frontend may construct a local
fallback with `WorkspaceRow::from_task(namespace, task, activity)`, supplying
only activity observed from actual owners. Saved lifecycle text is not proof
that a process is live. `IndexSessions` strips all runtime authority and retains
recorded metadata; a scanner cannot manufacture live requests or capabilities.

`WorkspaceQuery` is shared by catalog filtering and document search. It accepts
quoted phrases, negative terms and fields for provider, kind, project, branch,
status, runtime, validation, attention, tags and identities. `body:` and
`content:` require indexed text. `matches_document` lets a positive unfielded
term match row metadata or document text; a negative term excludes matches in
either. Quoted unknown fields, URLs and Windows paths remain literal text.
Invalid structured syntax is reported, rather than silently broadening a
search. Queries are limited to 4 KiB and 64 terms.

For CLI history, `status:` describes recorded provider history. `is:live` and
runtime fields describe observed execution. Reading an old input request or
approval does not create a live request. Archived records stay excluded unless
requested explicitly. `WorkspaceSearchIndex` orders the catalog projection by
relevance, recent, oldest, pinned-first or attention; frontends retain selection
by ID. The persistent body-search API uses its document cursor and does not
claim those catalog sort modes.

`WorkspaceAction` names actions consistently and records input scope. Composer
Ctrl+Enter and terminal Ctrl+] retain their established meanings. Navigation
shortcuts must not consume terminal input or IME composition. These contracts
are not a substitute for desktop IME or accessibility verification.

## Search and exact evidence

Schema 5 adds an incremental FTS5 trigram index and a bounded fallback for short
terms. `CatalogPage` pages up to 256 rows using a stable numeric cursor.
Catalog pages and refreshes read each conversation and its optional hosted API
job together. A live job without a matching admission receipt still appears
as a conflict. Search loads this same state once per consecutive run of
documents from a conversation.

Refresh selects up to 4096 conversations by pin and descending numeric ID,
then orders the selected rows by pin, recency and stable identity. On first
open, SQLite reads each existing conversation once to index its pin alongside
its numeric ID. This index costs one entry per conversation and maintenance
when row JSON changes. Repeated provider scans skip writes for unchanged
rows after applying local titles, archive flags, pins and tags. Paging
continues to use numeric ID order regardless of pins.

On upgrade, SQLite also scans conversations once to index only the row IDs
with an active API submission. The host checks those requests against the
owner process and kernel lease before reclaiming abandoned work. Idle
conversations require no entries in this index.

Loading a saved API chat restores up to 100 messages in complete pairs
within a 1 MiB text budget. The host checks for one more indexed message
than the restored window contains, so it need not count a long transcript
on each restore or draft edit. An imported truncation marker still reports
older history. Saving checks the original pairs for overlap before appending
new messages, even if the visible snapshot omitted an invalid pair.
The history reader builds turns directly for the active window. Only paged
history keeps sequence numbers and role strings. The reader uses `simdutf8`
to validate SQLite message fields, catalog JSON, uncached templates and drafts when
the field has at least 512 bytes. Malformed values go through the original
SQLite conversion to preserve the error and byte offset. If an answer alone
would exceed the remaining budget, the reader waits for its matching
question before stopping, so an orphan answer cannot hide older pairs.
For borrowed histories, snapshot construction checks the role sequence
before selecting the newest complete pairs that fit both the turn and byte
limits. Only the retained texts are copied.
Saving and starting a submission still check the stored row, template,
messages and job state. Submitting checks the same complete pairs and
window limits as loading, without copying each message body. Both operations
skip building a display snapshot and checking for an older page before the
write. A save builds the reply from the post-write window before committing
the transaction.
During a save, the host reuses the validated input to restore block context
only when the stored template matches it byte for byte. For repeated
loads and draft edits, each open store can retain one validated template
of 8 KiB to 1 MiB and its active block context (up to 512 KiB). Reuse
requires SQLite TEXT with the same bytes, even at the same revision.
Deleting a conversation with the workspace delete command drops the
entry and its context. The first read pays for a copy. A different
nonempty template goes through the bounded decoder. The host still
reads the current messages, draft, metadata and job from SQLite for
every reply.
For single-chat replies and imports, the host keeps the first validated JSON
encoding if it fits the 8 MiB limit. If escaping pushes it over the limit,
the host applies the usual snapshot compaction order before encoding again.
For a validated chat, the encoder can copy plain message bodies into
empty fields in the JSON envelope. It escapes one trailing LF or CRLF
without changing the line ending. Serde writes all metadata and any
message whose remaining body contains a character below U+0020, a
double quote or a backslash.
The copied messages must total at least 8 KiB before escaping. The
combined draft, context and messages left to Serde must fit within one
eighth of that size. The encoder checks the expected empty and nonempty
text fields and the complete JSON byte count, including the extra bytes
for line endings. A mismatch falls back to ordinary serialization.
The bounded decoder checks compact v2 snapshots in one pass. Legacy and
reordered snapshots still load, and malformed inputs retain the same error
precedence, including duplicate version fields and trailing content.
The host reads the acknowledged draft and its API job together. Both
`SetDraft` and `SaveChat` rebuild the reply before committing the write.
If the resulting chat cannot be loaded, the revision, draft, history and
search updates roll back together. A rejected draft for a CLI session
does not advance its revision.

`Search` returns at most 100 hits, scans at most 4096 candidate records per
page, and reports coverage and pending work. Background backfill processes up
to 64 conversation records and 64 messages in one transaction. Search and
background polls skip the write transaction when both queues are empty.
On open, the host builds a temporary table of numeric IDs from pending
conversations only. This costs one temporary key per queued conversation
and a lookup when a conversation enters or leaves the queue. Each batch
reads those keys newest first, including newly queued work, then processes
messages in sequence order. Queue edits and deletions update both tables in
the same transaction. The on-disk queue keeps its existing format.
Provider history remains explicitly indexed excerpts. Coverage does not
claim every source file has been read.

The first open of an existing workspace builds a partial index for coverage.
It scans the document table once and stores one compact entry per provider
or imported history document. Inserts, source changes and deletes maintain
those entries. Counting external documents can then scan the smaller index
without reading message bodies.

For example, `compiler "failed to link" -body:retry` can match `compiler` in
the conversation title and the phrase in a message. Both terms must match,
and the message must omit `retry`. Use `body:"failed to link"` to require
the phrase in indexed text.

Before the page scan, FTS5 intersects usable fragments from positive `body:`
and `content:` terms. Across conversations it also checks up to four distinct
fragments from positive free terms, preferring longer fragments. Each may
match the document or its conversation metadata. Rust checks all query terms
against each candidate, including exclusions, short terms and Unicode matches
that the trigram index cannot narrow safely.

Set `WorkspaceSearchRequest.conversation` to restrict results to one
conversation. Each page evaluates metadata filters and free terms once
against that conversation's current state, even if indexing is pending.
A failed title filter or an excluded word in the title rules out the whole
conversation. In that case the page returns coverage with no continuation
cursor. Free terms absent from metadata become body constraints, including
exclusions. Positive indexable fragments share a single FTS5 query within
the conversation's document ID range. The scan checks the exact conversation
ID for interleaved documents without loading the same row JSON again.

Both scoped and cross-conversation searches reject stored rows whose embedded
identity disagrees with their catalog key. This keeps evidence attached to
the conversation that owns the document.

Keep the same scope and query when passing `next_before` as `before`, even
after a page with no hits. The cursor limits document IDs. Newer metadata
still applies to older messages.

Excerpts prefer the first matching body phrase in the redacted document,
then a positive free word. Case-insensitive matches map back to the original
characters, including when lowercasing expands a character such as `İ`.
The same conversation's projection can be reused across consecutive documents
on one page. A new request reads fresh conversation state.

Search hits carry conversation identity, event identity and revision.
`ReadSearchDocument` reads that exact revision and refuses a stale anchor.
Opening or searching evidence does not start a provider, send a message or
expand a model's context window. External text imports are bounded to 32
documents per batch and 256 KiB per document. Failed or partial imports must
remain visible as coverage limits.

A new revision with the same redacted, bounded text keeps its document ID and
FTS postings. A revision or truncation change alone also leaves the source and
message indexes untouched. The old revision can no longer be opened. Reusing
the same revision with different evidence still rejects the entire batch.

## Context and handoff

`ReadContext` and revision-checked `SaveContext` persist a goal, completed work,
remaining work, constraints and selected materials. A packet holds at most
16 materials and 64 KiB of visible text. Materials can retain exact source
conversation, event and revision references. Reading history does not add it
to a packet automatically.

`ReadReviewedContext` returns the saved packet after checking its exact
revision, conversation working directory, Mission identity and revision, and
the current task incarnation linked by that Mission. All recorded source
event revisions are rechecked by the Workspace owner. The request supports
the full 64 KiB material budget. A frontend can request this immediately before
preview and again before explicit submission, and compare the returned packet
with the preview the user approved.

`BuildHandoff` produces a previewable draft for a **new** target conversation.
It does not transfer provider thread IDs, credentials, control leases,
approvals or runnable tool calls. The draft must fit the existing 16 KiB task
goal limit; an oversized draft fails without modifying its saved materials.
Starting the target task or sending the draft still requires the existing
explicit user action and its normal preflight.

## Result and validation evidence

`InspectResult` performs asynchronous, read-only inspection. Its report ties
task identity and run identity to the task baseline, current changes and
validation evidence. It does not run tests or accept a task. All changes from
the task baseline are displayed; pre-existing and external edits are not
attributed to the Agent.

The worktree capture uses SHA-256 over the verified task HEAD, baseline,
branch, status, tracked changes, staged changes and non-ignored untracked file
contents. Each captured Git output is bounded to 1 MiB. Untracked evidence is
limited to 2048 files and 16 MiB in total; unsupported paths, special files or
changes during capture fail explicitly. Ignored build artifacts are excluded.
Repositories containing submodules are currently refused for validation
evidence; the fingerprint does not claim to cover their nested working trees.
The fingerprint is a point-in-time observation, not a filesystem lock. Display
excerpts retain at most 128 KiB of diff and 16 KiB of status, with explicit
truncation fields. Truncating the display does not narrow the captured evidence
used for the fingerprint.

Validation captures evidence before and after the command, retaining its
command, cwd, shell and execution times. A passing command with changed
evidence is stale. Acceptance rechecks the current fingerprint and exact
validation command, and retains the existing ownership and lifecycle gates.
Passing validation and accepting a task remain separate operations.

### Apply a reviewed repair to a failed native task

`InspectNativeRepair { target, source }` previews an accepted repair task
against a failed validation. Both worktrees must be clean, attached to their
registered branches and in the same repository. The repair must start from
the failed task's exact HEAD, advance it, and have current passing validation
and explicit acceptance. The preview binds both task incarnations, sequences,
validation attempts, Git heads and fingerprints. It displays the bounded
repair diff. A result from a capable host advertises this action only for a
current failed validation.

`ControlNative` with `ApplyReviewedRepair` uses the target's current control
lease, the reviewed digest and a canonical operation UUID. The host checks
both worktrees again, then stores a pending receipt and the target ownership
lock in one database transaction. It checks out the reviewed Git tree and
advances the target branch with an exact-head compare-and-swap. A successful
application invalidates the old validation while retaining its attempt
number. Running fresh validation and accepting the target remain explicit
actions.

`InspectNativeRepairReceipt { target, operation }` reads the durable outcome
after a timeout or host restart. An exact repeat of a completed approval
returns the recorded receipt. A pending receipt keeps the target protected
for inspection, including when Git exits with an error. The host never
replays the Git command. Workspace schema version 7 protects pending repairs
from older hosts that cannot interpret their receipts. Completing the last
pending repair restores version 6.

## Task queue and observed resource use

`QueueUpdate` records bounded dependency intent in the same single-writer
SQLite database. A global revision prevents one view from overwriting another
view's changes. There are at most 256 entries and 32 dependencies per task.
The store requires exact catalog task identities, rejects self-dependencies,
duplicate dependencies and cycles, and applies updates atomically.
`WorkspaceQueueChange::UpsertBatch` records several existing tasks and their
dependency edges in one revision. All task identities and the resulting graph
are checked before any write. A repeated task in the same batch is rejected.
The original `Upsert` command remains available for single-task edits.

`QueueSnapshot::project(rows)` is read-only. Dependencies are satisfied only by
explicit task acceptance, including an accepted task subsequently archived.
A passing validation does not release dependent work. Missing task details,
unconfirmed outcomes and existing runtime owners stay visible. A ready task
must still be opened and started explicitly through its original host control
path. Queue writes never spawn a provider or schedule an automatic retry.

Observed overlapping worktree paths block readiness hints. This is separate
from the existing single-conversation writer lease. Catalog observations do
not lock a worktree against every external editor or shell, and incomplete
catalog coverage cannot prove the absence of other writers. Execution and
acceptance still enforce their own live ownership and evidence checks.

`WorkspaceOverview::from_rows(rows, catalog_complete)` counts current observed
CLI/API/native activity, task terminals, validation, acceptance and attention.
It labels an incomplete catalog explicitly and never infers process activity
from transcript text. Validation-only tasks and terminal task fallbacks are
not reported as native Agent execution. These are conversation/runtime counts,
not measurements of OS CPU, memory, wall-clock cost or billable usage.

Execution location intent supports Local, SSH and DLC. The current Agent
Workspace runtime has a local execution adapter. Remote intent is retained
visibly and is blocked with its missing-adapter reason. It is not silently
launched locally, and this release does not claim verified SSH/DLC Agent
execution or cross-host migration.

## Read-only remote workspace over SSH

`WorkspaceSshHost::new(alias, remote_executable, expected_host_id)` and
`WorkspaceClient::with_ssh_host(config)` provide a real read-only SSH transport.
The user explicitly supplies an existing SSH configuration alias, the absolute
path to the installed remote frontend or `jterm-sessiond`, and its host ID.
Run that program with `--jterm-workspace-host-id` on the remote machine to obtain
the ID. Executable paths containing spaces, parent traversal or shell syntax
are refused. `with_ssh_executable` supports an explicit alternate local SSH
binary for packaging or fixture transports.

The connection uses BatchMode and StrictHostKeyChecking, clears forwarding,
disables agent/X11 forwarding and local SSH commands, and invokes only the
fixed `--jterm-command-stdio` mode. The remote helper sends its protocol and
host identity before receiving any query. The client verifies both, then
sends one bounded JSON command on stdin. Requests and replies have an exact
request identity. Query text never enters the remote shell command line.
Source-qualified conversation IDs are returned unchanged; frontends keep this
catalog in a separate remote view and never activate it through a local runtime.

Both client and helper allow only `Refresh`, `CatalogPage`, `Search`,
`ReadSearchDocument`, `ReadContext`, `ReadReviewedContext`, `InspectResult`,
`QueueSnapshot`, `InspectProjectWorkingSet` and `InspectProjectTerminal`.
Mutation and provider control are rejected before the local SSH process is
started and again at the remote helper. The helper connects only to an
already-running same-user remote host; it creates no host or database. SSH
known-host verification is still required independently of the workspace ID.

One supervised SSH process serves one request, with nonblocking bounded pipes
and a 75-second deadline. A wrong host, lost connection, malformed reply or
timeout returns an explicit error and is never retried automatically. Remote
observation does not enable SSH Agent execution, remote approvals, queue
mutation, DLC execution or cross-host task migration.

Workspace frame limits include the final newline. The general limit is
12 MiB, with an 8 KiB SSH greeting and a 32 KiB limit on interactive
project-terminal requests. Writers check the encoded size before sending
any bytes. Readers scan incoming fragments once and reject a full frame
budget without a newline. When one read supplies several
[terminal requests](benchmarks/search-media-20261227/round-25.md#ssh-frames-and-read-only-previews),
the decoder advances through complete frames in place. Each request
still has its own size limit and sequence check. The read-only bridge
accepts one reply and rejects trailing data, including output arriving
in a later pipe read.

## Continue a running provider terminal on another device

In the client's **Remote Workspace** or Aether's **Agent Workspace**, select
a verified SSH host and review its absolute root in **Project working set**.
**View terminal screen** reads one
frame. **Continue terminal here** asks the owning host for keyboard control of
that exact running terminal. If an existing view has control, detach that view
first. The host checks the reviewed project revision, selected conversation,
runtime epoch and live working directory. The original PTY keeps running on
the same host. **Detach terminal** releases keyboard control. If the connection
closes, review the project and explicitly reconnect before sending more input.

The interactive path uses the fixed `--jterm-project-terminal-stdio` executable
mode over the same verified SSH alias. It accepts only the selected terminal's
viewport operations on that connection. The host continues to enforce a
single writer and the initial frame acknowledgement before it accepts input.

The browser gateway can inspect one configured project with
`jterm-sessiond --jterm-browser-project ABSOLUTE_STATE_DIR ABSOLUTE_ROOT`.
This returns the validated project working set from an existing host.
`--jterm-browser-project-terminal ABSOLUTE_STATE_DIR ROWS COLS` accepts one
bounded JSON `ProjectTerminalTarget` line on stdin, then uses the existing
`jterm-workspace-terminal/v1` viewport messages. Both modes use only the
explicit existing state directory. The gateway is responsible for authorizing
the project root and the paired browser before invoking these local helpers.

`--jterm-browser-project-native ABSOLUTE_STATE_DIR` accepts one bounded
`ProjectNativeTarget` JSON line with `root`, `revision`, `conversation` and
`epoch`. It then uses the existing `jterm-workspace-native/v1` task projection
and Poll, Decline, FollowUp and Detach operations. The owning host verifies
the reviewed project fingerprint and selected live task before granting its
existing native control lease. It checks the registered repository, worktree,
branch, base commit and runtime incarnation again when the prepared attachment
returns to the owner. Declines and follow-ups retain their current task sequence
checks and follow-up sharing consent.

Both browser pipes count the final newline in the
[JSON frame limit](benchmarks/search-media-20261227/round-26.md#browser-terminal-and-native-pipes).
Project selections and terminal operations allow 32 KiB. Native
task operations allow 128 KiB. A request that fills its limit without
a newline closes the view without waiting for another byte. Responses
allow 16 MiB for a terminal and 512 KiB for a native task. The relay
checks each whole line before writing. Read JSON objects by field
name because serialization order can change.

Detach the first window with **Ctrl+]** and connect to the machine that owns
the Workspace host using your existing SSH account. From any terminal,
including an Aether SSH shell, list the running provider terminals and select
the epoch of the session you want to continue.

```sh
ssh -o StrictHostKeyChecking=yes workstation jterm-sessiond --jterm-live-sessions
ssh -t -o StrictHostKeyChecking=yes workstation jterm-sessiond --jterm-reattach RUNTIME_EPOCH
```

The list contains the provider, title, workspace identity, state and runtime
epoch. Reattachment restores the current screen from the original PTY. The
host rejects stale epochs and concurrent writers, and requires the previous
input queue to drain before admission. Closing the SSH connection or pressing
**Ctrl+]** releases the view and keeps the provider on its original host.
The same flags work locally with `jterm-sessiond` or a frontend that embeds
the Workspace dispatcher. An explicit Workspace state directory needs to be
the same on both terminals.

### Choose a detached terminal by number

After detaching with **Ctrl+]**, run either command in a terminal on the
same machine and under the same account. The first is a read-only list.
The second displays the detached sessions and waits for a choice.

```sh
jterm-sessiond --jterm-live-sessions --table
jterm-sessiond --jterm-reattach --pick
```

Anvil, Forge, Ember, Frost and Aether accept the same flags in place of
`jterm-sessiond`. Enter a row number and press **Enter** to continue.
An empty **Enter**, **Esc**, **Ctrl+C** or **q** cancels. The short epoch
identifies the row on screen. Only the complete epoch works with the
direct command. Scripts can continue reading JSON with the original
`--jterm-live-sessions` flag.

In a short split pane, the picker shows a range such as `1-3/7`.
Press **n** for the next page or **p** for the previous page before
typing a number. Only numbers on the current page can be confirmed.
The list and its numbering stay fixed until you close the picker.
On narrow terminals long labels are shortened to fit. Use the table
for full runtime identifiers and longer titles.

For a long list, add the same filter to either command. For example, to
continue a detached Codex terminal whose title includes “release”, run

```sh
jterm-sessiond --jterm-live-sessions --table --filter "codex release"
jterm-sessiond --jterm-reattach --pick --filter "codex release"
```

Each space-separated word must occur in the provider, title or runtime
epoch. Words are literal and compared in lowercase. Filtering happens on
the client and leaves the order of the matching rows intact. It does not
read terminal output. A filtered JSON list with no matches is `[]`.
The picker numbers only the matching detached rows, starting at 1.
Even a single match needs confirmation. A short epoch can narrow the
list, while direct attachment still requires the complete epoch.

The picker remembers the conversation and exact runtime shown in each row.
If another view attaches or the process restarts while the menu is open,
the choice fails. It never falls back to another terminal, starts a host
or launches a new provider. To choose again, reopen the picker. It requires
an interactive input and output terminal, including when used over SSH.

### Verify five-client project continuity

Run the clients in order from Anvil through Forge, Ember, Frost and
the Aether browser against the same two original provider PTYs on the owning
machine. Before each handoff, confirm that the previous client released
control and that its exact reply appears in the next client's reviewed view.
Send a distinct witness to each terminal and retain its complete reply.
Collect independent owning-host observations at the start and end of each
client leg, including the project revision, process birth, PTY, runtime epoch
and provider launch trace.

The offline verifier checks the retained native and owning-host observations
against the bundle's `artifact-sha256.json`. Supply a trusted manifest digest
when verifying a bundle received from another machine.

```sh
python3 scripts/terminal-family-project-continuity.py EVIDENCE_DIRECTORY \
  --manifest-sha256 EXPECTED_SHA256
```

## Continue a running native Agent over SSH

Release control from the original native task view or exit its frontend.
In an attached terminal, enter `detach` to release control. Connect to the
owning machine using the same operating-system account as Workspace. Select
`runtime_epoch` from the list of running native tasks.

```sh
ssh -o StrictHostKeyChecking=yes workstation jterm-sessiond --jterm-live-native
ssh -t -o StrictHostKeyChecking=yes workstation jterm-sessiond --jterm-continue-native RUNTIME_EPOCH
```

Enter `show` for the latest task status and native output. When the provider
is ready for a follow-up, enter `send TEXT`, review the redacted text, and
enter `y` to send it to the attached task. The host checks both the current
controller and the observed turn sequence. Stopped tasks, stale runtime epochs,
and sessions with another live controller are refused. Native approvals are
handled in a task window. `detach` releases control while the host continues
to own the running Agent. These commands also work in a local terminal.

## Continue a pending native approval between desktops

Use Aether and the receiving desktop under the same operating-system account
and Workspace host. Close the Aether view holding the running task, then
select the existing task in the receiving desktop.

| Receiver | Settings and task route | Release the task view |
| --- | --- | --- |
| Forge or Anvil | Enable `agent_tasks_enabled`, `ai_enabled` and `ai_share_command_context`. Open **Agent Tasks** and select the existing task. | Use **Close Tasks panel**. |
| Ember | Enable `experimental_task_sidebar`, `agent_workspace_enabled`, `ai_enabled` and `ai_share_command_context`. Open Tasks with **Ctrl+Alt+Shift+T**, select the task title and choose **View**. | Select the ordinary **Terminal** under **TERMINALS**. |
| Frost | Enable the same four settings and select the existing task in the task sidebar. | Select the ordinary terminal under **TERMINALS**. |

The pending request and the receiver's permitted decisions appear in its task
view. Ember shows a disabled **Allow once** control and an enabled **Deny**.
Frost shows the managed approval request with acceptance disabled and **Deny**
available. These controls reflect the receiver's current managed approval
policy. After releasing the receiver's view, select the same task under
Aether's **Native tasks** and choose **Open task** to continue.

The isolated local X11 journey uses a scoped Codex fixture. It checks that
each receiver holds the task's exclusive lease while
displaying the same pending request, refuses a competing controller, then
releases the lease and exits normally. Aether reopens the same task,
incarnation and runtime epoch, declines once and sends one follow-up to the
original provider process and thread. The fixture starts the provider once.

Run with exact receiver and Aether executables and a new receiver output
directory. The fixture uses the local user systemd manager for its transient
provider scope and a private X11 display. For Anvil set
`FORGE_NATIVE_RECEIVER_APP=anvil` and supply the exact Anvil binary and
digest. [GTK receiver](https://github.com/beamiter/forge/blob/0bc377436d222d4cec37943f9fbc873bb22b619d/scripts/test-live-native-task-receiver.py)

```sh
FORGE_NATIVE_RECEIVER_APP=forge \
FORGE_NATIVE_RECEIVER_BINARY=/path/to/forge \
FORGE_NATIVE_RECEIVER_SHA256=FULL_FORGE_SHA256 \
FORGE_NATIVE_RECEIVER_GTK_PROBE=/path/to/jterm_core/tests/terminal-family/eva-draft/creation/gtk_ui.py \
FORGE_NATIVE_RECEIVER_OUTPUT=/path/to/new-receiver-artifacts \
xvfb-run --auto-servernum --server-args='-screen 0 1600x1100x24 -nolisten tcp' \
  dbus-run-session -- python3 -B /path/to/aether/scripts/test-two-local-webkit.py \
  /path/to/tauri-terminal-lab --native-task-only \
  --native-device-runner /path/to/forge/scripts/test-live-native-task-receiver.py
```

The Ember and Frost test profile uses `/bin/sh`, disables session
restore and Eva companion, and uses Ember's Glow renderer. Set
`RUST_NATIVE_RECEIVER_APP=frost` with the exact Frost binary and digest for
Frost. The helper imports `gtk_ui.py` beside `rust_ui.py`. [Rust receiver](../tests/terminal-family/native-task-handoff/rust-receiver.py)

```sh
RUST_NATIVE_RECEIVER_APP=ember \
RUST_NATIVE_RECEIVER_BINARY=/path/to/ember \
RUST_NATIVE_RECEIVER_SHA256=FULL_EMBER_SHA256 \
RUST_NATIVE_RECEIVER_PROBE=/path/to/jterm_core/tests/terminal-family/eva-draft/creation/rust_ui.py \
RUST_NATIVE_RECEIVER_OUTPUT=/path/to/new-receiver-artifacts \
xvfb-run --auto-servernum --server-args='-screen 0 1600x1100x24 -nolisten tcp' \
  dbus-run-session -- python3 -B /path/to/aether/scripts/test-two-local-webkit.py \
  /path/to/tauri-terminal-lab --native-task-only \
  --native-device-runner /path/to/jterm_core/tests/terminal-family/native-task-handoff/rust-receiver.py
```

The Aether fixture creates the live task and checks continuation after the
receiver exits. Use Ember `b644960` or a descendant so clicking the visible
task title selects its task. [Aether fixture](https://github.com/beamiter/aether/blob/4ac9a88912cb88fc90de0fd2bffc576fe8335e7d/scripts/test-two-local-webkit.py) · [Ember task-title selection fix](https://github.com/beamiter/ember/commit/b644960d41b0b2559410149a7200f8a134c2a5a0)

### Two-device pending approval acceptance

A separate acceptance run on 2026-12-04 (Asia/Shanghai) continued one pending
approval from Aether through Forge on a second Linux machine and back to
Aether. Both machines used private X11 desktops. Distinct boot and machine
identity hashes and the receiver's running executable hash were recorded.
The fixture kept the scoped Codex test Provider and Workspace authority on
the first machine. The second machine accessed the task's private Workspace
UNIX socket through strict OpenSSH reverse forwarding. [Aether fixture at `0dc721f`](https://github.com/beamiter/aether/blob/0dc721f5ae7e93fa7c1c0ae5c08012ec08e0f161/scripts/test-two-local-webkit.py)

Forge displayed the original pending request and command, held the exclusive
lease and rejected a competing controller. **Close Tasks panel** released its
lease before the receiver exited normally. Aether then reopened the same task,
incarnation and runtime epoch, declined once and sent one follow-up to the same
Provider PID and thread. Only one Provider process started. The remote GUI
exited with status zero, and its private runtime and socket were removed.

The retained acceptance bundle is named
`two-device-pending-approval-20261204`. It includes `final-receipt.json`,
`official-result.json`, `receiver/report.json`, `cleanup-verification.json`,
the executed scratch scripts, both machines' window evidence and
`artifact-sha256.json`. Its exact executable SHA-256 values were:

| Executable | SHA-256 |
| --- | --- |
| Aether | `2b7066992dc10785365e77398c983f17b7b86b92f9ecab098077e3c13132d14b` |
| Forge | `1a98c4b7bc7a2114219a2e61cd24d7593059e1dd1d94429b725767ad139261dc` |

This run used a dedicated scratch adapter. A two-device replay adapter must
accept an explicit SSH destination, trusted `known_hosts` file, receiver
artifact and full expected digest. Keep `BatchMode=yes` and
`StrictHostKeyChecking=yes`, disable agent and X11 forwarding, and use a fresh
private remote directory. Create both the Workspace directory and its `run`
directory with mode `0700`; `mkdir -p -m 700` alone can leave intermediate
directories with unsuitable permissions. Forward the owned `run/host.sock`
to a fresh socket path on the receiver.

Prepare the compatible receiver and UI helper before the fixture enters its
90-second `--native-device-runner` callback. The callback receives the local
Aether executable, local Workspace state directory and canonical task ID as
its three arguments. Keep fixture/source checks, Provider launch accounting,
unchanged pending-request checks and authoritative competing/released lease
witnesses on the first machine. Run only the receiver GUI, private Xvfb and
DBus on the second machine. The receiver needs its GTK libraries and Python
GI/AT-SPI helpers available.
Remote AT-SPI label coordinates were unusable, so the adapter located the
rendered task title by processing its screenshot locally before a native
pointer click. A replay must retain that image and localization evidence.

The acceptance scope is the recorded Aether and Forge executables, two Linux
machines, private X11 desktops and the isolated Codex test fixture.

### Native Wayland pending approval acceptance

A separate same-host run on 2026-12-04 (Asia/Shanghai) completed
Aether → Forge → Aether with both applications using native Wayland
`xdg_shell` surfaces. A private headless Sway compositor used Pixman, scale 1
and `xwayland disable`. Nine recorded application windows include their native
surface identities, running executable hashes and screenshots. Their process
environments selected `GDK_BACKEND=wayland` and the owned absolute
`WAYLAND_DISPLAY` socket.

| Executable | SHA-256 |
| --- | --- |
| Aether | `bb3f1557927d6e5330122fcad5a1fbad57dc169344e140557601b9bc9e1a8dc3` |
| Forge | `1a98c4b7bc7a2114219a2e61cd24d7593059e1dd1d94429b725767ad139261dc` |

Forge displayed the original request and command, held the exclusive lease
and refused a competing controller. **Close Tasks panel** released the lease
before the ordinary **Close window** review and normal exit. Aether reopened
the same task, incarnation and runtime epoch, declined once and sent one
follow-up through the original Provider PID and thread. The scoped fake Codex
Provider started once. The official journey and receiver exited with status
zero. Independent checks found the compositor, driver, receiver, input helper
and Provider gone, with both private runtime directories removed.

The scratch receiver used PID-scoped AT-SPI actions for real GTK buttons.
Its task-row selection used the exact rendered title from a compositor
screenshot and an existing Wayland virtual-pointer helper connected only to
that private socket. The helper's SHA-256 was
`0e8e0051218e6dbd289edb987f5e74eda982ac8f6ce49a57e210ee66ca369aef`.
A scratch adaptation of the GTK probe accepted the owned Wayland socket and
checked the private directory, DBus session and process identity.

The retained bundle `native-wayland-pending-approval-20261204` contains the
executed fixture and adapters, input-helper source and provenance, native
window/environment evidence, approval and close-review UI, official and
receiver results, independent cleanup receipts and an artifact hash manifest.
The successful result is in `handoff4`. The evidence covers both applications
on the same host using private Wayland and the scoped Codex test Provider.

The Aether-only native task journey also passed independently. The recorded
test-only guard change permits `--native-task-only` with the existing
Wayland backend. Run the driver in a private session bus with an owned Sway
compositor and a virtual keyboard seat. [Aether fixture](https://github.com/beamiter/aether/blob/a03ad6e61032e74844ed9db228e929ca1daa6a2f/scripts/test-two-local-webkit.py)

```sh
env -u DISPLAY -u XAUTHORITY GDK_BACKEND=wayland \
  WAYLAND_DISPLAY=/absolute/private-runtime/wayland-1 \
  python3 /path/to/aether/scripts/test-two-local-webkit.py \
  /path/to/exact-aether --backend wayland --native-task-only
```

This command runs Aether's standalone native-task acceptance. The recorded
dual-GUI handoff used the scratch Wayland receiver and its scoped input and
accessibility setup.

## Provider-reported usage

Native view snapshots optionally include `AgentUsage`. Codex's audited
`thread/tokenUsage/updated` cumulative thread totals replace earlier totals;
they are not added together. Claude result records accumulate once per
observed print turn within the native run, after checking the exact provider
session identity. Duplicate result records cannot add a turn twice. The
retained report identity set is bounded; exhausted coverage is marked partial.

Counts, source and scope remain explicit. Missing values mean unavailable,
not zero. Claude's provider-reported USD values use checked decimal addition;
Codex token events do not supply a cost. No token estimate, price table or
subscription-to-API billing conversion is used. Usage reporting has no effect
on runtime authority, task acceptance or the dependency queue.

Codex native supports structured approvals and verified native restore under
its existing pinned protocol. Claude print supports sequential turns but has
no interactive approval channel and no new stopped-native restore path; its
explicit terminal handoff remains the continuation route. Kimi remains
one-shot. The capabilities projection preserves these differences.

## Verification boundaries

Core tests use bounded in-memory data, temporary SQLite databases, fixture Git
worktrees and fake provider processes. They exercise identity checks,
historical/current separation, queue revisions and cycles, usage correlation,
search anchors, evidence fingerprints and existing host ownership. They do not
read real provider threads, credentials or invoke real models. SSH transport
tests use a local executable stub and an isolated host to exercise the actual
stdio bridge, identity mismatch and disconnect paths; these are not a claim of
testing the user's real SSH infrastructure.

Desktop compilation, visual behavior, X11/Wayland, keyboard accessibility and
IME interaction require separate frontend evidence. This document does not
claim those environments were exercised by core unit tests. The release
validation record must list the commands actually run and any remaining
desktop coverage limits.
