# Vim9 native editor runtime

Host presentation defaults and the source-aware native overlay attachment API
are documented in [Native GUI buffer](../../docs/native-gui-buffer.md). The
render cursor optionally includes `line` (one-based) and `byte_column`
(zero-based UTF-8) so empty lines and insertion endpoints have real source
anchors. Older frames without these fields still support glyph anchors. ASCII
run coalescing preserves one-byte/one-cell mapping; expanded tabs stay separate
when that mapping differs.

`bridge.vim` runs inside an actual Vim 9 editor. The frontend sends normal
keyboard input to the PTY. Its separate authenticated native Vim channel
provides metadata, explicit IDE actions and opt-in GUI buffer paint frames.
Supported buffer text is rendered from those frames with GUI colors; PTY
output remains the live compatibility surface for unsupported Vim displays.
Vim continues to own editing, undo, registers, mappings, macros, windows,
completion and plugins; there is no second copy of the document in this bridge.

With render protocol 9, JVide may supply `indent_guides` on each window.
These optional strokes use absolute zero-based columns and signed rows
relative to the viewport, including up to eight margin rows on each side.
Each carries a positive height in rows, an RGB color and a focus flag. The
host replaces the entire list on every frame or delta. An omitted list
clears previous guides. The receiver bounds each window to 256 strokes
outside its gutter. Strokes never contribute text runs or source anchors.
Use `Vim9RenderWindow::indent_guide_rects` with that split's scroll offset
before painting the cursor. A missing provider leaves the grid intact.

