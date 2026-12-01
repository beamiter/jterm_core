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
| Dynamic colors | Hosted publishes the active color state and revision independently of raw cell values. | Native color updates go through the Ember profile and trigger host paint effects. | Frost applies its native OSC color rules and paint effects. |
| Synchronized output | First begin holds publication for up to 250 ms. Mode queries use the same watchdog boundary. | Begin refreshes the one-second native timeout. Timeout takes effect after the one-second boundary. | First begin sets the one-second native deadline. Timeout takes effect at the one-second boundary. |

The native differences preserve existing user behavior until a dedicated standards correction has independent expected bytes and tests. The main witnesses are [reset](../../crates/jterm_engine/src/native_reset.rs), [alternate screen](../../crates/jterm_engine/src/native_alternate.rs), [geometry](../../crates/jterm_engine/src/screen.rs), [query vectors](../QUERY_CONFORMANCE.md), [title policy](../../crates/jterm_engine/src/titles.rs), [color policy](../../crates/jterm_engine/src/colors.rs) and [synchronized output](../../crates/jterm_engine/src/synchronized_output.rs). The corresponding plan cases are JTC-VT-003, JTC-VT-005, JTC-VT-007, JTC-UNI-002, JTC-HIST-002 and JTC-RES-002.

All three Kitty profiles bound each screen's keyboard stack to 32 entries
and drop the oldest entry on overflow. The native PTY receipts cover
negotiated queries, repeat, release, associated text, screen changes and RIS.
[Five-product keyboard evidence](execution-2026-12-01.md#jtc-in-001-on-native-gtk-x11)

## Unicode and copy contract

Hosted and Ember use the Ember UTF-8 replacement policy. Bounded Frost keeps
its complete-malformed-sequence grouping and produces one replacement for a
truncated prefix interrupted by ESC across all feed partitions.
[UTF-8 input and recovery vectors](../PARSER_CONFORMANCE.md#malformed-input-and-stream-boundaries)

At the inventory revision, the locked segmentation crate is `unicode-segmentation 1.13.3` with Unicode 17.0 tables. Column width comes from `unicode-width 0.2.3` with Unicode 18.0 tables and the terminal's default non-CJK width policy. The Hosted engine caps a retained grapheme cluster at 64 bytes. Font fallback and shaping consume the engine's column mapping. Hosted copy preserves stored UTF-8 bytes and uses row provenance to distinguish hard breaks, soft wraps and layout padding.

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
