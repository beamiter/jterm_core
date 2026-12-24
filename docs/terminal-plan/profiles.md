# Production VT profiles

The profile names describe the VT route. Application policy still applies to input, rendering, graphics, clipboard and history. The source commits, product routes and lockfiles appear in [capabilities.json](capabilities.json).

| Contract | Hosted · Anvil, Forge, Aether | Ember | FrostLegacy |
| --- | --- | --- | --- |
| Reset | RIS resets Hosted screen and protocol state. DECSTR is a separate soft-reset operation. | RIS constructs fresh screen and protocol state, with 1007 and 1036 in the native defaults. The host supplies new row identities. | RIS retires history and resets screen attributes in ordered steps. It clears both Kitty stacks and retains global xterm key settings and the adapter's pixel-mouse capability. RIS also retires the synchronized publication hold and its watchdog after the existing reset archive handling. |
| Alternate screen | Hosted owns 47/1047/1048/1049 and the save slot. Alternate rows use a separate projection and do not become primary reflow history. | Native transition hooks keep selection, history and graphics effects ordered. Repeating 1049 set can clear the active grid without a swap. | Native transition hooks also honor Frost's alternate-screen-disable option. 1048 uses the save/restore path independently of 47/1047/1049. |
| Kitty keyboard | Reports the supported five-bit mask. Primary and alternate stacks are independent, and exit retires the alternate context. | Reports the stored legacy 16-bit query value. The low five bits select implemented key encoding. Both screen contexts retain their own stacks across normal screen switches. | Reports the stored legacy 16-bit query value. The low five bits select implemented key encoding. Both screen contexts retain their own stacks across normal screen switches. |
| Width | Shared grapheme helpers preserve copy bytes and project wide cells. | Shared scalar width, NFC composition, wide cells and native row provenance. | Shared scalar width and NFC composition with Frost's native grid and row provenance. |
| Resize | GTK enables primary reflow. Other Hosted consumers choose the policy at their owner. Frame recovery follows the new layout. | Native geometry resize preserves row identity and transfers displaced rows as specified by its owner. | Frost applies legacy geometry and its alternate cursor gravity. History and selection remap in the adapter. |
| Queries | Hosted implements DA, DECRQM, DSR and supported XTGETTCAP responses. Replies are ordered with state updates. | Ember CSI admission uses the shared semantics for common queries and its explicit native routes for application effects. | Frost CSI admission preserves its accepted namespaces and their native reply ordering. |
| Titles | Anvil and Forge enable PTY title operations. Hosted title restore can find a missing title field in an older stack frame. Aether's local Channel keeps the application-owned caption and leaves title reporting disabled. | Native title storage keeps up to 200 scalars and uses Ember's outbound query formatting. Admission replaces visual-spoof characters. | Native title storage keeps up to 256 scalars. The host rejects a visual-spoof title and retains the prior value. |
| Dynamic colors | Hosted publishes the active color state and revision independently of raw cell values. With host defaults configured, DSR `?996` reports the effective background scheme. Mode `?2031` subscribes to scheme changes from host theme updates. | Native color updates go through the Ember profile and trigger host paint effects. | Frost applies its native OSC color rules and paint effects. |
| Synchronized output | First begin holds publication for up to 250 ms. Mode queries use the same watchdog boundary. | Begin refreshes the one-second native timeout. Timeout takes effect after the one-second boundary. | First begin sets the one-second native deadline. Timeout takes effect at the one-second boundary. |

The native differences preserve existing user behavior until a dedicated standards correction has independent expected bytes and tests. The main witnesses are [reset](../../crates/jterm_engine/src/native_reset.rs), [alternate screen](../../crates/jterm_engine/src/native_alternate.rs), [geometry](../../crates/jterm_engine/src/screen.rs), [query vectors](../QUERY_CONFORMANCE.md), [title policy](../../crates/jterm_engine/src/titles.rs), [color policy](../../crates/jterm_engine/src/colors.rs) and [synchronized output](../../crates/jterm_engine/src/synchronized_output.rs). The corresponding plan cases are JTC-VT-003, JTC-VT-005, JTC-VT-007, JTC-UNI-002, JTC-HIST-002 and JTC-RES-002.

