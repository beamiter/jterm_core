# jterm_core

`jterm_core` is the UI-independent foundation shared by Anvil, Ember,
Frost, Forge and Aether. The five terminals use the same
[`jterm_engine`](crates/jterm_engine/README.md) scanner and VT storage.
[Production profiles](docs/terminal-plan/profiles.md) describe the differences
between Hosted (Anvil, Forge and Aether), Ember and FrostLegacy.
The core also provides process, persistence, AI/Agent and policy code.

The crate deliberately has no GUI-toolkit dependency. Frontends own widgets,
rendering, and event-loop integration; this crate owns byte-level protocols,
bounds, validation, and operating-system primitives.

## Pasting a local screenshot into Codex over SSH

On Linux, copy an image on the desktop, focus a fullscreen Codex prompt in
the foreground SSH session and press **Ctrl+V**. The terminal reads the
image locally and pastes one remote path with bracketed paste. Check for
the image attachment in Codex before sending the prompt. Local Codex and
ordinary shell input keep their existing key handling.

The shortcut requires the Codex alternate-screen activity marker and
bracketed paste. It accepts a pure PNG, JPEG, WebP or GIF clipboard offer
up to 8 MiB. GTK panes read the desktop clipboard directly. The other
frontends use `xclip` on X11 or `wl-paste` on Wayland. Mixed text and
file offers stay on the normal clipboard path.

The local client checks the foreground OpenSSH process or verified jsh
launcher. The destination comes from local connection state. A separate
noninteractive SSH channel reuses connection sharing when available.
Otherwise the host must already be trusted and permit noninteractive
authentication. The remote host needs a POSIX shell, standard file
utilities and writable `/tmp`. X11 forwarding is unnecessary.

The transfer creates a private directory (`0700`) containing a file
(`0600`) at `/tmp/jterm-codex-<random>/image.<extension>`. The copy stays
there for delayed submission until the user or the remote system cleans
it up. Changing views can cancel path insertion after the transfer starts.
For Aether's managed SSH views the remote terminal host must also advertise
the Codex screen generation.

## Phone access to live terminals

