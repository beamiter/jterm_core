# jterm_engine

This independent crate in `jterm_core/crates/jterm_engine` owns the VT state
shared by five terminals. Anvil and Forge use Hosted through the GTK view.
Aether uses Hosted in its session layer. Ember and Frost use native profiles
with the same parser, grid, stable row identities and scrollback codec.
The [profile matrix](../../docs/terminal-plan/profiles.md) describes host policies.

Frost retains its identity revision and resize policy in a grid wrapper.
Ember re-exports the shared cell types and uses the engine's keyboard,
mouse and mode state. It owns shortcut routing, IME pairing and text spoof
filtering. For ordinary native feeds, the scanner can deliver a whole ASCII
run or a complete UTF-8 scalar directly to the existing graphics writer.
Each step reacquires the parser from the live owner. Frost samples idle
capture before and after painting. An interrupted scalar, pending control,
or nonstandard ASCII mapping still goes through the event dispatcher.
The optional native grapheme writers keep a scalar and its one
or two physical cells inline. After a continuation is committed, they
share the cluster text with the grid.

The parser emits ordinary two-byte ESC commands directly when both
bytes arrive together. The Hosted frame cache can try the last differing
column first on a single-row edit. A match at that column still requires
the ordinary comparison. See the [status and scrolling measurements](../../docs/benchmarks/status-redraw-20261217/README.md)
for the parser, capture and delta workloads.

Hosted frame capture checks the grid's public wrap flags even on cursor-only
updates. Only soft-wrapped rows need separate evidence of a synthetic gap or
a resized edge. The captured cells already distinguish written spaces. Run
`cargo run --release --locked --example frame_publication_baseline` to measure
feed, capture and delta construction separately at two grid sizes. Add
`-- --scroll-log` to measure full-screen and partial scrolling with new
text on each line, both plain and with colored underlines. For small
scroll regions, capture uses each row's source and last mutation to
update only moved, inserted or edited rows.

The standalone `terminal::Terminal` owns one parser, primary and alternate
screens, modes, bounded physical history, normalized input encoding, and
immutable frame publication. Aether's PTY forwards bytes and lifecycle events
to it. The default profile retains scalar-width cells and bounded OSC and DCS
handling. Hosts can call `enable_grapheme_clusters()` to start with combining
marks and extended graphemes, or `enable_grapheme_cluster_negotiation()` to
allow DEC private mode 2027 with a scalar-width default. Emoji presentation
and regional-indicator continuations can widen a provisional narrow glyph.
Text presentation selectors can shrink a reversible wide glyph. A committed
scroll retains the wide span. Frames and history expose full text at the head
column.
Ember and Frost continue to use their compatibility dispatch and host policies.

Renderers can iterate `CellFrame::row_graphemes(row)` or
`HistoryPage::row_graphemes(row)` without allocating a row string. Shape each
span's `text()` with the host's fallback fonts at `column`, advancing by
`cells.len()`. The span includes the continuation of a wide head. This keeps
emoji intact through font fallback and respects clipped cells and late width
changes. Native rich rows expose the same spans via `NativeRichRow::graphemes()`.

The [Emoji 18.0 regression test](tests/unicode_emoji.rs) feeds all 5,244
entries from Unicode's test data in one packet per entry and byte by byte.
In grapheme mode the 3,972 RGI entries occupy two columns on an unclipped
row. Recognized ZWJ sequences such as ❤‍🔥 also widen when the initial emoji
selector is missing. Bare text symbols keep their scalar widths and a keycap
without VS16 stays narrow. The host supplies the font and color emoji renderer.

Call `Terminal::enable_sixel((cell_width_px, cell_height_px))` to admit DEC
SIXEL images and advertise feature 4 in Hosted DA1 replies. XTSMGRAPHICS
reads report the color-register count and pixel geometry within the viewport
and allocation limits. This opt-in works independently of Kitty. Both protocols
place images at the cursor, expose pixels via `CellFrame::inline_images` and
share a 4 MiB retained raster budget.
[`sixel::Sixel`](src/sixel.rs) also validates complete DCS payloads for other
hosts. It supports RGB and HLS colors, repeats, overlapping planes, transparent
backgrounds and partial final bands. Each image uses square pixels and a
private 256-register palette. The decoder limits payloads to 4 MiB, each axis
to 4,096 pixels, RGBA output to 4 MiB and total pixel writes to 4,194,304.

For single-file OSC 1337 images, call `enable_inline_media` with a bounded
decoder. The optional [media crate](../jterm_media/README.md) includes a
ready-to-use decoder and software playback example. An immutable
`InlineRaster` exposes a poster with `rgba()` and a timed frame with
`sample(elapsed)`. A host can also borrow every composited frame with
`frames()`, the loop count with `plays()` and optional interleaved stereo
48 kHz signed 16-bit PCM with `audio()`. The combined pixel and audio
charge follows shared handles through history. A native frontend can reuse
`InlineMediaStore` for the same limits and placement rules. The engine
never starts a player or owns a clock.

Single-packet Kitty uploads decode directly from the caller's encoded bytes.
They share the same per-image and pending-transfer limits as chunked uploads.
To measure this path and the Base64 decoder shared with OSC 1337 and clipboard
handling, run `cargo run --release --locked --example base64_baseline` from
this crate on Linux. Each CSV sample reports wall and thread CPU time for
the stated iteration count. Encoded bytes exclude headers and line breaks.

Dependencies are `std`, `miniz_oxide` (Kitty zlib payloads), `simdutf8`,
`smallvec`, `unicode-normalization`, `unicode-segmentation`, and `unicode-width`.
The engine is independent of GUI, PTY, Agent, companion, jterm_core, global
application identity, filesystem and network services. The engine interns
hyperlink targets under a caller-supplied validation policy. The host owns
opening links and allocating row IDs. Zero means an untracked row. Fixed-length
mutable slices support existing region moves while retaining storage invariants.