Hosted discards a mode set, reset, save, restore or query containing a colon
subparameter before applying any mode in the sequence. A malformed query
produces no reply. The set, reset and query cases are checked against xterm
with complete and bytewise input. [Mode wire vectors](../../tests/terminal-family/alternate/query-wire.json)

Hosted DECRQSS reports the logical page settings `t` and `$|` using XTerm's
minimum 24 lines and default 80-column DECCOLM setting. `*|` reports the live
viewport row count. The logical column setting stays 80 when the viewport is
resized. DECRQM mode 3 remains unsupported, and DECCOLM transitions are an open
capability. Reports preserve paint, cursor, margins and negotiated C1 width.
[XTerm DECRQSS controls](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html)

Hosted reports zero macro space for DECMSR and checksum `0000` for DECCKSR.
The checksum reply echoes one unsigned decimal request ID through the CSI
parser's 16-bit limit. An omitted ID uses XTerm's `0`. An empty explicit
field, additional fields, or subparameters yield no reply.
[DEC VT520/VT525 programmer information](https://bitsavers.trailing-edge.com/pdf/dec/terminal/vt5xx/EK-VT520-RM_VT520_VT525_Programmer_Information_Jul94.pdf#page=187)
· [XTerm(398) wire vectors](../../tests/terminal-family/alternate/query-wire.json)

Hosted `CSI ? 1046 l` disables modes 47 and 1047–1049 and returns an active
alternate buffer to primary with the live cursor and rendition. `CSI ? 1046 h`
allows subsequent switches. The mode query returns status `1` when inhibited
and `2` when allowed, matching xterm's `titeInhibit` flag. Mode save and restore
retain either setting. DECSTR and RIS preserve the flag and its saved slot.
[XTerm 1046 control sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html)

The 47, 1047 and 1049 private mode saves share a buffer selection. Restoring
that selection defaults to primary and keeps both grids, the live cursor,
rendition and margins. Mode 1048 saves or restores the active buffer's cursor
with either `h` and `l` or `s` and `r`. Inhibition blocks those operations
and the query still reports the initialized cursor slot.
[XTerm(398) wire vectors](../../tests/terminal-family/alternate/query-wire.json)

Hosted mode 47 swaps the grids with the live cursor, rendition and margins.
Mode 1047 also erases the outgoing alternate grid on return to primary and
retires its pending wrap. Mode 1049 retains its cursor save and restore.
[XTerm(398) wire vectors](../../tests/terminal-family/alternate/query-wire.json)

Hosted answers `CSI ? 6 n` with `CSI ? row ; column ; 1 R`. Page `1`
identifies the active screen in both the primary and alternate buffers.
The ANSI `CSI 6 n` query carries only the row and column in its reply.
Both use origin-relative coordinates when DECOM is set and preserve pending
wrap. [XTerm(398) VT420 wire vector](../../tests/terminal-family/alternate/query-wire.json)

Hosted `CSI 2 $ w` reports every visible physical tab stop. A valid
`DCS 2 $ t` restore replaces the tab map and preserves the cursor and pending
wrap. Malformed lists leave the map intact. The 256-column PTY witness
restores the complete 922-byte report in paced byte writes and obtains the
same tab, cursor-information and cursor-position replies afterwards.
[DEC VT520 tab stop report](https://vt100.net/dec/ek-vt520-rm.pdf#page=311)

Hosted rectangular edits reject source or destination coordinates beginning
beyond the page, including DECOM's margin-relative page. Trailing coordinates
still clip to the page edge. Twenty-four native XTerm 372 cell-checksum and
cursor fixtures cover fill, erase, selective erase and copy at these bounds.
A real Hosted PTY checks off-page no-op paint with whole and bytewise writes.
[Native rectangular bounds receipts](../benchmarks/rectangular-bounds-20261211/provenance.json)

Hosted DECERA and DECFRA fill the rectangle in the live rendition. DECERA
uses drawn spaces and DECFRA uses the requested glyph. With both pen colors
set to default, the cells keep their existing colors. An explicit color in
either plane applies the whole current color pair, including a default in
the other plane. A clipped wide partner becomes a blank with its former
paint. Hosted XTREPORTSGR omits default color planes, including where
XTerm(398) reports its internal `3-1` or `4-1` sentinel for the default plane.
[XTerm(398) DECERA implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/charproc.c#L5618-L5624)
[XTerm(398) rectangle fill implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/screen.c#L2549-L2648)

Hosted DECSERA clears both halves of an unprotected wide glyph when the
rectangle touches either half. Each cleared cell keeps its own rendition and
becomes a drawn space that participates in later stream attribute edits.
When DECCARA or DECRARA explicitly removes the continuation's rendition,
that cell keeps its cleared style flags and its own colors, including after
history archival and reflow.
[XTerm(398) selective rectangle implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/screen.c#L2957-L3012)

Hosted DECCARA and DECRARA set, clear or reverse the single-underline
attribute independently of the double underline set by SGR 21. In both
stream and rectangle extent, XTREPORTSGR can report both `4` and `21` on
the same cell. Clearing or reversing the single underline keeps the
double underline and its stored color, including on wide continuations.
Hosted also follows the XTerm conceal extension. DECCARA `8` sets conceal
and `28` clears it. DECRARA `8` toggles conceal. The `0` attribute leaves
conceal as it was. Foreground, background, and stored selection text retain
their values when conceal changes.
[XTerm(398) rectangle attribute implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/screen.c#L2811-L2940)
[DEC VT520 rectangle attributes](https://vt100.net/dec/ek-vt520-rm.pdf#page=182)
[XTerm(398) wire vectors](../../tests/terminal-family/alternate/query-wire.json)

Hosted XTREPORTSGR resolves inherited style flags for the continuation of
an intact wide glyph before intersecting the attributes in the rectangle.
A continuation with an explicit attribute edit reports its own flags. Each
cell supplies its own foreground, background, and underline color. A query
limited to the tail preserves its coordinates and the current pending wrap.
[XTerm control sequences](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Controls-beginning-with-CSI)
[XTerm(398) wide-cell wire vectors](../../tests/terminal-family/alternate/query-wire.json)

Hosted DECCRA snapshots source cells before repairing the destination.
A clipped source half becomes a blank with its effective style and physical
colors. Copied blanks participate in later stream attribute edits and copy
as spaces, including when the source is tab padding. An old wide partner
outside the destination becomes a blank with its former paint and protection.
Both cases remove glyph annotations and links for the part that became blank.
[DEC VT510 rectangle copy](https://vt100.net/mirror/mds-199909/cd3/term/vt510rmb.pdf#page=159)
[XTerm(398) cell copy implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/linedata.c#L237-L313)

The native DECERA contract uses visual attribute erasure. [VT420 Programmer Reference Manual](https://vt100.net/mirror/mds-199909/cd3/term/vt420rm2.pdf#page=186)

Hosted direct Kitty RGB24/RGBA32 uploads accept bounded RFC1950 zlib
compression and advisory inline `S` metadata. Raw geometry, complete stream,
checksum, consumed input and exact expanded size are checked before admission.
Existing 4 MiB/dimension/pending budgets stay in effect. A pending Hosted
upload can finish with metadata-free `G;payload`, as Kitty's client emits by
omitting default `m=0`. Native Kitty and final Hosted GTK replies match across
six valid cases, including a real three-APC client upload; GTK paint verifies
compressed pixel replacement. The public/native legacy parser policy remains.
[Kitty compression and actual-client receipts](../benchmarks/kitty-graphics-zlib-20261212/implementation.json)

Hosted Kitty visible-image cleanup accepts id-less default/`d=a`/`d=A`,
as stock `icat --clear` emits. Selection is active-plane live placements;
selected partial-history rows are purged without cell re-encoding, using
accounted history replacement and cache invalidation. Unplaced data, wholly
historical and other-plane placements remain. Independent historical raster
references preserve reusable data; immutable readers keep captured backing.
Native and actual GTK pixel traces verify disappearance and lifecycle controls.
[Actual icat cleanup and history receipts](../benchmarks/icat-clear-20261212/implementation.json)

Hosted positive image-ID placement returns Kitty's exact `ENOENT` response
when backing is absent or expired. Error reporting remains enabled under
`q=1` and suppressed under `q=2`. Existing valid placements and unrelated
format/transport/quota/deletion contexts retain their reply policy. Native
Kitty and actual GTK PTY envelopes match, and Kitty's client recovery handler
now schedules the re-transmission that its former `EINVAL` response missed.
[Missing-image Put and actual client recovery](../benchmarks/kitty-put-missing-20261212/provenance.json)

Hosted direct uploads with a positive image number `I` assign the smallest
available image ID on the active screen. Numbered Put selects the newest
retained resource by creation order. An explicit-ID replacement keeps its
existing number and creation order. Numbered `d=n` removes the selected
placement, and `d=N` retires the resource so a later Put can use an older one.
[Image-number lifecycle evidence](../benchmarks/kitty-image-numbers-20261212/README.md)

Hosted supports multiple stationary named placements `p` of one stored
image in non-overlapping cell rectangles. Creating or moving one named
placement preserves the other views of that resource. A resource-delete
request for a named placement retires the stored resource after its final view.
Named overlays preserve eligible scalar text beneath their anchors and
reject overlapping or complex anchors before changing the visible state.
[Named-placement lifecycle evidence](../benchmarks/kitty-named-placements-20261212/README.md)

Named moves, targeted deletion and image replacement retire obsolete
placement annotations from live rows and primary history. Surviving views
and their underlying text stay attached to their rows. Historical cleanup
updates retained byte accounting and advances the layout stamp when a
published history page needs refresh.
[Named history lifecycle evidence](../benchmarks/kitty-named-history-20261212/README.md)

Hosted inline graphics answers Kitty `e` feature queries with a conservative
supported subset. Queries ignore payloads and preserve images and pending
uploads. Reports cover data formats, raw compression, bounded geometry, basic
placement and the supported deletion selectors. The native examples verify
quiet and identifier controls and interleaved uploads.
[Graphics feature-query receipts](../benchmarks/kitty-feature-query-20261212/provenance.json)

Hosted accepts the visible-image clear sent by `kitten icat --clear`. Selection
uses placements visible on the active screen. Clearing a placement also removes
its slices from retained rows. Uppercase `A` releases the upload binding when
the same raster has no independent history placement. Existing snapshots still
hold their original pixels and associated memory charge until their readers
release them.
[Actual-client and history lifecycle evidence](../benchmarks/icat-clear-20261212/implementation.json)

Putting an image with a positive ID whose upload is missing returns Kitty's
`ENOENT` reply for quiet levels 0 and 1. Quiet level 2 suppresses the reply.
The native client uses that status to resend the missing image.
[Kitty Put reply and retry evidence](../benchmarks/kitty-put-missing-20261212/README.md)

Successful Hosted deletes are silent for explicit image IDs and visible-image
clears. The native receipts cover known and unknown IDs, quiet levels and
interleaved transfer cancellation. Invalid or unsupported requests still
receive Hosted validation errors.
[Native delete reply evidence](../benchmarks/kitty-delete-reply-20261212/README.md)

Hosted inline placement supports source crops with `x`, `y`, `w` and `h`.
An omitted or zero extent takes the remaining pixels in that dimension.
Extents past the image edge are clipped and empty intersections return
`ENOTSUP`. Each placement shares the original raster with later uncropped
placements. The GTK paint path applies the source rectangle to each visible
row slice, including after scrolling.
[Native and GTK crop evidence](../benchmarks/kitty-source-crop-20261212/README.md)

A metadata-only `e=T` query reports the supported raw RGB/RGBA crop fields
when it supplies valid paired source dimensions and the offsets give a
nonempty intersection. Unknown source geometry keeps those fields absent.
The PTY tests exercise the query during an unfinished upload and then verify
the completed image and its cropped placement.
[Crop query and pending-upload evidence](../benchmarks/kitty-crop-query-20261212/README.md)

Placements support destination pixel offsets `X` and `Y` with natural-size,
one-axis and explicit-rectangle sizing. Each offset is capped at one pixel
below its cell dimension. The inset combines with any source crop and
follows the visible row slices during scrolling. Cursor-moving placements
advance by their reserved coverage and scroll at the bottom of the region.
A one-axis raster that would extend beyond its reserved rows or columns
returns `ENOTSUP`.
[Native and GTK moving-offset evidence](../benchmarks/kitty-moving-offsets-20261212/README.md)

GTK paints the source crop at its natural pixel size when both destination
axes are omitted. A single explicit axis sizes that dimension and the source
crop's aspect ratio determines the other. Rounded cell coverage continues
to determine cursor motion and scroll tracking.
[Native and GTK raster sizing evidence](../benchmarks/kitty-raster-sizing-20261212/README.md)

All three Kitty profiles bound each screen's keyboard stack to 32 entries
and drop the oldest entry on overflow. The native PTY receipts cover
negotiated queries, repeat, release, associated text, screen changes and RIS.
[Five-product keyboard evidence](execution-2026-12-01.md#jtc-in-001-on-native-gtk-x11)

With event reporting alone or with alternate-key reporting, compatible
printable presses retain their legacy bytes. Repeat and release carry their
event types. A press uses CSI when it needs active lock modifiers or a
requested alternate-key field. Tests cover Ctrl punctuation, consumed
Shift, and keypad Multiply.
The printable-key oracle matched 384 vectors from the pinned Kitty encoder,
and a fresh GTK/X11 session passed all 21 PTY cases.
[Kitty encoder](https://github.com/kovidgoyal/kitty/blob/2af2d313de885974b77256c60c8b08b73e1be050/kitty/key_encoding.c)
· [Raw keyboard receipts](../benchmarks/kitty-keyboard-20261211/event-only.json)

GTK uses the event's lock state when selecting and encoding Kitty reports
with disambiguation, event reporting, or alternate-only functional keys.
The native cases check Caps Lock with F1, F8, arrows, keypad Home and Ctrl
punctuation, plus uppercase text and recovery controls. Unlocked F1–F4 and
application cursors retain their legacy forms. Modified F3 in alternate-only
mode uses canonical number 13. The pinned functional-key oracle matched
2,496 vectors across lock states, modifiers, event types and cursor modes.
[Disambiguation/event receipts](../benchmarks/kitty-keyboard-20261211/native-locks.json)
· [Alternate-only matrix and native receipts](../benchmarks/kitty-keyboard-20261211/alternate-functional.json)

Non-Latin Ctrl/Alt chords use an available PC101 ASCII alternate for a
compatible legacy press. For example, event-only Ctrl+с on a Russian
layout emits byte `03`; repeat and release retain the Cyrillic identity.
Disambiguation and requested alternate fields preserve structured reports.
A pinned Kitty encoder matched 2,700 non-text chord vectors across five
flag combinations, modifiers and locks. Five fresh GTK/X11 foreground PTY
cases verify Russian input and the restored US layout.
[PC101 source matrix and native receipts](../benchmarks/kitty-keyboard-20261211/layout-pc101.json)

Hosted GTK reports negotiated F13–F35 with Kitty's canonical codes
57376–57398. Repeat, release, modifiers and locks use the retained key identity.
The pinned encoder matched 11,040 vectors, and nine fresh GTK/PTy cases cover
all 23 physical symbols, negotiated flag combinations and existing legacy
routing. The existing 21 native keyboard cases also pass on the new binary.
[Extended-function source matrix and native receipts](../benchmarks/kitty-keyboard-20261211/extended-functions.json)

Hosted GTK also reports negotiated PrintScreen, Pause and Menu. Menu keeps
Kitty's compatible `29~` encoding in alternate-only mode and uses canonical
57363 when disambiguation, events or all-keys is active. The pinned encoder
matched 5,400 states across every functional flag combination, modifiers,
locks and event types. Eight native GTK/PTy cases cover these keys and retain
the existing unnegotiated routing. All 30 prior native keyboard cases pass.
[System-key source matrix and native receipts](../benchmarks/kitty-keyboard-20261211/system-keys.json)

Hosted GTK retains a physical identity when an ordinary printable press
commits text under Kitty event reporting. Presses and repeats remain text;
the key release carries its identity, event-time modifiers and requested
alternates. Composed IME text keeps its raw text path without a fabricated
release. Nine native cases and four held-key retirement phases verify this
behavior, including Caps/Shift, Ctrl/Alt, autorepeat, mode reset and focus loss.
All 38 prior native keyboard cases also pass.
[Printable release matrix and native receipts](../benchmarks/kitty-keyboard-20261211/plain-release.json)

Hosted GTK forwards horizontal wheel and trackpad axes to mouse-aware
applications using buttons 6/7, alongside existing vertical buttons 4/5.
Each axis keeps its own fractional remainder and retires it on a mouse
negotiation generation change. Vertical alternate-screen cursor fallback
and host modifier/history routing retain their existing policy. Four native
VTE traces and 28 Hosted PTY cases cover the mapping and controls.
[Native dual-axis wheel receipts](../benchmarks/horizontal-wheel-20261212/provenance.json)

Hosted answers XTGETTCAP `TN` and `name` with `jterm-256color`, the
same description name the maintained runtime supplies as `$TERM`. A real
PTY child checks both aliases against its environment for complete and
bytewise requests. The wire tests also cover mixed capability ordering,
unknown-name handling, and S8C1T framing.
[XTerm XTGETTCAP](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html#h2-Device-Control-functions)

The shared Linux PTY sets `COLORTERM=truecolor` alongside
`TERM=jterm-256color`. The [compiled profile](../../crates/jterm_runtime/terminfo/jterm-256color.src)
keeps the 256-entry indexed palette and adds `Tc`, `setrgbf` and `setrgbb`.
Hosted XTGETTCAP answers these extensions with the boolean name or the
unexpanded three-channel templates. `RGB` still reports eight bits per
channel. Explicit command environments and the native profiles keep
their existing identification policy.

Hosted SGR 38, 48 and 58 accept RGB and indexed colors. In semicolon form
they reject channels outside 0–255 and explicit empty operands. Missing
trailing operands default to zero. The parser consumes the same color
operands even when underline retention is disabled. Hosts can call
`Terminal::enable_underline_colors()` before feeding their first byte
to retain explicit underline ink. To admit OSC palette updates, set the
theme with `Terminal::set_color_defaults`.

`CellFrame::resolved_colors(row, col)` and `HistoryPage::resolved_colors(row, col)`
return the displayed foreground, background and underline RGB at a physical
column, using the captured palette or the engine defaults. They apply
screen reversal, cell inverse and conceal, including inherited wide-cell
styles. SGR 59 makes underline ink follow the displayed foreground.
Renderers still choose how to draw fonts, dim and blink. Raw logical
colors remain available on the same cells for copy and serialization.

Hosted supports the XTerm color stack through `CSI # P`, `CSI # Q`, and
`CSI # R`. It saves the effective foreground, background, cursor color,
and 256 indexed colors in ten slots. Restoring a slot preserves the host
theme defaults and republishes the effective palette. Stack positions and
explicit indices follow the measured XTerm 372 behavior. The stack
survives DECSTR and RIS. Matching whole and bytewise PTY runs cover
palette restoration, stack reports and cursor position.
[XTerm palette stack controls](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html)
· [Raw PTY reference](../benchmarks/palette-stack-20261211/xterm-372.json)

Hosted returns `CSI ? 997 ; 1 n` for a dark background and `CSI ? 997 ; 2 n`
for a light one. With 2031 set, a host theme update sends the same response
when it changes the effective background classification. OSC changes can
affect the next query. RIS clears the subscription. [Contour extension](https://contour-terminal.org/vt-extensions/color-palette-update-notifications/)

Hosted OSC 4, 10, 11 and 12 also accept the pinned X.Org rgb 1.1.0
named-color database: 782 case-insensitive names and explicit aliases,
including numbered shades, gray/grey levels and RebeccaPurple. Whitespace
must match a database spelling. Native XTerm 411 matched all 792 named-color
and rejected-spelling probes. A real Hosted PTY verifies foreground,
background, cursor and palette reports with whole and bytewise writes.
Host color admission and legacy profile grammars retain their existing rules.
[Named-color source, license and native receipts](../benchmarks/named-colors-20261211/provenance.json)

Hosted palette and default color updates accept X11 RGB Device hexadecimal
forms. `#` values have three equal-width channels of one to four digits.
`rgb:` accepts one to four digits per channel independently and treats the
prefix case-insensitively. The hash form supplies the high bits of each
channel. The slash form scales each channel to the full range before
retaining its high eight bits, matching XTerm(398) on a 24-bit display.
[Xlib RGB Device specification](https://xorg.freedesktop.org/archive/current/doc/libX11/libX11/libX11.html#RGB_Device_String_Specification)

Hosted PTY owners support DEC private mode 2048. Enabling or re-enabling
it reports the current text area as `CSI 48 ; rows ; cols ; height ; width t`.
Actual grid and pixel changes report after the PTY accepts the new size.
Unmeasured pixel dimensions are zero. DECSTR keeps the subscription, while RIS
clears it and its saved mode. [In-band resize protocol](https://gist.github.com/rockorager/e695fb2924d36b2bcf1fff4a3704bd83)

Hosted HPR and VPR use relative position addressing with the origin selected
by DECOM. With origin mode cleared, a relative address can cross a scrolling
margin and stops at the page edge. With origin mode set, the address is
bounded by the active margins. A pending wide glyph contributes its physical
cursor column before the move clears the wrap flag.
[DEC VT520 HPR](https://vt100.net/dec/ek-vt520-rm.pdf#page=335)
[DEC VT520 VPR](https://vt100.net/dec/ek-vt520-rm.pdf#page=362)

Hosted uses ordinary cursor motion for DECBI and DECFI outside the
corresponding horizontal scrolling margin. DECBI can reverse-wrap at the
physical left edge with XTerm's mode 1045. At the physical right edge,
DECFI clears the pending-wrap flag and leaves the cursor in place. At an
active scrolling margin, the index operation shifts columns as described
by DEC.
[XTerm(398) column index implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/util.c#L788-L811)
[DEC VT520 DECBI](https://vt100.net/dec/ek-vt520-rm.pdf#page=180)
[DEC VT520 DECFI](https://vt100.net/dec/ek-vt520-rm.pdf#page=208)

Hosted mode 1045 follows XTerm's extended reverse-wrap row cycle. A move
across the top scrolling margin enters the bottom of the region. A move
from above a partial vertical region that reaches the first physical row
or passes it enters the last physical row. With the region starting at
the first physical row, a reverse step that reaches that row cycles to
the region's last row. A pending last-column flag consumes up to two steps
of a counted backward move.
[XTerm(398) cursor implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/cursor.c#L118-L188)

Hosted mode 45 uses its recorded full-width soft wraps when moving into the
preceding row under partial horizontal margins. A backward move from above
the active vertical region clamps to its top when it crosses the left
boundary. Counted moves with a pending last-column flag use XTerm's
additional pending step before ordinary movement.
[XTerm(398) cursor implementation](https://github.com/ThomasDickey/xterm-snapshots/blob/xterm-398/cursor.c#L122-L197)

## Unicode and copy contract

Hosted and Ember use the Ember UTF-8 replacement policy. Bounded Frost keeps
its complete-malformed-sequence grouping and produces one replacement for a
truncated prefix interrupted by ESC across all feed partitions.
[UTF-8 input and recovery vectors](../PARSER_CONFORMANCE.md#malformed-input-and-stream-boundaries)

At the inventory revision, the locked segmentation crate is `unicode-segmentation 1.13.3` with Unicode 17.0 tables. Column width comes from `unicode-width 0.2.3` with Unicode 18.0 tables and the terminal's default non-CJK width policy. The Hosted engine caps a retained grapheme cluster at 64 bytes. Font fallback and shaping consume the engine's column mapping. Hosted copy preserves stored UTF-8 bytes and uses row provenance to distinguish hard breaks, soft wraps and layout padding.

Hosted PTYs report and change grapheme processing through DEC private mode
2027. A frontend can start with clustering enabled or keep its scalar-width
default and let applications opt in. The mode applies across alternate screens
and supports private mode save and restore. DECSTR keeps the current mode and
RIS restores the frontend default. Disabling clustering affects subsequent
input. Existing grid and history entries keep their original clusters.
[Terminal Unicode Core](https://github.com/contour-terminal/terminal-unicode-core/blob/master/spec/terminal-unicode-core.tex)

With negotiated mode 2027 reset, a zero-width codepoint attaches to the
preceding drawn cell without changing its width. A pending wide wrap
keeps the attachment on the wide lead. REP still uses the last printed
codepoint. Across nine checkpoints from a live Vim capture, the reset-mode
replay matched the Ghostty and VTE cursor and text projections. The
unsupported count at the final checkpoint fell from 451 to 3 when the
combining marks were retained.
[Unicode width API](https://lib.ghostty.org/vt/group__unicode.html)
· [Vim reset-mode replay](../benchmarks/mode-2027-codepoint-20261211/provenance.json)

A separate Vim capture exercises 120 line and status updates with nine
live alternate-screen checkpoints. With the Hosted runtime's default
clustering and Ghostty mode 2027 set, the recorded cursor, row text and
column projections match VTE at every checkpoint. VTE ran the live
application and the two other engines replayed its output.
[Vim application replay](../benchmarks/vim-tui-20261211/provenance.json)

Hosted uses two columns for text-default emoji with a valid skin-tone modifier
and for consonant-led Indic conjuncts joined by the GB9c rule. The same rule
restores cluster width after a one-column primary layout and evaluates width
changes in the native opt-in grapheme route. The cursor comparison checks
ordinary placement and right-edge wrap for emoji and Indic conjuncts, including
every two-part split and bytewise feeding. It requests CPR from the Hosted
replay and reads the cursor from the pinned libghostty-vt WASM terminal.
[Unicode grapheme boundary rules](https://www.unicode.org/reports/tr29/tr29-47.html#GB9c)
[libghostty-vt 1.0.2 release notes](https://lib.ghostty.org/vt/release-notes.html)

```sh
cargo build --locked --manifest-path crates/jterm_engine/Cargo.toml --example pty_replay
curl -fLO https://release.files.ghostty.org/libghostty-vt/1.0.2/ghostty-vt-1.0.2.wasm
node tests/terminal-family/unicode/ghostty-grapheme-width.mjs ghostty-vt-1.0.2.wasm \
  crates/jterm_engine/target/debug/examples/pty_replay
```

Exact Ember and Frost releases still count individual scalar widths across
ZWJ, skin tone and emoji presentation. Their native copy can normalize a
combining pair and omit ZWJ or VS16. Both behaviors were reproduced through the
real native clipboard after whole, scalar-partitioned and byte-partitioned PTY
writes. [Five-product Unicode comparison](evidence/uni002-native-renderer-matrix-2026-12-01.tar.gz)

Wide-cell edit boundaries retain the consumer's declared policy.
FrostLegacy clears a pair touching the boundary in its ICH-head and
DCH-neighbor cases. Ember and Hosted preserve a pair when the edit
can move it whole. Native tails carry background and link metadata
while leaving foreground and bold to the corresponding head.
[Independent edit and copy receipts](evidence/uni004-wide-edit-2026-12-01/)

Terminal protocols use the parser's [documented UTF-8 and control-string behavior](../PARSER_CONFORMANCE.md). The compiled [jterm-256color entry](../../crates/jterm_runtime/terminfo/jterm-256color.src) is the family base. Enablement, terminal forwarding and remote availability still depend on the executed route.

## OSC 52 host policy

| Route | Write policy | Read policy |
| --- | --- | --- |
| Anvil and Forge clipboard-aware product route | `allow_remote_clipboard_write` controls writes and defaults off. | A serviced clipboard query receives an empty reply. |
| Ember | `osc52_clipboard_write` defaults off. The native adapter admits a bounded, filtered text payload. | `osc52_clipboard_read` defaults off. When enabled, the session response queue, in-flight slot and rate limit govern async reads. |
| Frost | `allow_remote_clipboard_write` defaults off. The host limits accepted writes separately. | `allow_clipboard_read` defaults off. Async replies require the original session, FD and request generation. The host rechecks policy at completion. |
| Aether local Hosted route | The tested OSC 52 SET preserved the private native clipboard. | The tested query produced no clipboard response. The following DSR returned the expected bytes. |

The shared engine clipboard admission tests verify separate pending effects, an eight-query FIFO, a 100 KiB decoded text bound and rejected visual-spoofing text. Platform clipboard reads and writes remain host responsibilities. [Native Aether policy receipt](evidence/aether-x11-default-osc52-receipt.json)

An explicitly authorized Hosted OSC 52 empty SET emits a clear effect. GTK
releases its local CLIPBOARD ownership and preserves a different X client's
selection, matching the measured XTerm 372 behavior. Private GTK/PTY cases
cover local and foreign ownership with write authority enabled or denied,
plus the independently refused read query. Authorization refreshes retire
partial and queued clear effects. The receipt covers CLIPBOARD.
[Empty SET ownership receipts](../benchmarks/osc52-empty-20261211/provenance.json)
