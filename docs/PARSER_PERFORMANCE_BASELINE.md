# Same-machine parser framing baseline

The [Hosted application replay](benchmarks/hosted-streaming-20261212/README.md)
measures the production feed path, including grid mutation, grapheme
processing and history. It includes results with primary reflow and
command observation enabled.

The [wide viewport measurements](benchmarks/hosted-wide-20261214/README.md)
compare the same streams at 120 × 40 and 182 × 50, with separate controls
for observation, command tracking, history disabled and captured programs.

The [cursor and control measurements](benchmarks/hosted-cursor-20261217/README.md)
include tracked Hosted edits, matching external projections, and separate
bounded scanner measurements for both parser profiles.

The [follow-up measurements](benchmarks/native-and-hosted-redraw-20261217/README.md)
compare against that cursor checkpoint. They add changing status and
progress displays, mixed Han redraws and both native grapheme writers.

The [native print and erase measurements](benchmarks/native-print-and-erase-20261217/README.md)
compare the ordinary native feed, the optional grapheme feed and Hosted
edits against the preceding redraw checkpoint with the same adapters.

The [short CSI comparison](benchmarks/styled-prompts-20261217/README.md#shared-parser-measurements)
exercises recycled parser buffers under both native profiles. It includes
short numeric commands, a mixed RGB and colon control, and empty fields.

The [CSI parameter boundary comparison](benchmarks/unicode-edits-20261217/README.md#shared-parser)
measures eight-byte boundary scanning against the previous scalar scan
with short, RGB, indexed color, mixed TUI and empty controls.

The [status update comparison](benchmarks/status-redraw-20261217/README.md)
exercises contiguous ESC cursor save and restore across Hosted, both
native profiles and the public scanners. It includes a direct cursor
positioning control and separate frame publication measurements.

This is a diagnostic baseline, not a CI wall-clock gate and not a claim about terminal drawing, PTY latency, memory RSS, or all four consumers. It measures only the shared `jterm_engine::parser` public framing API. Correctness is checked separately by `parser_conformance`; timing output is never expected protocol output.

Run on an otherwise idle machine:

```sh
CARGO_BUILD_JOBS=1 crates/jterm_engine/scripts/benchmark-parser.sh > parser.csv 2> machine.txt
```

The script records UTC, exact base revision, tracked staged-plus-unstaged working-diff hash, benchmark source hash, compiler, kernel and CPU. Save all changed sources with the report: the diff hash alone does not include untracked files. `--smoke` uses 64 KiB and one sample only to exercise the harness; it is not a statistically meaningful baseline.

The release binary uses four generated public byte streams: printable ASCII, CSI plus valid UTF-8, short OSC titles, and DCS/query framing. Each uses approximately 2 MiB per sample, 1-byte and 4096-byte feeds, both compatibility profiles, and bounded/legacy constructors in the same executable. Corpus allocation occurs outside timing. One untimed pass warms each mode; seven samples alternate the order of the two modes to reduce order bias. Parser construction and destruction remain in each timed pass. Events are consumed with `black_box`, and progress and valid-corpus non-rejection are asserted. `events` is a framing diagnostic and is not normalized across chunk sizes/profiles.

Report raw samples, medians and range for each group; compute bounded/legacy ratio only within identical corpus/profile/chunk. Shared-cloud scheduling, CPU frequency changes and concurrent work can dominate small differences. Do not compare results across machines or compiler versions as if they were an A/B speedup. No absolute latency threshold belongs in CI here. No allocator hooks are installed: this harness does **not** measure allocation counts or prove a byte-exact memory ceiling.

Legacy mode is included only as an on-machine cost comparator on valid bounded inputs. It is not a safety oracle and must not replace bounded production mode. Oversized-input rejection and cancellation correctness stay in the independent safety corpus; never infer correctness from equal timings or event counts.

The Hosted feed can dispatch ground-state ASCII and its following LF or CRLF in
one step. It presents each original event and byte offset to the command
observer. The frame, history and reply parity test in `terminal/tests.rs`
compares this route against ordinary dispatch across every split of a mixed
stream. The single-row writer also batches two- and three-byte ASCII runs
when its wrap, character-set and grapheme checks admit the whole run. A run
following a non-ASCII grapheme checks its first boundary against the retained
grapheme using the same segmentation logic as scalar printing. The Hosted
dispatcher groups valid mixed UTF-8 and ASCII within 128 bytes of lookahead.
The lookahead is 256 bytes for spans beginning with `F0 9F`. Printable spans
of at least 96 bytes use `simdutf8::compat` to validate the same byte range
and return the valid prefix on error. Shorter spans use the standard library.
An ASCII run that crosses the lookahead boundary goes through the ordinary
text dispatcher as a whole. Incomplete scalars, malformed input and controls
go through the scanner's standard dispatch.

Complete short SGR with explicit decimal parameters can use a fixed-size
parameter array and the shared rendition reducer. The scanner handles
colon groups, incomplete CSI and SGR that requires observer processing.
The complete `CSI m` and `CSI 0 m` forms can call the same reset directly.
Explicit RGB foreground followed by RGB background can be decoded in one
pass, including an optional leading bold command. When every channel fits
in a byte, the Hosted reducer applies the pair directly.
An explicit foreground palette selection can batch a fitting printable ASCII
span with a following complete rendition reset. The parser bounds this probe
by the available columns and checks for the reset before admitting the span.
A reset-led row made entirely of fitting ASCII, short palette SGR and bold
commands can batch the whole line once CRLF is present. The painter records
the archive span boundaries while writing that row, then uses the regular
line feed and retained history path.
[Complete palette-line measurements](benchmarks/complete-palette-line-20261212/README.md)

The complete palette-line writer also admits inherited default-color and
bold rendition with leading indentation, and a bounded set of compound
palette controls. Short certified runs write their cells and drawn-space
markers together. The real colored jq capture exercises this path across
indentation, punctuation and compound resets.
[Inherited palette-line measurements](benchmarks/inherited-palette-jq-20261212/README.md)

At the bottom of a full-screen region, fitting palette lines with complete
CRLF can share a scroll of up to 32 rows, capped at one less than the
screen height. The grid captures outgoing history in order, writes
the recycled row prefixes and clears the part of
each old occupied prefix that the new line leaves exposed.
[Palette scroll batch measurements](benchmarks/palette-scroll-batches-20261212/README.md)

This path now accepts tracked spaces and history-free grids. On a clean
row, intervening EL0 erases after palette changes can be coalesced if
the last erased suffix has the default pen. The grid still breaks logical
and physical wraps and retires virgin-margin evidence. The line scanner
accepts the pinned box-drawing and core Han blocks. Two-byte letters from
the existing fixed-width set can share a span with intervening ASCII. A
selector, combining mark or incomplete scalar returns the line to ordinary
dispatch. With history disabled, the palette writer skips the archive
proof and keeps the bounds needed to clear the recycled suffix.

Adjacent UTF-8 or styled lines can reuse one rendered row within a feed
that started at the bottom margin. The bounded probe checks up to 512
bytes for a candidate ending in CRLF,
then admits only short SGR and printable text. It renders the first line
normally and records which ASCII offsets map to editable columns. Complete
core Han runs with known boundaries may also vary. Each changed scalar
must still be a three-byte Han character occupying a wide head and a
continuation. Text annotations on either cell reject that substitution.
All remaining bytes, including control sequences, must match. A batch
covers at most 32 rows, leaves the original on screen and permits up to
16 substitutions per line. If the first row cannot be reused, the probe
stops for that feed.

Copied rows with the same pen and column geometry can share a group
identity in the existing archive certificate. A matching template still
checks characters, width, wrap state, suffix and the size bound. An edit
retires the row's proof, and resizing clears the proof vector. Unrelated
rows take the full template check. The group counter falls back to full
validation on exhaustion. See the [two-core replay and history
measurements](benchmarks/hosted-multilingual-20261212/README.md).

Each palette span stores its byte offset, length and pen in three bytes.
The pen represents the default and sixteen named foregrounds plus bold,
dim and protected cells. A line plan stores a checked offset into the
shared input. This leaves space for sixteen spans within 64 bytes.
Complete intervening ASCII lines preserve the current rendition and
empty CRLFs preserve the last graphic. Unsupported controls and text
that reaches the right margin still return to ordinary processing.

After twelve character substitutions, a dense wide archive template can
rewrite its text and retain its selectors. A proven group of repeated rows
uses the same transition, validating the remaining cells starting with the
first unrecorded edit. [Palette, Han and GTK measurements](benchmarks/hosted-paint-20261212/README.md)
include all replacement counts from zero to 22.

At the history row limit, appending a row can
reuse the oldest row's charge and transfer the difference through the
existing process budget. The regular eviction path serves byte-pressure
cases that need more space.
[Retained row and span measurements](benchmarks/retained-row-charge-20261212/README.md)

The compact ASCII encoder writes one drawn-space mask byte for each
eight-column group, then assembles the 128-bit bitmap once. On the original
ripgrep capture, this improves retained throughput by about 7% on E-core 22
with the same styled projection and retained byte charges.
[Archive space bitmap and peer replay](benchmarks/archive-space-bitmap-20261212/README.md)

Default colored GNU grep emits erase-to-end-of-line after palette changes.
With 360 saved rows, the prior release trails both peers on that capture.
The separate `:ne` application run and the feed profiles quantify the
effect of those erase commands.
[GNU grep erase and rendition measurements](benchmarks/gnu-grep-el-20261212/README.md)

For a complete default-rendition ASCII line in the alternate screen or with
scrollback disabled, Hosted may reuse the cells of an identical prior write.
The row proof starts at 32 bytes and covers up to 128 rows. A 16 KiB
byte buffer is shared across the rows of each eligible grid, so a 40-row
grid can cache a full 400-column line. Edits
invalidate the proof and scroll moves carry it with the row. The write still
updates damage, copy metadata, underline colors and cursor state. See the
[native repaint measurements](benchmarks/ascii-repaint-20261211/README.md)
for paired results, control workloads and replay evidence.

During a full-screen scroll with history, a large batch of plain rows can
use the same bytes as its backing until a reader requests typed cells.
Each row expands at most once for shared readers. A captured frame keeps
its own reference when the ring turns. Edits resolve the affected rows
before mutating them. A partial-region move resolves all outstanding rows
before reordering the byte slots. The byte budget excludes the physical
grid, descriptors and expanded frame rows. Short mixed runs still paint
immediately. Command observers receive the original text and byte offsets.

An ASCII packet that starts mid-row can finish that physical row and scroll
its successors in one batch. One final byte stays with the regular writer
to preserve deferred wrap, grapheme extension and repeat state. The history
queue can reuse a row with a different text length after transferring the
actual capacity charge under the local and process budgets.

A numbered refresh above the scroll region's bottom can reuse a rendered
prefix across adjacent CRLF-terminated rows. The variable field must be
decimal digits followed by a space. All other bytes, including rendition
changes, must match. The writer checks the existing row annotations and
wide-cell boundary before each copy. It leaves the untouched suffix, row
identities and history intact. Active command capture, changed control
sequences and incompatible row metadata take the regular dispatch path.
For a byte-identical plain prefix, the repaint cache can update damage
and margin state without taking a mutable cell slice.

Full-grid fills of at least 128 cells seed one typed cell and copy the
initialized prefix in bulk. The physical fill shares the existing row
identity, wrap and metadata handling. A real Vim PTY capture verifies the
redraw gain at nine styled checkpoints.
[Vim bulk clear measurements](benchmarks/vim-bulk-clear-20261212/README.md)

History capture tracks the last column that may contain cell data. An edit
extends that bound, a physical row move carries it, and a newly erased row
starts with a bound derived from its actual erase pen. This lets compression
and encoded-row reuse skip proven default suffixes. Four recent wide row
examples share the existing archive scratch budget with the styled ASCII
example. Each reuse validates the source cells and archive layout. Measurements
exercise the combined path using the original PTY capture.
[Git history benchmark](benchmarks/archive-shapes-20261211/README.md)

The wide-row templates record UTF-8 byte offsets when a template is admitted.
A same-width scalar patch reuses that offset after validating the cell's pen,
width, and text length. Physical resize backfill uses the same cache policy,
with the cache reset when blink preservation changes and with protection and
cursor wrap stored for later revival.
[Backfill and wide-offset measurements](benchmarks/archive-backfill-20261211/README.md)

Wide archive templates store initialized color keys alongside the scalar and
raw attributes. A guarded word comparison handles RGB pairs on a matching
cell layout. Row geometry uses eight inline words on 64-bit targets within
the same archive entry size. [Template validation and geometry measurements](benchmarks/archive-validation-20261211/README.md)

An encoded row with annotations and no underline color runs holds the
annotation reference in the archive entry. Template output copies exact
geometry and patches validated ASCII scalars directly into the encoded bytes.
[Annotated archive measurements](benchmarks/archive-annotations-20261212/README.md)

Row annotation storage holds the first entry inline. Repeated identical
short text at the same column can share a live annotation through a weak
reference, and copy-on-write preserves independent row edits. Measurements
count feed allocations separately from the history charge.
[Inline annotation measurements](benchmarks/archive-inline-annotations-20261212/README.md)

When an ASCII scrolling batch recycles a physical row, the row's retained
content bound identifies any tail that still needs clearing. Full-width
fallback covers rows whose previous paint is unknown.
[ASCII scrolling measurements](benchmarks/archive-inline-annotations-20261212/README.md)

On x86-64 with AVX2, printable ASCII runs with RGB foreground and background
colors can use grouped cell writes. The typed rendition supplies every
field of each output cell. The vector writes apply the same space flags and
preserve hyperlink and protection metadata.
[RGB ASCII paint measurements](benchmarks/styled-ascii-20261212/README.md)

An RGB history template can compare two cells at a time with AVX2. It skips
equal pairs and records only scalar differences after checking the live color
tags and the cell layout. A template can patch up to twelve scalars with
matching byte lengths and occupancy. A tracked default suffix rejects any
template whose last explicit cell falls beyond the current content bound.
Wide history rows can use up to twelve palette
entries. The first eight retain a fixed-size lookup, and the decoder holds the
full palette inline. The retained ASCII scrolling path can group up to 32
lines below the screen height when command observation is disabled.
[History encoding and real Git measurements](benchmarks/archive-twelve-patches-20261212/README.md)

Styled narrow UTF-8 rows with a non-ASCII first cell can use the same
palette codec. The cargo-tree capture retains 47,587 rows under 8 MiB with
this codec, up from 24,166. The live grid and overlapping saved rows
preserve the same text and rendition.
[Narrow UTF-8 archive measurements](benchmarks/narrow-utf8-history-20261212/README.md)

Short narrow UTF-8 rows with named colors can pack their palette selectors
according to the number of pens. Viewport decoding expands the selectors in
bounded scratch. The cargo-tree capture retains 55,307 rows under 8 MiB with
this format, up from 47,587. Its full shared retained projection matches.
[Packed selector measurements](benchmarks/packed-narrow-selectors-20261212/README.md)

When a projected paint row covers a complete packed source row without
annotation or underline sidecars, the viewport decoder writes its cells
directly into the final immutable row. Width-one normalization, multi-source
projection and partial packed rows use the general history reader.
[Direct viewport measurements](benchmarks/direct-history-viewport-20261212/README.md)

History templates whose colors have no payload can compare color tags and raw
attributes without decoding each color. A cached transition bound certifies
sparse character patches whose encoded size remains below the legacy bound.
ASCII rows with different pens and a confirmed default suffix can use compact
styled spans before the general geometry scan. A full-screen scroll up by one
row specializes the existing row and metadata move.
[Retained UTF-8 and real ripgrep measurements](benchmarks/retained-utf8-ripgrep-20261212/README.md)

Short ASCII rows with named colors, drawn spaces and no hyperlinks can store
each styled span in four bytes. Both span formats share geometry reconstruction
and the history search decoder.
[Packed spans on captured ripgrep output](benchmarks/packed-styled-ripgrep-20261212/README.md)

Palette batch writes can record the pen and span ends of a clean
append-only ASCII row. Later appends extend the proof, and cell edits
invalidate it. When the proof reaches the retained text end, archive
capture reuses the records and reads the glyphs.
[Palette write proof and retention measurements](benchmarks/certified-palette-history-20261212/README.md)

An append can identify the current pen using the preceding certified cell.
This avoids finding the last span's first cell. Packed archive writing
can copy the complete little-endian record slice at once under the existing
archive format and geometry rules.
[Certificate and record-writing measurements](benchmarks/palette-certificate-cost-20261212/README.md)

The short foreground codecs store up to eight runs over 128 columns.
Each two-byte record holds the last column, one named foreground and
bold, italic, inverse and dim bits. V8 and V9 distinguish drawn and
tracked ASCII spaces. V10 stores ASCII, selected two-byte letters and
box-drawing glyphs after the records, with one UTF-8 scalar per column.
Other characters, pens,
hyperlinks and mixed space policies use existing formats. The encoder
still compares the size with the older cell runs. On 64-bit builds up
to 30 encoded bytes fit in the existing row entry. Adding annotation
storage charges the backing allocation to the row.

Copy and search borrow the checked text when its physical suffix is
implicit padding. They can splice in grapheme text and skip continuation
columns in a wide palette payload. Synthetic gaps, shortened copy ranges
and omitted drawn spaces still go through the cell stream.
[Throughput, retention and history reads](benchmarks/hosted-archive-20261212/README.md)

The pinned core-Han decoder can validate and decode eight UTF-8 triples at
a time on x86-64 with AVX2. Scalar decoding handles the remainder when a
group fails validation or reaches the end of the input or output.
[Han and colored output measurements](benchmarks/styled-ascii-20261212/README.md)

A width-stable two-column graphic and its following printable ASCII can
share a grid write after grapheme-boundary, fit, and row-metadata checks.
A pinned set of 79 emoticons also reaches this route after the Unicode
width and grapheme checks. The public feed path is checked at every split
of representative input.
[Emoticon width, boundary and workload evidence](benchmarks/utf8-emoticon-route-20261212/README.md)

When the final ASCII character could grow with a later variation selector or
keycap mark, the fused write can stop one character earlier. The streaming
writer retains the final character's complete grapheme state.
[Deferred ASCII fusion evidence](benchmarks/utf8-deferred-ascii-20261212/README.md)

On x86-64 with SSE2, OSC and DCS boundary scans of at least 32 bytes examine
16 bytes at a time. The portable path uses eight-byte words. The parser's
scalar-equivalence test checks all byte values across vector and tail positions.
In a release `Terminal::feed` comparison against `1d427dad` on an Intel Core
i9-14900K, repeated OSC titles and DCS `+q` requests each carried 4096 `a`
bytes. With 4096-byte feeds, the median time for 4096 complete sequences fell
from 2.95 to 1.29 ms for OSC and from 2.11 to 1.30 ms for DCS. With 65536-byte
feeds it fell from 2.32 to 1.03 ms and from 1.64 to 0.84 ms. Each case used
seven samples. Reversing the executable order reproduced the gains on this
synthetic input.

Use the
[native VT ingestion benchmark](../scripts/terminal-performance/README.md#native-vt-ingestion-against-libghostty-vt)
to measure the combined scanner and terminal update path.