When building search text, validated compact rows can lend their text
directly. Sparse run-length encoded rows expand into text and column
offsets without allocating a complete grid row. Search retains spaces
with non-default backgrounds and skips wide continuation cells. See the
[search measurements](../../docs/benchmarks/mapped-and-search-20261217/README.md#scrollback-search)
for the workloads and API boundaries.

Literal history searches can skip previously visited 64-row windows.
Fully indexed windows hash every overlapping three-byte sequence, so the
filter also works for a single Han character or a three-letter word.
Sampled windows start with disjoint four-byte sequences. For either index,
a temporary 1024-byte array on the stack records occupied hash slots. The
engine packs those flags into 16 words once per window, avoiding repeated
updates to individual bits. A full scan that misses a one-, two- or
three-byte query records the exact set of bytes in the window. For example,
a window containing only `cafè` can exclude `é` because 0xA9 is absent,
even though both characters start with 0xC3.
Each cursor builds a 32-byte bitset for its entire query once. Comparing
at most four 64-bit words per cached byte set catches missing bytes even
after a long shared prefix such as `response=200 trace=`.
When all bytes are present, their order still needs to be checked.
Repeated rows can share the work of indexing their common suffixes.
If shifting the text by the first row's byte length leaves every
overlapping byte unchanged, indexing the first row and two more bytes
covers every three-byte sequence, including those across row boundaries.
In sampled windows of at least 4096 bytes where each row contributes
the same known byte count (1–255), the first long miss collects the byte
set. The engine records the common width once and stores the set in the
space freed in the row-width table. This preserves all sample bits for
later long searches and can avoid decoding those rows for a short miss.
The first long search does extra work. Other sampled windows defer byte
collection until a short query misses.
On x86-64 with AVX2 the collector checks 32 bytes at a time in large
windows. Shorter windows and other CPUs use the scalar collector.
Later searches can reuse the same byte set even after a switch to longer
queries or a change from samples to trigrams. Where the width table has
no spare room, four words of the sample or trigram filter fold into the
remaining words to keep the 512 entries within 104 KiB. The index stores
no queries or archive text.
A possible match or hash collision triggers an ordinary scan. Skipping a
window preserves byte charges and checks for matches across soft wraps.
To measure cold and repeat searches on mixed Unicode and
styled rows, run
`cargo run --release --locked --example history_operation_baseline -- --short-series`
on Linux. Each query reports the first match or end and both clocks.
Use `--log-series` to alternate short and long queries on 32,000 log
rows with distinct request IDs. The first two queries in each series
exercise opposite orders. The remaining 16 queries are identical.
Use `--log-prefix-series` for the same initial queries followed by six
misses with an absent byte after the shared prefix, one miss using only
common bytes and two hits.
The [paired measurements](../../docs/benchmarks/history-navigation-20261227/README.md)
separate the first query from later searches of the same archive.

Use [`--rolling-log-series`](../../docs/benchmarks/search-media-20261227/round-17.md#log-search-during-output)
to compare 32,000 timestamped rows with and without one new row between
queries. Appends can move a search boundary inside a cached window.
If a query ends with the first bytes of the next row, the engine
checks the actual wrap flag before decoding the window.
A hard line break rules out a match spanning those rows.
When a [cached window](../../docs/benchmarks/search-media-20261227/round-24.md#history-search)
cannot match, the engine copies at most the query length minus one
byte for the next older window, stopping at a UTF-8 boundary. The
work budget still includes the full skipped window.
On x86-64 with AVX2, large uniform windows can also store a
[field index](../../docs/benchmarks/search-media-20261227/round-18.md#log-fields)
in the unused part of the row width table. It checks three bytes on
either side of `=` and `:`. This adds work on the first search and
can reduce later scans for values such as `status=502`.
The [field scanner](../../docs/benchmarks/search-media-20261227/round-19.md#log-indexing)
also records the [first five digits](../../docs/benchmarks/search-media-20261227/round-25.md#history-search)
of long decimal values in sampled ASCII windows. They share a 128-bit
mask with uppercase letter pairs. A missing bit can rule out a match.
When all nine columns agree across 64 rows, the scanner hashes both
signatures just once. If only the three key bytes and separator are
constant, the scanner can [reuse their hash](../../docs/benchmarks/search-media-20261227/round-26.md#history-search)
and combine the values in that column. Keys that move between columns
still use the row-by-row check.
Use `--shifted-log-series` for the same queries with a colon that moves
between twelve columns on successive rows.

On x86-64 with AVX2, uniform ASCII windows with more than 64 distinct
bytes and a dense sample filter use [128 spare bits](../../docs/benchmarks/search-media-20261227/round-20.md#history-search)
to track runs of five lowercase or five uppercase letters. Four letters
of the same case followed by `:` or `=` also qualify. The
[combined scan](../../docs/benchmarks/search-media-20261227/round-21.md#history-search)
records fields in these windows only when the three bytes immediately
before the separator are letters of the same case. Other keys skip the
field check. Use `--stable-series` and `--append-series` to compare
unchanged history and history with new output.

In other uniform, sampled ASCII windows the field scanner can use the
same 128 bits for [uppercase pairs](../../docs/benchmarks/search-media-20261227/round-22.md#history-search).
For example, a log containing `INFO` has both letters of `IO` but may
never contain them side by side. Changing columns that could contain
such a pair, or a possible uppercase letter at the end of a row,
disable this check for the window. A possible match still needs the
ordinary search, including any overlap across window boundaries.

On x86-64 with AVX2, the [reverse search](../../docs/benchmarks/search-media-20261227/round-23.md#history-search)
checks the first, middle and last query bytes at 32 possible starts per
block. Each candidate still needs an exact byte comparison. After eight
false candidates the standard library searches the remaining prefix,
including any overlap with the last candidate.

For a bounded search, `BudgetedHistorySearch::check_source` checks that all
the original rows still belong to the same terminal archive. A replacement
terminal invalidates the search even with identical row coordinates and
revision. Moving the original terminal preserves its identity. A view can use
this before showing a previously visited result without rescanning or
renewing the allowance. At a tight byte limit a single-row window keeps
the complete row and as much following context as fits on a UTF-8 boundary.
If a match across a soft wrap would need more context than fits, the search
reports the snapshot limit. Hard line breaks remain part of the window.

During full-screen upward scrolling the Hosted frame cache tracks a
distance until a mixed or partial shift needs an explicit source map.
Recycling a row can preserve certified default padding. The native
archive codecs also skip verified blocks of untouched trailing cells.
See the [scroll measurements](../../docs/benchmarks/scroll-feed-20261217/README.md)
for the three-build comparison and non-scrolling controls.

The visible grid stores one fixed-size ring of contiguous rows. Full-height
scrolls rotate row order and fill the newly exposed rows. Cell backing uses
one slot per visible cell and reuses the same allocation across scrolls at a
fixed size. Row metadata still follows each logical row. Hosts must clamp
dimensions before grid construction and preserve wide-cell and row-identity
invariants during structural changes. Bounded search uses the checked
scrollback decoder.

Hosted can paint up to sixteen spans on a complete palette line and scroll
up to 32 such lines together, leaving the first line on screen. Complete
printable ASCII lines and empty CRLFs can stay inside a batch. They inherit
the previous pen. A checked source offset and three bytes per span keep
each line plan within 64 bytes. Fixed-width
Han, box-drawing characters and selected two-byte letters use the same line
planner. A feed starting at the bottom margin can reuse the first painted
row of a run of UTF-8 or styled lines. Reuse checks every changed byte.
Only single-column ASCII graphics and complete fixed-width Han pairs with
verified source cells can change. Active command capture continues to see
the original events.

Hosted scrollback can store a printable ASCII row as a text slice and up to
eight rendition spans when that representation is smaller than the cell-run
format. Span decoding checks each boundary before exposing cells to search,
copy, and viewport reflow. Row annotations and drawn-space occupancy remain
separate from the text and span payload.

Wide Hosted rows can use UTF-8 and one palette index per physical column
when a small rendition palette saves space. Styled rows with a few wide
glyphs can pack those indices while retaining independent attributes for
the lead and continuation. The named ASCII format records whether its
spaces were explicitly printed. Short rows of single-column text with
a named foreground, default background and a supported rendition can use
two bytes per span. The reader validates the entire payload and can borrow
its text directly for copy and search. Mixed space provenance, tabs and
additional styles retain their general encodings. See the
[application, history and GTK latency benchmarks](../../docs/benchmarks/hosted-paint-20261212/README.md).

Annotation erasure checks for occupied columns before taking a writable copy
of a row shared with a frame or a provisional grapheme print. Up to four
entries can be checked together using one bit per annotation.

`TerminalGrid::iter()` returns `GridRows<'_>`, an exact-size, double-ended
iterator over borrowed row slices in visible order. Explicit read iterator
types can use `GridRows<'_>` or the iterator traits. The flat `cells_mut()`
and `iter_mut()` views restore contiguous visible order in the same
allocation when the ring is wrapped.

## Incremental control handling

A bounded parser adopted by `VtState` rejects a CSI that exceeds the
profile's raw parameter or intermediate byte limit. It never dispatches
a truncated command. The [scanner contract](../../docs/PARSER_CONFORMANCE.md)
covers standalone compatibility behavior and live terminal recovery.

Hosted can apply complete cursor motions, line erases and single-field
rendition changes in one pass. A second complete edit closes a fitting
ASCII run. After CRLF, consecutive printable ASCII rows of at least
32 columns with complete CRLF endings can share one dispatch up to the
bottom margin. The grid still updates each row and keeps its damage and
drawn-space metadata.

Hosted batches Han, hiragana, katakana, precomposed Hangul syllables and
common fullwidth punctuation in the same two-column run. The writer checks
the initial grapheme boundary and leaves the last cell open for a combining
mark or Hangul jamo in the next read. Command observers keep the UTF-8 byte
offset of each scalar. Run `cargo run --release --locked --example
unicode_operation_baseline -- --cjk` to measure cold and warm feeds,
frame capture and exact copy on four Chinese, Japanese and Korean samples.
Incomplete input and active line capture retain the ordinary event path
where required. See the
[Hosted and native measurements](../../docs/benchmarks/native-and-hosted-redraw-20261217/README.md)
and the [ordinary native feed and erase results](../../docs/benchmarks/native-print-and-erase-20261217/README.md).

Hosted can also write a run of two or more wide CJK characters and the
following printable ASCII text together when they fit before the right
margin. It can group up to 16 [CJK words with ASCII](../../docs/benchmarks/search-media-20261227/round-20.md#cjk-words-with-ascii)
in one write, as in `构建 ok 所用时间 33ms`. It also groups single wide
characters with ASCII suffixes, as in `年 2026 月 12 日 31`. A possible
final keycap base stays available for the next read.
Run `unicode_operation_baseline`
with [`--wide-ascii`](../../docs/benchmarks/search-media-20261227/round-19.md#wide-characters)
to check labels, keycaps and text separated by style changes.

Hosted handles a [two-field SGR](../../docs/benchmarks/search-media-20261227/round-23.md#styled-labels)
such as `ESC[1;31m` directly when bold, dim or italic precedes one
of the 16 named foreground colors. Hosted also applies complete
indexed colors directly. For example, `ESC[38;5;143m` sets foreground
index 143. Selectors 48 and 58 change the background and underline
colors respectively. Use
[`--sgr`](../../docs/benchmarks/search-media-20261227/round-24.md#short-sgr-and-styled-text)
with `unicode_operation_baseline` to compare named, indexed and RGB
colors on short labels.

The Hosted parser uses the first eight bytes of an available CSI body
to recognize [two-digit SGR fields](../../docs/benchmarks/search-media-20261227/round-26.md#short-sgr-and-styled-text)
such as `32m`. When two digits precede the final `m`, the parser
can reuse the field width from that scan. A named foreground alone
uses the same color update as one preceded by bold, dim or italic.

In grapheme mode, Hosted can write a [printable ASCII label](../../docs/benchmarks/search-media-20261227/round-25.md#short-sgr-and-styled-text)
and its complete reset together after a short SGR, including RGB
and indexed colors. The label needs at least two bytes and must
fit on the current row. Similar-row templates keep separate text
spans for these colors so they can track the columns that change.

After a short SGR, Hosted can write a label such as `状态 200` or
`安装完成` together with its reset. The label can start with up to 16
fixed-width CJK characters. An eligible emoticon can take the first
position. A label without a printable ASCII suffix needs at least
two wide characters. The text must fit within 128 bytes and end before
the right margin. A split reset or an active command observer keeps
the ordinary dispatch path. Use
[`--styled-wide`](../../docs/benchmarks/search-media-20261227/round-22.md#styled-labels)
to compare labels with and without an ASCII suffix.

In grapheme mode, Hosted can write a sequence of accented ASCII letters
and the ordinary text between them in one row operation. For example,
`Cafe\u{301} de\u{301}ja\u{300}` retains the original combining marks at
their own base letters. Only marked letters need annotations. A run with
gaps must append after existing annotations and stops at its last marked
letter, leaving trailing ASCII available for further input. Run
`cargo run --release --locked --example unicode_operation_baseline -- --marks`
to compare [dense, spaced, sparse and precomposed text](../../docs/benchmarks/search-media-20261227/round-17.md#combining-marks)
with exact copy checks.

## Screen and history reads

An exact ASCII repaint with clean row geometry keeps the last cell damage
revision while updating the publication revision and archive metadata.
Visible text can borrow a verified ASCII prefix. It reads the remaining
content from the grid and fills known blank suffixes in bulk. Annotated
rows retain the complete grapheme text at each head.

Retained text export and history search copy unchanged spans between
grapheme replacements directly from plain and compact single-width rows.
The cell formatter handles replacements in omitted padding, synthetic
wrap boundaries and ambiguous trailing spaces. To compare export costs
on six text samples, run `cargo run --locked --release --example
history_operation_baseline -- --retained-text`. Each sample checks the
bytes against the original text and times 32 writes of 1,024 lines into
a reusable buffer.

Physical history pages made entirely of hard lines reuse the retained
export formatter. A page containing a soft wrap uses the selection path
so that internal padding and the last page boundary stay correct.
Each page row keeps its optional wide-wrap gap and synthetic blank suffix
in the archive's 16-bit column format. On x86-64 this saves 24 bytes per
row, including rows without either marker. Public offsets remain `usize`.
Projection decodes only the columns participating in reflow, including
drawn spaces and underline coverage. A projected page can share an archived
row's grapheme and image annotations when the row keeps its original
column positions, all entries fit and the retained byte charge matches.
Clipped or rebased annotations are rebuilt for the new coordinates.

On x86-64 with AVX2, plain ASCII spans of at least 16 stored bytes use the
live grid's eight-cell writer to fill the immutable viewport allocation.
Scalar decoding handles the remainder and other CPUs. The decoder keeps
printed spaces and explicit occupancy separate from right-side padding.

To measure page jumps on ASCII, mixed text, combining marks and emoji,
run `cargo run --release --locked --example history_operation_baseline -- --viewport-pages`
on Linux. The example cycles through four disjoint 40-row viewports at
the original width and after a resize. See the [read and X11 measurements](../../docs/benchmarks/visible-and-history-20261217/README.md).

For smaller scrolls, use
`cargo run --release --locked --example history_operation_baseline -- --viewport-scroll`.
The cache can reuse an unshared row list when moving up to eight rows.
On equal-height scrolls the layout also reuses its 128-bit reference
boundary mask for overlapping rows, even while a reader holds the old
page. The extra canvas row stays uncertain until it enters the grid.
The [scroll measurements](../../docs/benchmarks/history-navigation-20261227/README.md#small-viewport-scrolls)
include both retained and released previous pages at three heights.

For UTF-16 copy offsets on an already captured page, use
`cargo run --release --locked --example history_operation_baseline -- --copy-offsets`
on Linux. The example reports thread CPU time and a checksum of every
physical cell boundary. It includes isolated complex rows, mixed text,
dense wide characters, combining marks and plain text controls.

For selection text on the same pages, use
`cargo run --release --locked --example history_operation_baseline -- --selection-text`.
This measures whole-page selections and eight-cell selections at the start
and end of ASCII and combining-mark text. The timing excludes page setup
and checksum calculation.

## Validation

`python3 crates/jterm_engine/scripts/check_boundary.py` checks source-level dependency
direction and production imports without requiring Rust. It does not prove Rust
compilation or runtime behavior.

Run `cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml` from
the jterm_core repository,
then run Ember's existing terminal/fragmentation/projection tests and Frost's
parser tests. Tests cover compression fidelity, wide cells, hyperlink metadata,
row identity, bounded decode and differential control-string framing. Standalone
checks do not substitute for the frontend suites.

The crate has its own workspace, lockfile and Rust 1.86 minimum. It does not
join the core dependency graph. Git consumers select `jterm_engine` from the
same exact jterm_core repository revision as their `jterm_core` dependency;
no separate engine repository or sibling checkout is required. Local family
experiments use `scripts/family-cargo.py` with command-scoped overrides.

Run the boundary checker with `--engine-only` in an isolated core checkout.
The full checker reads the sibling frontend sources. To audit isolated
Ember and Frost adapters against this core, pass their checkout roots:

```sh
python3 crates/jterm_engine/scripts/check_boundary.py \
    --ember-checkout /path/to/ember-candidate \
    --frost-checkout /path/to/frost-candidate
```

The same checker accepts `--aether-checkout` for a private Aether source
tree. Run the corresponding frontend tests to validate the build and
terminal behavior under its effective Cargo graph.

Source originated in beamiter/ember (d6d8637) and the matching framing code in
beamiter/frost (4c1196f). Original MIT/Apache-2.0 license texts are retained.

### Earlier primitive-slice validation, 2026-11-08

- Rust 1.99.1 stable: `cargo test --locked` passed all 18 tests (nine unit,
  nine integration); no doctests are defined.
- Rust 1.86.0: `cargo +1.86.0 test --locked` passed the same 18 tests.
- Stable `cargo fmt --check` and `cargo clippy --all-targets --locked -- -D warnings`
  passed. The manifest declares Rust 1.86 as its minimum version.
- Python source-boundary checks passed all three tests.

These results validate the standalone engine slice only. Ember/Frost full builds,
frontend regression suites, native desktop behavior and release packaging have
not been established by these checks. The engine lockfile records smallvec
1.16.5; the existing frontend lockfiles may resolve a different compatible version.

### Live screen slice

Ember uses ScreenState as sole live grid/cursor/pen owner. Row writes, erasure,
wide-cell edits, cursor saves/movement, margins and tabs run here. Host consumes
ordered mutation effects and still owns history, scrolling, resizing, graphics
and provenance. Stable/MSRV standalone slice now has 32 tests, including
independent pre-extraction row goldens; source boundary checks total four.

### Live incremental parser slice

Ember now owns exactly one `jterm_engine::parser::Parser`. It owns UTF-8 carry,
ESC/CSI syntax, OSC/DCS/APC framing, cancellation and overflow state; the former
host scanner and carry fields are removed. The host pulls and dispatches one
event before requesting the next, so same-feed RIS, command markers, Kitty
cursor changes and protocol replies retain wire order. The parser has no host,
GUI, filesystem, clock, graphics decoder or jterm_core dependency.

ANSI/OSC semantics, character width, command provenance, clipboard authorization
and graphics decoding remain host responsibilities. This is a live scanner
extraction, not completion of the entire VT interpreter. Completed OSC/DCS
payloads retain the historical uncapped direct-input behavior; only unfinished
carry is capped. Oversized OSC/DCS drop behavior remains batch-dependent, while
oversized APC is discarded through its terminator. Do not describe the parser
as globally bounded or every overflow case as fragmentation-invariant.

Hosted sessions answer default or zero DA1 with `CSI ? 62 ; 22 c` (VT220
with color text), DA2 with `CSI > 1 ; 0 ; 0 c` (VT220, unspecified firmware
and cartridge), and DA3 with an anonymous unit ID. DECID (`ESC Z`) uses the
DA1 answer. Replies honor the negotiated seven/eight-bit control width.
Embedded and family PTY runtime profiles use `enable_hosted_device_answers()`
to enable interactive reports and XTVERSION with this identity. Standalone
runtime output uses the default device attributes and its existing version policy.
The historical `enable_device_answers()` compatibility API retains its VT100
DA1 answer. Ember and Frost retain their native device identities.
The identities follow the [xterm device attribute wire format](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html).

The diagnostic `snapshot()` allocates a compatibility view for tests; it is
not a shadow state owner or a production feed path.

Latest validation (2026-11-08): all 43 engine tests pass on stable 1.99.1 and
MSRV 1.86.0, formatting and warnings-denied Clippy pass, and all five Python
boundary checks pass. Ember's 463 terminal tests and 132 UI tests pass, as do
all-target checks and warnings-denied all-target Clippy. The terminal tests
include an independent pre-migration oracle with 916 input/partition cases,
each compared after its prefix and final feed. Capture provenance and the
compact expected fingerprints are in Ember's `tests/fixtures/parser/`.
These checks do not establish native desktop visual behavior or release packaging.

### Structural region slice

Engine executes one-row scroll and batched line edits while host applies history,
graphics, provenance and revision effects in original order. IL/DL retain their
legacy wrap-flag distinction. All 106 original production cases match exact
values; 52 engine tests pass stable/MSRV and six boundary checks pass. Ember
terminal:: has 464 passes plus one ignored fixture printer, and ui:: has 132
passes. Structural policy and resize are not yet engine-owned.

### Local semantic dispatcher slice

Ember now runs `semantics::dispatch_local` against its existing live ScreenState
and ProtocolState before host fallback. The engine implements local cursor/tab/
charset operations, saved cursor, rendition/extended colors, selective line erase,
character insert/delete/erase, keyboard protocol setters and cursor/status replies.
Typed ordered effects carry row mutations, provenance cursor movement, reply bytes,
bell and explicit background sidecar changes back to the host. Unhandled commands
return before any state mutation or effect; mode lists containing host hooks are
not split or reordered.

Host policy still owns structural orchestration, printable width/composition,
OSC/graphics/clipboard/command lifecycle, identity/theme replies, hard reset and mode
hooks. Existing permissive syntax handling, protected SGR resets, background
sidecar behavior and pending-wrap query/erase behavior are intentionally retained.
Frost does not consume this Ember-compatible semantic dispatcher yet.

The semantic fixture was captured on the original production host dispatcher
before integration: 3,160 cases/cuts with prefix and final snapshots. It is
separate from the unchanged 916-case parser oracle and 106-case structural oracle.
Seven standalone semantic tests include 4,000 deterministic adversarial SGR
comparisons against a frozen copy of the original implementation. Capture uses
exclusive file creation and cannot overwrite the committed expected data.

### Frost legacy parser and physical resize

Frost uses the versioned FrostLegacyV1 profile, preserving its original UTF-8,
CSI raw-parameter, ESC, feed-boundary overflow and APC recovery behavior. Ember
remains the default profile. Explicit feed boundaries and parser-generated safe
capture metadata retain Frost background-token timing without exposing private
control-string payloads. The two profiles deliberately retain documented legacy
differences; they are not claims of identical frontend semantics.

ScreenState now performs physical geometry changes and final-slot ID allocation.
Host still chooses archived rows and owns history/selection/provenance/graphics
notifications. Live resize is cropping, not historical viewport reflow.

Current aggregate: 72 engine tests pass stable/MSRV1.86 with Clippy; nine source
boundary checks pass. Independent Frost oracle covers 2,139 partition records,
6,958 observations and 91 lanes. Resize adds 305 production snapshots and a
10,125-case old-algorithm comparison. Native GUI/IME/release packaging remain
unvalidated.

Frost profile capture also preserves direct versus carried-string takeover-hook
positions. A verbatim original-scanner trace and an injected extra-hook mutant
verify this distinction; original expected fixtures remain unchanged.

### Immutable raw paint frames and publication state

`frame` provides validated immutable raw-cell snapshots with shared rows, complete-row exact-base deltas, and an epoch-bound atomic receiver. It preserves cell/style/hyperlink identifiers and pending-wrap as data; it does not normalize glyphs, resolve URLs/colors, own graphics, or implement history projection. Physical cursor coordinates remain in bounds. Full frames handle layout/screen changes; checked epochs/revisions prevent delayed data from silently replacing newer paint.

A single row patch is checked directly, including its underline and
grapheme metadata. A complete replacement in row order can use the
patch list itself as the index after checking every position and row
width. Both cases avoid allocating a scratch index even on public
frames taller than 128 rows. Other multi-row edits use a separate
index for lookup and duplicate detection.

After validation, `Receiver::delta` reuses uniquely owned row, underline color
and grapheme annotation tables. A retained frame keeps its original tables.
When only decorations change, both `CellFrame::apply` and `Receiver::delta`
can keep even a shared cell row table. Every edited row must carry the
same cell allocation and wrap bit as before. Raw edits still clear any
omitted decorations.

With exclusive access to a multi-row table, the receiver can install a
single captured row directly if the new frame has no hyperlink targets.
It still validates the cursor and decorations first, drops any old link
targets and applies the captured frame properties. An edit in a one-row
viewport remains a full replacement eligible for sharing. Raw edits
from `Delta::new` still inherit the base frame's link resources and
invalidate copy boundaries on replaced rows.

A delta from `CellFrame::delta_to` that changes all rows of a frame up to
128 rows high can share the destination row table while it is still live.
For example, `Subscriber` retains the destination until acknowledgment.
Each public patch must still match the destination cell allocation and
wrap bit at its validated index. For an ordered replacement of a shared
table, the receiver checks indices, widths, cell allocations and wrap bits
in one pass. The cursor and decorations still need to pass validation
before it can install the table. A weak reference keeps no cells alive
on its own, although it can retain the row table's backing allocation
until the delta is dropped. Expired hints and edited patches fall back
to the normal application path.

For an ordered full capture without link targets, `CellFrame::apply`
can build a new snapshot directly from that live destination. This
requires a different cell allocation or wrap bit on the first row and
a complete replacement or clear of each decoration table. It still
checks the stamp, limits, every public edit, cursor and decorations.
Nonempty sparse decorations take the general path so unchanged
tables can stay shared with the base.

When a viewport scan finds a change on every row, the delta can also
share complete underline and grapheme tables. Metadata is checked against
the actual row edits even if the caller reorders them. Removing an edit
that supplies metadata is invalid. Omitting an undecorated replacement
leaves the original row and its decorations intact.

For a complete annotation table, both application paths check whether
each annotated row moved up one line. A row can reuse its previous
validation only when the annotation and the cell slice are the same
two immutable allocations as before. Otherwise the engine checks every
grapheme and image against the incoming cells. A missing patch still
rejects the update.

A receiver can keep its private cell row table through consecutive
one-line scrolls. It checks that a complete redraw is in order, then
compares each shifted row's cell allocation and wrap bit with the
corresponding edit. The last two output rows come directly from the
edits because one packet can finish a line and start another. A
mismatch or a retained snapshot prevents in-place rotation.

During a verified scroll or a full redraw that follows a single-row
edit, the receiver can also reuse private underline and grapheme
tables. It checks each table's shifted references independently before
moving its entries and copying the two trailing entries. On a mismatch
it copies the whole incoming table into the private storage. This
avoids detaching shared tables on the next edit. Consecutive unrelated
full redraws return to sharing the producer's tables.

Run `JTERM_COUNT_ALLOCS=1 cargo run --release --locked --example delta_apply_baseline -- --alternating`
to measure this sequence. Each repetition covers one full redraw and
one single-row edit, so `changed_rows` counts the viewport height plus
one. The first single-row edit warms up the receiver before timing.

The `actual_frame_replay` example accepts `--receiver` before `verify`
or `time` to replay captured output through the live receiver. The
default still applies each delta to an immutable snapshot. Both modes
retain the initial frame and check reconstruction after every packet.
See the [recorded inputs](../../docs/benchmarks/recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
and [receiver measurements](../../docs/benchmarks/search-media-20261227/round-14.md#recorded-terminal-output).

Run `JTERM_COUNT_ALLOCS=1 cargo run --release --locked --example delta_apply_baseline -- --receiver`
from this crate to compare allocation counts with and without a retained
snapshot. The measured loop starts after one warmup delta and excludes frame
capture and delta construction. Omit `-- --receiver` to compare applying
a single delta to the same immutable base, including whole-screen
decoration changes, redraws and one-line scrolls. Use `-- --round-trip`
to include constructing and dropping the delta in that comparison.

`publication` provides a pure per-subscriber acknowledged baseline, one in-flight frame and one coalesced latest frame, with exact acknowledgment/rejection and checked revision allocation. It contains no clock, executor or IPC. Hosts still must bound dimensions, byte allocation and subscriber count; cardinality alone is not a global memory budget. Rejecting a flight requires a newer desired publication before a full resync, never a blind resend of an old revision.

Frost's raw visible cache now stores the engine frame itself, and its existing widget consumes borrowed row slices. Scrolled/transformed views remain application materializations; their provenance and policy do not move into the engine. This is a native rendering boundary, not a Tauri GUI implementation or a complete shared terminal/application core.

### Alternate transitions and frame boundary

Engine owns actual alternate swaps and saved drawing-state operations; host
watch/graphics/selection effects remain outside. New immutable CellFrame, exact
row-delta receiver and pure subscriber publication state are renderer-neutral.
Frost's real raw render path now consumes these shared rows without a second
raw cache; projected history remains application-owned. Publisher state bounds
snapshots, but adapters must also enforce byte/subscriber limits.

Latest aggregate: 90 stable/MSRV tests, Clippy/fmt and 11 source boundaries pass.
This remains a partial architecture upgrade, not a Tauri GUI or complete shared
spawn/session runtime. See family validation documentation for native suite
results and independently reproduced environmental Git-trust failures.

### Ember soft reset and status strings

The live Ember dispatcher also owns DECSTR (`CSI ! p`, no private prefix) and
DECRQSS (`DCS $q`). DECSTR returns an ordered background effect and preserves
grids, cursor, alternate screen, unrelated modes, Kitty state and host sync
lifecycle. DECRQSS returns exact legacy reply bytes, including unknown selectors.
This semantic policy is Ember-specific: parser profiles do not select it, and
Frost must not call it as a substitute for its distinct soft reset policy.
RIS, mode hooks, device identity, OSC, graphics and clipboard remain host-owned.

### Ember per-parameter modes

`mode_mutation::apply_ember_mode` owns Ember's pure ANSI IRM and DEC origin,
wrap, cursor, keypad and recognized input/mouse mode mutations. It deliberately
preserves pending wrap on origin changes and distinguishes ANSI 4 from private
4. Unknown modes remain absent. The explicit namespace is supplied by Ember's
unchanged outer CSI dispatcher; this function never parses or reorders a list.

Focus (1004), alternate/save-restore (47/1047/1048/1049), synchronized output
(2026), and paste grants (5522) return unhandled with no changes in either
direction. The frontend performs these hooks in parameter order, retaining its
observer cadence and malformed-prefix/intermediate admission behavior. The
policy is Ember-specific; other terminals are not repinned by this extraction.

### Physical active-grid fills

`ScreenState::erase_screen` owns the ED2 physical fill: every active cell becomes
an unprotected, unlinked BCE blank with default foreground/style. It clears the
pending-wrap latch without moving the cursor or changing margins. DECALN's
`screen_alignment_test` fills default-style `E` cells (not BCE), resets margins,
homes the cursor and clears pending wrap while retaining origin mode. Neither
operation changes row identities/wrap metadata, drawing/saved state, the last
printed character, or the inactive grid. These are in-place edits, not output
ownership events or row replacements.

Ember invalidates provenance before calling either method and retains all
history, dirty/revision, cursor-reposition and graphics hooks in their original
order. ED2 also retains its host pre-invalidation latch clear for hook prestate;
the engine independently clears the latch for standalone callers. ED0/1/3,
selective erase, parser admission and alternate transitions are unchanged.
Other frontends are not repinned or switched to these methods by this change.

### Vertical-motion slice

`ScreenState::vertical_motion` owns physical LF/VT/FF/IND, RI and admitted
pending-autowrap movement, including real one-row region shifts. It returns
original departure coordinates and a `RegionMutation`; it is not a delayed
protocol queue. LF scrolls only at the exact bottom margin, RI clears pending
wrap even for invalid margins, and wrap marks the departed row and zeros the
column before scrolling. NEL uses `begin_next_line`, the host's immediate
reposition notification, and then LF.

Ember still admits output and chooses archive eligibility. It consumes identity,
Kitty, dirty and captured-history effects synchronously, then computes LF's next
boundary using the updated history counter or rebases an initial wrap. History,
provenance, revisions, viewport policy and allocator ownership remain host-owned.
The independent physical reference test covers valid and invalid margins,
original captured identities, allocator counts, full screen state and NEL's
pre-hook boundary. Ember additionally replays the immutable original-production
vertical corpus. This is a narrow milestone-2 extraction, not a completed engine
or a change to Frost's vertical semantics.

## Ember dynamic-color ownership slice

The `colors` module provides the live `ColorState` owner for Ember's OSC
4/104/10/11/12/110/111/112 state and replies. `TerminalDefaultColors` contains
host-supplied theme RGB defaults; foreground/background/cursor overrides and
all 256 palette overrides live in this owner, not in a host mirror. Renderers
borrow overrides and keep GUI conversion, opacity, bold/dim policy and theme
presentation in the host.

Color replies use the existing ordered `Effect::Reply`; the adapter delivers
them immediately at the original dispatch position and supplies each OSC's
BEL/ST terminator. Only a host theme update with mode 2031 subscribed and a
changed effective-background classification produces a color-scheme notice.
OSC 11/111 themselves do not broadcast it. The protocol owner retains mode
2031; the color owner does not duplicate that bit. RIS may clear overrides
while retaining theme defaults without notifications; DECSTR does not reset
this owner.

This is an Ember-compatible lane, not a migration of all four applications.
Clipboard authorization, graphics, command lifecycle, non-color OSC handling,
parser admission, rendering and host effects remain outside this module.

## Profiled title ownership: Ember and Frost

`titles::TitleState` remains the source-compatible Ember owner, now a concrete
alias of `ProfiledTitleState<200>`. `FrostTitleState` selects the 256-Unicode-scalar
profile. Each frontend stores one owner for window title, icon title and stack;
there is no host mirror. Existing Ember default construction, struct literals,
public fields, methods and `TitleState` Debug representation remain compatible.

Both profiles accept **already host-admitted** text through OSC 0/1/2 setters
and share the same 16-entry stack: overflow evicts the oldest entry; target 1
selects icon, 2 window, all others both; restore consumes the top entry even if
no selected field was saved. Restoration does not re-sanitize or re-truncate.
Only the 200-scalar Ember profile exposes `apply_window_op` and `reportable_title`:
its XTWINOPS 20/21 use ordered `Effect::Reply`, fixed ST and the original
control/bidi filter. Frost cannot accidentally invoke that outbound policy.

Hosts retain admission, outbound filtering/formatting, reset decisions, parser
framing, geometry and presentation. In particular Frost retains its rejection of
U+FFFD after sanitizing/truncating to 256 scalars, its own outbound sanitizer and
fixed-ST replies, and its existing RIS retention of titles and stack. Ember's
incoming trusted-chrome sanitizer and reset behavior remain unchanged. Raw public
fields are not permission to bypass either host's security policy.

The profile candidate passes 126 runtime tests plus one compile-fail doc test on
Rust 1.86 and 1.89. Unchanged Ember title golden and the 493-test terminal suite
also pass against the candidate. Frost's independently sealed original-production
baseline and candidate replay remain separate release gates. This shared title
lane does not migrate Forge or Anvil, or complete the four-terminal engine.

## Ember printable-ASCII step candidate

`ScreenState::step_ascii_write` wraps the existing pending-wrap admission and
single-row ASCII overwrite primitive. `AsciiWriteStep::NeedsWrap` consumes no
input and requires the host to complete wrap, history/identity effects and
active-output rebase before retrying. `Written` returns the original one-row
batch; apply its mutation immediately before advancing input or calling again.
`Stopped` retains the original no-progress case. Empty input does not clear the
wrap latch; nonempty input clears it even with autowrap disabled.

The host reads autowrap once per run. Eligibility is parser-produced printable
bytes 0x20..=0x7e, ASCII active charset and non-insert mode, not arbitrary
`is_ascii()` input. No Unicode width, charset translation, insert, REP dispatch,
geometry, takeover cadence or history policy moves into this API. In particular,
DECAWM-off writes at the last column remain individual one-byte row mutations.
This is an Ember lane candidate; independent frozen production replay and
consumer verification remain required before claiming integration parity.

## Opt-in strict parser resource policy

`Parser::with_bounded_profile(limits, profile)` is the security-oriented entry
point. Unlike the legacy constructors, its string payload limit applies equally
to complete and split OSC, DCS, APC, SOS and PM. Oversized strings are discarded
through their terminator or explicit CAN/SUB cancellation, not released back into
printable text or executable escape sequences. A fixed `Boundary` event and
saturating rejection counter report rejection without reflecting payload bytes.
ESC intermediates are independently bounded to at most eight bytes.

This is an explicit opt-in semantic change. `Parser::new` and `with_profile` keep
historical Ember/Frost framing behavior for existing frozen compatibility callers;
merely upgrading the dependency does **not** enable hardening in those callers.
Hosts must choose the bounded constructor and validate their adapters before
claiming protection. Oversize Kitty APC no longer generates a payload-derived
legacy recovery response in bounded mode.

The parser exposes one event at a time and owns no event queue. Hosts must still
bound PTY/read chunk size, dispatched events per scheduling turn, reply queues and
any retained event copies. An ASCII event can borrow the supplied input slice;
`next` is not a CPU scheduling budget. For example, a host can use 64 KiB reads and
stop after a fixed number of events, retaining the unconsumed slice for the next
turn rather than dropping bytes. `consumed == 0` pending events still count toward
that scheduling quota. Diagnostic snapshots allocate copies and are not a runtime
history store. This parser policy does not bound images, titles, scrollback or
other application-owned resources.

When enabled, OSC 52, OSC 1337 File and SIXEL use their protocol limits only
if the identifying header fits in `pending_bytes`. This also applies when a
header spans reads or the protocol limit is smaller than the ordinary limit.
A split ST keeps its leading ESC outside the payload buffer. Snapshots and
`retained_bytes()` still account for that byte. A complete oversized packet
can be rejected directly from the input without copying its payload.

The configured cap bounds retained content. Heap usage also depends on buffer
capacity. To measure allocations for 1 MiB DCS payloads at and just past the
limit, run the following from the engine crate directory.

```sh
cargo run --release --locked --example parser_allocation_baseline -- --large-strings --smoke
```

CSI keeps its existing fixed parameter/intermediate bounds and
legacy truncation semantics; this change is not a claim that every VT command or
host side effect is validated. Bounded discard retains the existing
`PendingKind::String(kind)` or `Escape` category without adding public enum variants; `rejected_count()` identifies resource
rejection. Legacy `DiscardApc` remains specific to the historical APC path.

Bounded-mode termination/cancellation emits a boundary before following public
text so rejected private payload never becomes a Frost capture token. This is
part of the new contract; legacy capture oracle behavior is unchanged.

For bounded APC cancellation (CAN/SUB or a fresh ESC restart) and overflow,
`Step::abandoned_apc` is true on the abandoning boundary only. Hosts **must**
consume this payload-free signal to silently clear unfinished graphics assembly
and pending transfer identity/placements, while preserving completed images.
No error response should be reconstructed from rejected bytes. Ordinary
boundaries, valid APC completion and the remaining discarded tail leave this
flag false. A resource rejection counter alone is insufficient: cancellation
does not increment it. Legacy parser behavior and `RejectApc` remain unchanged.

## Unicode profiles and history

Hosted sessions default to grapheme cells. Anvil, Forge and the Aether local
bridge use this runtime. To request scalar widths and VTE-style clear-screen
history, launch a **new host process** with `JTERM_UNICODE_PROFILE=vte`. Other
values retain the default. An embedding can select the same policy with
`Terminal::enable_vte_compatibility()` before feeding output. DEC private mode
2027 can change widths within the session. RIS restores the selected width
policy. Neither control changes the ED2 policy.

**Clearing the screen may retain sensitive text.** In this optional profile,
primary-screen ED2 archives the prior screen. ED3 removes existing scrollback.
Send ED2 then ED3 to discard both in this terminal. Sending ED3 first leaves
the old screen available to ED2. The alternate screen never contributes ED2
history. Existing copies in immutable pages, recordings or application logs
have their own lifetimes. The public history row limit counts saved rows,
while VTE includes visible rows in its capacity.

In the default Linux builds of Ember and Frost, the same environment variable
requests **scalar widths only** via `NativeGraphemeInput::vte_widths()`.
Combining marks and joiners stay with their original head. Each spacing
scalar starts a new head, so a joined emoji can occupy more than two cells.
This choice does not install the hosted history or DEC 2027 policies.
Explicit `EMBER_EXPERIMENTAL_NATIVE_GRAPHEMES` or
`FROST_NATIVE_GRAPHEME_PROFILE` values take precedence. The native switch
requires a build with the new engine. Older pinned builds log a warning
and keep the default layout.

All rich grapheme paths keep
the 64-byte cluster and 3 KiB row annotation limits. When a joined
pictograph no longer fits, it can start a new cell. In that case a
single long grapheme can occupy multiple cells. A zero-width extension that
cannot fit remains unsupported. Ordinary emoji sequences still join.
