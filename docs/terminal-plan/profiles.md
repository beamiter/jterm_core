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

All three Kitty profiles bound each screen's keyboard stack to 32 entries
and drop the oldest entry on overflow. The native PTY receipts cover
negotiated queries, repeat, release, associated text, screen changes and RIS.
[Five-product keyboard evidence](execution-2026-12-01.md#jtc-in-001-on-native-gtk-x11)

Hosted returns `CSI ? 997 ; 1 n` for a dark background and `CSI ? 997 ; 2 n`
for a light one. With 2031 set, a host theme update sends the same response
when it changes the effective background classification. OSC changes can
affect the next query. RIS clears the subscription. [Contour extension](https://contour-terminal.org/vt-extensions/color-palette-update-notifications/)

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