The [Linux terminal adapter](adapters/terminal_remote/README.md) exposes
a bounded text projection and explicitly authorized input to a local
`jwm-remote terminal` broker. One HTTPS page can reach all five applications
on several invited machines. See the [setup guide](https://github.com/beamiter/jwm/blob/HEAD/docs/terminal-remote.zh-CN.md).

## Modern terminal rendering

Enable grapheme clusters and use `row_graphemes` and `resolved_colors` on
frames and history pages to render complete emoji, physical cell spans and
24-bit foreground, background and underline colors. The shared Linux PTY
advertises truecolor while retaining its indexed palette.
See the [engine guide](crates/jterm_engine/README.md) and
[profile details](docs/terminal-plan/profiles.md).

The shared GTK pane supports [retained history search](crates/jterm_gtk_view/README.md#find-terminal-history).
Press F3 to find older matches and Shift+F3 to revisit newer ones. The
dialog keeps the search on its original history while the PTY continues
to produce output. In large windows with equal row lengths, the engine
can store a set of bytes alongside the word index. Subsequent queries can
skip those windows when a required byte is missing, even after a long
shared log prefix. See [search and media measurements](docs/benchmarks/search-media-20261227/README.md)
for the effects of query order and repeated searches.

The optional [inline media guide and runnable example](crates/jterm_media/README.md)
cover Kitty graphics, DEC SIXEL and OSC 1337 images, animated GIF, 8- and 16-bit APNG,
WebP and short VP8 WebM/IVF clips. Use the `inline-media` Cargo feature
for the shared in-process decoders. [Lossless WebP stills](docs/benchmarks/search-media-20261227/round-8.md#lossless-webp)
in simple VP8L containers preserve the pixels' alpha values even when the
header says the image is opaque. On Linux, `inline-media-ffmpeg` adds
H.264, AV1, VP9 and stereo audio, with hardware acceleration where available.
Views own playback time, font fallback and painting. Device audio requires
`JTERM_MEDIA_AUDIO=1` in the frontend environment.

For [continuous H.264 or AV1 playback](crates/jterm_media/STREAMING.md),
use `python3 scripts/stream_media.py --width 48 movie.mp4` inside a
stream-enabled terminal. The sender reads the local file and emits
paced binary chunks. The renderer shares a fixed placement and a bounded
frame queue for the entire stream. See the [decoder and playback measurements](docs/benchmarks/media-evolution-20261227/README.md).

## Agent integration

Version 0.2 adopts jagent 0.7's protocol-aware request boundary. Agent system
prompt, Text/NativeTools schema, delivery mode, redaction report, response
decoder, and session ingestion can travel as one bound path, while historical
entry points remain compatible. Agent and conversation snapshots restore only
through allocation-aware bounded decoders; their owning-string transcript
values remain serialize-only. Non-streaming provider responses remain raw
bytes until jagent checks its 1 MiB envelope ceiling.

`jterm_core::agent` also exposes jagent's versioned capability contract:
`AgentCapabilities`, `AgentDelivery`, `CapabilityError`, `agent_capabilities`,
the provider alias `AgentProvider`, and the
`AGENT_CAPABILITIES_*`/`MAX_AGENT_CAPABILITIES_WIRE_BYTES` constants. Frontends
can therefore parse and negotiate a bounded peer token without depending on
jagent through a second public path or transporting credentials.
The facade also re-exports jagent's `CommandExecutionOutcome`, peer-aware v2
capability helpers, and `AgentSession::observe_execution`, so a frontend can
report a real exit separately from failed start, timeout, or cancellation
without inventing an exit code. Compatibility-first discovery still emits v1;
v2 is selected only for a peer that has already advertised v2 support.

## Shared surfaces

- [Unified Terminal Organism 2.0](docs/architecture/organism-blueprint.md) tracks
  the nine-repository architecture, dependency baseline, and acceptance plan.
  `jterm-sessiond --shell-events SESSION_ID` exports the existing private jsh
  journal as versioned, session-scoped execution facts for local consumers.

- A shared [Agent Workspace](docs/agent-workspace.md) for all four native
  frontends: persistent session navigation, source-qualified identities,
  single-writer SQLite API chats and organization, revision-bound drafts and
  send receipts, and a persistent PTY host with exclusive input ownership and
  screen-snapshot reconnect. Native Codex has verified durable thread resume
  and history paging; native Claude supports sequential exact-session turns.
  Managed CLI PTYs can detach without stopping their provider.
  [Document search](docs/agent-workspace-v2.md#search-and-exact-evidence)
  lets each free word match the conversation metadata or the document.
  When searching one conversation, it checks the current metadata once per
  page and skips the document scan when a filter rules out the conversation.
  Use `body:` or `content:` to require a match in the indexed text.
  Excerpts center on matching phrases in the redacted text.
  [Catalog pages](docs/benchmarks/search-media-20261227/round-5.md#workspace-catalog)
  load conversation details and hosted API state together, avoiding extra
  database calls for each row. A [pin index](docs/benchmarks/search-media-20261227/round-6.md#workspace-catalog)
  lets refresh stop after 4,096 conversations. Provider scans preserve local
  edits and skip writes for unchanged sessions. When both search queues
  are empty, [background checks](docs/benchmarks/search-media-20261227/round-7.md#workspace-polling)
  skip the write transaction. During [index backfill](docs/benchmarks/search-media-20261227/round-8.md#workspace-backfill),
  the host tracks pending numeric IDs so each batch can skip completed rows.
  Recovery checks only active API requests. Opening a [long API chat](docs/benchmarks/search-media-20261227/round-9.md#long-api-chats)
  checks for older messages without counting the whole transcript.
  [Draft and chat saves](docs/benchmarks/search-media-20261227/round-10.md#draft-and-chat-saves)
  roll back the write if the host cannot rebuild the saved chat.
  [Saving a chat](docs/benchmarks/search-media-20261227/round-11.md#saving-a-chat)
  reuses validation only for byte-identical templates within that save.

- Read-only Codex and Claude CLI session discovery, bounded previews and search,
  separately evidenced live process IDs, and exact-UUID resume plans for native
  new-tab launch. The shared conversation library adds local aliases, tags,
  reversible archives, project summaries and structured search, with atomic
  cross-process metadata merges and all-or-nothing batch pin/archive/tag updates.
  Native task dashboards share six sort orders, bidirectional visible-task attention
  navigation, explicit project task briefs, optional validation recipes and a
  bounded facts inspector. Creating an isolated task never starts its Agent;
  authored work without a recipe has a separate explicit human acceptance path.
  See [CLI agent sessions and
  management](docs/agent-sessions.md). The [task command center](docs/agent-task-command-center.md)
  adds five attention queues, shared structured task search, and current
  next-step guidance while preserving task identity and runtime action gates.
  Hidden tasks can be restored to their recorded state, `can_archive` explains
  when Hide must wait, and `attention_counts()` feeds badges outside the panel.
  Library writes are reported separately from read-only reloads (`is_saving`),
  `resume_conflict` warns before a second CLI would share a running
  conversation's history, and native views publish revisions so unchanged
  snapshots are shared instead of copied every frame.

- A real Vim 9 IDE bridge for all four native workbenches. `vim9::Vim9Session`
  prepares a dedicated editor process, transports typed editor actions over
  an authenticated loopback channel, and publishes buffers, mode, cursor,
  quickfix diagnostics and asynchronous build state. A bundled `vim9script`
  runtime preserves the user's vimrc and plugins; PTY input and editing remain
  owned by Vim. [Quick Open](docs/benchmarks/search-media-20261227/round-7.md#quick-open)
  keeps ties in the same order across project rescans, including queries
  with repeated letters. For short queries it can
  [skip paths that cannot enter the result list](docs/benchmarks/search-media-20261227/round-17.md#quick-open-ranking)
  even with their highest possible score. A [replay example](docs/benchmarks/search-media-20261227/round-13.md#quick-open-filenames)
  measures lookup time and checks result order on a fixed list of paths.
  Quick Open, the command palette and workflows score
  [one- and two-character queries](docs/benchmarks/search-media-20261227/round-10.md#short-queries-and-filename-matches)
  without allocating a matrix. When [both characters are identical](docs/benchmarks/search-media-20261227/round-14.md#repeated-picker-characters),
  they reuse the same match and boundary calculations for both positions.
  For [queries of 3 to 16 Unicode scalars](docs/benchmarks/search-media-20261227/round-12.md#multilingual-searches),
  they update only the prefixes that can match each character in a path
  or command. They can [stop scoring a candidate](docs/benchmarks/search-media-20261227/round-11.md#picker-scoring)
  once it reaches the highest possible score. See [the Vim9 IDE guide](docs/vim9-ide.md) and
  [cursor movement and frame decoding measurements](docs/vim9-benchmark-integrity.md#cursor-movement-and-host-decode).
- Split-pane navigation uses actual pane rectangles across the family: nearest
  adjacent edge, perpendicular overlap, then center alignment and stable
  identity. Unallocated panes are skipped and directions do not wrap at an
  outer edge. Block search keeps cooperative 8 ms palette / 4 ms live Find
  slices while retaining its existing byte budgets and resume cursors. See
  [block workspace responsiveness](docs/block-workspace.md).
- Optional native Chat-mode surface selection: a ready shell prompt docks the
  existing live terminal as a multiline composer, running commands retain
  native stdin, alternate-screen applications take over the pane, and missing
  shell boundaries fall back safely within the same PTY. This pure contract
  receives no input/output text and requires no AI service; native frontends
  keep rendering, input, history, and configuration ownership. See the
  [Chat-mode contract and verification checklist](docs/chat-mode.md).
- Continuous Block/Chat canvas motion shared by the native adapters: exact
  fractional precision input, time-based wheel/live-edge movement, interruption
  and reading-anchor rebasing. Each pane owns its motion; rendering and pointer
  mapping use the same pixel position. See the
  [continuous transcript canvas contract](docs/transcript-canvas.md).
- OSC/CSI/DCS/APC parsing, Kitty graphics framing, character widths, themes,
  the family keybinding grammar, and the four-way completed-block outcome
  contract (background, success, failure, or unknown status). Completion
  provenance is tracked separately as shell-reported, journal-recovered,
  boundary-inferred, or unknown, with one renderer-neutral lifecycle-health
  mapping shared by every frontend. Both lifecycle enums expose stable,
  dependency-free `schema_name()` spellings so a frontend can re-export them
  without changing its existing diagnostic or JSON call surface. Strict
  ordinary-numeric `CSI 2 J` and `CSI 3 J` sequences surface pre-feed
  `EraseDisplay`/`EraseScrollback` barriers before their original bytes, for
  `ESC [`, raw C1 `9B`, and UTF-8 U+009B (`C2 9B`) introducers. A bounded
  Ground-state UTF-8 suffix classifier prevents an unrelated continuation
  byte `9B` inside normal Unicode text from becoming a control event, so
  renderers can invalidate row authority without rescanning arbitrary output.
  Raw iTerm2 `OSC 1337;CurrentDir` compatibility values reach the terminal only
  when the exact path is bounded and visually unambiguous; OSC 7 remains the
  canonical encoded cwd channel. The engine retains a split UTF-8 scalar
  inline and preserves the distinct Ember and Frost recovery rules.
  Adjacent frame rows with identical underline color runs share an immutable
  slice. A full scan of up to 128 rows sizes the frame delta from the actual
  changes. After a frame delta passes validation, the receiver updates an
  exclusively owned row table in place. Retained snapshots keep their original
  rows. Screen replay batches printable ASCII by style when exporting ANSI
  and reuses the current style across line breaks until a reset or link close.
- PTY input guarding, review-only command insertion, child environments,
  process-group lifecycle management, and restorable-command quoting.
  Splitting small frames from a large PTY batch reuses the unread storage
  while preserving capture times and source offsets. Parking a small tail
  releases excess byte and source-tracking storage when a buffer is at most
  one quarter full and can reclaim at least 16 KiB. Invalid read lengths
  stop the session reader and close the input queue. If workers disconnect
  after an error without reporting an exit code, ordered consumers receive
  a final wake to collect the unknown-status exit. The
  [runtime tests and measurements](docs/benchmarks/runtime-evolution-20261227/README.md)
  cover input buffering, helper events and long-running sessions.
- Finished output normalizes CRLF directly into the archived text buffer.
  [Line filtering](docs/benchmarks/search-media-20261227/README.md#filtering-finished-output)
  can jump directly to exact matches, including uncased queries such as
  Chinese words. It merges context windows without indexing every newline
  and uses full Unicode lowercasing when needed. Filtering preserves UTF-8
  offsets when remapping styles, hyperlinks and file reference restrictions.
  Split annotations stay within history limits even for sparse matches
  inside a single long hyperlink.
- [Retained output comparison](docs/output-compare.md) preserves unchanged
  context even across reordered runs of repeated lines. Within the 4096-line,
  256 KiB limit per capture, it finds a shortest edit script without storing
  a full matrix for large inputs. A report can fill the entire 512 KiB
  display budget. Partial captures and clipped reports carry visible notices.
- [Command correction](docs/benchmarks/search-media-20261227/round-4.md#command-correction)
  ranks up to 50,000 executable or package names from probe output and
  keeps the best 12. It skips matching prefixes and suffixes, recognizes
  adjacent swaps and reuses three rows of edit distances. Cancellation and
  deadline checks discard partial rankings. Fallback names obey the same
  256-byte limit as names extracted from error messages.
- Workflow catalogs can refresh through a shared background worker with a
  bounded queue, coalesced requests and immutable last-good snapshots. Slow
  directories do not block the picker, and a failed refresh retains its data.
  [Workflow search](docs/benchmarks/search-media-20261227/round-6.md#workflow-picker)
  gives the same ranking for typing and pasting. Equal scores keep library
  order even when the query repeats a letter. Returning to the previous
  query restores its results immediately, including hidden matches that
  can enter the top results on the next edit. A [bounded shortlist](docs/benchmarks/search-media-20261227/round-15.md#workflow-ranking)
  lets the picker skip detailed scoring when a hit cannot outrank the
  last visible row. Extensions consider previous matches and unrelated
  queries consider the full library. The picker limits work for long
  queries and caps pasted text at a UTF-8 boundary within 4 KiB.
- Private atomic snapshots, command history, jsh execution journals, pane
  layouts, Git metadata, notifications, and host/Flatpak command routing.
  Command-history appends leave already-private file modes untouched while
  retaining their file-data and parent-directory durability barriers. Once
  a complete record is written, another writer can append while the first
  writer waits for storage. Compaction holds both locks through replacement.
  Queued writes validate borrowed fields before admission and encode JSON once
  on the worker. [Recent lookups](docs/benchmarks/history-navigation-20261227/README.md#recent-command-menus)
  start at the last 16 KiB and expand backwards
  through the 4 MiB window until enough distinct commands are found. Locked
  compaction scans backwards until the entry or byte limit is full, looking
  past the interactive window when necessary. It preserves valid duplicates
  and their original JSONL bytes and skips replacement when every record
  fits. Both paths skip malformed records, including invalid UTF-8. A timed-out
  flush leaves any unacknowledged write error for the next caller.
  Completed-command checkpoints validate the version, sequence order and
  execution identities on both direct Serde decoding and file load. A capture
  exceeding the 1 MiB per-card limit leaves the card available without its
  output. Styled output decoding bounds each card to 512 spans and 128 links,
  with at most 2 KiB per link target. Saves reuse the validated file buffer
  and limit encoded JSON to 16 MiB before atomic replacement.
  Journal lookups retain the global order of the latest 2,000 Starts.
  Other sessions occupy ID slots without retaining their command or output
  payloads. Delayed Finish, Output and conflict events never refresh a slot.
  The journal v1 version and byte/event/record ceilings are public, and its reader
  keeps jsh's JSON-escaped multiline commands plus the pre-rename version alias
  so migrated shell history and live OSC metadata resolve identically. Every
  physical line, including future-version and unknown additive events, is
  charged before parsing so ignored extensions cannot bypass the event budget.
  The output writer reuses the physical line count from its locked lifecycle
  scan. It skips unrelated payloads while checking all framing, including the
  final newline, and rejects an incomplete snapshot. A refused append leaves
  an exact-limit journal byte-for-byte unchanged.
  Successful appends sync their data, and a newly created journal additionally
  syncs its parent directory. A failure before the first event byte removes a
  newly created empty pathname; after any byte becomes visible, write or
  durability-barrier failures report an unknown commit state and never roll
  back or retry the event internally.
  Its incremental counter treats an unterminated peer tail as one physical line;
  a later LF only terminates that line rather than charging it twice.
  A custom journal override must use a directory owned by the current user and
  not writable by group or other; shared namespaces such as `/tmp` are refused
  because the journal and its fixed `executions.lock` sidecar form one trust
  boundary. The journal file itself cannot use that reserved sidecar name
  (including case aliases on case-insensitive filesystems).
  `is_valid_jsh_execution_id` exposes the exact 1–192-byte ASCII token grammar
  that correlates jsh lifecycle and output events without narrowing generic
  OSC 133 identifiers used only in a terminal's in-memory timeline.
  A durable terminal Output additionally requires one complete OSC `C`
  capability containing the exact `session_id`, `id`, `seq`, and
  `started_at_ms` Start generation; old or incomplete marks remain valid UI
  boundaries but cannot reach the journal writer. The asynchronous writer
  validates that capability against the current authoritative Start while
  holding the journal's exclusive lock. A reset/restart, a Finish conflict
  tombstone, an existing Output slot, or an unterminated physical tail rejects
  the event before writing. An ordinary authoritative Finish does **not** close
  an empty Output slot: jsh emits OSC 133 `D` and appends its Finish in the next
  statement on the same thread, while a terminal only learns the command ended
  by parsing that `D`, so Start/Finish/Output is the normal order and closing
  the slot at Finish would reject every terminal contribution rather than only
  late ones. What makes the late Output safe is the lifecycle capability, which
  is re-checked field by field against the authoritative on-disk Start under the
  lock. If a complete Output becomes visible but its durability barrier fails,
  only one unique, exact physical-tail match with no Finish before or after it
  can retry the barriers; the event itself is never appended again.
  `is_valid_jsh_cwd` gives both channels one exact, nonempty, bounded, visually
  unambiguous cwd identity rule.
  Journal finish and output slots accept exact duplicate delivery idempotently;
  conflicting duplicates degrade only their own slot to unknown until a new
  authoritative start resets that execution id's lifecycle. Compaction carries
  the poison as an additive `conflict` tombstone that legacy v1 readers ignore
  to the same unknown result. Start authority follows physical event order, so
  a restart still clears both prior slots when its sequence or wall clock moves
  backwards. The bounded fold likewise evicts by physical Start ordinal;
  session history keeps that same physical chronology across clock or sequence
  resets, while timestamps remain untrusted display fields. Recursive
  duplicate-member validation runs before any event can mutate lifecycle state,
  including an invalid Start barrier. Unknown event kinds remain skippable for
  forward compatibility, but known v1 events reject extra members so an
  injected identity or session hint cannot alter lifecycle correlation.
  Decoded-key duplicates and simultaneous canonical/legacy version names are
  invalid envelopes, while future versions of known event kinds remain
  forward-compatible non-barriers and cannot select v1 lifecycle state.
  A recognized v1 start with a valid execution id retires that id's prior
  lifecycle before its remaining fields are decoded strictly, so an invalid
  replacement cannot redirect later finish/output events back to stale state;
  malformed, future-version, and unknown additive events remain non-barriers.
  OSC metadata that claims a command is truncated (or encodes that disclosure
  ambiguously) never enters the exact-command slot, even if a producer also
  supplies a partial command field.
  Command-end outcomes accept FinalTerm's positional status and the family's
  `exit`, `exit_code`, and `exit_status` aliases; repeated outcome slots degrade
  only that status to unknown while independent metadata survives.
  Numeric outcome, duration, and truncation-boolean aliases accept
  Ember-compatible surrounding whitespace without percent-decoding malformed
  values into authoritative metadata.
  `bounded_json::validate_no_duplicate_members` re-exports jagent's wire
  preflight and gives bounded credential, IPC, and persistence decoders one
  allocation-light recursive preflight, so escaped or plain duplicate object
  names cannot acquire parser-dependent meanings before typed deserialization.
  Callers enforce their raw byte ceiling first; the preflight also rejects
  serde_json's private RawValue escape key before a feature-unified `Value`
  decoder can reinterpret its string as unchecked JSON.
- The native ASCII organism: its simulation, attention model, and bounded
  repo-scoped long-term memory. Only structured counters, a short transition
  window, and a quantized life snapshot are stored; command text, output, and
  PIDs never enter the file, which is capped at 512 KiB with bounded day,
  observation, and pending-event ceilings. The memory path is caller-owned —
  core has no opinion about where an app keeps state, and a wrong default is
  indistinguishable from an organism that has never run. Durability is the
  app's: every consumer must implement `organism_memory::MemoryScheduler` and
  register it once at startup with `init_scheduler`, beside `identity::init`.
  A durable update is a single cross-process transaction and must never run on
  a UI thread. Not registering is not silent — the first write logs a warning
  naming `init_scheduler`, `scheduler_is_registered()` answers a doctor
  command, and core falls back to a writer thread of its own so the organism
  still remembers — but the fallback is one thread with a bounded queue and no
  knowledge of the app's other writes, so it is a floor rather than a lane.
  `flush_pending(timeout)` belongs in the shutdown drain ahead of the app's own
  persistence shutdown; its deadline bounds the caller, not the transaction.
  `organism_clock` accounts for the union of recent input intervals, so repeated
  keystrokes cannot erase earlier activity and a frame at the end of a typing
  interval cannot miss it. Physiology consumes at most one second per tick;
  input timing remains session-local and stores no key or command contents.
  `InputActivity::tick_life` integrates input and rest boundaries in time order
  using a fixed-size stack buffer. Hosts provide the quiet or forced-rest
  threshold; crossing that threshold never credits the preceding awake time
  as rest. Disabling the final companion resets the window's time baseline,
  while other enabled panes keep their shared clock advancing.
  `organism::agent_state_pulse` maps jagent's shared presentation activity to
  the companion's existing reactions, including transport-busy precedence.
- Provider-neutral AI requests, bounded conversations, secret redaction, and
  the review-first `jagent` session surface. Request construction reports any
  omitted history, while system instructions are rejected rather than sampled
  when they or the complete omission notice exceed jagent's 64 KiB limit.
  Validated loopback HTTP requests force curl to bypass environment proxies,
  keeping their clear-text credential hop local while preserving normal proxy
  behavior for HTTPS.

## Offline organism settings contract

The [ASCII organism presentation guide](docs/ascii-organism.md) describes the
shared body animation, live explanations, and the native host integration
contract. The same renderer drives Anvil, Ember, Forge and Frost.

`organism_daily::PreviewPose::ALL` supplies eight labeled examples for settings.
Each pose has an `explanation()` and a `context()` for the existing
`organism::sprite_frame_with_context` renderer. These are visual examples, not
synthetic command events. `behavior_explanation` also describes every live
`Behavior` without inspecting terminal contents.

An explicit settings interaction can use `GentleInteraction`: call `request`
once, then `apply` on each render with the underlying selected context and a
monotonic session-relative `Duration`. An admitted request briefly shows the
existing Approach pose. Only Idle, Explore, Approach, and Sleep are eligible;
commands, reactions, unknown outcomes, repo vigils, and transitions cancel it.
Repeated requests do not extend the two-second response or bypass its
eight-second attention cooldown. `cancel` on close, disable, or pose selection
change discards the visual response while retaining the cooldown.

Hosts own Full/Calm/Static frame cadence, mapped-widget timer lifetimes, and
immediate settings application. The live terminal overlay stays non-interactive
and does not take focus. Preview and interaction state is session-local and
does not change the life simulation, persistent growth, or repo memory. This
contract adds no command capture, network, model call, or telemetry.

### Quiet completion after sustained work

A confirmed successful ordinary command lasting at least 60 seconds receives
one quiet `Celebrate` reaction, without speech or an extra physiology reward.
Short commands and missing durations keep their previous idle result; failures,
unknown outcomes, build/test recovery, push, and accepted-correction semantics
are unchanged. Only the supplied authoritative completion duration is used.
No output text, apparent silence, or timer can manufacture a success.

`Reaction::hold_duration()` is the common presentation-hold policy for native
hosts. The quiet acknowledgment lasts 1.8 seconds at most before ordinary
settling; new work and input retain priority. Hosts continue to own motion,
visibility, event deduplication, and finite timers. The reaction adds no queued
notification, background animation, persistence, or network work.

### One live attention model per window

`organism_live::LiveAttention<Owner>` owns live hover dwell, physical-entry
consumption, Pointer/Explicit provenance, and cross-pane greeting admission.
It reuses `GentleInteraction` for the original two-second hold and eight-second
cooldown; adapters must not retain separate greeting start/cooldown ledgers.
The window coordinator binds a stable owner token with `set_owner`. Other
callbacks are owner-scoped, and stale owners/tickets cannot mutate the model.

Hosts inject session-relative `Duration`, the authoritative base
`RenderContext`, required `LiveActivityKnowledge`, and native hard-eligibility/
hover-target/pointer facts. `KnownIdle` needs positive current prompt evidence
without dirty/pending uncertainty; a missing Running record is insufficient.
`Unknown` (the knowledge enum's default) suppresses automatic Pointer greetings
but permits Explicit requests through the existing native/context/cooldown gates.
Draft, submitted-but-unconfirmed input and ambiguous Agent activity remain
Unknown; they must not be relabeled Busy or clean idle to fit the presentation.
`Busy` requires positive running-command evidence and suppresses both sources.
This does not introduce a submitted-input ledger or infer shell events.

Loss of actual Pointer eligibility cancels its candidates/holds and retires
unused entry offers. A change to Unknown does not independently retire an offer
if Pointer permission was already unavailable. Losing any remaining Explicit
permission, such as becoming Busy while native hard gates are met, still retires
that offer.
Explicit holds survive a change to Unknown at their original deadline. Busy
cancels both. Consumed entries and window cooldown survive either cancellation,
and restored knowledge never creates a new visit. The native hard gate remains
independent: unknown alternate-screen safety, for example, still vetoes a VTE
request. Activity knowledge is not a rendering behavior and Unknown must not be
mapped to the completed-command reaction `Behavior::UnknownOutcome`.
`Reconcile` refreshes facts and may accept an already-due candidate; it never
creates a physical entry. A genuine `PointerEntered` with the pre-issued
`entry_offer` ticket begins the 600ms dwell. Bind the same offer to
native Enter and Exit callbacks so an entire crossing can be queued before a
view rebuild. Once entered, use the retained entry ticket for Exit. Cancellation
retires unused offers but retains the consumed visit until a real matching Exit.
Old callbacks never become a new visit, and refused visits do not replay later.

`advance` processes events; immutable `snapshot` supports native view and
subscription passes without accepting a candidate. Its `candidate_visible`
controls passive feedback, while `candidate` retains even an overdue deadline
so the next mutable reconciliation can consume it. The returned `active` carries
its source and original absolute hold deadline; retain that same snapshot across
painting and use `wake_after` for endpoint cleanup, including zero. Native hosts
own their timer handles/minimum delay and must pair candidate callbacks with the
core ticket before taking or clearing a native timer slot.

Pointer departure or loss of the hover target cancels Pointer feedback only.
Explicit greetings can survive without a pointer or glyph, while hard native
ineligibility and work/transition contexts cancel all feedback. Full/Calm cadence
changes preserve existing deadlines; Static is a hard cancellation. Cancellation,
owner loss, and disable/re-enable retain cooldown for this window-controller
lifetime. No state is persisted after the window/application is destroyed.
Toolkit geometry, focus, input routing and animation cadence remain native;
preview sequencing, life ticks and output rhythm are separate contracts.

## Security and reliability invariants

1. Untrusted terminal data is size-bounded before allocation or parsing.
2. Persistence uses regular-file/owner/link checks, safe parent directories,
   atomic durable replacement, and bounded reads. Lock-using stores add
   time-bounded cross-process locks whose namespace cannot be split by
   replacing a sidecar path. FIFOs, devices, unsafe writable parents, and
   symlink targets fail closed. On Linux, Android, and macOS, Agent restore
   claims use one atomic no-replace rename: a process crash leaves either the
   public snapshot or one `.claimed-*` evidence file, never a transient extra
   hard link. Other platforms fail closed when they cannot provide that
   primitive. `try_claim_session_file` exposes every non-missing claim failure
   as `io::Error`; the legacy best-effort wrapper logs and collapses it to a
   vacant outcome without falling back to a separate read, and is deprecated
   together with the racy legacy read/remove pair. Agent claims sync
   the parent after retiring the public name before a live session is exposed,
   then unlink and sync the consumed private claim. A failed retirement barrier
   exposes no session and preserves the evidence; a failed post-unlink cleanup
   sync is logged but the already non-replayable live session remains usable.
3. The ASCII organism's memory file follows the same lock-using store rules as
   the execution journal: a private, user-owned parent directory, a fixed
   `<memory>.lock` sidecar, and time-bounded `flock`s on both taken in one
   order, then a bounded reread and private atomic replacement inside them. The
   directory and its sidecar form one trust boundary, so neither can be
   replaced to split the namespace. Events are released only after a
   transaction succeeds, so a failed or dropped write delays an update rather
   than losing it; once a path's queue holds its 256-event maximum, admission
   rejects with `WouldBlock` and the in-memory view is deliberately held back
   so it cannot diverge from disk.
4. Restored argv boundaries are preserved. Legacy joined command strings may
   be read for migration but are never replayed.
5. Model output is only a proposal. Every command requires explicit user
   review; the historical read-only auto-approval hook always fails closed.
6. UI event loops must adapt these synchronous primitives without moving GUI
   objects across threads.
7. Executable cache materialization (including the embedded jsh installer) is
   private, bounded, no-follow, and content-verified before launch; custom
   themes and provider-key files use the same hostile-filesystem policy.
8. Atomic replacement on Unix is relative to one validated directory
   descriptor (`openat`/`renameat`/`unlinkat`), so replacing a pathname during
   a save cannot redirect the commit. Shared writable parents require sticky
   semantics and temporary names include OS entropy.
9. Git metadata subprocess output, queues, cache entries, waiters, branch
   labels, and lifetime are bounded. Directory checks and Git probes stay on
   the background worker, so a slow mount cannot block the UI before its
   bounded cache wait begins. Short-lived helpers are supervised under
   one absolute deadline; on Unix their root remains waitable until the fresh
   process group is cleared and is then synchronously reaped, including when a
   descendant retains a pipe. This ownership requires a waitable `SIGCHLD`
   disposition and no external waiter for that exact child; the final kernel
   wait after a logical deadline may exceed wall time for uninterruptible I/O.
   On Unix, worktree commands drain stdout and stderr together, including
   bytes beyond each capture limit, until EOF, cancellation or timeout.
   Repository-configured hooks/FSMonitor programs are disabled. Notebook
   jobs close stdin after the last write and wake on pipe activity or
   cancellation. Linux also uses process exit notifications when available.
   Notebook splitting rejects oversized input and fence storms. Pango
   exposes control, invisible and bidirectional formatting so the review
   surface preserves the order of the input.
10. Review-only text uses one shared visual-spoof predicate (non-ASCII spacing,
    bidi, zero-width, and default-ignorable formatting). Prompt insertion,
    restored argv, history metadata, shell-quoted paths, and theme names fail
    closed; clipboard paste reports the risk for explicit confirmation.
11. AI curl and jsh update-check pipes are drained nonblocking with byte/time
    caps and process-group cleanup. Slow consumers apply kernel backpressure;
    a descendant retaining stdout cannot pin a reader thread. Successful
    non-streaming AI bodies are decoded only after jagent's 1 MiB gate, while
    non-2xx JSON is parsed only within the 2 KiB diagnostic budget.
12. A completed block is successful only when a frontend-resolved, non-blank
    command has an explicitly reported exit code of zero. An absent resolved
    command is background output, and a missing exit code remains unknown;
    neither is rewritten into a synthetic success or failure. Resolution must
    apply protocol/screen fallback before classification, while command review
    and display sanitization remain separate boundaries.

## Development

See the [terminal capability inventory and acceptance catalog](docs/terminal-plan/README.md)
for production owner routes, profile behavior, and case records.

Install `curl` and `minisign` to exercise the embedded jsh installer's signed
release contracts. Tests generate temporary signing keys and use local
`file://` releases; they do not contact a provider or install a shell. CI
installs these tools explicitly.

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --doc
cargo doc --no-deps
```

When changing a shared API, validate all five terminal consumers and jsh in a
coordinated change. Git dependencies should be pinned to an audited revision;
do not make a consumer depend on a new local API until that revision is
available to a clean checkout.

For coordinated changes before publishing new dependency revisions, keep the
eight repositories as siblings and use the local-source runner:

```sh
python3 scripts/family-cargo.py jagent test --lib
python3 scripts/family-cargo.py jterm_core test --lib organism
python3 scripts/family-cargo.py jsh test --lib
python3 scripts/family-cargo.py aether check --all-targets
python3 scripts/family-cargo.py all check --all-targets
```

The Aether target runs Cargo in `aether/src-tauri` and mirrors its sibling
`bridge` and `session` manifests/locks privately while using the candidate
`jterm_engine`. It does not pull in `jterm_core` or `jagent` when run alone.
This is candidate build routing, not a release-pin update or native GUI
acceptance; the routing tests deliberately mock Cargo.

The root `jterm_core` package requires Rust 1.89 or later for the patched bundled
SQLite dependency. See [the SQLite security update](docs/sqlite-security-2026-0459.md).

The independent `jterm_engine` crate lives in `crates/jterm_engine` in this
repository. It retains its own workspace, Cargo.lock and Rust 1.86 minimum;
it does not depend on `jterm_core` or join its dependency graph. Test it with
`cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml`.
Ember and Frost consume both crates from the same exact Git revision. A standalone
frontend checkout needs no sibling engine directory. The family runner resolves
the nested crate first, while supporting the older sibling layout for local work.
See [development-branch packaging](docs/architecture/development-branch-packaging.md)
for the publication boundary and remaining validation limits.


The runner patches both shared crates to the sibling source trees in temporary
package directories. It copies manifests and lockfiles there, reuses each
project's target cache, and runs Cargo offline. Original release pins and
lockfiles are not rewritten, even when Cargo resolves the local API changes.
Native test binaries run from their original checkout, so filesystem and Git
fixtures see real directory entries and repository metadata; temporary
manifests remain available until the tests finish. Environment-provided native
test runners are retained in the launch chain.
Native frontend checks still need their documented system dependencies.
After the shared revisions are published, update consumer pins and lockfiles
before merging the coordinated changes; this runner is a development check,
not a substitute for reproducible release dependencies.

## License

MIT