Unwrapped source rows without selections or column guides reuse prepared
paint runs while their text and styles stay unchanged. For delta-capable
hosts the bridge encodes visible rows once, checks their exact byte lengths
against the wire budget and assembles the full payload only when selected.
Keyframes seed exact row baselines and fallback clears them. Legacy full-frame
hosts skip row-delta indexing. See the
[live cursor and decode measurements](../../docs/vim9-benchmark-integrity.md#cursor-movement-and-host-decode).

Popup text properties are indexed by source line and their type definitions
are cached only for the current sample, so provider updates remain immediate.
The [paired measurements](../../docs/vim9-paint-optimization-benchmark.json)
separate serialization CPU from semantic-frame timing; neither measures GUI
FPS or input-to-photon latency.

The bridge probes Vim's native UTF-16 mode in `byteidxcomp()` and uses it
when available. Older Vim 9 builds count decoded code points in one pass.
Combining marks still count separately, positions inside a surrogate pair
stay before that character, and positions past EOL clamp to the byte endpoint.
`python3 -m unittest -v test_lsp_diagnostic_columns` from this directory checks
the actual authenticated bridge and native Problems metadata with a local
diagnostic-provider fixture, including long Unicode lines and buffer edits.

Run `python3 runtime/vim9/benchmark_lsp.py --samples 5` from the repository root
to measure live diagnostic refreshes. The fixture reverses the provider order
on each update and verifies every byte column. It excludes server latency.
`python3 runtime/vim9/benchmark_serialization.py` repeats the historical
envelope encoding comparison on frozen Vim frames. Add `--cursor-samples 64`
to time initial paint and cursor moves through the current bridge.

## Requirements and loading

Use Vim 9.0 or later with `+vim9script`, `+channel`, `+job`, `+timers` and
`+quickfix`. The real-editor integration suite has been run on Vim 9.1.0016
with distribution backports. The runtime avoids newer Vim9 classes and newer
channel-server APIs. It is sourced after ordinary Vim startup, using `-S`, so
the user's vimrc and plugins are loaded normally. It does not install a vimrc,
change the user's mappings, disable swap recovery, or force the `hidden` option.

The host starts its loopback listener before launching Vim and supplies these
environment values only to the new editor process:

| Name | Meaning |
| --- | --- |
| `JTERM_VIM9_ADDR` | The host's ephemeral `127.0.0.1:port` address |
| `JTERM_VIM9_TOKEN` | A random secret for this single editor session |
| `JTERM_VIM9_ROOT` | Absolute project root for builds and project search |

The runtime immediately removes `JTERM_VIM9_TOKEN` from Vim's environment, so
build tools started by the runtime do not inherit that credential. The token
is retained only in a script-local variable until authentication succeeds;
that copy is then cleared. Address and project-root environment values remain.

If the environment is absent, sourcing the script is a no-op. Loading it twice
does not register duplicate callbacks. A lost bridge leaves the editor alive.

After authentication, `g:jterm_vim9_connected` becomes `v:true`,
`g:jterm_vim9_render_protocol` records the negotiated paint version, and
`User JTermVim9Ready` fires. Disconnect or exit sets them to `v:false` and `0`
and fires `User JTermVim9Disconnected` once. These events let a user vimrc
distinguish a live native session from inherited startup environment values.
The older `g:jterm_vim9_bridge_loaded` marker remains a load/idempotency marker.
An exception in a user lifecycle autocommand does not break the channel.

The authenticated lifecycle arms a finite input-wakeup worker on startup and
terminal negotiation events and actual Vim mode transitions. Older Vim 9.1 can retain an unsafe character-wait
state when startup XTGETTCAP replies interleave with a physical Escape. The
worker may enqueue one non-remapped `<Ignore>` per unchanged source signature;
this documented no-op wakes the wait without supplying a command argument.
Normal action guards still require Vim's actual safe state. Pending counts,
find commands, operators and plugin input retain their refusals. The worker
uses a monotonic two-second startup/negotiation window. Outside that window,
it stops after settlement or an unchanged pending command. Suspension,
disconnect and exit stop either kind of worker immediately. New events cannot
extend an active deadline. Snapshot and render queries
neither arm the worker nor enqueue input.

The Linux startup acceptance test uses the locked production terminal engine
and its existing frontend DA policy, rather than an editor emulator:

```sh
cargo build --locked --manifest-path crates/jterm_engine/Cargo.toml --example vim9_terminal_peer
VIM9_TEST_TERMINAL_PEER="$PWD/crates/jterm_engine/target/debug/examples/vim9_terminal_peer" \
  python3 -m unittest discover -s runtime/vim9 -p test_startup_input.py -v
```

Set `VIM9_TEST_VIM` to an explicit Vim binary when comparing runtime versions.
The fixture measures real file close-write events, pending command retention,
macro recording, lifecycle cleanup, and zero idle/read-only-query wake calls.

## Wire protocol

Protocol version 1 is UTF-8 JSON with one object per newline. The native Vim
channel uses `mode: 'nl'`; `json_decode()` and `json_encode()` handle object
encoding. It deliberately does not use Vim's `mode: 'json'`, whose built-in
array protocol also recognizes executable `ex`, `expr`, `normal` and `call`
messages outside a user callback.

Vim sends the first message:

```json
{"event":"hello","protocol":1,"token":"session secret","version":901,"vim9":true,"pid":12345,"seq":1}
```

After validating that hello, the host sends:

```json
{"action":"auth","protocol":1,"token":"session secret","render_protocol":2}
```

The runtime validates both token type/value and protocol type/value. It rejects
editing requests until that exchange completes and closes the channel on an
incorrect authentication message. Authentication success publishes the first
state; it does not need a separate response with an artificial request id.
The optional `render_protocol` negotiates native paint transport separately
from the command protocol. Version 1, also the default when omitted, receives
complete frames. Version 2 additionally accepts row deltas. Version 3 adds
source-bound scroll/pointer input and two real margin rows per viewport edge.
Version 4 retains those semantics and extends each margin to eight rows for
continuous wheel transitions and short bursts. Version 5 adds the optional
`completion` overlay for ordinary, fully visible Insert completion menus.
Version 6 adds bounded `popups` for provider-opted-in opaque text windows,
including borders, padding, GUI syntax styles and simultaneous completion docs.
Version 7 adds documentation cards (below). Version 8 paints closed folds as
native display rows, with a per-window `display_lines`/`fold_ends` row map,
fold-aware margins and `scroll_rows` acknowledgements; see
[native closed folds](../../docs/vim9-native-folds.md). Version 9 paints
soft-wrapped continuation rows natively, adding `wrap_parts`/`wrap_rows`, margin
`part`/`parts` and the `smoothscroll` `skipcol` that `scroll_view` must name; see
[native soft wrap](../../docs/vim9-native-wrap.md).
Older hosts continue using the live compatibility displays. Existing command and metadata
messages continue to use `protocol: 1`.

A protocol 9 completion with a nonzero `menu_id` accepts native input.
Use `Vim9RenderFrame::completion_input` on the displayed frame. Its
`completion_input` command carries the list ID, a zero-based index in the
filtered list and one of `select`, `accept`, `previous` or `next`. The first
painted item has index `first`. The final column of a menu with `scrollbar`
accepts wheel movement only. A covering popup takes precedence. A new list,
changed prefix, different source window or dismissal invalidates old clicks.
Vim processes rapid events together, navigates without insertion and retains
ownership of acceptance, additional edits and undo.
Early Vim 9.1 can return the item list in reverse order without a match
flag. The bridge checks visible rows to recover its direction. A filtered
list on those versions must fit entirely on screen. Ambiguous matches
remain in the terminal.

For an already captured drag, `Vim9Viewport::drag_anchor_at` clamps to the
originating split's painted rows, including visible fractions and empty
lines. Press hit testing remains strict. An edge extension must use actual
overscan and wait for updated Vim geometry before advancing further.

Protocol-3 and newer window metadata also has an optional `native_scroll`
capability, independent of `native_pointer`. It permits source-bound scrolling
in idle Normal and Insert mode, without requiring mouse input, standard click
mappings or a particular `virtualedit` setting. Producers without this field
retain compatibility scrolling. Completion and busy modes do not admit it.

Subsequent requests have a positive integer `id` and one action. For example:

```json
{"id":1,"action":"open","path":"/project/src/main.rs","line":20,"column":5}
{"id":2,"action":"save"}
```

The runtime replies with `event: "response"`, the matching `id`, Boolean `ok`,
and an `error` string when applicable. Exceptions are reported through this
response rather than suppressed or inserted into the user's command line.
Async search failures use `{"event":"error","error":"..."}`. Successful
build/search responses acknowledge job startup; their completion is published
in subsequent state. Events include an increasing `seq` and `protocol: 1`.

### Actions

| Action | Arguments | Behavior |
| --- | --- | --- |
| `open` | `path`; optional `line`, `column` | Open a real Vim buffer; explicit positions use one-based line and byte column |
| `buffer` | Positive integer `buffer` | Select an existing buffer id |
| `goto` | Positive integer `line`; optional `column` | Move in the current buffer, including unnamed/modified buffers; one-based byte column |
| `next_buffer` / `previous_buffer` | None | Cycle listed buffers with native modified-buffer checks and remembered views |
| `navigate_back` / `navigate_forward` | None | Traverse the current Vim window's real jumplist, sharing history with `Ctrl+O` / `Ctrl+I` |
| `close_buffer` | Positive integer `buffer` | Unlist a saved buffer with `:bdelete`; always refuse modified buffers, including hidden ones |
| `close_current_buffer` | None | Resolve the current buffer inside Vim after earlier commands, then apply the same protected close |
| `split` | Boolean `vertical` | Native `:vsplit` or `:split` of the current buffer |
| `scroll` | Positive `window`; signed nonzero `lines` with magnitude ≤120 | Scroll that window in the current tab using Vim's own viewport semantics; preserve focus and buffer contents; positive counts move down |
| `save` | None | Native `:update`, including the user's write hooks |
| `save_all` | None | Native `:wall`, including ordinary Vim write errors |
| `build` | Optional/empty `command` | Start an async shell job; an empty command uses expanded `makeprg` |
| `save_and_build` | Optional/empty `command` | Validate the command, `:wall`, and start a build only after successful writes and no remaining modified buffers |
| `cancel_build` | None | Request termination of the running build job |
| `search` | Nonempty, single-line `query` | Async literal project search using `rg`, with Smart case by default |
| `search_with_options` | `query`; `options` object | Async search with `case` (`smart`, `sensitive`, `ignore`), Boolean `regex`/`whole_word`, and one optional string `glob` |
| `cancel_search` | None | Cancel the current search; retain the preceding quickfix list and invalidate late callbacks |
| `definition` | None | Advertised workbench provider, then `:LspGotoDefinition` or native tags/tagfunc |
| `hover` | None | Advertised workbench provider, then `:LspHover` |
| `references` | None | Advertised workbench provider, then `:LspShowReferences` |
| `rename` | Nonempty `name` | `:LspRename name`; whitespace/command separators are rejected |
| `format` | None | Advertised workbench provider, then `:LspFormat` |
| `workbench` | Fixed `command`; current `window`, `buffer`, `changedtick`, `line`, `column` (legacy exception below) | Invoke an available Simple action in the user's vimrc; reject a changed source/cursor or removed capability |
| `workbench_query` | Prefixed `query` and all five source fields | Open a Vimrc picker with a prefilled search in Normal mode |
| `workbench_pick` | Filtered `%`, `=`, `&`, `[` or `@` query, all five source fields and one exact target | Select a buffer, diagnostic, quickfix position, file item or symbol in a local session |
| `workbench_peek` | Filtered `[` or `@` query, all five source fields and `file_item.fingerprint` | Preview one live result in the Vim picker, retaining the source position |
| `workbench_file_action` | Filtered `[` query, five source fields, `file_item.fingerprint` and `operation` | [Act on the displayed result](#selected-file-actions) |
| `workbench_debug` | A fixed `simple_debug_*` command, five source fields and the displayed `debug_epoch` | Invoke one advertised JVide debugger action for the same source and stop |
| `next_diagnostic` | None | Native `:cnext` |
| `previous_diagnostic` | None | Native `:cprevious` |
| `set_render` | Boolean `enabled` | Subscribe/unsubscribe to native GUI buffer paint frames after the session is connected |
| `render_resync` | None | Request a fresh complete paint frame without changing Vim state; the Rust receiver reserves request id zero for this recovery action |
| `snapshot` | None | Force a current metadata state and reconcile the subscribed native paint frame |
| `quit` | None | Native `:qall` without `!`; acknowledge from `VimLeavePre` once Vim accepts exit |

Requests are limited to 64 KiB. Unknown actions, invalid types, invalid buffer
ids and nonpositive positions receive an error. Filenames are passed through
`fnameescape()`; filenames containing newlines are not supported. A file that
already has a buffer is matched by its exact absolute name, avoiding Vim's
pattern-based buffer lookup fallback.

The frontend Quick Open query syntax (`path:line[:byte-column]` and
`:line[:byte-column]`) resolves to the existing typed `open` and `goto`
actions. `python3 runtime/vim9/test_quick_navigation.py` checks real Vim
navigation with literal colon/Ex-special filenames, UTF-8 byte positions,
jumplist round trips and modified or unnamed current buffers.

### Native GUI buffer frames

The protocol is backwards compatible: no `render` events are produced before
an authenticated host sends `{"id":3,"action":"set_render","enabled":true}`.
In Rust, wait for `snapshot().connected`, send `Vim9Command::SetRender`, then use
`render_snapshot()` to cheaply read `Option<Arc<Vim9RenderFrame>>`. The same Arc
is available as `snapshot().render`. Turning the subscription off publishes
`render_disabled`; disconnect clears the retained frame as well.

Each `render` event has the following fields, in addition to `event`, `seq`
and `protocol`:

| Field | Meaning |
| --- | --- |
| `revision` | Increasing native paint revision; older revisions cannot replace newer retained frames |
| `supported`, `fallback_reason` | Whether the host can draw this state; otherwise show the actual Vim compatibility view immediately |
| `buffer`, `window`, `changedtick`, `mode` | Vim-owned identities and editing state; metadata transitions cannot keep another buffer's native frame |
| `rows`, `columns` | PTY screen dimensions used to produce this paint frame |
| `view` | `{row,column,rows,columns}` for the active window's exact opaque paint rectangle, including number gutters; command/status rows and split separators are outside |
| `cursor` | `{row,column,width,visible}`, using Vim's real screen position and wide-character width; optional `appearance` carries the resolved `guicursor` shape, percentage, GUI style and millisecond `blinkwait`/`blinkon`/`blinkoff` |
| `windows` | Every supported ordinary window in the current tab: `window`, `buffer`, `changedtick`, `view`, `cursor`, `topline`, `botline`, `leftcol`, and `textoff`; only the active cursor is visible |
| `default_style` | GUI Normal style, with explicit light/dark RGB fallback only when Normal has no GUI color |
| `runs` | Bounded native glyph runs with owning `window`, `row`, `column`, `text`, `cells`, `style`, `line`, `byte_start`, `byte_end` |

Screen row/column positions are **zero-based**. A run's `line` is a one-based
buffer line, or zero for gutter/end-of-buffer decoration. Byte ranges are
zero-based, half-open UTF-8 offsets into the original buffer line. Tab text is
expanded to spaces while its byte range continues to refer to the original
tab. Non-ASCII graphemes, including a base character and combining marks, stay
in individual runs; adjacent ASCII with the same style may be combined for
GUI shaping. Hosts must respect `cells` and cannot independently reflow text
while continuing to use Vim's input coordinates.

All run coordinates remain global screen coordinates, including in vertical
and mixed splits. Hosts paint the union of window rectangles, leaving the
live PTY surface visible in separators, status lines and command rows. Every
run must fit its owning window. Legacy single-view frames without `windows`
or run ownership remain readable by the Rust model.

For render transport version 2, a `render_delta` event contains the same
top-level frame metadata, plus `base_revision` and `row_updates`, and omits
the full `runs` array. Each row update is `{row, runs}` and replaces **all**
runs on that global screen row, including neighboring vertical splits.
An empty `runs` clears the row; empty `row_updates` can update only the cursor
or other metadata. The base must exactly match the receiver's retained
revision. Layout, window identity or default-style changes require a complete
frame. The runtime chooses a delta only when its encoded message is smaller,
and emits a full checkpoint at least every 120 published revisions.

The Rust receiver validates and applies a delta atomically before publishing
an immutable `Arc<Vim9RenderFrame>`. On a missing or invalid base it hides
native paint, requests `render_resync`, and continues processing ordinary
metadata, keyboard input and editing commands. Old revisions cannot restore
stale paint during recovery. Metadata that temporarily hides a frame does
not discard the independent transport baseline. Subscription disable and
disconnect clear that baseline; re-enable starts with a complete frame.

Styles contain nullable packed `0xRRGGBB` `foreground`, `background` and
`special`, plus Boolean `bold`, `italic`, `underline`, `undercurl`,
`strikethrough` and `reverse`. Highlight links are resolved in Vim and values
come from `synIDattr(..., 'gui')`. Vim's own `v:colornames` table resolves named
GUI colors. `ctermfg`, `ctermbg`, terminal escape sequences and terminal
palettes are not consulted. Visual selection and supported Search/text-property
highlights are already composed into the run style.

Search and plugin pattern sampling preserves the bytes before each match.
This keeps `^`, word boundaries and look-behind tied to Vim's original line.
For search highlights, `smartcase` considers literal uppercase letters
including accented characters and skips escapes such as `\V` and `\W`.
Explicit `\c` and `\C` retain their Vim meanings.

Native paint is driven by a separate 16 ms input/view coalescer. Buffer glyphs
and syntax styles are cached per window and visible source line. Overlapping
scrolls reuse unchanged lines; a changed buffer tick invalidates all cached
syntax for that buffer, including multiline syntax dependencies. Direct
`:highlight` changes, property changes and linked groups are reconciled too.
Syntax/FileType and command-mode transitions invalidate syntax caches; an
asynchronous syntax provider that changes rules without changing text must
emit `doautocmd <nomodeline> User JTermVim9RenderInvalidate`. Neither the 40 ms
metadata coalescer nor 750 ms idle poll is the primary typing paint path.
A supported frame is bounded to 16 windows, 200 rows, 400 columns,
4,096 characters/16 KiB per source line, 2,048 visible text properties
and 900,000 JSON bytes. Unsupported or oversized frames contain a reason and
no misleading partial native document. The receiver enforces its 1 MiB frame
limit and validates geometry, RGB values and run text before retaining an Arc.

See [the native buffer display guide](../../docs/vim9-ide.md#native-buffer-display)
for the precise supported feature set and compatibility cases. The protocol
does not claim a full external-UI replacement for every Vim plugin/display
feature, and the bridge never changes wrap, conceal or other editing options
to conceal an unsupported case.

GUI file/buffer navigation remembers and restores each buffer's native
`winsaveview()` cursor and scroll position. New-file `BufRead`/`BufEnter` hooks
retain their own positioning unless coordinates were explicitly requested.
Ordinary Vim commands continue to follow the user's settings, including
`startofline`. Native `goto` and explicitly positioned `open` in the current
file add their origin with Vim's `m'` command; file changes already record a
jump through Vim's buffer commands. Back/forward use unmapped normal commands
on that same window's jumplist. An explicit count before Ctrl-I prevents Ex
from trimming its Tab byte as whitespace. No action forces away modified data. Actions that change editor
state refuse a pending operator, command-line prompt, mapping or completion;
they never synthesize Escape to clear what the user is entering. A narrow
exception handles `save`, `save_all` and `save_and_build` arriving with queued
input or transient Escape/keycode/mapping decoding: non-consuming `getchar(1)`
checks input availability, and the runtime queues one save until `SafeState` or
`SafeStateAgain`. It checks again before resuming, with a two-second deadline
and the originating current buffer recorded. Pending operators, command lines,
completion and incomplete counts/finds awaiting another key are rejected
immediately. Other native actions are rejected while a save waits or checks
input, except state requests and build/search cancellation. A changed current
buffer, timeout or disconnect clears
the queued save; it is never replayed later. Build validation occurs before
queuing a save-and-build and again before its writes execute.

Hosts must complete preceding queued PTY writes before sending a semantic save;
the runtime can only inspect input already delivered to Vim. Hosts can use
`Vim9Session::command_pending(id)` to hold later input until that specific
request leaves the pending set, without waiting for unrelated snapshot/render
requests. Pending IDs are registered before enqueue and cleared by responses
or disconnection. A false result indicates ordering completion, not successful
execution; failures and connection state still need normal UI handling.

### Published state

`event: "state"` includes `mode`, current absolute `file`, project `root`,
current Vim `cwd`, `line`, byte `column`, Boolean `modified`, `changedtick`,
`filetype`, effective `encoding`, `line_count`, current-tab `window_count`,
Boolean `waiting_for_input` for a deferred save,
`capabilities`, `buffers`, `diagnostics`, `build` and
`search`, `navigation` and `quickfix`. Additional fields are forward-compatible.

`navigation` contains Boolean `can_go_back` and `can_go_forward` from the
current window's bounded native jumplist. `quickfix` contains `source`
(`search`, `build` or `quickfix`), `title`, one-based `index` and `count` of the
actual current quickfix list. This metadata does not label every item in the
combined diagnostics, which can additionally include location-list and LSP
results. A user-created quickfix list has source `quickfix`. The optional
`simple_quickfix_results` capability adds bounded project results to this
object as described in [Simple plugin workbench](#simple-plugin-workbench).

Buffers contain `id`, absolute `name`, Boolean `modified` and Boolean `current`.
The runtime constructs these fields explicitly; it never serializes complete
buffer/window dictionaries or their plugin variables, which may contain
Funcrefs, channels, cyclic objects or private plugin state.

Diagnostics contain `filename`, `line`, byte `column`, `text` and `kind`
(`error`, `warning`, `info`, `hint`). Sources include Vim's quickfix list, the
current window's location list, and current-buffer diagnostics exposed by the
supported Vim9 LSP plugin or optional workbench diagnostic hook. Duplicate
entries are removed. LSP's default UTF-16
columns are converted to Vim byte positions. For a visual-column quickfix item
in a displayed buffer, Vim's `virtcol2col()` performs the conversion. If that
buffer has no rendering window, navigation falls back to the correct line's
first byte rather than guessing a byte position from a visual column.

At most 256 buffers and 256 diagnostics are published. Boolean
`buffers_truncated` and `diagnostics_truncated` indicate omitted data;
`buffers_omitted` and `diagnostics_omitted` supply counts. The bridge budgets
900,000 bytes before adding the transport envelope to leave room within the
host's 1 MiB frame limit. It charges the exact UTF-8 bytes of escaped JSON
rows as it removes them, keeping the longest diagnostic prefix that fits and
favoring the active tab when the buffer list also needs trimming. See the
[quickfix snapshot benchmark](../../docs/vim9-benchmark-integrity.md#large-quickfix-snapshots).
Snapshots are coalesced at 40 ms, with a 750 ms reconciliation for changes such as direct
plugin calls to `setqflist()`. Diagnostic work is cached by quickfix/location
list id and changedtick, buffer identity/change tick, and LSP update events.

## Builds and search

Builds use Vim's `job_start()` with its configured shell and shell command flag.
The command is either the explicit user-entered build command or `makeprg`;
this is the sole action that deliberately accepts shell syntax. It runs from
the project root and does not implicitly save buffers. A second build is
rejected while one is running. Stdout and stderr are collected asynchronously;
the job is finished only after both exit and channel-close callbacks arrive,
so the final output is included in quickfix parsing. The explicit
`save_and_build` action first validates the command and running-job state,
then calls `:wall`. A readonly/unnamed buffer, a failing write hook or remaining
modified buffers prevent the build. Some earlier buffers may have been saved
before `:wall` reports a later error, following ordinary Vim behavior.

Quickfix input is bounded to 10,000 lines of 2,048 characters each;
`build.output` independently keeps the latest 80 output lines, including after
that capture fills. `build.truncated` counts all output lines omitted from the
native tail. State also includes `build.running`, `command`, nullable `exit_code` and
`cancelled`. Parsing uses Vim's `errorformat` captured at build start. An
errorformat directory-stack entry anchors relative filenames to the build's
root even if the user changes Vim's directory while the job is running.
The injected directory seed is removed from the parsed items before publishing
the list; it is not a build problem and must not inflate the displayed count.

Search uses an argv list and a `--` argument boundary. The compatible default
is `--fixed-strings --smart-case`. Options are strictly validated before an
existing search is replaced: `regex` omits `--fixed-strings`, `whole_word` adds
`--word-regexp`, `case` selects an explicit case flag, and `glob` supplies one
`--glob` argument. Queries and globs are bounded to 4096 UTF-8 bytes and one
line. No shell interpretation or comma/space splitting occurs. Searches use
`--no-config` so `RIPGREP_CONFIG_PATH` cannot change the selected behavior or
JSON framing. They still honor project ignore files, include hidden files,
and exclude `.git` after any user glob.

Results are limited to 256 matching lines. Their omitted count is stored in
that quickfix list's context, so a newer failed or cancelled job cannot alter
the retained list's truncation indicator. Search state includes the actual
`options` and Boolean `cancelled`, alongside the existing query/count/errors.
Cancellation publishes exit code 130, stops the running job and invalidates
its generation before late output or exit callbacks can publish a list. It
keeps the previous quickfix list; partially collected rows are not published.
A new search resets cancelled state and replaces a running job. Successful
search, including no matches, replaces the current quickfix list. An rg error
(including invalid regex syntax) publishes a visible error and preserves the
previous list. A later completed build or search can replace that list; full
underlying Vim buffer data is unaffected.

## Optional Vim9 language features

The built-in adapter is [Yegappan's Vim9 LSP](https://github.com/yegappan/lsp).
Its public commands are listed in the action table. The user installs and
configures that plugin and its language servers in their normal Vim setup;
this bridge does not download them. Their registered commands determine the
advertised `definition`, `hover`, `references`, `rename` and `format`
capabilities. A native Vim tags file or configured `tagfunc` can also supply
`definition` without this plugin. A registered command is not proof that a
particular language server supports every action; its normal Vim errors and
messages still apply.

The adapter observes `User LspDiagsUpdated`, `LspAttached` and `LspDetached` and
uses `lsp#diag#GetDiagsForBuf()` when available. Other Vim plugins still load
and work normally in the editor; native buttons for other command vocabularies
need an explicit adapter rather than guessed commands.

### Simple plugin workbench

[JVide](https://github.com/beamiter/JVide) can provide these optional,
already-loaded global functions. The runtime neither installs the vimrc nor
sources arbitrary project-local files:

```vim
def g:VimrcWorkbenchCapabilities(): list<string>
def g:VimrcWorkbenchAction(action: string)
def g:VimrcWorkbenchQuery(query: string): bool
def g:VimrcWorkbenchQueryV2(query: string): bool
def g:VimrcWorkbenchResultsV2(): bool
def g:VimrcWorkbenchQueryV3(query: string): bool
def g:VimrcWorkbenchFileItemsEnabled(): bool
def g:VimrcWorkbenchFileItems(): list<dict<any>>
def g:VimrcWorkbenchFilePeek(query: string, fingerprint: string): bool
def g:VimrcWorkbenchFileAction(query: string, fingerprint: string, operation: string): bool
def g:VimrcWorkbenchState(): dict<any>
def g:VimrcWorkbenchDiagnostics(): dict<any>
```

The first hook returns available actions for the **current** buffer. The bridge
accepts only `definition`, `hover`, `references`, `format` and the 139 fixed
`simple_*` IDs in `Vim9WorkbenchAction::ALL`. The provider should put those
IDs first. The bridge reads the first 144 entries before filtering and
deduplicating, so unknown IDs and duplicates use input slots. Existing typed
semantic commands prefer a declared workbench provider, then retain their
built-in LSP/tags fallback. SimpleCC's rename uses its own prepare-rename and
Vim prompt workflow; it is deliberately a separate `simple_rename` action and
does not claim to consume the existing `rename` request's `name` argument.

| Fixed action | Plugin workflow |
| --- | --- |
| `simple_files` | SimpleFinder files |
| `simple_recent` | SimpleFinder recent files |
| `simple_tree_toggle` | SimpleRemote project tree, or SimpleTree when the remote wrapper is absent |
| `simple_tree_reveal` | Reveal the current file through SimpleRemote, or SimpleTree |
| `simple_terminal_toggle` | Show/hide the current SimpleTerminal session |
| `simple_terminal_new` | Open a new SimpleTerminal session |
| `simple_terminal_next` / `simple_terminal_previous` | Cycle SimpleTerminal sessions |
| `simple_buffers` | SimpleFinder buffers |
| `simple_grep` | SimpleFinder interactive project grep |
| `simple_outline` | SimpleCC symbol outline |
| `simple_implementation` / `simple_type_definition` | SimpleCC implementation and type-definition navigation |
| `simple_workspace_symbols` | SimpleCC live workspace-symbol search, retaining its interactive Vim popup |
| `simple_incoming_calls` / `simple_outgoing_calls` | SimpleCC caller and callee hierarchy |
| `simple_supertypes` / `simple_subtypes` | SimpleCC parent and child type hierarchy |
| `simple_signature_help` | SimpleCC signature and active-parameter help |
| `simple_rename` | SimpleCC rename with its Vim prompt |
| `simple_code_action` | SimpleCC code-action chooser |
| `simple_code_lens` / `simple_code_lens_run` | Refresh SimpleCC CodeLens or run a lens at the cursor |
| `simple_inlay_hints` | Toggle SimpleCC inline type and parameter hints |
| `simple_diagnostics` | SimpleCC current-buffer location list |
| `simple_next_diagnostic` | SimpleCC next visible diagnostic, including its severity filter and wrap behavior |
| `simple_previous_diagnostic` | SimpleCC previous visible diagnostic |
| `simple_git_status` | SimpleGit status |
| `simple_git_diff` | SimpleGit diff |
| `simple_git_hunk` | SimpleGit hunk preview |
| `simple_markdown_preview` | SimpleMarkdown preview |
| `simple_keys` | SimpleWhichKey hints |
| `simple_workbench` | Vimrc workbench report |

Vimrc v13 through v17 add the following 57 actions. The first five and
JVide's `simple_file_items` form `Vim9WorkbenchAction::QUICK_ACTIONS`.
Native controls share their order and
captions and use `Vim9PaletteCommand::Workbench(action).command(snapshot)` to
filter unavailable actions and capture the current source. Check the live
snapshot again before dispatch. The picker or preview inside Vim handles
all text input, item selection and confirmation.

| Fixed action | Vimrc workflow |
| --- | --- |
| `simple_quick_open` | Quick Open navigates files, symbols and line numbers |
| `simple_actions` | Actions opens the live Vimrc command palette |
| `simple_problems` | Problems browses project diagnostics |
| `simple_finder_windows` | Windows switches across tabs |
| `simple_changes` | Changes reviews unsaved project edits |
| `simple_window_zoom`, `simple_todos` | Zoom a split or search project TODOs |
| `simple_finder_related`, `simple_finder_changes` | Find related files or recent edits |
| `simple_compare_select`, `simple_compare_show`, `simple_compare_clear` | Select, compare or clear a text snapshot |
| `simple_disk_diff` | Compare unsaved text with disk |
| `simple_git_pick_diff`, `simple_git_pick_log`, `simple_git_pick_file_log` | Compare refs or browse repository and file history |
| `simple_git_review`, `simple_git_review_staged` | Review Git changes by layer or staged changes only |
| `simple_timeline`, `simple_timeline_undo` | Inspect file history and undo branches |
| `simple_next_project_diagnostic`, `simple_prev_project_diagnostic` | Navigate project diagnostics |
| `simple_peek_text` | Peek project text at the cursor without a language server (`>peek` or `>项目文本预览`) |
| `simple_resume_peek` | Resume the last project text preview in this Vim session (`>resume peek` or `>继续项目预览`) |
| `simple_peek_definition`, `simple_peek_references` | Peek at definitions and references |
| `simple_rename_preview`, `simple_format_preview`, `simple_imports_preview`, `simple_fix_preview` | Preview language edits |
| `simple_task_history`, `simple_task_log`, `simple_task_find` | Browse task history, inspect logs or search output |
| `simple_replace` | Preview project replacements |
| `simple_task_run`, `simple_task_stop`, `simple_task_rerun_failed` | Choose, stop or retry a project task |
| `simple_task_quickfix`, `simple_task_locations` | Export task positions to quickfix or a window location list |
| `simple_terminal_project`, `simple_terminal_project_pick`, `simple_terminal_pick` | Return to a project shell or select a session |
| `simple_terminal_quickfix`, `simple_finder_quickfix` | Import terminal diagnostics or filter quickfix |
| `simple_git_project_hunks`, `simple_git_grep_changed` | List unstaged hunks or search changed files |
| `simple_project_diagnostics`, `simple_treesitter_pick` | Collect project diagnostics or pick a syntax symbol |
| `simple_remote`, `simple_remote_recent` | Choose a remote host or reopen a workspace |
| `simple_markdown_project_tasks`, `simple_key_search` | Find Markdown tasks or key bindings |
| `simple_test_nearest`, `simple_test_file`, `simple_test_project` | Run the nearest test, the current test file or project tests with Vimrc |
| `simple_test_last`, `simple_test_results` | Repeat the last test run or open its results |
| `simple_test_next`, `simple_test_prev` | Jump to the next or previous test result |

The seven v17 test actions correspond to `:VimrcTestNearest`,
`:VimrcTestFile`, `:VimrcTestProject`, `:VimrcTestLast`, `:VimrcTestResults`,
`:VimrcTestNext` and `:VimrcTestPrev`. Vimrc owns the runner, project
configuration and result navigation. The terminal sends the action ID and
source coordinates. Each action depends on the live Vimrc capabilities.

The optional `task` summary contains a run ID (0–1,000,000), name (48
characters) and phase (`idle`, `running`, `done`, `failed`, `timeout` or
`cancelled`). Missing and remote task state is hidden. The run ID distinguishes
fast retries whose start and finish fit in one state update. No arguments or
log records are copied. An explicit Vim Boolean `false` from the action hook
reports cancellation or refusal. Legacy hooks may return nothing.

Every native command palette offers this finite catalog with aliases such as
`>simple`, `>simpletree`, `>simpleterminal`, `>git`, `>markdown` and `>workbench`. Absent plugins, disabled actions
and unsuitable buffer types remain visible with an unavailable reason. The
action hook must recheck availability and throw on failure. The native request
has no free-form Ex command, key sequence, callback name or executable field:

```json
{"id":42,"action":"workbench","command":"simple_git_hunk","window":1001,"buffer":3,"changedtick":7,"line":12,"column":5}
```

The bridge checks safe Vim mode, the exact current window/buffer/text version,
the fixed vocabulary and freshly sampled capabilities before invoking the
hook. It refuses a stale request instead of applying it to another source.
New hosts also bind the one-based Vim line and UTF-8 byte column at activation.
A cursor move before dispatch therefore rejects the action even when the
buffer's changedtick has not changed. Both coordinates must be positive
integers and match the current cursor. Supplying only one is invalid. For
the 64 pre-v13 actions, older hosts may omit both fields and retain the
earlier source-identity checks. All newer actions require both fields.

When `simple_quick_open` is available and the optional query hook exists, the
bridge also advertises `simple_quick_query`. The hook receives one string
argument and returns `true` on acceptance. It rechecks the selected provider.
The synthetic capability occupies no action slot and cannot be invoked as a
`workbench` command. For example, a native picker can send:

```json
{"id":43,"action":"workbench_query","query":"@handle_event","window":1001,"buffer":3,"changedtick":7,"line":12,"column":5}
```

With both `simple_quick_query` and `simple_peek_text`, Quick Open shows
`!!price` as “Peek project text · price”. The bridge sends the original query
to Vim, which searches local files and unsaved buffers. An empty `!!` uses
the word at the source cursor. Use `! !price` to search for a leading bang.
If the preview capability changes while the picker is open, reopen it to
select the new operation. Older sessions keep their single-prefix behavior.

With `simple_resume_peek`, the native palette can invoke `:JVidePeek!` through
the same source-bound `workbench` request. Vim checks the current project,
searches again and restores the saved filter, exclusions and selected match
where possible. Only Vim holds this state. The host sends the fixed action ID
and current source coordinates. The meanings of `!` and `!!` stay unchanged.

The optional `VimrcWorkbenchQueryV2` hook adds `simple_quick_query_v2`
only alongside `simple_quick_query`. The same source-bound request routes
`]`, `$`, `+`, `&`, `'` and `?` through V2. The original ten prefixes continue
to use the original hook. Both capabilities are checked again at dispatch.
Neither capability can be passed as a bare action. Of the six V2 prefixes,
only `&` supports direct results, with a separate opt-in.

JVide v18 adds the source-bound `simple_inspector` action. A provider offering
this action and the original Quick Open hook can also supply
`VimrcWorkbenchQueryV3` to negotiate `simple_quick_query_v3` for `[`.
Without that capability, the host retains the original filename syntax.
The full picker is independent of the optional `simple_file_results` capability.

In Normal mode, the two file-item hooks can publish up to 128 rows within
64 KiB for a local file under the launch and Vim project roots. The bridge
projects `kind` (diagnostic, test, hunk or symbol), `line`, `column`, `label`,
`detail` and a fingerprint. The fingerprint binds the provider identity and
displayed fields to the source. File metadata is cached across cursor changes,
invalidated by provider events and refreshed on the existing poll. A pick
always fetches fresh data. The bridge sets `g:jterm_vim9_file_results` when
authenticated and able to construct identities. JVide can opt out separately.

The two additional fixed actions are `simple_file_items` (open the current
file picker) and `simple_test_setup` (select a test runner for this session).
An eligible picker can advertise `simple_file_peek`. For **Ctrl+Enter**,
call `peek(snapshot)` on the displayed match and bind the returned query
to its own menu action. A `workbench_peek` request has the same source and
file-item fields as a pick. Vim resolves the private provider fingerprint
against fresh results and passes it and the original query to the preview
hook. If this fails, retire the preview. Never substitute a jump, a command
or a different row.

### Selected file actions

The optional `simple_file_actions` capability advertises the
`VimrcWorkbenchFileAction(query, fingerprint, operation)` hook alongside the
existing file results and preview capabilities. Each published file item can
include an `actions` list. Tests offer `run`, `debug`, `failure` and `log`, Git
hunks offer `diff`, and diagnostics offer `fix` and `code`. Debug is published
only with a valid debugger epoch. Older providers continue to support their
existing jump and preview operations.

A `workbench_file_action` request carries the observed source coordinates,
query, `file_item` containing only its opaque `fingerprint`, and a typed
`operation`. The bridge refreshes the provider and validates the item and
operation before calling the hook. Changes to available operations or the
debugger epoch invalidate the observed result. The item carries no runner arguments,
source excerpts, diagnostic edits or variable values. Rejected actions preserve the source
cursor and never fall back to a jump.

Inside native Quick Open, contextual buttons show the selected item's
available actions. Ctrl+R runs, Ctrl+B debugs, Ctrl+E opens its failure,
Ctrl+L opens its log, Ctrl+D shows a hunk, Ctrl+F previews a fix and Ctrl+K
requests code actions. These shortcuts apply only to supported file results.
Enter keeps its existing jump behavior and Ctrl+Enter opens the preview.

Run `python3 -m unittest -v test_workbench.WorkbenchTests.test_file_actions_are_opaque_scoped_and_never_fall_back_to_jump`
from this directory for the real Vim regression covering the action hook,
capability negotiation, stale operations and debugger epochs.

The `>debug` palette group contains 13 actions. The provider's optional
`debug` dictionary contributes only its positive integer `epoch` and a
known `phase` to the native workbench state. Variable values, debug output,
arguments and adapter traffic stay out of that metadata. The host captures
`debug_epoch` with the displayed source. Both the host and the bridge reject
old controls, including a different stop on the same line. A bare workbench
command cannot invoke a debug action. Only the corresponding debug panel
can accept these controls while its own keyboard filter is active.

Expand the `Vim9SimpleQuery` returned by `parse` using `rows(snapshot, 9)`.
Keep each returned query with its displayed result and call `command`
against the latest snapshot on activation. The host and
Vim both verify the original source and Normal mode. Vim also refuses a
second query while an interactive popup owns input. The request allows up
to 256 Unicode scalar values including the [picker prefix](../../docs/vim9-ide.md#prefilled-vimrc-pickers),
excluding C0, DEL and C1 controls. The bridge passes the text directly to
the hook without interpreting Ex syntax. No query is added to native command
history.

The bridge sets `g:jterm_vim9_quick_results` to 1 before the authenticated
ready event and to 0 before disconnect. Direct rows require
`simple_quick_query`, a local workspace and the corresponding provider.
All direct filters except `[` require a nonempty search term. A `workbench_pick` carries the same source and
query fields as `workbench_query` plus exactly one target.

* `[` and `[test login` use `file_item` containing only `fingerprint`.
  `@render` accepts the same shape for symbols when `simple_treesitter_pick`
  is available. Vim finds the matching row and moves the cursor without
  executing any test, fix or Git action.
* `%lib` with `simple_buffers` uses `target_buffer` (number), `target_name`
  (absolute path) and `target_modified` (Boolean). Vim compares the listed
  buffer's live identity and selects it by number. It never opens the
  supplied path.
* `=unused` with `simple_problems` uses a nested `diagnostic` containing
  `filename`, `line`, `column`, `text` and `kind`. The entry must still
  match a current-file diagnostic when Vim refreshes the providers. The
  location uses one-based Vim byte columns.
* `&timeout` with `simple_finder_quickfix` and `simple_quickfix_results`
  uses a nested `quickfix` object containing exactly `list_id`, `changedtick`,
  `index` and `fingerprint`. The host copies these values from the selected
  result. Vim rechecks the current list and target, then runs its own
  numeric `:cc` jump. This updates the real quickfix index for `:cnext`
  and `:cprevious`. The full picker remains available with a bare `&`.

Direct picks also reject visible popups, mixed targets and stale source
positions. They preserve Vim's jumplist. Keep the last row available
for the full Vim picker, including advanced Problems filters and entries
beyond the snapshot limit.

The bridge sets the Boolean `g:jterm_vim9_quickfix_results` at authenticated
startup when Vim supports SHA-256 and clears it on disconnect. The Vimrc
hook `g:VimrcWorkbenchResultsV2()` must explicitly return `true`. The
bridge also requires V2 queries, the quickfix picker, a local source file
and a local workspace. In beamiter/vimrc, set `g:vimrc_native_quickfix`
to `false` to turn off direct results. Missing hooks, disabled providers and remote sessions
keep the original quickfix summary. Older Vimrc versions with V2 queries
can continue to route `&text` directly to SimpleFinder.

For an eligible, nonempty list, `state.quickfix` adds `list_id`,
`changedtick` and `items`. Each row contains its original one-based `index`,
absolute `file`, `line`, byte `column`, `text`, `kind` and a 64-character
lowercase hexadecimal `fingerprint`. Vim inspects only the first 64 list
positions. The added JSON is limited to 64 KiB. A row can include up to
4,096 filename characters and 2,048 message characters. Both the path and
its resolved destination must belong to the current native project and
Vimrc workspace. SimpleRemote projections, pattern-only entries, non-file buffers and visual columns
without an available display conversion stay in Vim. When the V2 results
hook is installed, the diagnostic feed also excludes out-of-project
quickfix rows.

The fingerprint binds the result position to the target buffer, its edit
version, file path, resolved destination, size, modification time and row
metadata. File checks use metadata only. Neither plugin `user_data`
nor the quickfix context crosses the channel. Changes to the list identity,
list version or target invalidate the selection, even if the source cursor
has stayed still. Cursor moves reuse the current list preview. Vim refreshes
it on a source or list change, a forced snapshot and the regular 750 ms poll.
Confirmation always checks the live data.

Plugin prompts, complex popup windows, diff views and other unsupported displays
still use the live compatibility renderer, returning to native paint when
supported. Protocol 6 can paint opted-in passive text popups over the buffer.
Before invoking a workbench hook, the bridge flushes a compatibility frame.
This makes blocking plugin input loops such as SimpleWhichKey's `getcharstr()`
visible even when they prevent paint timers from running. Native overlays stay
retired until the synchronous hook returns; failures also restore painting.
Asynchronous prompts and popups continue using the ordinary mode/display checks.

Semantic navigation actions allow readonly and nonmodifiable code buffers,
but retain the vimrc's large-file and special-buffer guards. The language
server and SimpleCC own target resolution, UTF-16 conversion, multiple-result
lists and hierarchy selection. The live workspace-symbol picker uses its
existing filtered popup on the compatibility surface; signature help uses
the provider's opted-in native passive text popup when supported. Search
`>simple implementation`, `>simple type definition`, `>workspace symbols`,
`>supertypes` or `>signature help` in any frontend.

To browse the call hierarchy, put the cursor on a symbol and use Quick Open.
`>callers`, `>调用方` and `>incoming calls` show who calls the symbol.
`>callees`, `>被调用方` and `>outgoing calls` show what it calls. The older
`>调用者` and `>被调用者` aliases also work. Each direction remains searchable
when unavailable. On activation the bridge rechecks the requested direction,
window, buffer, change tick and cursor byte position. Finish the current
native Vim picker before starting another workbench action.

Tree actions reuse the vimrc's remote-aware commands when present, so a remote
workspace is not silently redirected to a local tree. Reveal requires a named
file buffer and follows the plugin's requirement to open the tree first;
it locates the file while preserving the source-window focus. Toggling the
tree also works from its own scratch buffer.
The companion SimpleTree change restores selection after a background file
refresh through `cursor()` rather than synthesized Normal keys. This keeps
Vim's input safety state intact, so a subsequent native action does not become
stuck behind a false pending-input state.
Terminal actions take no shell command or session identifier from the host.
The plugin owns shell selection, local/remote workspace routing and session
lifetime. Toggle or cycle with no existing session can create one, matching
the original plugin commands. Hiding a terminal preserves the running session.
Terminal-job mode continues to reject native workbench actions. Its F8 and
Shift-F8 keys stay with Vim in all four frontends, including when the native
Problems panel is visible; the same applies in Terminal-Normal mode.
Reopening a session can preserve Terminal-Normal mode; `i` resumes shell input
using Vim's existing terminal behavior.

`VimrcWorkbenchState()` must only read cached state. The bridge projects a
closed schema into `Vim9Snapshot.workbench`, ignoring all other fields:

```text
provider, root, native, large_file
git: head, ahead, behind, added, changed, removed
diagnostics: error, warning, info, hint
remote: connected, label, root
lsp: available, status
plugins: available, known, running, operation, total, completed, installed, updated, errors
tree: available, visible, root
statusline: available, enabled
```

It attaches Vim-owned `buffer`, `window`, and `changedtick` fields, which the
receiver checks against the enclosing snapshot. String limits are 64
characters for provider, 128 for branch, 256 for remote label, and 4096 for
roots. Control characters are removed; integer counts are clamped to
0–1,000,000. Malformed optional fields use defaults. A missing, throwing or
disabled state hook yields empty context without interrupting editing. Private
plugin dictionaries, function references, channels and unrelated fields are
never serialized. `Vim9WorkbenchState::status_text()` supplies the four hosts'
compact palette/optional-status context from these caches, without Git/LSP I/O.

The paired vimrc also exposes the existing `>simplegit`, `>simplecc`,
`>simpletree`, `>simpleplug` and `>simpleline` native groups through the same
fixed action catalog. It samples only already-loaded provider APIs. The plugin
progress hook returns a copy of SimplePlug's cached current/last operation
record; an older provider has `known: false`, rather than fabricated idle or
completion evidence. Concurrent install/update/check actions are unavailable
while a known operation runs; Stop requires known running state. Saved Git
hunk stage/discard require an ordinary writable, unmodified buffer with cached
changes. Discard defaults to Cancel and rechecks window, buffer, text version
and cursor after confirmation. Ordinary Vim's `Space P` group uses these same
action guards while preserving personal mappings.

The focused SimpleCC workflows add `simple_diagnostics_errors`,
`simple_next_error`, `simple_previous_error`, `simple_refresh_diagnostics`,
`simple_highlight_symbol` and `simple_clear_highlights`. Error actions use the
current buffer's cached error count, not quickfix size. The paired SimpleCC
`WorkbenchSupports()` hook samples running-server/filetype tables without
starting a service; explicit unsupported features remain unavailable.

The exact `>simpleterminal` group also includes `simple_terminal_list`,
`simple_terminal_health` and `simple_terminal_send_line`. Sending is an
explicit user action using only the existing current terminal. The vimrc
proves remote source URI/path/read-generation against the active connection;
the paired SimpleTerminal `WorkbenchTarget()` verifies the current session's
workspace ownership without pruning or switching it. `SendWorkbenchLine()`
retains the proved PTY buffer across cleanup and rejects an exited/replaced
target. No source line is embedded in Ex text. Empty/oversized lines or
control keys other than Tab are refused. The existing typed request's exact
window, buffer, changedtick and cursor checks still run before dispatch.
Provider capability reads consider at most 128 values and still filter them
against the fixed closed action vocabulary; adding these workflows cannot
silently truncate later actions behind the previous 64-item read window.

The bridge listens for `SimpleGitUpdate`, `SimpleCCDiagnosticsChanged`,
`SimplePlugStateChanged`, remote workspace events and
`VimrcWorkbenchChanged`; its ordinary reconciliation also observes capability
changes after `:source`. The workbench status contains **severity counts** for
the current buffer. The optional diagnostic hook separately returns cached
problem rows without opening or replacing quickfix/location lists:

```text
{items: [{line: 1, column: 4, text: 'message', kind: 'warning'}], total: 1}
```

Positions are positive, one-based line and UTF-8 byte column numbers in the
current buffer. The bridge supplies the filename and accepts only those four
item fields, at most 256 rows and 2048 characters per message. Invalid rows are
ignored; a bounded `total` carries provider omissions into the existing shared
diagnostic budget. Rows are deduplicated with quickfix/location/LSP results.
Missing, disabled or throwing hooks expire old provider rows. A changed cached
snapshot is detected even without a User event or buffer edit.

The vimrc adapter calls only an already-loaded `simplecc#DiagnosticSnapshot()`.
SimpleCC converts its UTF-16 positions using loaded buffer text and memoizes
the last bounded result by buffer, text version, diagnostic version, source
filter and diagnostic path. It performs no daemon request or list mutation.
Counts and rows can differ when diagnostics have invalid positions/messages.
Simple diagnostic navigation uses the plugin's own filters; the existing
`next_diagnostic`/`previous_diagnostic` actions still traverse Vim's quickfix list.

## Real-editor tests

From the core repository:

```sh
cd runtime/vim9
VIM9_TEST_VIM=/absolute/path/to/vim python3 -m unittest -v test_bridge test_workbench test_render_windows test_render_matches test_render_delta
```

The optional cross-repository suite uses actual `vimrc`, `simplecc`,
`simplegit` and `simplewhichkey` checkouts. It defaults to sibling directories;
other checkout layouts can select the vimrc and plugin parent explicitly:

```sh
VIM9_TEST_VIMRC=/path/to/vimrc VIM9_TEST_SIMPLE_ROOT=/path/to/plugin-parent python3 -m unittest -v test_vimrc_workbench test_simple_diagnostics test_simple_finder test_simple_workspace
```

With the semantic-navigation vimrc action catalog, also run
`python3 runtime/vim9/test_simple_navigation.py` from the core repository with
the same environment. Its deterministic daemon replies exercise the actual
SimpleCC requests, UTF-16 target positions, result lists, interactive symbol
search and native signature popup through a real Vim PTY.
`test_semantic_editing.py` additionally exercises the actual buffer-local
F12/Shift-F12/F2 keys, insert-mode signature help, first-use Visual ranges and
stale formatting replies. The pixel-input CI pins the published vimrc and
SimpleCC revisions containing this integration, without floating refs or
candidate source overlays.

That suite loads the real configuration and plugin runtimes in isolated test
homes. SimpleCC's deterministic daemon fixture supplies replies; it tests
actual command routing, navigation, diagnostic caches, report rendering and
reload behavior, plus prompt acceptance/cancellation, blocking WhichKey input,
popup-to-native recovery and diagnostic publication/clearing with Unicode byte
positions. These tests run without installing plugins or contacting language servers or
remote machines. Its fixture replies are not evidence of an external LSP
server's correctness.
The optional finder/workspace suites additionally need the SimpleFinder,
SimpleTree and SimpleTerminal checkouts. They exercise real buffer selection,
preview cancellation, tree toggle/reveal and a local `/bin/sh` terminal,
including F8 return and session reuse. Tree tests use an existing daemon binary
or the plugin's checked-in protocol fixture; nothing is downloaded.

Native text popup tests exercise real Vim geometry, syntax, Unicode, completion
stacking, explicit clearing and unsupported-display fallback. The optional
provider suite invokes the actual SimpleCC and SimpleGit callbacks and commands:

```sh
python3 -m unittest -v test_render_popups
VIM9_SIMPLECC_ROOT=/path/to/simplecc VIM9_SIMPLEGIT_ROOT=/path/to/simplegit python3 -m unittest -v test_simple_popups
```

Provider roots default to sibling checkouts. These tests use fixture responses
and SimpleGit's checked-in Python daemon stub, without installed daemons or
language servers. CI checks out exact provider commits so popup creation,
registration, filetypes and asynchronous refresh are tested together.

`VIM9_TEST_VIM` is optional when `vim` is on PATH. These Python-standard-library
tests create isolated files, actual PTYs and private loopback sockets, then
drive native Vim and the shipped script. They verify authentication and bad
requests, actual edits/undo/save, user vimrc mappings, escaped paths, remembered
views, dirty-buffer/exit protection, preservation of pending input, immediate
Escape/save sequencing, deferred-save timeout without replay, consecutive
navigation/current-close requests, Save All,
async build/cancel/output, working-directory correctness, secret cleanup,
literal rg search, result caps and asynchronous errors. Provider-routing tests
use user-defined native Vim commands; they do not claim to test an external
language server. The suite is skipped if no Vim executable is available.

The window suite adds same/different-buffer splits, independent scrolling,
Visual-mode sampling without focus/autocommand side effects, multiline syntax
invalidation and unsupported-peer recovery. The delta suite uses the actual
Vim channel to verify cursor-only updates, Unicode edit/save, explicit cleared
rows, sibling-pane preservation, forced checkpoints and safe resynchronization.
Rust tests additionally inject fragmented channel messages and missing bases
to verify automatic recovery without losing editing commands.

These tests do not validate frontend font rendering, desktop IME integration,
mouse input or all user plugins; those are frontend/desktop verification tasks.

## Protocol 7 documentation cards

The host now negotiates render protocol 7. After authentication,
`g:jterm_vim9_popup_cards` is true for protocol 7 and false for older hosts;
it is reset before the disconnect hook. A registered, undecorated popup may
publish a bounded `kind` string: `hover`, `signature`, `diagnostic` or
`completion_documentation`. The hint is projected only with no Vim character
border and at least one cell of padding on every side. Unknown or missing
kinds retain the ordinary popup painter.

All four native hosts render these surfaces as rounded theme-colored cards,
with a subtle shadow and outline. Vim's original rectangle, text positions,
font grid, z-index and input ownership remain authoritative. Card padding is
provided by Vim; hosts do not relayout text or turn documentation into HTML.

After authentication with render protocol 7 or later, check
`g:jterm_vim9_popup_keys` before opting in a keyboard picker. Alongside the
usual opaque `w:jterm_native_popup = 1`, set `w:jterm_native_popup_keys = 1`
and `w:jterm_native_popup_kind = 'picker'`. The whole padded popup buffer
must be visible, with a Vim filter, no mapping, wrapping, border, scrollbar,
title, drag or resize. Paint the selection with text properties. Vim owns
all keys, lifetimes and selection. Hosts disable source pointer and scroll
routing and draw the text surface. Notify `User JTermVim9PopupChanged` on
redraw and close. Other filtered popups retain the compatibility view.

Registered `nowrap` popups may expose a vertical viewport in protocol 7. The
bridge samples the visible physical buffer lines and Vim's scrollbar styles
and geometry. The extra scrollbar column is included in the published view.
SimpleCC preflows long documentation into actual popup-buffer lines; general
wrapped, concealed, filtered or masked surfaces still use compatibility paint.
Protocols 1–6 retain their previous scrolling boundary.

`test_render_popup_cards.py` exercises registration, geometry, scrolling and
legacy negotiation. `test_lsp_popup_cards.py` uses the actual candidate vimrc
and SimpleCC provider with daemon reply fixtures to test long hover, signature,
diagnostics, completion documentation, paging, cancellation and opt-out.

## Inline and after/EOL virtual text

The source-free buffer run format also carries bounded Vim text properties
whose `col` is zero, `text_align` is `after` and `text_wrap` is `truncate`
(omitted fields have those defaults). Inline properties with `col>0` also
paint natively in `nowrap` Normal/Insert/Replace views. Source runs keep their
original UTF-8 byte ranges while inline labels shift the display columns.
Tabs use the shifted tab stops. Virtual labels use `line=0`, `byte_start=byte_end=0`,
actual window identity and GUI property styles. ASCII can coalesce within a
label; each non-ASCII grapheme retains Vim's display-cell advance.

This is a producer addition with no new wire field or protocol version.
`g:jterm_vim9_virtual_text_after` and `g:jterm_vim9_virtual_text_inline` are true
only after bridge authentication and are cleared before
`User JTermVim9Disconnected`. Older protocol-6 producers may support neither
or only the after-line capability. `User SimpleCCDecorationsChanged` schedules
native repaint after provider-owned property creation, clearing or replacement;
the next ordinary row delta carries the complete replacement paint.

Property priority/creation order, padding, listchars EOL, row/column guides,
split-local styles, nowrap clipping and semantic scroll margins are supported.
Limits are 128 labels per line, 1,024 characters/4,096 bytes per label and
32,768 label bytes per sampled window, within the existing 2,048-property
and frame budgets. Inline hints with `wrap`, above/below/right/wrapping text,
Visual selections with labels, control/bidirectional content, properties
inside source graphemes, a partially clipped wide glyph and wrap-mode
truncation remain explicit compatibility states. The bridge never
changes the user's options or turns off a provider to force native paint.

Windows with inline hints publish `native_pointer=false`: Vim owns mouse
clicks, including clicks in the hint, through the existing PTY route. A
property-only change also invalidates delayed native pointer requests at
dispatch. The hint never becomes a source-byte anchor. Normal/Insert
`native_scroll` retains exact source rows and overscan, and removing all
inline labels restores native pointer ownership. Insert/Replace and EOL
carets never take the hint's full width from `screenpos().endcol`.

Run `python3 -m unittest -v test_render_virtual_text` from this directory.
The test uses Vim's real screen as a glyph/highlight oracle and covers
source-byte/save invariants, EOL clicks, event-driven updates and removals
with the fallback poll stopped, exact row deltas, splits and scroll margins.
Inline cases additionally cover tab reflow, same-column property order,
source glyph shifts, horizontal clipping, native scroll, Vim-owned hint
clicks, insertion/undo and caret geometry. `test_simple_inlay_hints.py` covers
the real vimrc/SimpleCC asynchronous provider path.

## Scroll performance

`python3 runtime/vim9/benchmark_scroll.py --lines 10000` measures protocol-5
source-bound scroll requests with real Vim, Rust syntax, Unicode, relative
numbers, CursorLine and one/two windows. `--runtime /path/to/bridge.vim` compares
an exported baseline. It reports ordered semantic ack/response latency and Vim
CPU, not GUI FPS. See the [measured pipeline follow-up](../../docs/vim9-scroll-validation.md)
for the workload, results and remaining display acceptance boundaries.

`python3 runtime/vim9/benchmark_horizontal.py --offset 2400 --samples 64`
uses protocol 9 and real `4zl` and `4zh` input. It measures ASCII, mixed
Chinese and combining text, and Chinese-only lines separately. The repeated
patterns keep the visible text identical across moves, so each sample checks
the new source bytes and display positions of all four rows. Use
`--runtime /path/to/bridge.vim` to repeat the run against a baseline.

## Primary references

- [Official Vim channel/job documentation](https://github.com/vim/vim/blob/master/runtime/doc/channel.txt): NL framing, callbacks, async jobs and channel lifetime.
- [Official Vim9 documentation](https://github.com/vim/vim/blob/master/runtime/doc/vim9.txt): compiled `def` functions and coexistence with legacy user scripts.
- [Official Vim builtin documentation](https://github.com/vim/vim/blob/master/runtime/doc/builtin.txt): buffer snapshots, quickfix, state checks, filename escaping and view preservation.
- [Official Vim autocommand documentation](https://github.com/vim/vim/blob/master/runtime/doc/autocmd.txt): mode/text/quickfix events and pending-state behavior.
- [Official Vim startup documentation](https://github.com/vim/vim/blob/master/runtime/doc/starting.txt): normal vimrc/plugin loading and the `-S` startup hook.
- [Vim9 LSP public documentation](https://github.com/yegappan/lsp/blob/main/doc/lsp.txt): supported semantic commands, diagnostics and user events.
