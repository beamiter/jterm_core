# December 1 terminal plan execution

The shared release candidate is `b6838ae6baeb93700ba21f58455ef8c813328ec0`. The [family candidate manifest](family-candidate-2026-12-01.json) names all six Git commits and seven production lock graphs. Its source check compares committed manifests and lockfile digests against those identities.

```sh
python3 scripts/terminal-family-release.py --require-common-core \
  --verify docs/terminal-plan/family-candidate-2026-12-01.json
```

The candidate manifest describes source and dependencies. Native, package and publication receipts retain their own verdicts.

## Shared implementation

| Core milestone | Evidence |
| --- | --- |
| `a0b9e231` | Verified 14 capability families, 30 Appendix A cases, five production routes, exact source anchors and lockfiles. |
| `f70e5818` | Tested bracketed paste marker repair at every write offset. The real PTY returned the correct exit code and tail after an interrupted paste. The compiled terminfo gate compared the source, runtime entry and application-visible capability. |
| `d171b133` | Verified history search replacement in GTK under Xvfb. Additional engine coverage invalidates cached matches after clear and eviction. |
| `df3b981c` | Real Vim returned to the native surface using the same editor process and counted the compatibility reason. SimpleMotion selection and cancellation preserved the editor state and exact UTF-8 edits. |
| `1c93a776` | Added scope-aware benchmark configurations, raw-data capture and report verification for component experiments. |
| `b962aaeb` | GTK adapts viewport replacement to the monitor period. The isolated X11 witness rendered real PTY output and observed zero additional terminal preparations when idle. The headless display reported presentation feedback unavailable. |
| `e50510fc` | Reused exact frame wrap provenance in viewport capture and Find. Runtime tests verified the output mask before and after history transfer. The GTK conceal fixture verifies pixels after actual allocation. |
| `b6838ae6` | Added opt-in bounded hosted input FIFO diagnostics. The serial runtime suite passed 175 unit tests and one integration test with one terminfo case gated separately. |

The exact `df3b981c` component run passed 1,064 engine tests. An isolated X11 run passed 70 of 71 GTK checks at that revision. The one repeatable failure occurred while the conceal fixture attempted to snapshot an unallocated widget. The fixture fix in `e50510fc` passed four isolated runs with the same pixel assertions. A transient idle frame count and a missing xdotool dependency were recorded and investigated separately.

The independent engine tests passed on Rust 1.86. The Rust 1.89 core library run reported 2,072 passed, five ignored and two failures. The command-history test passed in a serial rerun. The application-server cgroup test repeated the same systemd scope attachment failure on both the current candidate and the original `95d6f9f` baseline on this host.

## Component measurements

E01, instrumented E01 and E06 each completed 10 process trials on a shared Linux host. The archive records the measured source tree, exact build and driver identities, per-trial distributions and raw samples. Parser and frame intervals use a same-process monotonic clock. These trials happened during other shared-host work.

| E01 2 MiB input, Ember bounded, 4 KiB chunks | Median of 10 trial medians |
| --- | ---: |
| ASCII | 1.160 ms |
| CSI with UTF-8 | 10.786 ms |
| Short DCS | 10.497 ms |
| Short OSC | 3.003 ms |

On the 120×40 E06 grid, query-only capture measured 0.255 µs and cursor-only capture measured 0.472 µs. Both retained the immutable text rows. The frame test reconstructed each delta and compared it with the captured full frame. The run uses the engine component and provides no renderer pixel measurement.

A separate release-profile comparison alternated 10 pairs of clean source commits `b962aaeb` and `e50510fc`. The probe reused cached frames at a fixed viewport, with an unwrapped fixture and a wide-character wrapping fixture. It checked the exact gap mask on every capture. The table reports nanoseconds per capture, using the median of trial medians across 20 batches of 8,192 captures each.

| Grid and fixture | Before | After |
| --- | ---: | ---: |
| 120×40, unwrapped | 92.60 ns | 76.19 ns |
| 120×40, wide wrap | 192.35 ns | 75.96 ns |
| 256×128, unwrapped | 144.11 ns | 76.10 ns |
| 256×128, wide wrap | 479.91 ns | 75.99 ns |

The comparison measures repeated cached view capture. It covers neither end-to-end paint scheduling nor display latency.

- [E01 and E06 raw samples, reports, source overlay and harnesses](evidence/component-trials-2026-12-01.tar.gz). SHA-256 `54b1bb2a56797da5dd3a03c5bc2631044ab79da9943180cb9b1d1a23169d776d`.
- [Viewport comparison fixture, build identities, locks and samples](evidence/viewport-capture-2026-12-01.tar.gz). SHA-256 `54971b981a6e956cb72c2b06dbba4e8b6f4248c0ec37eacd6b5c4e18f4792514`.

E05 ran 10 process trials and 3,000 history operations over 10,000, 100,000 and 1,000,000 input lines. The actual retained physical rows were 12,501, 21,111 and 21,053. Retained charges stayed within 8 MiB. The largest measured search-step thread CPU sample was 0.088557 ms. Whole-query CPU is tracked separately. The probe asserted exact Unicode copy bytes, source anchors, eviction and search cancellation.

E07 ran 10 process trials and 35,000 operations across parser/grid, frame capture and exact copy for seven public Unicode corpora. Rendering, font shaping and IME keep separate scopes.

- [E05 and E07 raw samples, build identities and driver](evidence/history-unicode-trials-2026-12-01.tar.gz). SHA-256 `9f4b996a2e1fc47048ddccaf26639bd5f236989127b694705c0b5b4f5ded8099`.

## Paired frame comparison

The E06 baseline and candidate snapshots share identical benchmark source and toolchain. Ten alternating pairs completed on the shared host. At 120×40, median per-trial frame capture p50 moved from 87 to 88 ns for queries, 141.5 to 139.5 ns for cursors, 806.5 to 803.75 ns for one-row updates, 668.75 to 646.5 ns for full scroll and 922.5 to 736.5 ns for region scroll. Alternate-screen capture moved from 3,629.75 to 3,925.5 ns. Rendered pixel and display receipts are tracked separately.

Archive SHA-256 `1048d674f875fb04383589b41db6f2393f24458c4b0150cd04f062918241d2e9`. [Raw observations, harness and build identities](evidence/frame-comparison-2026-12-01.tar.gz)

## Resource observation and continuation

A real 16-session E08 soak emitted raw data across 1,800 seconds. The final probe snapshot returned to two threads and four file descriptors, with frame, history and input charges released. The detached probe completed writing the observation after its outer runner received SIGTERM. The original exit status remains unavailable. The independent soak and remaining formal rounds are collecting under a new observed driver. The resumed rounds reuse the exact binary and independently validate the two initial successful rounds.

Archive SHA-256 `95dd5bb41012f8b732cd81cdd46f2f8eb89321384a0f413d4257e67eb742a869`. [Raw observations, harness and build identities](evidence/runtime-soak-raw-2026-12-01.tar.gz)

## Obsolete Vim9 viewport requests

The native wheel investigation found a typed scroll request rejected after its painted viewport became obsolete. The generic editor error banner reduced the terminal by one row, which triggered a second Vim view change and could switch the paint into compatibility mode. The bridge now sends the current full frame before completing that request with a typed viewport-change outcome. The Rust session retires the exact pending scroll without error chrome. Ordinary editor failures keep their existing error path. Vim still rejects scrolling against an obsolete source identity.

The real Vim wire suite passed 15 tests, including fresh frame ordering and unchanged source view after a refused gesture. The Rust Vim9 suite passed 158 tests, with two optional tests ignored in that invocation. Consumer binaries need verification at the new core pin.

## Two-pane Forge flood pilot

The E04 pilot completed 60 software X11 cells and 12,000 measured foreground keys. Each baseline/candidate arm ran ten trials for each ASCII, dense SGR and Unicode producer, paced at 1 MiB/s for 15 seconds. Both panes belonged to the same verified native Forge process. One baseline SGR calibration attempt stayed in the raw record. Repeating that cell with identical inputs completed the matrix.

Median per-trial p95 in milliseconds was 23.26 to 23.98 for ASCII, 15.94 to 25.87 for dense SGR, and 20.70 to 19.66 for Unicode. The formal rate-fraction and saturation rounds use longer producer intervals and separate resource timing. The complete trial and producer receipts preserve the shared-host load and scope.

The archive SHA-256 is `86ac597afa5a988a3393c68a88725397198a8bd753745c7896bfc9c38c07f630`. [Raw Forge pilot evidence](evidence/forge-flood-pilot-2026-12-01.tar.gz)

## Matrix controller interruption

The isolated Forge DSR recovery probe rejected a concurrent operator. After
SIGTERM stopped the first controller, the second controller observed the
same Docker container, collected its exit code 0 and kept the result as
attempt zero. The first process exit, unchanged container ID, complete raw
samples and artifact digests are recorded in the archive.

Archive SHA-256 `f14431b68680ef3233b435fffd4a8abaa089d259de6413959ef4bf8e1ab4dc5e`. [Raw Forge recovery evidence](evidence/gtk-matrix-interruption-2026-12-01.tar.gz)

## Appendix A engine receipts

The b7154e35 engine passed the implemented UTF-8 vectors and the Hosted mixed stream, reply-order and deferred-wrap vectors on Rust 1.86. The recorded receipts bind the readback to the compiled test binaries and handwritten expectations. The latest family record verifies the packages that use this core. [Byte-stream family validation](family-byte-stream-validation-2026-12-01.md) [Engine receipt directory](evidence/appendix-a-l0-2026-12-01/)

## Aether software readback and Ember rendering

The Aether series completed ten paired rounds at 120×40 with 1,000 measured
keys per arm in each round. Median per-run p50 moved from 29.911 to 30.120 ms.
Median per-run p95 moved from 47.011 to 47.284 ms and p99 from 47.962 to
55.213 ms. These timings use X11 software readback and the recorded shared
host load. The physical presentation gate remains open.

The instrumented Ember E07 probe observed a scale-specific fallback from
combined-row text shaping to per-cell alignment. The three CPU-only trials
retain the selected fonts, cell metrics, source and probe hashes. The
conditional fallback identifies an optimization candidate.

A later isolated Ember native run passed the full workbench scenario for
the 7de30d02 binary. Its observer waits for the existing wide-cursor threshold
and reads the same close-dialog frame at 3× scale. The release retains the
earlier sampling and observer failures. The isolated fixture cleanup
verified the user-independent host processes had exited.

Archive SHA-256 `7b1f0a64a84d12e65b41ea93f23c2109156d7195113e29c1bcdc54c0c5498af3`. [Raw timings and native receipts](evidence/dec1-software-latency-and-ember-native.tar.gz)

## Control-string limits and wire replies

The framing suite now exercises cap-minus-one, cap and cap-plus-one for OSC,
DCS, APC, SOS and PM. It checks cancellation, the OSC BEL recovery path,
unterminated EOF and the independent APC abort count. Two Linux tests then
launch an actual PTY child and verify ordered raw replies. The child observes
one legitimate CPR per discarded over-limit string, followed by a separate
mixed CPR, OSC color and DECRQM exchange.

[Fully hashed framing and PTY receipts](evidence/appendix-a-stream-2026-12-01/)

## Frost production byte-stream correction

The old Frost release returned CPR column 3 for a single PTY write containing
the interrupted UTF-8 prefix and column 2 for separated writes. The corrected
Frost production binary at 3fdc3e35 returns column 2 in both conditions. The
exact package passed installation, upgrade and rollback.

The E01 comparison includes ten trials per arm, on commits 1637f776 and b7154e35
with comparable toolchain and harness identities. The eight bounded Frost
median ratios range from 0.976 to 1.023 across the recorded ASCII, CSI/UTF-8,
DCS and OSC workloads and chunk sizes. Raw samples and shared-host load
observations remain available.

Archive SHA-256 `8d4a8f667a4c5c72649448507ba02f53c22b7d66a73ac5de7c83118089f26bc7`. [Frost native wire and E01 raw evidence](evidence/frost-byte-stream-and-e01-2026-12-01.tar.gz)

## Ten observed real-PTY resource rounds

The real-PTY E08 series passed ten rounds with observed exit code 0. The
separately archived interrupted round retains its unverified exit status.
The ten completed rounds include 5,108 raw samples, 80 phase intervals of
at least 60 seconds and 1,000 create-close cycles. The 64-request
configuration records 32 active PTYs and 32 explicit capacity refusals.
Closed states recovered the two-thread and four-FD baseline with zero
retained history, frame or input charges. Each recorded idle interval
had zero additional wake callbacks.

Peak sampled probe RSS was 202,416,128 bytes and peak PSS was 199,664,640
bytes. The experiment records the fixture-process sums in their own fields.
The standalone 30-minute soak passed separately. Frontend and graphics
resource coverage remains open.

Archive SHA-256 `be4290995898bfe853a03697f99cfe1fe4f7e23bf1fc2573e541d33b6273e4b9`. [Combined E08 evidence](evidence/runtime-e08-ten-rounds-2026-12-01.tar.gz)

## Anvil window-resource smoke

The prior staged Anvil 90e70e82 build completed mapped idle, mapped output,
hidden output and restored idle in a private software X11 window. Each
phase lasted two seconds. The fixture recovered a distinct latest frame,
recorded live per-PID resources and observed normal application and container
exit. XDamage observed no notifications in the sampled quiet intervals.
Per-owner GTK drop timings were unavailable in this smoke.

Archive SHA-256 `ac71cc03591b4f2d79d4c568289257e26f096ff68567f495bced3d18cbf0f064`. [Anvil window smoke observations](evidence/gtk-window-resource-smoke-2026-12-01.tar.gz)

## Aether helper across non-loopback OpenSSH

The helper extracted from the d68e1b86 package passed against OpenSSH 9.6p1
over TCP on an internal Docker network. Client and server used distinct
network namespaces on one host and a pinned host key. Four relay attachments
verified the same PTY shell after transport loss, 581,632 detached output
bytes and the detached CPR. Snapshot recovery survived the loss of its
first reply. A stale attachment could neither acknowledge, write nor
close. A fresh read-only attachment saw the recovered output and closed
the owned PTY. The initial fixture's account-key installation refusal is
retained. The full ordinary-OpenSSH frontend journey remains open.

Archive SHA-256 `ad064b87fad8fdbe901b7544b00e50b63f9895396e4568f4ac0e875a75905395`. [Raw TCP and helper observations](evidence/aether-ssh-network-namespaces-2026-12-01.tar.gz) [Appendix A receipt](evidence/aether-ssh-network-namespaces-receipt.json)

## Anvil 60-second window-resource observation

Anvil 90e70e82 at shared core 1637f776 completed four separate 60-second
phases under private software X11 on CPUs 30–31. The archive retains the
normal app and container exits and 233 process-tree samples. The frontend
held 21 FDs and 41–42 threads. Peak sampled frontend RSS was 179,212,288
bytes. Hidden-output RSS held at 179,212,288 bytes and restored-idle RSS
held at 177,233,920 bytes. The latest distinct frame was available after
restore. Shared-host PSS fluctuations are retained alongside RSS.

The independent XDamage positive control could not authenticate to the
private display. The zero notifications in quiet intervals are retained as
raw counts. GTK per-owner timing, GPU and shaping cache ledgers, and
physical presentation still require evidence.

Archive SHA-256 `b0978e94f20337d6b40d186877e173ce1558a1e6ff44d6a9d9b59d016118dffe`. [Full-duration Anvil process observations](evidence/anvil-window-resource-formal-2026-12-01.tar.gz)

## UTF-8 and native Ember clipboard acceptance

JTC-UNI-001 is complete at its prescribed L0 level. Hosted now has literal
expectations for overlong and invalid scalars, encoded and raw C1, an empty
final feed and a fresh isolated continuation after reset. Both bounded
native parsers have independent vectors, and the exact Frost PTY wire
regression passed. [Hosted UTF-8 completion receipt](evidence/appendix-a-l0-2026-12-01/jtc-uni-001-hosted-final-receipt.json)

Six native OSC 52 probes passed independently on Ember 7de30d02 and d5fd8bb6.
They cover four read/write flag combinations, a 1.2-second authorized
selection delay and a close while the query is pending. The pre-existing
peer received zero delayed bytes and continued processing CPR. The compact
archive preserves raw wire results and separates these observations from
the earlier replacement setup and overdue-value refusals. Quotas,
revocation and the remaining host policies stay open.

Archive SHA-256 `a724c1432b4ea6e910c367c1cc527f022291954d3107adf508a5c64933eeb358`. [Compact native clipboard evidence](evidence/ember-native-osc52-2026-12-01.tar.gz) [Exact current Ember receipt](evidence/ember-native-osc52-receipt.json)

## Hosted synchronized output over a real PTY

Six runs verified ordered CPR and a set DECRQM response while the runtime
withheld intermediate viewport publication. A repeated hold survived resize
and the watchdog released the latest resized content. The next DECRQM
reported reset. Later output, RIS and the drained child exit each advanced
the observed viewport. Native frontend coverage remains open.
[Hashed runtime test and wire receipt](evidence/appendix-a-stream-2026-12-01/jtc-vt-007-hosted-l1-receipt.json)

## Native Wayland scale 2 and first formal E04 tranche

Four scale-2 runs on the exact b7154e35 Anvil and Forge product builds
passed. The ordinary and shared-runtime routes verified reflow, IME cursor
rectangle, exact UTF-8 commit, clipboard and pointer copy, and focus transfer.

The formal E04 series on Forge 67bf7834 completed its first five paired
ASCII rounds at 25% of the pinned baseline output rate. All ten trials
exited successfully. All 10,000 software-pixel samples fell inside their
respective 60-second producer intervals. The evidence includes lossless
sample CSV and frozen drivers. Full pacing collection continues.

Archive SHA-256 `6ff6f81a473c810251b0f840a7c9b86a2701ab2f0be4f356ffc13337ebcefe5a`. [Native scale-2 and first E04 raw samples](evidence/wayland-scale2-and-e04-first-paced-2026-12-01.tar.gz)

## Calibrated X11 damage observation

The short run on the current cb495e7a Anvil build obtained separate
positive notifications from the owned X11 window and the private display
root during the initial and restored marker transitions. The same
observers recorded zero coalesced notifications during the sampled settled
intervals. These observations describe XDamage events. Full-duration
current-build collection, per-owner GTK counters, cache allocations and
physical presentation remain open.

Archive SHA-256 `1b0ac927a1554eff2230565a9e45db0890ac8ed21265a0f757df6dc541dafb77`. [Calibrated short-window observations](evidence/anvil-window-resource-calibrated-smoke-2026-12-01.tar.gz)

## Native mixed-query wire acceptance

JTC-VT-003 is complete at L0 and L1. The exact Ember d5fd8bb6 and Frost
3fdc3e35 releases returned the same independently specified 58-byte stream
to an actual child through their native X11 panes. Both whole and
partitioned writes preserved ordered CPR, queried the newly set color and
reported the current mode before and after an unsupported set. The
unchanged final CPR and a bounded read for extra bytes constrain
unintended effects. The archive also retains an Ember Xvfb setup failure
before the successful replay.

Archive SHA-256 `5243cfc3fb2a5fa762100064deed2f5f57436d9f01e88f73f337e2c50c407f52`. [Native wire fixtures and replies](evidence/native-mixed-ordered-replies-2026-12-01.tar.gz)

## Native over-limit strings and APC ownership

JTC-VT-002 is complete at L0 and L1. The exact Ember d5fd8bb6 and Frost
3fdc3e35 release panes discarded over-limit OSC, DCS, APC, SOS and PM on
actual PTYs. The child observed only the legitimate CPR at column 4 for
each input. A separate Kitty fixture verified that CAN, SUB and overflow
discard the pending upload. Every attempted placement of an abandoned
image returned ENOENT. The previously placed control image survived and
a new multi-part upload succeeded. The six private detached fixture hosts
were reaped after their child counts reached zero.

Archive SHA-256 `12f5f176da08d12df6dab824398b7fb2a558b67ccb485092f23ac741d87551f0`. [Native framing and APC reply evidence](evidence/native-overlimit-and-apc-2026-12-01.tar.gz)

## Current-build calibrated Anvil resource trial

The cb495e7a binary at core b7154e35 completed all four 60-second
window phases and exited cleanly. The observers recorded successful
calibration transitions and no coalesced XDamage events during the
settled phases. The 233 live censuses recorded peak frontend RSS
178,864,128 bytes, 21 FDs and 42–43 threads. The witness accepted
3,873,937,316 bytes into its PTY. The mapped workload repeated the same
visually settled lines. Parser-consumed byte equality, GTK wake counts,
cache/GPU allocations and physical presentation still require their
own measurements.

Archive SHA-256 `9001326e151bd2928ccfa396bcf13e21d12c846ff1b9d48a97543e6bc1548672`. [Full current-build resource samples](evidence/anvil-window-resource-calibrated-formal-2026-12-01.tar.gz)

## Controlled GTK search cancellation

The b7154e35 GTK search module ran with actual GTK widgets and GLib event
delivery, paired with the real bounded engine search. The fixture controls
the pane-response seam to deliver an older response before and after a
newer result. Both orders retained current search ownership and selection.
Cancelling before the next bounded dispatch and hiding while a result
was pending also passed. Removing the production post-await generation
guard made the first stale-response check fail as expected. Real native
worker scheduling and session transition coverage remain open.

Archive SHA-256 `7ce40435faadb0648c5706ad1958e5a2b67e6b89544aa42a1c63853b8ca2c1d8`. [Reproducible component execution and negative control](evidence/history-search-generation-contract-2026-12-01.tar.gz) [Hashed receipt](evidence/jtc-hist-004-gtk-cancellation-l0-receipt.json)

## Current-build calibrated Forge resource trial

Forge 07bd2523 with core b7154e35 completed idle, mapped output, hidden
output and restored idle in four intervals exceeding 60 seconds. The
ownership census retained 234 samples. Frontend RSS peaked at 173,957,120
bytes, with 20–21 FDs and 35–36 threads. Both marker calibrations returned
positive owned-window and root notifications. The latest frame was visible
after restoration, and both the frontend and the container exited cleanly.

The witness accepted 3,694,980,516 bytes into the PTY. Settled XDamage
counts were zero while the viewport repeated visually identical lines.
Changing-output rendering costs, parser-consumed byte equality, GTK
wake counts, cache/GPU charges and physical presentation require separate
evidence.

Archive SHA-256 `eb138c7baf207298026ba352ec84d73715164dbbe9aec597d8708f11a0329239`. [Forge resource samples and identities](evidence/forge-window-resource-calibrated-formal-2026-12-01.tar.gz)

## Deferred wrap and origin margins

JTC-VT-004 is complete at L0. The three engine profiles passed literal
3×5 screen, cursor and wrap-latch checkpoints. CR, LF and CUP clear or
redirect the latch as expected. Hosted retains the right-column flag
through a disabled-wrap overwrite. Ember and FrostLegacy clear it. The
restricted-bottom-margin wrap preserved the row outside the scrolling
region. The Rust 1.86 all-target engine suite passed 1069 tests.
[Engine logs and per-profile receipts](evidence/vt004-wrap-2026-12-01/)

## Aether software tail timing stages

The twenty earlier X11 trials retain 20,000 same-clock input-to-pixel
stage records. Comparing the median of the ten per-run quantiles, the
post-flush p99 was 42.38 ms before and 48.60 ms after the pin change.
Witness write p99 stayed near 0.14 ms. Total p99 was higher in six of the
ten matched pairs and the median paired change was +0.515 ms. The
median of the individual baseline p99s was 47.96 ms and the equivalent
candidate statistic was 55.21 ms.

The measurements locate most of the longest event delays after the PTY
witness flush. That interval still combines the output handoff, desktop
rendering and XGetImage observation. The engine and runtime production
source and Aether web/backend source were unchanged between the two
recorded builds. Additional timing inside that downstream interval and
physical measurements remain open.

Archive SHA-256 `7e21fabcb29d40c4ed346c1341ab6cc03b5e5abbe724d07efd88e17538b2dcf3`. [Reproducible stage analysis](evidence/aether-e03-latency-stages-2026-12-01.tar.gz)

## Frost provider-lock follow-up

The independently advanced Frost master retained the shared core pin.
The exact locked build, native workbench, whole/split wire proof and
isolated upgrade/rollback are recorded in the new family validation.
[Updated source and package evidence](family-frost-provider-validation-2026-12-01.md)

## Native Forge retained-history cancellation

Two fresh exact Forge 07bd2523 runs used the shared ordinary terminal
under private Wayland. A real PTY produced output throughout. A pending
query was replaced with a Unicode query, cancelled, and repeated with
an exact result. Selection stayed stable during the continued output.
The Wayland clipboard and paste into the original PTY agreed byte for
byte.

A separate native run cancelled the modal search before switching to a
distinct PTY. The destination query stayed blank for two seconds while
the old session continued producing. Only the destination received its
paste. Returning to the original PTY recovered the exact archived
selection through a new search. Response-order control is documented
in the earlier separate component experiment.

[Repeated native search runs](evidence/forge-wayland-history-search-2026-12-01.tar.gz) [Native session-switch journey](evidence/forge-wayland-history-sessions-2026-12-01.tar.gz)

## PTY exit tail, launch failure and attachment close

The Rust 1.89 runtime suite passed 179 default tests and the separately
marked ncurses entry check. The exact launcher tests distinguished
working-directory, exec and adoption failure from a real child exit
127. Real-session tests covered TERM, a retained over-70 KiB tail and
reaping, with a separate ordered-output check for the explicit tail cap.

The four GTK prepared PTY integration tests passed. The added case
suspends the first view callback, lets its real child exit, then closes
the view before the queued exit can publish. The stopped view received
no extra bytes or exit callback. A second real PTY kept its identity,
accepted its own token and returned exit 23. Both original process
directories disappeared. Eight repeated race executions also passed.
[Runtime and prepared PTY receipts](evidence/exit-tail-close-2026-12-01/)

The same L1 gate passed again at release core `12644b1b`. The real
TERM-resistant shell and its separate background process group were
stopped, and the wait-owner integration observed independent real exit
statuses. The ordered tail tests preserved output before the exit and
reported an explicit read failure or 1 MiB tail cap.

The five current products verified their native teardown paths. Ordinary
Anvil and Forge closed their windows and reaped the exact child. Ember
received the last clipboard effect and kept the peer PTY usable across
active and hidden cases on both X11 and Wayland. Frost displayed its
last gated write on Wayland Vulkan before natural exit and reaping.
Aether retained its last local frame. The packaged Aether desktop and
helper also recovered read-only exit output over verified OpenSSH in
distinct network namespaces and reaped the remote PTY.
[Current PTY, native application and OpenSSH receipts](evidence/res005-native-and-pty-exit-2026-12-01.tar.gz)

## Native mixed terminal stream partitions

JTC-VT-001 is complete at L0. The Hosted fixture is joined by exact
Ember and Frost TerminalState executions. Each native fixture checks 15
prefix states through whole feeds, 304 two-way splits, one byte per feed
and 100 deterministic partitions. Each recorded 3,588 comparisons.
The separate literal oracle checks effects including cursor and wrap,
colors, grapheme and scalar policy, history, restored screen and replies.
The sealed Ember witness also preserves the legacy blink expectation
failure and the narrow expectation update based on the documented
cursor style. The native scalar, mode and tab defaults are recorded.
[Native app receipts and drivers](evidence/vt001-native-stream-2026-12-01/)

## Hosted wide-cell editing and copy

Fourteen Hosted vectors verified wide-glyph head, tail and adjacent
editing with linked CJK, a joined emoji and a combining mark. The tested
operations cover overwrite, insertion, deletion, rectangle fills and
left/right scrolling. Shrink and expansion preserve only valid complete
glyphs and their annotations. The result survived delta reconstruction
and its archive copy matched exact UTF-8. The native profile matrix remains
open. [Hosted wide-cell receipt](evidence/uni004-wide-edit-2026-12-01/)

## Calibrated Aether WebView marker timing

An instrumented run on the exact Aether 6c3b0ae7 and d68e1b86 builds
matched the PTY witness marker, local Tauri Channel delivery and first
Canvas color fill. Initial setup failures recorded Canvas fill calls
without a visible pixel. The failure snapshot locates the left edge
of the canvas at −373 CSS pixels after the long setup command.
That places all witness columns outside the visible pane.
The new driver resets the pane scroll offsets and asserts the screen
rectangle before every measurement. The original failed observation is
preserved.

The two matched rounds captured 800 measured events. Every visible
color transition followed a distinct Channel delivery. Channel arrival
to first Canvas marker fill had a browser-clock p99 of roughly 1 ms in
all four trials. Native X11 input-to-readback p99 was 30.36–30.84 ms.
These opt-in observations cover distinct clock intervals. Canvas fill
and software readback give no physical presentation timestamp.

Archive SHA-256 `1fc33d02f8e6f8390f31d06d8b8ccd61668c71243cf84921ea2b641e74427ae2`. [Calibrated driver, failures and raw timings](evidence/aether-webview-channel-stages-2026-12-01.tar.gz)

## E04 interim rate-fraction evidence

Six formal half-matrix jobs completed on the previous exact Forge
comparison. All 60 trials have observed exits, verified artifact hashes
and 1,000 inputs inside their recorded 60-second producer interval.
The completed subset covers ASCII at 25%, 50%, 90% and saturation, plus
SGR at 25% and 50%. The largest candidate p99 in those completed trials
was 33.09 ms. The remaining rate/workload rows stay active.
[Interim source identities, raw hashes and per-trial quantiles](evidence/e04-sixty-trials-interim-2026-12-01.json)

## Native Wayland key negotiation

The exact Anvil and Forge b7154e35 builds passed 160 literal PTY byte
vectors across ten ordinary, shared-runtime and structured routes.
The fixture verifies repeated held-key events, release, associated
text, alternate-screen stack isolation, 32-entry overflow, pop and RIS.
A real US keymap supplies the Shift+A vector. Earlier observer outcomes
retain the distinct expected-default, missing-keymap and compositor
environment setup failures. The normal Wayland workflow now checks
all five routes per product and retains raw per-case JSON.

Archive SHA-256 `a4ee5dfb29190cd2fb63e7d7e57c8081ee4169b06c4d0e786912c17b04bc9a04`. [Fixture sources and raw key matrix](evidence/gtk-wayland-keyboard-protocol-2026-12-01.tar.gz)

## Native WebKit raster and recovery

Ten exact Aether d68e1b86 processes ran the current decoder and renderer
on a 120×40 grid at scales 1, 1.5 and 2. All 240 comparisons matched
the fresh full-reference Canvas RGBA bytes. Query-only frames reused all
40 rows without issuing drawing calls. Cursor-only frames reused all
40 rows. A single wide/style edit retained 39 rows. Region and full
row moves retained immutable source rows, with actual image-copy calls
at integer scales. A stale or invalid update left the raster untouched.
A fresh alternate-layout frame then published normally.

This experiment executes the decoder and renderer inside the native
WebView. The live ACK and transport backpressure gates remain separate.
The initial negative fixture omitted a required link definition in a
changed row. That rejection is retained.

Archive SHA-256 `bb1e756e24904754b2be9dd4f0d6075f2e1c9e1d125c43e9152f6e06390d2698`. [Ten native pixel-comparison runs](evidence/aether-webview-exact-raster-2026-12-01.tar.gz)

## Native synchronization and Frost reset finding

Exact Ember Glow and Frost GL builds held their committed A pixels while
a real PTY received the live cursor reply. Explicit release published B.
A repeated begin delayed Ember publication to about 1.638 seconds after
the first begin. Frost published at about 1.038 seconds. A later close
left the newer C frame byte-identical.

Separate native tests verified resize hold in both profiles and immediate
RIS release in Ember. The Frost f95495fe fixture parsed the post-reset
text and continued returning DSR while its committed A pixels remained
held before the old watchdog. Its reset had already cleared mode 2026.
These results are recorded alongside the Frost Vulkan startup capture
failure. The GL path observed the exact native behavior above.

[Watchdog and PTY evidence](evidence/native-sync-watchdog-2026-12-01.tar.gz) [Resize and RIS evidence](evidence/native-sync-resize-ris-2026-12-01.tar.gz)

## Ember sealed migration witness follow-up

The exact Ember candidate passed all 14 fragmentation tests after
correcting the sealed historical witness expectation for the documented
DECSCUSR blink bit. The production source pin is unchanged. The new
product commit, native desktop replay and package transition are
recorded in the current family validation. [Ember follow-up stage](family-ember-witness-validation-2026-12-01.md)

The Wayland workflow also runs two deterministic fixture checks for
private compositor environment propagation and retention of a failed
physical keyboard client's stderr. The archive retains the verified
YAML, shell, pinned protocol identities and successful two-client and
three-client fixture builds. [CI fixture verification](evidence/gtk-wayland-keyboard-ci-2026-12-01.tar.gz)

## Frost RIS publication correction candidate

At f95495fe, the exact facade parsed the RIS suffix and answered DSR
while retaining the obsolete hold and its timer. The same native window
held the old A pixels. Candidate 4adb5bba retires the hold after the
existing reset and history processing. The new literal test passed
every two-way split of RIS plus its replies. The expected active mode
changed in the frozen reset comparison. The original parser and native
watchdog oracles passed. Production build, native replay and package
validation follow this candidate independently.

[Candidate and previous-version evidence](evidence/frost-ris-candidate-2026-12-01/)

## Published Frost RIS correction

Frost 4adb5bba published the current C frame 40.009 ms after RIS,
clearly before the previous watchdog. It also passed the repeated-begin
one-second timing policy, exact PTY replies, resize, late end and clean
close. The exact workbench and package transition passed and the new
master is recorded in the current family manifest.
[Release record](family-frost-ris-validation-2026-12-01.md) [Current native receipt](evidence/jtc-vt-007-frost-corrected-ris-native-l2-receipt.json)

## Opt-in production GTK text measurement

The exact Anvil cb495e7a build completed 30 instrumented phases in the
software Cairo backend. The measured selected font faces include the
verified JetBrainsMono primary, Noto CJK and an emoji fallback. The
unmodified runtime image lacked the declared readable CJK fallback, so
the new scoped fixture records the bundled font bytes and actual resolution.

All seven repeated same-text phases recorded zero observed shape and
glyph-paint calls. Six of seven forced repaints issued actual Cairo
glyph calls without a new observed HarfBuzz shape. Rewriting the same
text with a changed foreground renewed shaping. The experiment archives separate whole-process
call counts, durations and bounded font metadata. Private cache hit/miss,
retained allocation, GPU and physical timings remain open.

The first observation's font changes rewrote saved window keys.
The current driver changes only the font line for the repeated trials.
Archive SHA-256 `595777afaab6c36e0e0d79fbe18b614f0cc5927abc6677759bf383303458d378`.
[Production trace and ABI checks](evidence/e07-production-glyph-counters-2026-12-01.tar.gz)

## Alternate screen, resize and reset matrix

JTC-VT-005 passed the L0 and L2 gates. The five exact staged products
each passed 25 native checkpoints on a real PTY and private X11 display.
They covered all four DEC mode selectors, repeated entry and exit,
distinct saved cursors, separate keyboard contexts, window resizing,
DECSTR and RIS. Native profiles retained their inactive keyboard context.
Hosted frontends with native reporting retired theirs at exit. The L0
checks verified the hidden primary archive was retained through the
alternate session and that the independent save slots worked.

The first Hosted observer expected the native keyboard policy. The
Aether resize diagnostic showed that all 25,344 marker pixels remained
in the Canvas while a scrollable ancestor clipped their display.
The calibrated viewing position exposed the unchanged marker and the
full replay passed. Both original observations and exact replay inputs
are retained. [Native matrix and L0 receipts](evidence/vt005-alternate-2026-12-01/)

## Native wide-cell edit acceptance

JTC-UNI-004 is complete at L0. Both exact native facades passed twelve
literal head, tail and neighboring-cell overwrite, insertion and deletion
vectors, plus their rectangle, scroll and resize cases. Each profile had
144 independently checked metadata cells. The copy tests verified the
selected physical padding and that wide tails could not duplicate text.

The native policy differences are explicit in the evidence. FrostLegacy
clears pairs at the edit boundary in the seeded head-insert and
left-neighbor-delete cases. Ember preserves a pair that can be moved
whole. A separate preserving-profile witness records the expected Frost
difference. Hover/link metadata, selected bytes, exact build identities
and existing region and copy oracle results are retained.

Archive SHA-256 `18541004a3b459f78c8caac5235ba99468f5ba9702ddbd7ff80f81704a2cc46f`. [Native wide-edit vectors and evidence](evidence/uni004-wide-edit-2026-12-01/)

## Repeated opt-in GTK glyph counters

Ten observed-zero-exit Anvil processes produced 300 observations with
the corrected font-only configuration edit. All 70 same-text requests
produced no observed shaping or glyph paint. Of 70 forced repaints, 69
issued real Cairo glyph calls without another observed HarfBuzz shape.
Each of the 20 font changes changed the actual PTY geometry.

The foreground variant clears and rewrites existing text. A pure
palette update is a separate experiment. The optional descendant census
covered 297 observations and explicitly marks three unstable samples
unavailable. The driver still rejects loss or replacement of the
production process identity. Earlier strict-census observer failures
remain in the archive, and the strict E08 resource census is unchanged.

Archive SHA-256 `c3447c4985371dee4cef664523aca458cf4eaa2709bf6af0dc88a731785248e1`. [All ten runs and exact source identities](evidence/e07-production-ten-trials-2026-12-01.tar.gz)

Ten additional Anvil processes measured seven corpora using a byte-exact
16-byte OSC 4 palette edit and a DSR acknowledgement. All 70 palette
edits visibly changed at least 3,960 reference pixels and produced both
shaping and glyph-paint calls. Median HarfBuzz calls ranged from 81 for
ASCII, Chinese and combining text to 2,019 for ZWJ sequences and flags.
The counters observe the whole process on a private X11 software display.

Archive SHA-256 `f8e5da62d2d9a13ed4b74706a6d526c5c61de16dde15d21907c6c6f48e115657`. [Palette-only inputs, counters and process receipts](evidence/e07-pure-palette-ten-trials-2026-12-01.tar.gz)

The isolated reuse candidate then passed 20 fresh processes with a six-second
startup settle and alternated candidate and baseline order. All 140 palette
edits visibly changed the reference pixels. Median HarfBuzz calls fell from
81 to 40 for combining text, 1,297 to 648 for emoji variants and 2,019 to
1,009 for ZWJ sequences and flags. Paired median HarfBuzz thread CPU fell
48.5–51.1% across seven corpora. The comparison measures interposed shaping
and paint work on software X11. Preparation cost and physical latency have
separate gates.
[Warmed native trials](evidence/p05-palette-warm-ten-pair-2026-12-01.tar.gz)

The startup-inclusive series showed an extra paint burst during some combining
trials. Separate counter and viewport traces place the sidebar change at the
session-host readiness timeout. All 14 corresponding reference and updated
whole-window images matched exactly in the trace comparison. The warmed
series used the same optimization across all corpora.
[Startup-inclusive trials](evidence/p05-palette-v1-startup-included-2026-12-01.tar.gz)
[Counter and viewport traces](evidence/p05-palette-causality-trace-2026-12-01.tar.gz)

The core now reuses materialized GTK text tags for palette-only changes
when the retained row and per-tag mapping are stable. Alias merges or
splits, selection, active caret/preedit, history and other rendering
changes fall through to the existing draw path. An exact latest-source
test passed 18 pixel and metadata comparisons, including protected linked
Unicode, foreground and background, decorations, hit testing and copy.
Ten optimized component processes measured 140,000 synchronous updates.
Median `present()` preparation wall time fell 56.7–72.4% across seven
corpora. That timer ends before the event-loop paint. The active source
passed 45 ordinary and seven private-display checks.
[Tested implementation and preparation data](evidence/p05-palette-tested-proposal-2026-12-01.tar.gz)
[Active source test evidence](evidence/p05-active-head-parity-2026-12-01.tar.gz)

The separate no-palette SGR 8 display test measured 139 ink pixels in both
the untouched GTK baseline and the candidate. The native product adoption
and the conceal result have separate verification records.
[Unchanged conceal baseline and candidate failure](evidence/p05-conceal-prior-baseline-2026-12-01.tar.gz)

An independent GTK 4.14.5 TextView matrix verified 126 draws with Cairo and
software NGL. Monochrome ASCII, CJK and text-presentation emoji respected the
tiny foreground alpha. Embedded color glyphs remained pixel-identical to the
shown glyphs, including on nonblack paper. The same 139-pixel result reproduced
in the untouched prior core. The result isolates the color-font draw path and
keeps conceal repair separate from palette reuse.
[Independent GTK Cairo and NGL observations](evidence/gtk-color-glyph-conceal-2026-12-01.tar.gz)

The conceal candidate `258a1068` kept the text and cell geometry while
suppressing color glyph ink. Exact Anvil and Forge builds passed Cairo and
NGL on the native shared-terminal route. All four candidate runs showed
398 changed pixels in the visible control and zero in the concealed sample.
The four published controls drew the same 398 pixels in both samples.
The component suite covered mixed Indic and Arabic, ligatures on either
side of a conceal boundary, selection, copy, palette and dense rows.
[Component tests and mixed-script controls](evidence/gtk-conceal-v3-component-2026-12-01.tar.gz)

The candidate stayed on its test branches after the cached-scene preparation
probe measured a 201.888 ms median for 24 rows of 120 concealed cells. An
isolated rectangle-union prototype reduced that fixture to 27.598 ms. Its
16-by-120 checkerboard median rose from 68.097 ms to 72.968 ms. Each median
uses three component samples and covers mask extraction, node preparation
and release, with GTK layout, rendering and presentation outside the measured
interval. The release gate still needs the multirow path to stay bounded.
[Exact product controls, package checks and component timings](evidence/gtk-conceal-v3-products-and-cost-2026-12-01.tar.gz)

Candidate `782de686` indexes the masks by row and shares the complete mask
within each native snapshot. The earlier bounds-pruning experiment changed
repeated ligature pixels. The complete-mask version preserved those pixels
and passed all twelve native Cairo/NGL checks and 49 non-display tests.
In the release-bindings component probe the full 24×120 and 64×240 hidden
scenes prepared in about 0.35 ms and 1.77 ms, respectively. The alternating
32×240 case still took 155–161 ms, chiefly querying native geometry. Its
performance gate remains open.
[Indexed core candidate](https://github.com/beamiter/jterm_core/commit/782de686f23046671415b184979d3d3e5e805d09)
[Full-mask correctness and completed cost probes](evidence/gtk-conceal-indexed-cache-2026-12-01.tar.gz)

## Frost transparent Vulkan presentation on X11

Exact Frost `fba3616` passed the full synchronized-output matrix in the newer
Ubuntu 26 Mesa runtime on the same Xvfb server. The transparent ARGB32 window
continued to use premultiplied Vulkan surfaces. The older runtime still showed
a black client and root window while the PTY answered DSR and Vulkan submitted
frames. Same-binary Wayland Vulkan and X11 OpenGL controls painted normally.

A minimal Iced control with the same locked dependencies also reproduced
the older-runtime difference between opaque and transparent windows. In the
transparent visual, the requested opaque surface mode was unsupported and
the advertised inherit mode still painted black. The mixed-library check
leaves the precise old-runtime dependency boundary open.
[Native runtime split, exact controls and raw window disposition](evidence/frost-vulkan-platform-split-2026-12-01.tar.gz)

Exact Frost `5e50cfd` subsequently passed the full native VT-007 run on stock
Ubuntu 24.04 Mesa 25.2.8 and Ubuntu 26.04 Mesa 26.0.8. Both runs retained the
transparent surface and premultiplied alpha. Their loader records identify
the stock Lavapipe library actually mapped by Frost.
[Ubuntu 24.04 receipt](evidence/jtc-vt-007-frost-vulkan-x11-ubuntu24-5e50-l2-receipt.json)
[Ubuntu 26.04 receipt](evidence/jtc-vt-007-frost-vulkan-x11-ubuntu26-5e50-l2-receipt.json)

Mesa 23.2.1's software Vulkan X11 code supplied depth 24 in two `PutImage`
requests for a depth-32 drawable. The first diagnostic reproduced X11
`BadMatch`. An unmodified Mesa source rebuild reproduced the black first
frame. The same build configuration passed after correcting the two depths,
with Vulkan and premultiplied alpha retained. The relative ICD package was
then extracted to a second directory and passed again with the expected
mapped-library digest and non-opaque alpha preserved in the repair controls.
The support package selects its own driver for the test process.
[Source patch, actual loader hashes and full legacy Vulkan receipt](evidence/jtc-vt-007-frost-vulkan-mesa-23.2.1-repaired-l2-receipt.json)

An injected time earlier than the original synchronized-output begin also
passed the shared Hosted, Ember and FrostLegacy clock checks. The current
Hosted real-PTY test passed with live replies during the hold, watchdog
publication, resize, reset and final exit. Together with the existing native
product receipts, these observations close JTC-VT-007.
[Current L0 clock and L1 real-PTY output](evidence/jtc-vt-007-current-clock-and-pty-2026-12-01.log.gz)

The E03 read-only DRM connector audit found 2560×1440 modes advertising
60, 120 and 144 Hz, as well as higher rates. Active-frame feedback and
calibrated optical latency remain separate E03 measurements.
[Connector timing inventory and probe](evidence/aether-palette-eva-delivery-2026-12-01.tar.gz)

The GTK trace opt-in now retains native input admission and prepared
frame identities alongside completed platform timing. The exact private
X11 real-PTY run recorded an accepted input and a subsequent frame with
its input revision, VT stamp and GDK frame counter. Xvfb reported a null
presentation timestamp. The 46 ordinary tests and one real-PTY display
check passed. The software result anchors the correlation method for the
separate physical feedback gate.
[Native trace and bounded-capture tests](evidence/e03-gtk-admission-frame-trace-2026-12-01.tar.gz)

The private Sway Wayland client on Xvfb returned three actual compositor
presentation receipts and one discard. These timestamps differed from the
GDK timing values. GTK 4.14 can fill the latter before the presentation
callback, so the opt-in trace records them as `gdk_timestamp`. The protocol
extractor preserves pending feedback and the unavailable clock ID. Exact
pairing of the visual input response, its window commit and its compositor
receipt remains an E03 gate.
[Wayland wire trace and decoded compositor receipts](evidence/e03-wayland-feedback-and-gdk-2026-12-01.tar.gz)

A second client queried the registry on the same private compositor socket
and observed `CLOCK_MONOTONIC` for presentation. This gives the prototype a
clock calibration for the recorded wire receipts. The complete visual-marker
association and the physical-output cohort are still open.
[Independent Wayland clock probe and raw timing](evidence/e03-wayland-clock-calibration-2026-12-01.tar.gz)

## Native Wayland paste under backpressure

Exact Anvil and Forge each passed keyboard and toolbar Paste against a
paused real PTY. The normal 50,400-byte clipboard input became one
normalized bracketed record followed by 64 query replies. The timeout
case observed a partial write, one repaired closing marker, an
accessible interrupted status and rejection of subsequent input.
A second focused terminal accepted its own exact bytes independently.
All four normal and four timeout runs are retained separately.

The native Wayland workflow exercises both entry points and uploads raw
wire bytes and diagnostics. The record also retains an original
toolbar-title observer failure and a launch-path setup refusal. The
live-timeout scope leaves explicit user cancellation and the remaining
adapters open.

Archive SHA-256 `5753cedaf03c2624049a799878c80367ba7eb1771ceda10c3d2d15a480ef104a`. [Probe sources and native wire evidence](evidence/gtk-wayland-paste-pressure-2026-12-01.tar.gz)

## Native synchronized output across the family

The three exact Hosted native products verified hold and live DSR,
explicit release, repeated begin, resize and RIS. The original watchdog
mode reset was observed before a hypothetical repeated-begin deadline.
The Aether test sampled the old native pixels concurrently after
confirming the actual new PTY geometry, then observed release and
final post-exit content. The ordinary Anvil and Forge views close on
natural exit. Their exact children were reaped and both applications
reported normal closure. Raw initial observer mismatches remain retained.

The current Ember Glow and Frost software Vulkan Wayland journeys also
passed resize, RIS, watchdog, late end and ordinary close. Frost GL on
X11 passed in the release evidence. A separate Frost software Vulkan
attempt on Xvfb reached a live PTY but did not paint its first baseline
marker. That specific combination remains open.
[Five-product native evidence](evidence/native-sync-five-products-2026-12-01.tar.gz)

## Shared GTK OSC52 source policy gap

Twenty-four literal observations across four exact Anvil/Forge
default/opt-in native runs confirmed no read disclosure and exact
following device-status replies. Malformed and decoded over-limit
writes left the fixture clipboard intact. The valid write was ignored
even with the documented opt-in, and the shared path did not return the
legacy empty read reply. These are retained acceptance failures for
the current shared runtime.
[Raw control, clipboard and wire data](evidence/gtk-osc52-source-policy-gap-2026-12-01.tar.gz)

## Shared-runtime OSC52 core gate

The core now emits a bounded clipboard write only under host opt-in.
The GTK delivery checks the exact view ticket, policy and mapping
revision. The path never reads the desktop clipboard. Accepted read
queries return an empty response in PTY reply order. The 100 KiB
decoded bound uses an encoded budget for the exact OSC52 prefix.
Generic OSC still has its original cap. Permission refresh retires
ambiguous and OSC52 prefixes while preserving unrelated partial title
and color commands.

The full Rust 1.86 engine suite passed 500 unit tests plus integration
suites. Native PTY tests observed literal empty read replies and
ordering. Serial GTK library tests passed 45 cases, with 30 native
display tests ignored in that invocation. The previous parallel GLib
ownership failure is retained separately. Exact rebuilt Anvil and
Forge passed the default and opt-in native Wayland checks.

Archive SHA-256 `0cfc587625e11b1bbb8391bf51869c0e969b21d15513bf8f78381dd7a1441f80`.
[Exact core sources and validation](evidence/gtk-shared-osc52-core-2026-12-01.tar.gz)

Exact Anvil and Forge also passed 45 literal controls each on private X11.
The native settings checkbox persisted each change and behaved like file reload.
Two independently owned real PTYs retained their own replies even when the
querying pane was unfocused. A standalone GTK 4.14.5 stack reproduced the
second-remap accessibility description omission. Reasserting the property
after map yielded all four expected generations in the minimal fixture.
[Native settings, isolation and GTK remap observations](evidence/gtk-native-osc52-x11-2026-12-01.tar.gz)

## Erase protection and retained Frost row ownership

The exact Frost release now resolves a moved completed-output range by
the same retained raw-row identities used by its collapse projection.
The original direct positions remain the fast path. Moved full
contiguous ranges passed. Deleted, overwritten, partial and separated
ranges failed closed, with captured output still available.
[Release and package validation](family-frost-line-origin-validation-2026-12-01.md)
[Independent pre-fix failures](evidence/vt006-native-baseline-2026-12-01.tar.gz)

The baseline GTK native startup resize exposed a separate loss of
DECSCA while reflowing the primary screen. The b7154e35 direct L0
fixture reproduced the loss only after resizing. The new core preserves
live proof bits alongside temporary reflow rows, preserving the legacy
archive codec. Root tests cover ordinary and hidden primary grids,
styled linked wide text, protected trailing blanks and a width-one
round trip. The full Rust 1.86 all-target gate passed 1,081 tests.
[Exact reflow sources and observations](evidence/vt006-protected-reflow-2026-12-01/)

Exact rebuilt Anvil and Forge passed all 13 erase and edit checkpoints
with a real 98×29 to 80×35 primary-grid reflow after seeding DECSCA. The
same native fixture reproduced protection loss on the previous Anvil.
Aether passed the same checks with an 80×24 to 100×29 PTY resize. Its
native command palette copied the surviving wide and decomposed
combining text byte-for-byte. The two initial copy observers and the
diagnostic snapshot button attempt are retained with the successful run.
[GTK native PTY and pixel observations](evidence/gtk-native-protected-reflow-2026-12-01.tar.gz)
[Aether native clipboard, build and package evidence](evidence/aether-clipboard-reflow-delivery-2026-12-01.tar.gz)

## Grapheme storage and native selection

Six Hosted engine fixtures verified original grapheme bytes, head and tail
metadata, cursor columns, neighboring cells, retained copy and history selection.
They covered whole, scalar, bytewise and every two-way input partition.
The exact Aether release then passed 18 native wire and clipboard observations.
All 15 selections starting on a wide tail copied its grapheme once and included
the expected next cell. A distinct painted color at the next cell established
the native row was ready before selection. The earlier premature clipboard
readback remains in the archive.
[Hosted oracle and native Aether observations](evidence/uni002-hosted-and-aether-2026-12-01.tar.gz)

Exact Anvil and Forge each passed the same 18 native column and clipboard
checks. In Ember and Frost, four fixture widths differed from the Hosted
oracle. For example, the cursor after `A👩🏽‍💻Z` reported column 9 in both
native scalar paths and column 5 in the Hosted paths. Each native scalar
release preserved six of 18 selection results byte-for-byte. The other
results used NFC or omitted a ZWJ or presentation selector. This leaves the
rich grapheme path open on those two renderers.
[Four additional native clipboard and pixel runs](evidence/uni002-native-renderer-matrix-2026-12-01.tar.gz)

The isolated native Ember engine route preserves original stable-width
graphemes across whole, scalar and byte partitions, through real screen
scroll and retained-history copy. The tests checked wide-tail suppression,
resize, erase, eviction and release of the retained history budget. The
decoder and archive prototypes leave width-changing placement and the
actual product renderer and selection routes open.
[Independent grapheme admission](evidence/p06-native-grapheme-admission-2026-12-01.tar.gz)
[Native Ember write, history and copy route](evidence/p06-ember-rich-history-route-2026-12-01.tar.gz)

The isolated Ember candidate then returned the expected CPR and exact fresh
clipboard bytes in all 18 X11 trials. The six grapheme corpora used whole,
scalar and byte writes to the real foreground PTY. Production Glow painting,
pointer hit testing and copy shared the original text retained in the
published viewport. The same binary in its default scalar profile returned
six exact clipboard results. Both runs used real pointer selection and the
application copy action.

The candidate remains opt-in. Full UTF-8 reaches Glow's text layout, and the
current ZWJ glyph records still require an independent joined-pixel check.
Rich mode currently uses the CPU painter. The configured WGPU path and the
Frost port remain open.
[Scoped route, exact build identity and 36 native clipboard records](evidence/p06-ember-rich-native-clipboard-2026-12-01.tar.gz)

An isolated `native-rich-pango` build shaped the joined `👩‍💻` as one glyph
and the unjoined reference as two. The actual Glow window matched all 177
opaque reference pixels. The configured WGPU window matched 173, with the
other four pixels differing by at most one channel value. Both native
windows passed all 18 exact CPR and clipboard trials. The WGPU renderer
draws the shaped result as a texture. Native glyph instancing and the
cache, resource and frame-cost gates remain open for this opt-in path.
[Actual window pixels, Pango reference and dual-renderer trials](evidence/p06-ember-complex-shaping-dual-renderer-2026-12-01.tar.gz)

The shared-engine candidate passed 1,101 tests across all engine targets
on Rust 1.86. The opt-in scanner and retained-byte APIs are available on
the candidate branch for exact Ember packaging and runtime trials.
[Shared-engine candidate](https://github.com/beamiter/jterm_core/commit/882cea85151d3909e829dc167d0945b97b5e4a93)
[Rust 1.86 all-target results](evidence/p06-ember-rich-engine-msrv-2026-12-01.log.gz)

The exact Git-pinned Ember candidate `f3d38d5b` built with `native-rich-pango`
and passed the 18 native clipboard and CPR cases again in each of Glow and
WGPU. The independent opaque ZWJ reference matched 177/177 Glow pixels and
173/177 WGPU pixels, with a maximum one-channel-value difference. The scalar
run of the same executable produced six exact clipboard results. The
candidate archive reproduced byte-for-byte and passed the clean install,
upgrade and rollback transactions. Its SHA-256 is
`0df3d2bd43e22cdbe53c125dd65b4966132d4a27c9b9cc83a693c7d23423ba7e`.
[Exact Ember candidate](https://github.com/beamiter/ember/commit/f3d38d5b9fc45150991ca0259c61375e5c5150fa)
[Exact locked build, renderer and package results](evidence/p06-ember-exact-git-candidate-2026-12-01.tar.gz)

Independent optimized component probes recorded 4,000 frames with four
initial raster misses per process. Warm median CPU preparation and draw
submission were 10.987 µs at 32×8 and 153.092 µs at 120×40. Eight concurrent
contexts stayed within each 32 MiB modeled budget. The renderer explicitly
refused excess admissions, and both budgets returned to zero after the
last owner dropped. In a separate two-window native run, the sampled
application PSS peaks were 186,672,128 and 259,926,016 bytes. These values
describe CPU preparation, modeled leases and sampled process memory.
GPU allocation and actual display timing remain separate measurements.
[Raw component cost and native process samples](evidence/p06-ember-rich-resource-measurements-2026-12-01.tar.gz)

Exact Ember candidate `a7323c24` passed six opt-in last-column VS16 growth
cases per renderer, spanning ordinary wrap and bottom-margin scrolling
under whole, scalar and byte writes. Each run returned the expected CPR,
the original UTF-8 clipboard bytes and the restored old-column text. The
three scrolling cases also copied the retained original history row. The
first runs stayed in the historical viewport after a copy. The passing
fixture explicitly returned to live output and verified a live marker
before starting the next case.
[Exact Glow evidence](evidence/jtc-uni-003-ember-glow-margin-opt-in-l2-receipt.json) [Exact WGPU evidence](evidence/jtc-uni-003-ember-wgpu-margin-opt-in-l2-receipt.json)

## Native OSC 8 activation and rejection

The exact packaged Aether binary sent one valid Ctrl-click to a private
GIO recorder. Hover only exposed the allowed target. A URI with credentials,
the file scheme, bidi and tab controls, and a target beyond the 2 KiB limit
left the recorder unchanged. Rewriting a previously linked run with plain
text removed its native hit target. The first extended fixture timed out
while typing the long value through WebDriver. The passing run sent the same
controls as a literal PTY byte fixture.
[Raw native link observations](evidence/aether-native-hyperlink-policy-2026-12-01.tar.gz)

## E04 complete first cohort

The first five matched pairs per tier completed all twelve Unicode,
SGR and ASCII speed combinations. The 120 exact trials and all
120,000 software samples were hash-verified, and every recorded input
fell within its producer's 60-second interval. None of the candidate
trials in this cohort exceeded the proposed 50 ms p95 or 100 ms p99
software targets. The second half continues on the same frozen
comparison inputs. [Per-trial measurements and original hashes](evidence/e04-first-half-verified-2026-12-01.json.gz)

## E04 complete paced collection and native interactions

All 240 paced trials completed. The verifier validated the baseline capacity
references, frozen tools, build receipts and the original 240,000 software
samples. Every key and pixel readback fell inside its 60-second producer
interval, and recomputation matched the reported quantiles. The highest
candidate trial p95 was 31.430 ms and the highest p99 was 35.286 ms. The
candidate stayed within the proposed 50 ms p95 and 100 ms p99 limits for
these controlled trials.
[Verified per-tier summary](evidence/e04-paced-summary-2026-12-01.json.gz)
[Frozen sources and capacity references](evidence/e04-paced-inputs-2026-12-01.tar.gz)
[ASCII raw samples](evidence/e04-paced-ascii-2026-12-01.tar.gz)
[Dense SGR raw samples](evidence/e04-paced-sgr-2026-12-01.tar.gz)
[Unicode raw samples](evidence/e04-paced-unicode-2026-12-01.tar.gz)

The separate native interaction matrix passed 24 trials across three corpora
and four rates, covering real two-PTY focus transfer, resize, retained history,
return to live input and controlled Ctrl-C during active flood. The additional
Unicode saturation repeats retained three baseline focus or stop failures.
The candidate completed all ten repeats and took up to 5.740 seconds from
synthetic Ctrl-C to stop. In that trial the producer returned within 7 µs
of observing SIGINT. The delivery delay remains under investigation.
[Native interactions, failures and observed signal timing](evidence/e04-native-interactions-and-stop-2026-12-01.tar.gz)

The opt-in GTK runtime timing summary now samples the reader event count,
unread bytes in the current owner chunk and reply-budget blocks. It records
frontend input and inspection lock durations separately from the worker
lock and drive. Rust 1.89 runtime tests and the exact GTK real-PTY fixture
verified the sample path and recorded the actual input lock timing buckets.
[Runtime and GTK sample-path evidence](evidence/e04-gtk-queue-and-lock-sampling-2026-12-01.tar.gz)

## E04 pre-admission delay under Unicode saturation

The isolated focus audit located a click outside the left terminal viewport.
The corrected native pane center and explicit pre-flood focus acknowledgment
delivered the first key to the intended PTY on the baseline, candidate and
diagnostic builds. Post-flood accessibility queries timed out or lost their
component proxy, including fresh traversals. Those attempts ended before the
measured Ctrl-C.
[Native focus acknowledgment attempts](evidence/e04-focus-readiness-audit-2026-12-01.tar.gz)

The instrumented Forge build recorded a 3,729.820 ms gap from synthetic
Ctrl-C to input admission, followed by 4.140 ms to observed SIGINT. In a
separate trial with right-pane ownership verified before starting the flood,
the same gap was 514.139 ms, with every input lock wait at or below 10 µs.
One inspection lock wait exceeded 132 ms. The diagnostic buckets and input
watermarks leave the specific blocked callback open. The candidate limits
the GTK observer to one pending update between main-context dispatches.
[Exact binary, input traces and recovered failure diagnostics](evidence/e04-pre-admission-delay-2026-12-01.tar.gz)
[Core GTK scheduling candidate](https://github.com/beamiter/jterm_core/commit/d6dc2dfdda0917d462d60f83d529bfcce0c827d7)
[Matched Forge candidate](https://github.com/beamiter/forge/commit/a0c0cc286d2940407c55ab8f5683413ffe2655da)

Ten matched saturation pairs kept the producing pane focused before sending
Ctrl-C. Seven baseline and five main-context candidate runs completed. Among
successful runs, the baseline median stop was 24.321 ms and the candidate
median was 3,510.389 ms. The five candidate timeouts remain in the same
archive. The main-context change stays on its candidate branch. A separate
candidate tests a bounded handoff when a frontend operation is already
waiting for the runtime state lock.
[All baseline and scheduling-candidate attempts](evidence/e04-main-context-candidate-stop-2026-12-01.tar.gz)
[Reader handoff candidate](https://github.com/beamiter/jterm_core/commit/24f7bf1463a13709364ecf7629359dbf641bb84b)

## E04 reader handoff under Unicode saturation

The reader handoff completed all ten native Forge stop trials in 12.774 to
23.007 ms, with a median of 15.662 ms. The baseline completed seven of ten
trials, with a 266.426 ms median and a 2,069.769 ms maximum among the seven.
Three baseline trials reached the eight-second stop timeout. Every attempt
verified the producing pane's input ownership before starting the flood. The
trials alternated executable order and recorded the producer's SIGINT time.
The measured interval covers synthetic key injection through exit from the
controlled flood loop. All ten successful candidate trials also reaped the
producer and returned input to the other pane.

The candidate yields the runtime lock to a waiting frontend operation between
reader drive cycles. The two executables use the same Forge sources with
different core pins. The archive includes the effective GTK source diff,
including the diagnostic status label change, and all twenty raw attempts.
[Matched recordings and build receipts](evidence/e04-reader-handoff-candidate-stop-2026-12-01.tar.gz)
[Exact Forge build source](https://github.com/beamiter/forge/commit/7348e747908301885979e84df663803978b4f826)

With runtime diagnostics disabled, the reader handoff again completed all ten
stops. The median was 14.682 ms and the maximum was 22.389 ms. The baseline
completed seven of ten, with a 26.669 ms median and three stop timeouts.
Three further shared-terminal trials per arm accounted for every fixture
output byte in the PTY reader, including the tail after hidden output. During
the settled initial and restored idle windows, neither arm recorded a worker
CPU tick, worker context switch, or window damage. The same samples recorded
worker activity and verified the latest frame during the output and remap
controls.
[Default-setting stops, worker counters, output accounting and GTK tests](evidence/e04-reader-handoff-default-and-idle-2026-12-01.tar.gz)

Three paired one-minute saturation trials verified 1,000 peer-pane pixel
observations per arm and corpus. The handoff candidate's highest p95 was
31.412 ms and its highest p99 was 44.564 ms. In these single pairs, the fixture
accepted 1.4% fewer ASCII bytes, 6.8% more dense SGR bytes and 9.7% fewer
Unicode bytes during the measured intervals. The first ASCII baseline attempt
failed grid calibration and remains in the archive. The replacement pair
completed on the same CPU set with the order reversed.
[Verified peer-pane observations and original setup failure](evidence/e04-reader-handoff-peer-pixels-2026-12-01.tar.gz)

The shared GTK library passed 46 ordinary tests and 29 isolated display
tests, including the shared-runtime real PTY idle and resume test. The
hosted frame-count test passed all five additional pairs with GTK cursor
blink and animations disabled. Both sides reproduced the existing 139-pixel
color glyph conceal failure. The core publishes the bounded reader handoff
after these checks. Exact Anvil and Forge package gates follow the core cut.

## E03 exact GTK buffer and Wayland feedback

Two independent runs on private Sway 1.9 and GTK 4.14.5 joined three unique
real-PTY echo markers to the drawing area's GDK frame counter, the attached
`wl_shm` buffer at `wl_surface.commit`, and the compositor's `presented`
receipt for that commit. The observer decoded the marker directly from the
submitted pixels. The verifier followed each feedback request to its
terminal outcome before accepting reuse of the object ID. Independent
replay matched both original receipts and rejected a flipped pixel bit,
a missing outcome and a mismatched feedback object.

The software compositor reported `CLOCK_MONOTONIC`, an output object,
zero hardware flags and no refresh duration. The test runs exercise a GTK
drawing area. A fresh read-only DRM audit found all four CRTC modes inactive
and both connected outputs disabled. Active display refresh cohorts and
optical timing remain open.
[Probe source, submitted pixels and original protocol records](evidence/e03-gtk-wayland-buffer-feedback-2026-12-01.tar.gz)

The exact published Forge `17622daa` binary then rendered three unique
SGR background markers written by its own foreground PTY. The compositor
observer decoded all three markers from the attached shared-memory buffers
and matched them to three actual `presented` receipts. The last marker also
matched Forge's VT stamp `(1, 3, 7)`, GDK frame `18`, buffer `44` and commit
`9` on surface `9`. Forge accounted for all 1,461 fixture bytes and closed
normally. Replay verified the build digest and rejected mutated pixels,
frame counters, timestamps and feedback IDs. This fixture writes controlled
VT output. The full input-driven product cohort remains open.
[Exact Forge source and binary identity, real PTY and compositor records](evidence/e03-forge-vt-buffer-feedback-2026-12-01.tar.gz)

The released Forge `857966c5` then accepted three distinct synthetic Wayland
keys in its foreground PTY. The PTY emitted one unique VT color marker per
key. All three input revisions matched their own VT stamp and GDK frame,
then the submitted buffer and the corresponding `wp_presentation` outcome.
The verifier independently decoded the 24 pixel bits and checked the
monotonic ordering. The first run reached Wayland keyboard enter after the
first key was already held. The successful run allowed the virtual keymap
to settle before each key, and both attempts remain in the recording.

The private compositor reported no refresh duration and zero hardware
flags. This three-input run verifies the software association method.
The real display refresh, scaling and optical cohorts remain open.
[Three input-driven bindings and the first keymap attempt](evidence/e03-forge-native-key-feedback-2026-12-01.tar.gz)

## JTC-IN-001 on native GTK X11

Anvil `99d8dbd0` and Forge `857966c5` each passed the 16 literal keyboard
cases in their real foreground PTYs on private X11. Both held-key runs
reported one press, 17 repeats and one release. The physical Shift case
reported Shift press and release around the shifted key, with one associated
text event. The first Forge fixture expected only the shifted key's events.
Its raw input remains archived alongside the corrected X11 oracle, which
checks all four events in order.
[Anvil X11 receipt](evidence/jtc-in-001-anvil-x11-native-l2-receipt.json)
[Forge X11 receipt](evidence/jtc-in-001-forge-x11-native-l2-receipt.json)

Exact Frost `5e50cfd` passed all 16 native keyboard cases on X11 and Wayland.
The FrostLegacy vectors retain the alternate-screen keyboard context on
re-entry and verify the legacy query value for stored flags. The unmodified
Hosted oracle records the expected difference at alternate-screen re-entry.
The X11 route confirmed both painted activity and a literal readiness byte
from the foreground PTY before sending the keyboard cases.
[Frost X11 receipt](evidence/jtc-in-001-frost-x11-native-l2-receipt.json)
[Frost Wayland receipt](evidence/jtc-in-001-frost-wayland-native-l2-receipt.json)

Exact Aether `3a6c37ef` passed the 16 Hosted cases in its native X11 WebKitGTK
shell. The controlled foreground process descended from the tested executable
and used the local Channel attachment. The test verified physical Shift and
the associated text independently and closed the owned shell after the final
mode reset.
[Aether X11 receipt](evidence/jtc-in-001-aether-x11-native-l2-receipt.json)

The same Aether executable passed all 16 on private Wayland. The first
virtual-keyboard run omitted the Shift-A release at the PTY. A traced run
with the original helper passed and showed a trusted WebKit `keyup` followed
by a blur as the device disconnected. A second passing run kept the virtual
device present for 250 ms after release. Both passing runs and the original
failure retain their individual input and output records.
[Aether Wayland receipt and original fixture outcomes](evidence/jtc-in-001-aether-wayland-native-l2-receipt.json)

Rapid `Alt+x` on the original Ember build produced only `x` in legacy mode
on both X11 and Wayland. The X11 disambiguation control produced one CSI-u
report and an extra literal `x`. The fix uses the Alt state from the matched
printable key event and consumes its paired text after CSI-u encoding. The
component checks also exercised independent text after named keys and the
explicit Meta-prefix policy.

GitHub Git Data API advanced Ember `master` to `6d40ce52`. The exact
release passed the 16-case native suites on X11 and Wayland plus 24
independent X11 PTY byte checks. The X11 fixture used the isolated repaired
Mesa runtime and the Wayland run used the system driver. The Linux archive
reproduced byte-for-byte and passed clean install, upgrade and rollback
with private configuration and state preserved. Its SHA-256 is
`facad7b9564ea401d7890e47ab338bc13a4a79653f90b02a8d5870264543d054`.

The independent Rust 1.86 engine library gate passed all 500 tests. The
native byte checks and the five-product display results close JTC-IN-001.
[Engine L0 receipt](evidence/jtc-in-001-current-engine-l0-receipt.json) [Ember PTY L1 receipt](evidence/jtc-in-001-ember-x11-pty-native-l1-receipt.json)
[Ember X11 L2 receipt](evidence/jtc-in-001-ember-x11-native-l2-receipt.json) [Ember Wayland L2 receipt](evidence/jtc-in-001-ember-wayland-native-l2-receipt.json)

## Native GTK history resize and archive clear

Published Anvil and Forge passed X11 history reflow from 106 to 79 and 105
to 77 columns respectively. The round trips retained the top rows, exact
logical clipboard bytes and the reading position. Both products also found
an older soft-wrapped match while the owning PTY continued to append output.

The same PTY then cleared its archive while the native search dialog held
that match. Continuing the saved search displayed “History changed. Start
a new search.” and kept the prior immutable selection. A replacement query
reported no matches in the cleared archive. The recorded clear occurred
between search steps. The frozen test also keeps the earlier geometry
attempt, which stopped before reaching the clear operation.
[Anvil resize receipt](evidence/jtc-hist-002-anvil-x11-history-l2-receipt.json) [Forge resize receipt](evidence/jtc-hist-002-forge-x11-history-l2-receipt.json)
[Anvil clear receipt](evidence/jtc-hist-004-anvil-x11-history-l2-receipt.json) [Forge clear receipt](evidence/jtc-hist-004-forge-x11-history-l2-receipt.json)

## Native GTK OSC 8 activation on X11

The published Anvil and Forge shared terminals opened the exact allowed
OSC 8 target from a live row and again from retained history. Both also
opened a plain URL spanning soft wraps. The unmodified click and the
file URI left the isolated HTTPS recorder empty.
[Anvil link receipt](evidence/jtc-res-002-anvil-x11-osc8-native-l2-receipt.json) [Forge link receipt](evidence/jtc-res-002-forge-x11-osc8-native-l2-receipt.json)

## Native title admission and reporting

Anvil and Forge passed five literal foreground PTY title cases each on
private X11. Replies removed control and bidi characters, enforced the
200-scalar bound, and preserved the separate icon and window values through
save and restore. Ember and Frost each passed eleven native cases, including
their distinct visual-spoof handling, respective 200- and 256-scalar bounds,
bounded stacks, ST-framed replies and a following DSR check.
[Anvil](evidence/jtc-res-002-anvil-native-x11-title-l2-receipt.json) [Forge](evidence/jtc-res-002-forge-native-x11-title-l2-receipt.json) [Ember](evidence/jtc-res-002-ember-native-x11-title-l2-receipt.json) [Frost](evidence/jtc-res-002-frost-native-x11-title-l2-receipt.json)

Aether's native local Channel returned only the literal DSR control after
each of five title sequences. The view kept its application-owned caption.
The archive preserves the initial run that expected title replies and the
separate policy control with a live DSR response.
[Aether title policy receipt](evidence/jtc-res-002-aether-native-x11-title-l2-receipt.json)

Ember and Frost each passed ten native OSC 8 activation checks in the X11
Block workspace. The recorder received the exact valid URI from the live
cell and from the retained history cell. Hover, plain click, overwrite and
eviction produced no activation. Credentials, bidi, embedded NUL and the
oversized URI also left the recorder unchanged.
[Ember link receipt](evidence/jtc-res-002-ember-native-x11-link-l2-receipt.json) [Frost link receipt](evidence/jtc-res-002-frost-native-x11-link-l2-receipt.json)

The Rust 1.86 engine checks verified the bounded link registry and outbound
title filtering. A retained frame still resolved its URI after the live
screen and history were cleared and the terminal owner dropped. A weak
reference confirmed that the URI was released when the last retained frame
dropped. The engine and five-product native receipts close JTC-RES-002.
[Typed resource lifetime and outbound title checks](evidence/jtc-res-002-current-resource-lifetime-2026-12-01.tar.gz)

## Aether native IME across output scales

Exact Aether `3a6c37ef` moved between two private native Wayland outputs
configured at 100% and 150%, then returned to 100%. WebKit's measured device
pixel ratio was 1, 2 and 1. Each stage reported a visible preedit and a
corresponding surface-local Wayland caret rectangle. The same tab epoch and
foreground PTY remained active across all three stages. Each native IME
commit produced one literal `你`, and the preedit added no PTY bytes.
[Native output move, caret and raw PTY receipt](evidence/jtc-in-003-aether-wayland-cross-output-l2-receipt.json)

## Aether native paste pressure

The exact Aether X11 binary sent zero bytes when the user cancelled the
clipboard review. A confirmed paste delivered the expected bracketed bytes
and normalized line endings. With its foreground reader paused, it accepted
seven logical paste records and rejected the next event when the input queue
filled. Early resume delivered all seven complete records and the DSR reply
between the first and second records. A later synthetic key added no bytes.

With the same reader held past the input deadline, the wire contained three
complete records, the ordered DSR reply and a 3,584-byte fourth-record prefix.
The application reported a stalled logical boundary. Its encoder sent the
paste through the ordinary byte queue, so the interrupted record lacked the
paste-specific closure classification. The shared runtime now provides typed
bounded paste admission using the ordinary paste encoder and input budget.
Its tests exercise successful and blocked closing-marker repair for bounded
and streamed inputs. The Aether adapter needs its own exact rebuild and retest.
[Native wire records and shared-runtime repair tests](evidence/aether-native-paste-stall-baseline-2026-12-01.tar.gz)
[Rust 1.89 runtime library results](evidence/runtime-bounded-paste-rust189-2026-12-01.log.gz)

## Aether typed paste release

Aether master `4d69b13c` routes bounded local Channel paste through typed
runtime admission. Two exact native X11 experiments kept the review cancel
byte-free and the DSR reply ordered. Early resume delivered seven complete
records. After the extended hold, the fourth record retained the existing
3,584-byte prefix and received the six-byte closing marker. Native health
reported the repair and subsequent input remained blocked.

The locked desktop binary and SSH helper share the same source and core
pins. The Debian package passed installation, upgrade, workspace schema
rollback, downgrade and exact terminfo checks. Two staging builds with
commit-time archive timestamps yielded identical packages and preserved
all file bytes, modes and ownership from the original Tauri archives.
The normalized archive SHA-256 is
`52091dfca4b03b16ae3681bce036057d2d6055c771f69ef7e2c892e8d36f706a`.
[Native PTY and package receipt](evidence/jtc-in-005-aether-typed-paste-native-l2-receipt.json)

## Ember retained selection copy release

Ember master `e352c3c2` keeps explicitly written spaces when copying a
retained soft wrap. The selection uses the drawn-space occupancy held by
the selected frame. Synthetic padding on a linear wrap seam still
disappears. Native X11 matched 13 of 14 live and retained clipboard vectors,
including the previously truncated two written spaces and the wide tail
endpoint cases. The separate retained soft-wrap rectangle still clipped an
unwritten two-column suffix that was present in the native live rectangle.
The archive rebuilt byte-for-byte and passed private clean installation,
upgrade and rollback. Its SHA-256 is
`11364130c81f81d88706dc3d8ae489ec4947750a6b60c4c31a6470db6f525bc4`.
[Native clipboard matrix and package receipt](evidence/jtc-hist-001-ember-retained-copy-native-l2-receipt.json)

## Optional Ember grapheme contraction

Exact candidate `22890b99` with core `8ac5728e` contracted VS15 sequences to
one cell in all six CPR and geometry checks on each of the Glow and WGPU
routes. Both copied the original bytes when a wider drag included the
contracted cluster. Their six same-cell drags each left the previous clipboard
value in place. The original gesture and the excursion-and-return control
both reached the same terminal cell. The selection code currently requires
distinct endpoints for an inline drag. The diagnostic remains partial.
[Native exact-build, geometry and clipboard controls](evidence/ember-rich-contraction-native-partial-2026-12-01.tar.gz)

## Optional Ember no-wrap and adjacent-cell growth

Exact Ember candidate `1644e1c9` pinned core `351ea8ab`. Each native software
renderer passed six new partial-width scenarios. They covered a printed
adjacent single-width cell and a blank left cell at the no-wrap margin
under whole, scalar and bytewise delivery. CPR, two-cell geometry, removal
of the overwritten cell and exact clipboard bytes matched on both Glow
and WGPU. The exact binary repeated all 18 existing opt-in clipboard and
cursor vectors per renderer. Its scalar route matched six of 18, with
the same four cursor-width differences.

The engine's Rust 1.86 all-target suite passed 1,120 tests. The optional
archive reproduced byte-for-byte and passed private clean install, upgrade
and rollback. Its SHA-256 is
`8f50ef56ae14ed86d67c06c4e1364b043692ea821c5287ca04dfa843a548c086`.
[Native software renderer and package evidence](evidence/ember-rich-width-opt-in-2026-12-01.tar.gz)

## Optional Frost stable-width model

The Frost model prototype keeps the existing scalar route and offers a
separate stable-width native input and text-only archive. Its independent
product harness sent combining marks, a ZWJ sequence and a skin-tone
modifier through a real Frost PTY. Each fixture passed whole, scalar and
bytewise dispatch. The normal scroll transfer retained the original UTF-8
bytes in the bounded model copy API. The archive still uses the Frost
codec and keeps its blink and row identity metadata.

Those nine PTY trials used an isolated product diagnostic on Frost
`5e50cfd3` and core `8ac5728e`. The formatted engine patch was then applied
to the current optional branch as `bf112057`, where all 1,123 Rust 1.86
engine tests passed. The product's renderer and native copy gestures still
need to consume the rich row. The RIS screen snapshot and resize paths
require separate archive handling before enabling the feature.
[Isolated Frost model and PTY results](evidence/frost-rich-model-stable-width-2026-12-01.tar.gz) [Exact optional engine gate](evidence/frost-rich-model-msrv-rust186-2026-12-01.log.gz)

## Live and retained native clipboard follow-up

Ember master `44afc53c` uses the selected viewport's visible column extent
for rectangular rows while retaining logical column bounds for linear
selection. Both drag directions preserved the visible padding in unit
tests. The exact native X11 matrix passed all 14 cases, including the
two-column suffix of the previously mismatched historical rectangle.
The reproduced Linux archive passed clean install, upgrade and rollback.
Its SHA-256 is
`2423daff73404b65c74f5e82113bcf64a1be8f7aad27384f1ab94ade9e5cf129`.
[Ember native and package receipt](evidence/jtc-hist-001-ember-rectangle-padding-native-l2-receipt.json)

Anvil and Forge each matched eight of ten linear copy vectors. The
explicit-space and unwritten-space hard-break cases returned additional
padding on the live GTK view. The retained rows matched the intended
literal results. Plain, Alt, and Control+Alt drags each copied the same
linear range. The GTK text-buffer route has a single linear selection.
[GTK exact native trials](evidence/gtk-native-copy-matrix-2026-12-01.tar.gz)

Aether master `4d69b13c` matched seven of ten native trials. The live hard
line copied 33 unwritten spaces, and the corresponding historical line
copied just the literal text and newline. Live Alt drag left the native
clipboard sentinel in place. The same gesture in projected history copied
a linear range. Both presentations matched the written soft-wrap spaces,
wide-tail range, and expanded Tab cells.
[Aether native baseline](evidence/aether-native-copy-baseline-2026-12-01.tar.gz)

Exact Frost candidate `700f3b0e` matched the original 14 clipboard
vectors and both reverse-linear controls. Four mixed-column upward and
downward rectangles still lost the head when another row placed the
rectangle boundary over a wide tail. The reproducible package passed
installation, upgrade and rollback. The candidate remains available in
its release branch while the additional defect is addressed.
[Frost native controls and package receipts](evidence/frost-native-copy-candidate-control-2026-12-01.tar.gz)

## Aether live and retained clipboard releases

Aether `1660d42c` uses dense frame metadata to clip only a certified
unwritten suffix at a hard line break. The same live drag changed from
33 excess spaces to the literal `ABC` newline `DE`. An independent
case kept both authored spaces before its hard break. All 512 JavaScript
and 104 Bridge library tests passed. The repeatable Debian package also
passed installation, upgrade, rollback, and terminfo verification.
[Hard-line exact-build and package evidence](evidence/aether-hard-copy-release-2026-12-01.tar.gz)

Aether `57560063` added Alt-drag rectangle selection using the coordinates
of the frozen live frame or the current retained page. Each row resolves
its own wide boundaries. The exact build passed all eight rectangle
vectors, including visible padding and upward and downward mixed-width
drags. Its separate retained hard-line test still exposed the missing
two written spaces. The archive retains the initial rectangle candidate
whose gesture needed an explicit canvas focus transition for the native
copy shortcut.
[Rectangle native and package evidence](evidence/aether-rectangle-copy-release-2026-12-01.tar.gz)

Core `dca1d659` keeps the authored-space provenance through the Hosted
archive, projected rows, copied text offsets and streamed search.
The full engine suite passed 1,084 Rust 1.86 tests. Aether `b61bb893` pinned
that exact revision and matched all 18 native clipboard vectors. The
retained hard row now produces the same two written spaces as the live
row. Both desktop and SSH helper binaries passed an independently
reproduced Debian package, private upgrade and rollback. The package
SHA-256 is
`7f56f876cd6d976ab351691d562884613d3e2aafc04d63d02c3b0edd184b978c`.
[Exact native acceptance and package receipt](evidence/jtc-hist-001-aether-hosted-history-native-l2-receipt.json)

The matched E05 comparison ran ten independent processes per commit and
6,000 operations across the three prescribed input sizes. The candidate's
largest search-slice thread CPU sample was 0.118077 ms. On the 100,000-line
input the median of trial medians rose from 0.205 to 0.312 ms for anchor
mapping, and from 5.372 to 6.503 ms for a complete absent search. The
comparison keeps whole-query cost separate from each cancellable slice.
[Matched raw samples and timing analysis](evidence/e05-hosted-written-spaces-2026-12-01.tar.gz)

## Frost per-row wide rectangle release

Frost `7d75666` computes rectangle boundaries against each row of the
selected frame. The exact main build passed the 14 original clipboard
vectors and all six additional vectors. The added cases included
reverse linear selection and both drag directions across rows with
wide characters in different columns. The earlier 700f native
failures remain in the evidence. The integration preserved the two
concurrent upstream changes and rebuilt the exact combined binary.

Two independent installer trees yielded the same archive. The private
upgrade and rollback preserved configuration and state. The archive
SHA-256 is
`b1633c521f0a7f62c187692a2f76fa048918b9fa51df2cd22f7cbcccdae98a78`.
[Exact Frost native and package receipt](evidence/jtc-hist-001-frost-copy-release-native-l2-receipt.json)

## GTK hard-line clipboard releases

Anvil `c2f42321` and Forge `30cbeba1` pin the tested GTK core
`5f681859`. Both passed all ten native linear copy vectors with
live and archived rows, including the two previously mismatched
hard-line suffixes. Package assembly was repeatable, and three
private installed runs per product reproduced 8, 10 and 8 matching
linear vectors before upgrade, after upgrade, and after rollback.
The rectangle probes still use the single linear GTK range.

Core master `3464131d` retains both the Hosted archive and the exact GTK
candidate as ancestors. Its combined GTK library test completed with 50
passing and 33 display-specific tests skipped. The separate application
receipts record the actual displayed and installed paths.
[Anvil native receipt](evidence/jtc-hist-001-anvil-copy-release-native-l2-receipt.json) [Forge native receipt](evidence/jtc-hist-001-forge-copy-release-native-l2-receipt.json) [Combined library test log](evidence/gtk-hard-copy-integrated-library-2026-12-01.log.gz)

## Ember native typed paste release

Ember master `6d94e2ab` admits clipboard paste as one typed native
writer record. The same frozen foreground-reader fixture compared its
exact release binary with Ember `44afc53c` and Frost `42f0ba70`. All
early-resume arms delivered 85,034 exact paste and ordered DSR bytes.
A successful subsequent `q` added one byte in those controls.

Both original binaries reported a generic write failure after sending
a 13,824-byte paste prefix with a full PTY. Exact Ember now reports the
typed interruption and possible incomplete closing marker. The
extended hold passed the writer deadline before the reader resumed.
The native wire contained the same prefix and no closer, DSR or new
`q`. The application configuration in this low-level test directly
admitted the standard clipboard shortcut. The release archive reproduced
byte-for-byte and passed private installation, upgrade and rollback.
Its SHA-256 is
`8ad02864efaacc9aa10aeb4af58bee61185aa315f5896a1e835f9fbbf7bc0311`.
[Exact native PTY receipt](evidence/jtc-in-005-ember-typed-paste-native-l2-receipt.json)

## Frost retained-image prototype

The exact Frost baseline passed 19 native upload and rejection controls.
A synchronized same-ID replacement received an ACK but removed the
published old image before the batch released. The isolated debug
prototype retains the entire published observer frame through
synchronized output and through a refused image admission.

Five native groups passed. The old image survived a failed replacement
and dropped out only after the accepted frame appeared. The watchdog
released the new image after 1.088 seconds and a late end marker left
it in place. A 100-ID decoded-cache test retained the old pixels while
their observer held the frame, even after the store evicted the ID.
With a 32 KiB shared RGBA handle budget and a 16 KiB frame allowance,
the held old frame allowed a full current frame and refused the next
one. The current text and image stayed together. Releasing the old
handle woke the publisher and admitted the next full frame. Without
an extra old owner, three successive full frames each published.

Typed Iced tests confirmed shared backing through handle and decoded
buffer clones and released the charge after the last owner. This
ledger covers shared RGBA handle allocations. The production release
gate will separately verify the fixed default and the opt-in budget
diagnostic.
[Native prototype, ownership tests and scope](evidence/frost-image-snapshot-prototype-2026-12-01.tar.gz)

## Frost native typed paste release

Frost `d4a13038` matches the previous binary's exact early-delivery
record and ordered query reply. The released and previous exact
binaries each produced the same 13,824-byte prefix during a full
stalled PTY trial, with no closing marker, query reply or later
`q` in that wire capture. The release reports a typed incomplete
paste closer and refuses the later key through the stopped writer.

The shared actor also handles an optional clear-line byte before the
opening marker. Rust 1.89 ran 115 runtime tests, with test coverage
at each frame offset, after the clear-line byte, and at the optional
submit boundary. The exact Frost application passed 15 paste tests.
Its repeated Linux package passed independent upgrade and rollback.
The archive SHA-256 is
`e67c9521e94e09906354d588d237326020c4b8fa369fdd526a334418e983df22`.
[Exact Frost native PTY and package receipt](evidence/jtc-in-005-frost-typed-paste-native-l2-receipt.json)

## Aether image cancellation and batch visibility

Exact Aether `b61bb893` passed 13 and 14 actual native X11 canvas
and foreground PTY reply vectors in two private local Channel runs.
An unfinished image cancelled with CAN could not be committed by its
late continuation. Invalid same-ID data left the admitted image
intact. During the synchronized batch the old red image remained
visible after the valid green replacement and after the subsequent
invalid payload. The explicit batch end released the green image.
Deletion removed the image and later placement of the deleted ID
returned a rejection.

The initial control preserved the Hosted placement-ID rejection and
an offscreen sample. The accepted pixel vectors use the displayed
canvas with a verified hit target. This scope measures admission,
replies and pixels. Old-frame budget ownership remains a separate
acceptance step.
[Fixture, literal PTY receipts and native pixels](evidence/aether-native-image-cancellation-2026-12-01.tar.gz)

## Aether reading position between native panes

The previous exact Aether binary retained `READ-0863` during active
append and resize but cleared the valid page when the user switched
to a sibling pane. Master `934f8b42` parks the history anchor and
copy coordinates with the local shell identity. When that shell
returns, a new request verifies the anchor under the current
attachment before restoring selection. Up to eight local shell
bookmarks retain text and offsets. The archived painter and image
references held by this page are released when it leaves the active pane.

The exact native split runs restored the original linear selection
and the same-layout rectangle `READ-0863` newline `READ-0864`. The
other active pane never showed the parked selection. When the
foreground producer advanced to line 2,240 while the original
pane was inactive, returning to it explicitly reported the source
expired. The separate active-pane arm preserved the selection
across output and a 36-to-32-column resize, invalidated it on
eviction, and returned to the current PTY output.

The JavaScript suite passed 514 tests. The exact desktop and helper
Debian package reproduced and passed private installation, upgrade,
workspace rollback, and terminfo verification. Its SHA-256 is
`ed766cc543907c2da162a57e6e591029ca5c9a56352c157eb8789129b95a0834`.
[Live native split, eviction and package evidence](evidence/jtc-hist-003-aether-parked-history-native-l2-receipt.json)

## GTK reading position during foreground output

Exact Anvil `c2f42321` and Forge `30cbeba1` kept row 217 at the top of
the native view while the original raw PTY appended, the window resized,
and an independent native split acquired focus and returned it. Each
PTY output stage carried a DSR barrier. Output through line 3,200
evicted the original anchor and moved the reading view to surviving
history. Shift+End returned to the live output. The fixture preserves
the earlier readiness and pointer-focus diagnostics.
[Anvil reading receipt](evidence/jtc-hist-003-anvil-native-supplement-l2-receipt.json) [Forge reading receipt](evidence/jtc-hist-003-forge-native-supplement-l2-receipt.json)

## Frost native OSC 52 policy controls

Exact Frost `d4a13038` passed 20 controls with an isolated X11 clipboard
and four independently configured read and write combinations. The
write-only arm admitted the valid write and returned an empty read.
The read-only arm returned the literal current UTF-8 and left the
clipboard owner unchanged on the write attempt. Invalid base64 and a
102,401-byte decoded write left the expected clipboard intact in every
arm. Each operation reached the reader's DSR barrier.
[Frost native clipboard policy receipt](evidence/jtc-res-001-frost-native-supplement-l2-receipt.json)

## Ember native image cancellation and batch visibility

Exact Ember `6d94e2ab` passed all 14 controls using the visible native
X11 image region and literal foreground PTY replies. CAN prevented an
unfinished image's late continuation from creating an image. Invalid
same-ID bytes left the previous image in place. A synchronized batch kept
the old pixels byte-for-byte, including after a subsequent invalid
replacement. The explicit end released the new pixels. Deletion
cleared the image and a new placement for the deleted ID was rejected.
[Native Ember fixture, pixel comparisons and literal wire results](evidence/ember-native-image-cancellation-2026-12-01.tar.gz)

## Frost retained-image release

Frost `199c64a5` passed five exact optimized native groups, three in
the default build and two in the `image-budget-probe` build. The
default path passed upload cancellation, invalid replacement,
synchronized visibility, watchdog release and the 100-ID eviction
sequence. An old observer still displayed its admitted image while
the live decoded store moved on. The explicit diagnostic build
held the old and current full-size fixture frames under a 32 KiB
ownership budget, refused the third, and rendered it after release
without another PTY write. Three successive 16 KiB frames also
published without an extra old owner.

The production policy allows 256 MiB for a frame's crops and 512 MiB
for all shared RGBA handle owners. The earlier v8 debug constructor
used 256 MiB total and 128 MiB per frame. Both v8 reduced-budget
measurements used the stated 32 and 16 KiB settings. The package's
default build uses the fixed production budget. The reduced-budget
and ownership trace controls are available in the separate build
feature.

The exact source passed the independent loaded Iced Handle, loader
and Notify tests in both modes. The loader shared the pixel pointer.
The last owner released the charge, woke a blocked publisher once,
and left the idle wait pending. The default Linux archive was
reproduced from a second private installer tree and passed upgrade
and rollback. Its SHA-256 is
`2c285893c9876185ab5852ecba3526f592dadd6a7da9f66764b316673d138db6`.
[Native rendering and Iced ownership evidence](evidence/jtc-res-003-frost-native-retained-image-l2-receipt.json)

## Five-product native history reading acceptance

All five exact released frontends passed the foreground PTY and native
reading-position fixture. Anvil and Forge copied `READ-0219` after
continued output, resize and a focus round trip in an existing split.
Ember copied `READ-1321` and Frost copied `READ-1308` through the same
interaction sequence. The active sibling left its private clipboard
sentinel in place. Aether's separate split release restored
`READ-0863` under the current attachment and explicitly expired
an anchor evicted while parked.

Eviction advanced the live viewport to valid history. Ember's
immutable selected range still copied its original bytes. Anvil,
Forge and Frost dropped the old selection. After the explicit return
to live, the next real PTY output appeared without additional
navigation in every product. The GTK archive also preserves the separate diagnostic in which creating
a new split cleared the selected range.
These measurements close JTC-HIST-003.
[Exact native selection, PTY barrier and follow-mode results](evidence/hist003-five-native-pty-reading-2026-12-01.tar.gz)

## Frost delayed native clipboard owner

Exact Frost `199c64a5` received a real X11 clipboard request but
its private owner held the SelectionNotify. The native OSC 52 read
returned an empty reply after 3.034 seconds. The X server rejected
the later response because the original request window had retired.
A fresh OSC 52 request returned the new clipboard bytes from the
new owner, and the original held data was absent from both readings.
[Native delayed-clipboard receipt](evidence/jtc-res-001-frost-timeout-clipboard-native-l2-receipt.json)

## Ember mixed-column rectangle follow-up

Exact Ember `6d94e2ab` matched six additional native clipboard
vectors. The two reverse-linear controls and the four live and
retained mixed-column rectangles copied each intersected wide
character once in both drag directions.
[Exact native Ember matrix](evidence/ember-native-mixed-rectangle-2026-12-01.tar.gz)

## Five-product resize and source-anchor acceptance

Each exact released frontend passed two primary and two alternate
wide–narrow–wide cycles. Native grids reported their real PTY
dimensions and returned ordered device and cursor replies.

Anvil moved between 122 and 93 columns and Forge between 121 and
91. Both kept the primary right-edge witness through reflow at
the narrower width. The alternate screen clipped its own right
edge, which stayed absent after widening. Returning to primary
restored the previously admitted primary content.

Ember moved between 95 and 37 columns, Frost between 98 and 39,
and Aether between 64 and 44. Each retained the visible left
witness. After widening, the right-edge bytes clipped at the
narrow geometry remained absent. The exact Aether build also
preserved the saved live prompt origin through height shrink and
kept an archived image and wide selection anchored on reflow.
The first archived-image diagnostic used a shell-fit viewport.
The repeated exact run used the fixture's normal 80-column view
and matched the expected image slices and selection.

The earlier native history round trips and the five-product
source-stability and eviction proof cover the retained reading
anchors. These results close JTC-HIST-002.
[Five exact native resize matrices](evidence/hist002-five-native-resize-cycles-2026-12-01.tar.gz) [Native reading-anchor evidence](evidence/hist003-five-native-pty-reading-2026-12-01.tar.gz)

Independent X11 sessions kept a single retained source offset through
five consecutive width cycles per product. Anvil `c2f42321` moved
between 106 and 79 columns. Forge `30cbeba1` moved between 105 and 77.
Both kept the top history row through a height round trip and copied
the original logical line after widening. [Anvil receipt](evidence/jtc-hist-002-anvil-repeated-anchor-x11-l2-receipt.json) [Forge receipt](evidence/jtc-hist-002-forge-repeated-anchor-x11-l2-receipt.json)

## GTK rectangular clipboard release

Core master `c5440316` includes the exact app pin `c5b4fb63`. Anvil
`ff962a18` and Forge `5a712644` each passed ten linear and ten
rectangular clipboard vectors in their ordinary native terminal.
The selected live or retained row supplies its own wide-edge
geometry. A rectangle intersecting only the tail still copies
the full character once. Written spaces, layout padding and Tab
follow the native declared rules. Mouse capture kept its expected
foreground reports, Shift+Alt explicitly took local selection, and
the native OSC 8 opener received the exact target once.

Two independent assemblies reproduced each package. Installed native
controls matched ten linear and zero rectangle vectors before
upgrade, ten and ten after upgrade, and ten and zero after rollback.
The exact new binaries also repeated the existing-split reading and
follow-mode acceptance. The first display startup failures and the
ASCII-only calibration that missed taller CJK rows remain in the
private gate records. Actual per-row native color markers fixed
the calibration without changing the selected bytes. These results
close JTC-HIST-001.
[Anvil native rectangle receipt](evidence/jtc-hist-001-anvil-rectangle-release-native-l2-receipt.json) [Forge native rectangle receipt](evidence/jtc-hist-001-forge-rectangle-release-native-l2-receipt.json)

## Aether latest-frame recovery after native UI delay

Exact Aether `934f8b42` rendered the newest frame after a controlled
650 ms WebKit main-thread delay. The independent foreground PTY
issued 30 updates during the measured interval and received the
literal DSR. A separate detach and reattach rendered the last
output produced while the view was absent. This fixture covers
native recovery after delayed frontend work and a real attachment
transition.
[Native Channel and PTY receipt](evidence/jtc-res-004-aether-slow-webkit-native-l2-receipt.json)

## Current Vim9 native application follow-up

Exact Aether `934f8b42` launched actual Vim 9.2 under
`jterm-256color`. Its native UTF-8 clipboard input saved the expected
file bytes. A separate shell pane became active and the original pane
returned. Native history search selected the original saved-file
marker, and the real clipboard received exactly that marker. The
current exact Frost build also passed the actual native Vim9 buffer
smoke, including edit, save, undo and normal exit.
[Aether Vim and native history receipt](evidence/jtc-e2e-001-aether-native-vim-save-native-l2-receipt.json)

## Explicit native PTY paste stops

The Linux runtime test at `b06519d3` used the production actor writer
and a real raw PTY. Seven independent stops covered no opener,
clear-line only, an incomplete opener, a cut inside a UTF-8
scalar, an incomplete closer, the closed frame before optional
submit, and a blocked closing repair. The actor sent only the
missing framing at the repair boundaries. The blocked cut retained
the existing prefix and reported an incomplete closer. A reply
entered its reserved queue slot while the paste was pending, and
the later key was refused when the host stopped input.

The exact Rust 1.89 suite passed 116 tests. The raw PTY cut results
and the five-product native paste sessions close JTC-IN-005.
[Kernel PTY wire captures and exact test identity](evidence/jtc-in-005-real-pty-host-stop-l1-receipt.json)

## Shared GTK image transactions and ownership

Exact Anvil and Forge each passed 23 visible shared alternate-screen
graphics and PTY controls. Both kept the admitted image through
invalid replacement, CAN cancellation and synchronized output.
An independent held timing control showed the old image at about
113 ms after the batch began. The explicit end exposed the new image
by 134 ms after the start, within the 250 ms watchdog window. Ordinary multipart completion
and late continuation after cancellation were verified separately.
[Mapped GTK X11 pixels and literal Kitty replies](evidence/gtk-native-shared-graphics-res003-2026-12-01.tar.gz)

The independent Hosted runtime ownership test validated decoded A
through same-ID replacement and pressure eviction. An old frame
and then a remaining shared raster reference maintained the charge.
After the last reference released, a refused image operation became
admissible. A fresh native GTK backing test separately observed
its leased backing allocation through clearing and offscreen
retirement until the final painted slice dropped. Aether's encoded
Channel bytes are a separate copy domain.
[Typed shared runtime and native GTK backing proof](evidence/hosted-retained-image-ownership-2026-12-01.tar.gz)

## Native history search replacement and source isolation

Anvil `ff962a18` and Forge `5a712644` each passed seven X11 controls
with 50,000 foreground PTY rows. The first search was visibly pending
when the user replaced its query. The second match stayed selected
and copied its exact bytes. Clearing the archive retired the saved
cursor and preserved the frozen selection. A new query saw the
empty archive. After the old shell reseeded its archive, its unique
marker matched only in that shell. The switch used the native modal
close gesture before opening a tab with an independent PTY.
[GTK foreground corpus and native receipts](evidence/hist004-gtk-native-pending-search-2026-12-01.tar.gz)

Aether `934f8b42` started both queries in one WebKit turn against
1,000 foreground PTY rows. It selected and copied
`AETHER-BETA-RECENT`. Another pending search was fenced by a real
local-shell switch. The new shell returned no match. Both GTK
frontends and Aether showed the 128-byte query admission limit.
The total scan budget remains open under JTC-HIST-004.
[Aether native search, clipboard and build pin](evidence/hist004-aether-native-pending-search-2026-12-01.tar.gz)

## Frost stable-width grapheme candidate

Frost `3b9e19f5` with core `2e2a3faf` passed nine native X11
clipboard, CPR and geometry vectors with the
`native-grapheme-stable` build feature and
`FROST_NATIVE_GRAPHEME_PROFILE=stable-width-v1` at runtime. With
the same executable and the variable unset, all nine controls
matched the previous scalar results. Ordinary UTF-8 copied.
A non-emoji ZWJ and an incomplete emoji joiner both preserved the
clipboard and displayed a native refusal.

A second installer tree reproduced the candidate SHA-256
`246a2061e4930ef47ccdb2a94214f1a2a4f12710ad77441967ec088756bdaa5e`.
Upgrade and rollback preserved the private configuration and
state digests. Width-changing placement, resize and reset remain
open.
[Exact native matrix, installation and rollback](evidence/jtc-uni-002-frost-opt-in-stable-grapheme-l2-receipt.json)

## Ordinary Aether PTY metadata isolation

Exact Aether `934f8b42` received title, CWD, command and success
records from an ordinary shell's actual foreground process.
The native command-block view stayed unavailable and a subprocess
reported the same actual directory before and after. A new genuine
jsh PTY entered the permitted directory and displayed its own
captured output and exit 0. Its card identified the provenance as
PTY-reported and had no entry from the previous shell. Private
authenticated task identity and approval replay remain open under
JTC-RES-007.
[Aether native metadata and positive shell control](evidence/res007-aether-native-metadata-isolation-2026-12-01.tar.gz)

## Ember and Frost native tmux on X11

Exact Ember `6d94e2ab` and Frost `199c64a5` each passed 31 comparisons
using tmux 3.2a and Vim 9.2 through the native window. The test kept
the outer and inner PTY wire captures independently. The outer
`xterm-256color` reader verified Kitty negotiation and a modified key.
The inner `tmux-256color` reader verified legacy modified-key bytes.
Each lane received the Unicode paste with one bracket pair when
enabled and the same payload with no framing when disabled. Native
mouse press and release reached cell (6, 3) through both routes.

The private frontend config enabled OSC 52 writes. `set-clipboard off`
and `external` left the X11 clipboard sentinel and tmux buffer list
intact. With `on`, the same input route wrote the expected host
clipboard and tmux buffer. Native copy mode copied the exact selected
line, including its newline. Native keys opened a split and drove Vim
to save the exact UTF-8 file. After detach and reattach, tmux retained
both panes, the original selected pane contents and the same raw input
route. [Ember receipt](evidence/jtc-e2e-002-ember-native-tmux-x11-l3-receipt.json) [Frost receipt](evidence/jtc-e2e-002-frost-native-tmux-x11-l3-receipt.json)

## Five native tmux acceptance

The exact Anvil and Forge release binaries each passed 33 X11
tmux controls. The test matched the outer and inner terminal
identities, actual input bytes, SGR mouse coordinates, clipboard
and buffer policies, file writes and selection across reattach.
An initial tmux OSC52-on run ended at a runtime library mismatch.
A private libtinfo 6.3 companion to the same tmux 3.2a executable
allowed both checks to complete. The original failure and the
library digests are retained.
[GTK tmux fixtures, matrices and tool checks](evidence/e2e002-gtk-native-tmux-x11-2026-12-01.tar.gz)

Exact Aether `934f8b42` passed 27 native X11 checks. Its actual
PTYs reported `jterm-256color` outside tmux and `tmux-256color`
inside. The outer Kitty key and the inner legacy key produced the
expected bytes. Both lanes received one bracketed paste or one
unframed paste according to the active mode. Both translated real
mouse press and release at the observed grid cell. The fixture
enabled the tmux mouse capability for `jterm-256color`. The
companion run without that tmux setting delivered no inner report.
Vim9 saved the exact UTF-8 file. Detach and reattach restored the
pane and its contents. The native clipboard stayed private under
Aether's default OSC52 policy, including when tmux accepted a copy
into its own buffer. These results and the Ember and Frost
matrices close JTC-E2E-002.
[Aether exact PTYs, keyboard and clipboard wires](evidence/e2e002-aether-native-tmux-x11-2026-12-01.tar.gz)

## Installed desktop Pinyin

Exact Anvil, Forge, Ember and Aether each completed the real
desktop Pinyin sequence. The candidate key committed just one
`你好`. Preedit and a later canceled composition left the PTY
untouched. English, Enter, Backspace, Up and Ctrl+C then matched
the literal wire. The Frost XIM fixture with on-the-spot preedit
also delivered the Chinese commit and kept cancellation off the
wire. Its later direct Return did not arrive in this baseline.
[Native Fcitx and Fcitx 5 PTY wires](evidence/in002-native-installed-pinyin-x11-2026-12-01.tar.gz)

## Integrated Frost grapheme engine and retained-row follow-up

Core `7d1ef7f1` passed 1,114 Rust 1.86 engine tests with the
exact optional application pin preserved. A separately built
Frost `3b9e19f5` with the feature disabled matched all nine
scalar controls even when the experimental variable was set.
Frost candidate `1315b0a2` preserves the annotation lookup at a
merged raw-row span. A separate live-bottom resize still
lost the joined sequence after the app's scheduled physical
history normalization. The original bytes remain a release gate
for the optional app path.
[Integrated engine tests](evidence/p06-frost-integrated-engine-msrv-2026-12-01.log.gz) [Frost no-feature native control](evidence/p06-frost-no-feature-native-control-2026-12-01.tar.gz) [Bounded source lookup tests](evidence/p06-frost-merged-history-provenance-l0-2026-12-01.tar.gz) [Native physical reflow negative](evidence/p06-frost-physical-reflow-native-negative-2026-12-01.tar.gz)

## Ember retained images and exact release

Exact Ember `bfeab830` kept the last published image through
pointer-only redraws during synchronized output. Both explicit
end and the existing watchdog displayed the new image. The
original optimized release displayed neither version on the
same three held redraws. Exact component tests also kept the
decoded charge through RIS until the older owner released it.

The native gate measured both limits. At 100 images it refused
the next allocation, retired one old published owner without
further PTY or pointer input, and accepted a retry. Four valid
64 MiB decoded PNGs filled the 256 MiB byte allowance in a
separate native test. The fifth allocation returned ENOSPC and
succeeded after retirement. Upload, cancellation, bad source
and pixel checks passed on the same released executable. This
closes JTC-RES-003 with the preceding Hosted, GTK, Aether and
Frost evidence.

The independently reproduced Linux package SHA-256 is
`71e494913a0c07b60a96192c6c435f2450cfdbd192de150d3dbb9ac2aac9b5a7`.
The private install, upgrade and rollback preserved the
configuration and state digests.
[Retained ownership and native regression proof](evidence/res003-ember-image-owner-component-and-native-2026-12-01.tar.gz) [Exact release, decoded limit and rollback](evidence/res003-ember-exact-native-retained-image-release-2026-12-01.tar.gz)

## Aether local application combination

Exact Aether `934f8b42` saved the expected mixed-language file
in Vim9, found a distant line in less and selected the exact
interactive fzf candidate. A real top session stayed active
while its PTY resized from 23×86 to 29×89. The original
terminal returned to its shell, cycled a native split and
copied its exact saved-file marker from retained history.
[Combined native Vim9, less, fzf and top evidence](evidence/e2e001-aether-native-vim-less-fzf-top-2026-12-01.tar.gz)

## Integrated bounded search and native history reflow

Core `a9d003e8` preserves the native pins for the GTK search
allowance and the Frost physical normalization API. The combined
Rust 1.86 engine suite passed 1,128 tests. The GTK allowance counts
up to 4,096 requested decode rows and 512 KiB of matcher input
for each explicit search action. Continue retains the original
history extent. Find restarts against the current extent. The
original 50,000-row release controls completed without a visible
partial result. The budgeted native Anvil and Forge candidates
both passed seven controls, including a visible partial result
and an invalidation after clear.

The Frost physical reflow carries complete native annotations
with the existing retained-byte account. Width one preserves
the admitted source rows for a later wider resize. The app
component test reproduced the ordinary pointer selection through
a merged row and obtained the same joined sequence with a
held reading position and after full normalization.
[Integrated engine suite](evidence/native-history-search-and-reflow-integrated-msrv-2026-12-01.log.gz) [Budget, GTK and private native controls](evidence/hist004-gtk-bounded-scan-component-and-private-native-2026-12-01.tar.gz) [Physical reflow and byte accounting](evidence/p06-frost-physical-reflow-engine-2026-12-01.tar.gz)

## Aether native stream acknowledgement faults

Exact Aether `934f8b42` withheld its next real Channel delivery
while the foreground PTY produced 20 updates and answered a
status query. The app kept the current frame visible. Its
actual backend rejected a wrong revision for the active ACK.
Ordinary delivery then painted the newest PTY frame. An
out-of-order envelope paused the stream before applying its
frame. Recovery resumed polling on the original shell. After
a real tab switch, the backend rejected a replayed ACK for
the retired attachment while the new tab stayed writable.
[Held delivery, native IPC errors and original PTY receipts](evidence/res004-aether-native-ack-faults-2026-12-01.tar.gz)

## Released GTK search limits and package rollback

Anvil `17a9b325` and Forge `6922c128` are released with the
same core pin `3af9cd24`. Both exact binaries passed seven
native 50,000-row controls and reached the oldest retained match
after 12 Continue actions. New foreground output stayed outside
the paused source until a new Find. The original viewport stayed
in place. Both packages reproduced independently. Their private
upgrade and rollback retained the configuration digest and
restored each version's measured search behavior.
[Exact binaries, seven checks and package transactions](evidence/hist004-gtk-native-bounded-search-release-2026-12-01.tar.gz)

## Frost XIM cancellation and five-product Pinyin

Frost `2ca05b47` retires a current composition's Enter claim
after empty preedit and a real Escape release. The exact
optimized binary passed all nine steps with standard physical
Fcitx, on-the-spot physical Fcitx and the on-the-spot remote
toggle. The same foreground PTY bytes include one Chinese
commit, ordinary ASCII and the preserved fresh Return. A
separate Xlib control proved the earlier missing Return reached
the backend's key lookup. The first optimized spot activation
trial returned only the selection digit. The complete retry and
the initial wire are both retained.

The new Anvil and Forge masters repeated their installed Fcitx 5
physical-key matrices. Together with the Ember and Aether native
observations, these results close JTC-IN-002. The independently reproduced Frost
Linux package SHA-256 is
`236cfadce4f56bf280e3106b4b9d2c4ca8c1bce6d9f810598758015e332ce85f`.
The private install and rollback preserved configuration and
state digests.
[Owned IME state and direct XIM controls](evidence/in002-frost-native-x11-cancel-component-and-control-2026-12-01.tar.gz) [Exact released PTY and install receipts](evidence/in002-frost-native-x11-cancel-release-2026-12-01.tar.gz)

## Local application combination follow-up

Exact Anvil and Forge completed the native Vim9, less, fzf and
top sequence. The original shell regained focus after the split.
Two native history Page Up gestures exposed the archived witness
for clipboard selection. Frost `2ca05b47` repeated the complete
journey with freshly compiled production code. Exact Ember
`bfeab830` passed the complete journey with its OSC133-integrated
Bash fixture and kept the separate intermittent bare Bash input
observation open.
[GTK combined journey](evidence/e2e001-gtk-native-local-tui-combination-2026-12-01.tar.gz) [Frost exact combined journey](evidence/e2e001-frost-exact-local-tui-combination-2026-12-01.tar.gz) [Ember integrated Bash receipt](evidence/e2e001-ember-integrated-native-local-tui-combination-2026-12-01.tar.gz)

## Frost native grapheme and resize release

Frost `33b58ea1` with core `91441a4a` saves and copies the complete
joined text through both native retained-history reflow paths.
A real X11 window widened from 38 to 65 columns while the reader
held the old view, and separately while the app normalized its
physical retained history. Both native selections copied
`👩‍💻X` exactly. A prior normalized run produced `👩X`. A
prior held selection highlighted the cells without writing the
clipboard. The component regression also covers the two routes.

The optional package uses the `native-grapheme-stable` feature
and the explicit runtime profile. All nine native stable-width
vectors passed. With the runtime flag unset, the optional build
matched the nine scalar vectors. The independently built
default executable matched the same scalar geometry and bytes
even when the runtime profile was requested. Both archives
reproduced independently and passed private install and rollback.
Width-changing continuation remains open.
[Exact native copy, geometry and package receipts](evidence/p06-frost-native-grapheme-exact-release-2026-12-01.tar.gz)

## Frost native composition ownership across panes

The exact Frost X11 binary gave A and B independent foreground
PTYs. Switching panes canceled the old composition and B could
commit a new Chinese candidate once. Returning to A delivered the
new ASCII key only to A. A real resize changed B from 32×17 to
37×24 and preserved the active preedit caret's offset against a
painted grid marker.
[Independent native PTY bytes and caret observations](evidence/in003-frost-two-native-ime-panes-2026-12-01.tar.gz)

## Ember real retained-search limit status

Ember `42457357` distinguishes the 8 MiB scanned-text ceiling
from the 20,000-match ceiling. The previous optimized binary
showed a no-match message alongside a 20,000-match notice on
the same 50,000-row input. The exact released build reported
zero matches in partial coverage at the scan ceiling and the
correct match count at the match ceiling. Two fresh runs and
the installed build passed. Each kept the content-region pixels
unchanged and wrote no search input to the PTY. Private upgrade
and rollback kept the configuration and state digests.
[Native limits, source identity and package transactions](evidence/hist004-ember-real-scan-and-match-limits-release-2026-12-01.tar.gz)

## Ordinary OpenSSH from the GTK native terminals

Released Anvil `17a9b325` and Forge `6922c128` each passed seven
wire comparisons through ordinary OpenSSH. The real sshd and
native clients were in different Docker network namespaces on
the same host. Each remote foreground PTY received exact CPR,
the physical modifier keys and one bracketed Chinese clipboard
record. After the first peer exited, a new process received its
own query replies and keys. The old wire stopped at its last
input.

A separate run killed the private OpenSSH client while the
remote alternate screen was showing. The new connection still
received the right bytes and the old display marker disappeared.
Both new peers queried the screen mode and received alternate.
That ordinary client path still shares the local PTY's screen
state. Independent physical-host coverage remains open.
[Remote process identities, phase receipts and literal wires](evidence/e2e003-gtk-native-ordinary-ssh-namespaces-2026-12-01.tar.gz)

## Aether native pressure and repeated shell lifetime

Exact Aether `934f8b42` kept a real foreground PTY answering
status queries while a second shell received one 3,988-byte
bracketed clipboard record. The application then selected the
exact archived marker while output continued. After both pressure
shells retired, 100 independent native Channel create/close
rounds returned the live-shell roster to zero and verified that
each owned PID and birth identity retired. A fresh standalone
100-round lifecycle run reached the same result.
[Native pressure wires, PTY lifetimes and fixture](evidence/res006-aether-native-pressure-and-100-shell-lifecycles-2026-12-01.tar.gz)

## Runtime bundled Bash and terminal profile

The exact Rust 1.89 Linux PTY suite passed 178 cases. Its actual
bundled Bash read the private descriptor, ran written input and
exited with its output intact. The adopted-master fixture used
the kernel PTY to verify resize, ordered input and final output.
The separate tool-enabled terminfo check matched the compiled
terminal description to the pinned source and engine.
[Runtime output, bundled Bash and terminfo results](evidence/res007-runtime-native-bash-and-terminfo-msrv-2026-12-01.tar.gz)

## Native GTK Block shell identity

Released Anvil `17a9b325` and Forge `6922c128` reported the
ordinary shell as unmarked. After the supported bundled Bash
integration was sourced, both actual native shells confirmed a
private credential. Their foreground test subprocesses inherited
no private environment field. Each subprocess emitted title,
CWD and command records, and its literal text stayed in the
real completed command output. The independently queried working
directory stayed at the owned path. The receipt records only
credential presence, source identity and the typed outcomes.
[Native Block and process metadata evidence](evidence/res007-gtk-native-block-private-bash-metadata-2026-12-01.tar.gz)

## Ember and Frost ordinary OpenSSH

Released Ember `42457357` and Frost `33b58ea1` repeated the seven
native wire comparisons over actual OpenSSH in distinct network
namespaces. Both new peers obtained their own query reply and
typed key after forced client loss in the alternate screen. The
old peer received no replacement-session key. The new session's
mode query reported alternate on each local terminal. The same
physical host supplied both sides of this measurement.
[Exact remote PTY bytes, client reconnect and source versions](evidence/e2e003-ember-frost-ordinary-ssh-namespaces-2026-12-01.tar.gz)

## Aether native Workspace identity and approval replay

Released Aether `98ee7b79` ran the official native Workspace
controls in WebKit with a real scoped local provider process.
The application rejected a competing task view and stale
review evidence. A separate native IPC trial used a genuine
pending approval. A wrong incarnation was rejected before the
provider received a decision. One explicit decline reached the
provider. The resolved approval was then refused at the current
sequence. The retired view generation was also refused after
the next attachment and no approval reappeared. These results
close JTC-RES-007 together with the native GTK and ordinary
PTY metadata tests.
[Actual task identity and single provider decision](evidence/res007-aether-live-native-workspace-approval-replay-2026-12-01.tar.gz)

## Frost bounded retained Find release

Frost `0ad27dfe` caps the retained Find source at 8,192 rows and
8 MiB of text. On a real 12,002-row history, the native view
reported partial coverage. Editing the query preserved the
observed viewport marker. Enter moved to the selected match,
and a no-match scan kept its partial-coverage label. The
foreground PTY received no Find input. The exact release
package reproduced independently and passed private upgrade
and rollback.
[Exact native Find and package receipts](evidence/hist004-frost-retained-find-exact-release-2026-12-01.tar.gz)

## Shared Frost in-row grapheme growth

Core `9bcd1c41` exposes an explicit Frost in-row width-growth
path. Rust 1.86 engine testing passed 1,137 cases, including
original UTF-8, CPR, exact blank-tail protection, idle and echo
ownership, input fragmentation and reset. Edge placement and
contraction retain a typed placement result at this stage.
[Scope, patch and exact engine results](evidence/uni003-frost-in-row-growth-engine-2026-12-01.tar.gz)

## Aether native clipboard authorization

Exact Aether `98ee7b79` passed 43 native X11 controls using two
foreground PTYs and the real clipboard settings. The write-only
scope refused reads. The read-only scope returned exact UTF-8
and CRLF bytes and refused writes. The test verified the 4 MiB
wire ceiling and rejected invalid or oversized input without
touching the private provider. Deferred GTK callbacks after
focus loss, pane parking or revocation supplied no old
clipboard data. These controls close JTC-RES-001 with the
preceding GTK, Ember and Frost lifecycle evidence.
[Real clipboard owner, authorization and wire receipts](evidence/res001-aether-native-separated-clipboard-authorization-2026-12-01.tar.gz)

## Current archive search and remote Vim

Aether `98ee7b79` repeated native A-to-B query replacement,
copied the second result and fenced a pending old query at
a real local-shell switch.
[Aether current native search receipt](evidence/hist004-aether-98ee-native-search-replacement-2026-12-01.tar.gz)

Anvil and Forge ran real Vim 9.2 over ordinary OpenSSH in
separate namespaces. An explicit local primary-screen reset
established the comparison. Each remote editor received and
painted the native clipboard text and saved the exact UTF-8
prefix with its original file suffix. Both namespaces ran on
the same physical host.
[Remote Vim procedure and exact saved bytes](evidence/e2e003-gtk-remote-native-vim9-receipts-2026-12-01.tar.gz)

## JTC-IN-004 mouse wire and native edge coordinates

Core `f7bef256` passed 19 engine tests covering classic bounds,
UTF-8 reports, release modifiers, SGR pixel coordinates and pointer
generation across mode, resize, screen and reset transitions.
[Engine receipt](evidence/jtc-in-004-engine-mouse-conformance-l0-receipt.json)

The native X11 fixture queued a Ctrl press at cell (2, 2), an Alt
release at (4, 3) and a final move to (8, 5). In eight trials, Ember
`6d94e2ab` sent (8, 5) for both button edges. The locked debug build
at `649722fc` sent `ESC[<16;2;2M` and `ESC[<8;4;3m` in all eight
trials. The candidate also passed 31 mouse tests and all 31 comparisons
in the existing private X11 tmux journey. The evidence includes the
foreground PTY bytes and the painted coordinate witnesses.
[Baseline receipt](evidence/jtc-in-004-ember-native-baseline-l2-receipt.json)
[Candidate receipt](evidence/jtc-in-004-ember-native-candidate-l2-receipt.json)

Frost `c485bc15` attaches the native mouse generation and measured
PTY geometry to each widget callback. The unit regression verified
that a stale event retires its own gesture and preserves a newer
press in the same pane. The locked debug candidate passed 42 mouse
checks and all 31 native X11 GL tmux comparisons, including exact
press and release at cell (6, 3) in each PTY. Physical DPI changes
remain open. The two software Vulkan runs reached the PTY but showed
black windows before the painted-cell assertion.
[Frost receipt](evidence/jtc-in-004-frost-mouse-callback-l2-receipt.json)

Anvil `2fe68c76` and Forge `d60e595e` now pass the native GTK
scroll event's modifier state to their legacy wheel encoder.
The exact encoders passed four literal byte vectors per product,
covering classic, UTF-8, urxvt and SGR. Anvil's default host build
passed. The full build exposed Forge's GTK crate name mismatch.
Forge `6b6b6770` corrected it. Anvil passed 11 tests in the VTE
oracle wheel filter and Forge passed eight in its library filter.
Each left one display/Vim test ignored. Native legacy event
delivery and Forge's default host build remain open.
[GTK wheel receipt](evidence/jtc-in-004-gtk-legacy-wheel-modifiers-l0-receipt.json)
[Anvil VTE oracle receipt](evidence/jtc-in-004-anvil-wheel-modifier-oracle-l0-receipt.json)
[Forge VTE oracle receipt](evidence/jtc-in-004-forge-wheel-modifier-oracle-l0-receipt.json)

## JTC-IN-002 installed Chinese IME in Ember

A private X11 session ran IBus and its installed libpinyin engine
against Ember's real foreground PTY. Exact release `6d94e2ab`
accepted ordinary Return before composition. After a numeric
candidate commit, a second preedit cancelled with Escape and
English `a`, its first ordinary Return emitted zero bytes. The
next Return emitted `0d`.
[Baseline receipt](evidence/jtc-in-002-ember-real-ibus-baseline-l2-receipt.json)

Ember `f0e6dc19` retains IME Commit ownership when ordinary text
ends the one-shot candidate key guard. The locked debug build
passed all 26 wire checks and 10 IME ownership tests. Numeric
candidate selection committed `你好` once. The input engine's Enter
candidate command returned literal `nihao` with no carriage return.
Escape cancelled the second preedit without producing bytes. After
switching to English and typing `a`, the first ordinary Return and
keypad Enter each produced `0d`. Backspace produced `7f` and Ctrl+A
produced `01`.
[Candidate receipt](evidence/jtc-in-002-ember-real-ibus-fixed-l2-receipt.json)

The same installed Fcitx fixture reproduced Frost's missing carriage
return at `c485bc15`. At `eb70e1d4`, one Chinese commit was followed
by `ab`, `0d`, `7f`, `1b5b41` and `03`. Both preedit observations and
Escape cancellation left the PTY unchanged. All nine native checks
and nine ownership tests passed. The installed-Fcitx paths now cover
the full JTC-IN-002 sequence on all five products.
[Frost installed-Fcitx receipt](evidence/jtc-in-002-frost-real-fcitx-return-l2-receipt.json)

## JTC-E2E-002 explicit tmux passthrough control

A native Ember `f0e6dc19` session ran tmux 3.5a with
`set-clipboard=off`. The same DCS-wrapped OSC 52 bytes preserved
the private X11 clipboard at `allow-passthrough=off`, reached it
once enabled and were ignored after disabling again. An independent
option query and cursor barrier verified each transition. Direct
native OSC 52 wrote the expected bytes and the tmux buffer stayed
empty. All 13 controls passed. The test tool was built from the
upstream release with the shipped parser unchanged.
[Native receipt](evidence/jtc-e2e-002-ember-native-tmux35-passthrough-l3-receipt.json)
[tmux 3.5a source release](https://github.com/tmux/tmux/releases/tag/3.5a)

## JTC-IN-003 Ember composition through a font change

Exact Ember `f0e6dc19` retained a real IBus XIM preedit while a native
font change resized the foreground PTY from 91×19 to 53×10. Selecting
the candidate committed `你好` once. Restoring the original size during
a second preedit restored the 91×19 grid. Escape cancelled that preedit
without emitting bytes. All 15 literal wire controls passed. The run
used font hot reload in one private X11 output. Physical output
transitions, candidate rectangle tolerances and attachment generations
remain open.
[Native receipt](evidence/jtc-in-003-ember-real-ibus-font-geometry-l2-receipt.json)

## JTC-RES-004 Aether Channel ACK identity and recovery

Exact Aether `934f8b42` held an actual consumer ACK while its
foreground PTY produced 35 frames and returned five literal DSR
replies. The backend refused ACKs with wrong revision, epoch,
generation, stream or sequence. A valid ACK displayed the newest
frame. A malformed delivery injected at the native notification
boundary paused writes. Snapshot recovery resumed on the original
PTY through polling. An ACK from the retired attachment left the
new tab writable. The remaining adapters and subscription budgets
still require independent coverage.
[Native receipt](evidence/jtc-res-004-aether-native-cross-epoch-ack-l2-receipt.json)

## JTC-RES-007 Aether private task identity and approval replay

Exact Aether `934f8b42` connected to a private Workspace task host
and reopened the same pending approval after closing its native
view. The host refused a validly formatted wrong task ID, wrong
incarnation and wrong view generation. The actual native decline
reached the isolated provider once. A fresh request replaying that
consumed approval was refused, and the provider receipt count
stayed one. The other native product routes still require their
own identity and replay controls.
[Private task receipt](evidence/jtc-res-007-aether-native-private-task-identity-l2-receipt.json)

## JTC-UNI-003 Ember contraction and one-cell selection

Ember `6840186` tracks an admitted drag separately from its end
cell. A plain click stayed empty and a drag that returned to its
first cell copied that cell, including after new terminal output.
Four focused selection tests passed.

The native fixture waited for the held drag update before returning
the pointer to the selected cell. Exact optional baseline
`1644e1c9` copied zero of six contracted heads and zero of six
restored combining tails. Optional candidate `dd5a46e` passed six
of six CPR, geometry, head, tail and combined-copy checks on Glow
and in two WGPU runs. The archive keeps the earlier WGPU runs with
unwitnessed input timing. Other no-wrap geometries, alternate-screen
and the other products remain open.
[Glow receipt](evidence/jtc-uni-003-ember-glow-single-cell-drag-l2-receipt.json)
[WGPU receipt](evidence/jtc-uni-003-ember-wgpu-single-cell-drag-l2-receipt.json)

## JTC-E2E-001 five-product native X11 application journeys

Anvil `ff962a18` and Forge `5a712644` passed nine controls each
through native GTK and AT-SPI. Ember `f0e6dc19` and Frost
`eb70e1d4` passed the same application sequence in private X11
windows. All four saved mixed UTF-8 in real Vim9, searched to a
distant less match, picked exact fzf output, and returned from
resized top to the original PTY before cycling a sibling pane
and copying exact retained history. This extends the existing
exact Aether journey to all five X11 products.

Vim, less and fzf restored the primary pixels. The observed top
binary cleared the primary screen and restored the cursor. The
actual Ember and Frost PTYs then returned the expected cursor,
inactive alternate-screen mode and visible cursor mode. The
remaining desktop paths and unified release candidates retain
their own verification.
[Anvil receipt](evidence/jtc-e2e-001-anvil-native-combined-l2-receipt.json)
[Forge receipt](evidence/jtc-e2e-001-forge-native-combined-l2-receipt.json)
[Ember receipt](evidence/jtc-e2e-001-ember-native-combined-l3-receipt.json)
[Frost receipt](evidence/jtc-e2e-001-frost-native-combined-l3-receipt.json)

## P08 unified local source and package validation

All seven production graphs resolve exact core `0ba3707d`. The
core passed both independent-engine toolchains and the serial Linux
PTY tests. Anvil, Forge, Ember and Aether produced optimized binaries,
validated their private package lifecycles, and passed their measured
native gates. This batch leaves public promotion open and preserves
the Ember drain and Frost replay and XIM gaps.
[Exact candidate and results](family-unified-validation-2026-12-01.md)

## JTC-RES-005 Ember drain recovery under delayed process scans

An installed Ember test first issued its next command while the
peer PTY was still draining. The exact binary passed a fresh native
run that waited for peer retirement and the original 72×24 geometry.
Independently, a real owned PTY fixture delayed each process directory
read and reproduced five pending callbacks on `4b2ccf12`, even after
all other session members were absent.

Ember `d144c971` keeps one verified empty observation across
callbacks and discards it on a nonempty scan or ownership error.
The same delayed run completed on callback two and reaped exit
code 7. Six focused adapter checks passed. The optimized
`30bcf2b8` default and opt-in builds, deterministic packages and
private upgrade and rollback passed. Two independent native
default sessions verified sibling retirement, original 72×24
geometry and the next command on the original PTY. This closes
JTC-RES-005 again with the delayed scan and full native evidence.
[Failure receipt](evidence/jtc-res-005-ember-real-slow-scan-before-l1-receipt.json)
[Repair receipt](evidence/jtc-res-005-ember-real-slow-scan-fixed-l1-receipt.json)
[Installed follow-up receipt](evidence/jtc-res-005-ember-common-core-30bcf2b8-native-retirement-l1-receipt.json)

## JTC-HIST-004 Aether pauses and continues literal archive search

Aether `dba891bb` uses the shared core allowance in ordinary local
literal Find. Each explicitly requested action can decode up to
4,096 rows and pass 512 KiB through the literal matcher. When that
allowance reaches its limit, the native client keeps the current
page and selection and enables Older match.

Two exact bundled debug executables ran against real foreground
PTY output in WebKitGTK. The second preserved a nonempty selected
match at the limit. Continuing found the older original result
without seeing the append. Fresh Find reached the appended match.
Clear retired the old result. The wire replies and literal clipboard
matched. The 14 Rust search controls and all 563 Web tests passed.
[Native and test receipt](evidence/jtc-hist-004-aether-native-literal-work-bound-l2-receipt.json)

## JTC-HIST-004 Unified Ember native limit and installer rerun

Exact optimized Ember `42fff687` passed ordinary Find with 50,000
real foreground rows on its built default executable, the fresh
privately installed default and the active rich opt-in binary.
The 8 MiB scan ceiling and the 20,000-match ceiling each reported
partial results. The six terminal body snapshots in each run
matched their own baseline. The foreground PTY returned literal
DSR and received zero search input. Both staged packages reproduced
and passed the private lifecycle checks.
[Exact native and package receipt](evidence/jtc-hist-004-ember-unified-42fff687-installed-limit-l2-receipt.json)

## JTC-UNI-003 Frost in-row growth on the unified core

Core `4989defc` composes the explicit Frost in-row growth API
from `9bcd1c4` onto `0ba3707d`. The bridge between the two
native policies preserves Frost's untouched-neighbor restriction
and Ember's separate metadata guard. A newly added written-blank
vector remains an explicit placement proposal.

Rust 1.86 passed 532 engine tests, 12 Frost rich controls and 26
rich-history controls. This commit is preserved as a separate
local core candidate. App wiring, exact frontend repins and
native placement coverage remain open.
[Core-only receipt](evidence/jtc-uni-003-frost-unified-core-in-row-growth-l0-receipt.json)

## Frost sealed replay observers and explicit profile differences

The isolated Frost observer commit `9c25bac5` passed all 53,992
title records and 44,720 color records. The original compressed
and canonical seals are intact. The observer preserves each
legacy display field, validates newer geometry and ownership
sidecars independently, and checks completed image pixels in
both screen domains.

The profile model derives the current expected RIS sync and
screen-owner cancellation states from the delivered fixture
prefix. Repeated legacy alternate sets preserve pending data.
The two narrow models require the documented current values,
keep other fields exact and check their own negative controls.
Eight focused tests passed. The full actual streams and earlier
failure iterations are archived.
[Alternate ownership receipt](evidence/jtc-vt-005-frost-sealed-alternate-ownership-l0-receipt.json)
[RIS synchronization receipt](evidence/jtc-vt-007-frost-sealed-ris-sync-l0-receipt.json)

## JTC-IN-004 Installed shared GTK native pointers

Each exact installed unified Anvil and Forge passed fifteen
actual native controls. Both emitted exact modifier bits, reported
wide-tail hits, retired stale releases across encoding changes
and resize, and let Shift copy the UTF-8 selection without PTY
input. Ordinary wheel reports passed. Control-wheel changed host
font geometry and emitted no PTY bytes.

A separate passive GTK observer proved two absolute pixel
failures per product before and after resize. Raw native input at
an integer coordinate transformed to a float just below the
boundary. The existing floor conversion then encoded Y one
pixel low. The relative geometry checks still passed. Raw
event and inverse-origin witnesses remain separately archived.
[Anvil native pass](evidence/jtc-in-004-anvil-native-shared-pointer-passed-l2-receipt.json)
[Anvil pixel failure](evidence/jtc-in-004-anvil-native-shared-pointer-failed-l2-receipt.json)
[Forge native pass](evidence/jtc-in-004-forge-native-shared-pointer-passed-l2-receipt.json)
[Forge pixel failure](evidence/jtc-in-004-forge-native-shared-pointer-failed-l2-receipt.json)

## JTC-HIST-004 Combined native Frost search and cancellation

Frost `68d8ae97` on `0ba3707d` passed all 2,407 default tests,
including the component work bounds, stale reveal targets and the
full frozen title and color corpora. Both optimized packages
reproduced and passed private install, upgrade and rollback.
At the installed default and active stable-width profiles, a real
foreground PTY produced 50,000 rows. Each Find showed the latest
8,192 of 50,002 rows. Independent literal and regex misses stated
that the retained search scope was partial. The anchored regex
resolved one known line. Query edits preserved the viewport, Enter
navigated to the match, and Find typed no bytes into the PTY.

The installed default also replaced a broad query with one retained
hit while preserving the same marker. A real `CSI 3J` from that
PTY retired the match. Find continued to show `No matches` over
subsequent refreshes. The wire contained only the expected
`ESC[1;26R` CPR. The raw archive preserves the earlier OCR attempt
that missed the short status badge and the calibrated retry.
The exact unified Ember worker separately passed all 24 cancellation,
source identity and bounded continuation tests. These results and
the earlier GTK and Aether runs close the Appendix A case.
[Installed default](evidence/jtc-hist-004-frost-unified-68d8ae97-installed-default-l2-receipt.json)
[Installed stable-width](evidence/jtc-hist-004-frost-unified-68d8ae97-installed-feature-l2-receipt.json)
[Ember worker](evidence/jtc-hist-004-ember-unified-42fff687-search-worker-l0-receipt.json)

## Ember Vim departure and foreground shell input

The older Ember `bfeab830` bare Bash failure now has a native PTY trace.
Vim's `k2` termcap query was already read. The terminal wrote its reply
0.583 ms after the actual `:wq` input. Vim still owned the foreground at
both writes. The matching reply became a prefix in Bash Readline,
followed by the correctly typed `less` command. The pager never started.

Three ordinary runs against the exact installed Ember `42fff687`
reached the pager with only the intended command in Readline. A separate
controlled fixture emitted an explicit query in true `VimLeavePre`
and reproduced the failure on that installed binary. The final query
and `DECRST 1049` arrived in one read when Bash was already the
foreground group. The Co reply entered the next command and blocked
its first launch. The retirement boundary has to account for queued
terminal output and the exiting screen, including both observed timings.
[Historical native failure](evidence/jtc-e2e-001-ember-vim-response-shell-input-failed-l3-receipt.json)
[Controlled installed native failure](evidence/jtc-e2e-001-ember-unified-vim-exit-query-failed-l3-receipt.json)

Independent VTE 0.68 answered cursor queries and remained silent for
standalone Co and combined Co/TN. Its Bash command after Vim exit
passed within that capability behavior. The source, wire and tty
mode trace preserve the comparison.
[VTE native silent-responder control](evidence/independent-vte-exit-query-control-2026-12-02.tar.gz)

## Native retained-search source isolation

Released Ember and Frost repeated A-to-B replacement on real
X11 retained history. The B result stayed selected. An independent
foreground PTY showed no B result and found the new source's C
matches. Neither Find typed into its PTY. Both reading markers
stayed in place during query editing. These synchronous controls,
the finite work limits, and the pending GTK and Aether
replacement evidence close JTC-HIST-004.
[Exact Ember and Frost source and viewport checks](evidence/hist004-ember-frost-native-retained-source-isolation-2026-12-02.tar.gz)

## Current Aether incremental-frame recovery

Released Aether `98ee7b79` rejected a wrong delta base, a
cross-layout delta, a repeated frame revision and the retired
owner of a real native Channel. Each refusal left the last
valid paint in place. Recovery delivered the newest frame on
the original PTY. With actual delivery held, the PTY still
processed 20 updates and returned a status query. The backend
refused a wrong ACK and an old attachment ACK. The exact
frontend frame, packed Channel and lifecycle suite passed
220 cases. These results and the byte-identical native
incremental versus full comparisons close JTC-RES-004.
[Native delta faults, held ACK and component controls](evidence/res004-aether-98ee-real-channel-faults-and-recovery-2026-12-02.tar.gz)

## GTK remote tmux reattachment

Anvil and Forge followed the remote Vim9 save with a real
remote tmux 3.2a session. Both nested PTYs reported
`tmux-256color` and received the exact query, keyboard and
bracketed clipboard bytes. A second ordinary OpenSSH client
reattached to the original remote pane and passed the fresh
key to the same nested process. Both endpoints ran on the
same physical host in separate namespaces.
[Native nested remote PTY wires and reattachment](evidence/e2e003-gtk-remote-native-tmux-reattach-2026-12-02.tar.gz)

## Frost explicit in-row growth and native selection

Frost `da5bc3f2` activates the `4989defc` in-row growth API through
an explicit startup profile. Whole, scalar and bytewise real PTY
feeds covered combining text, the plane emoji variation and a
prewritten adjacent Q. The native growth, stable-width and unset
controls passed 27 exact clipboard and cell-span checks and 36
literal cursor reports. Default scalar and stable-width controls
kept their earlier positions.

The first growth candidate placed the emoji correctly and refused
its selected variation selector. The repair certifies the selector
from the same admitted annotation head used to copy the selected
text. Clipboard policy tests also passed for unsupported selectors,
raw external strings and bidi controls. The native archive contains
the failed run and the corrected controls.
[Component and clipboard policy receipt](evidence/jtc-uni-003-frost-inrow-growth-l0-receipt.json)
[Native growth and default controls](evidence/jtc-uni-003-frost-inrow-growth-l2-receipt.json)

## Frost placement at a pending wrap and retained reflow

Two fresh installations of the exact optimized Frost `e7de4e95`
traced the same source from live placement through a real 38-to-65
column resize. An ordinary B triggered the pending wrap in one
run. The following plane with VS16 grew to two cells. After the two
source rows merged, an actual pointer selection copied the original
UTF-8 emoji and X. The paired run placed the emoji itself at the
first cell after pending wrap. Its head was one cell before any
archive operation, and its copy omitted the selector. The Frost
checkpoint precedes the terminal's actual wrap callback. Both
observations and the earlier geometry-only failure are retained.
[First wrapped cell](evidence/jtc-uni-003-frost-d918-native-physical-wrap-first-l2-receipt.json)
[Retained two-cell head](evidence/jtc-uni-003-frost-d918-native-physical-wrap-second-l2-receipt.json)

## Frost in-row grapheme profile release

Frost `065890b5` exposes `in-row-growth-v1` through the
existing `native-grapheme-stable` feature. The feature-enabled
build passed nine X11 copy, CPR and placement trials in the new
profile and nine controls in `stable-width-v1`. Native clipboard
checks preserved uncertified joiners and selectors as refusals
and copied two certified emoji presentation sequences byte for
byte. The separate default build matched all nine legacy scalar
observations with the growth profile requested. Both packages
reproduced independently and passed private install and rollback.
The feature package SHA-256 is
`6bcc1b7fff41e12649c49e61a12bfc1a520638e365b11c813afb085be32b2a80`.
The default package SHA-256 is
`3cd20829ef39ce6587709b1a23021fdb146a70a9443c9c812e5c002f33697277`.
[Release source](https://github.com/beamiter/frost/commit/065890b53beb6859f5ead0d6e233a7b7148ee394)
[Exact native and package receipts](evidence/uni003-frost-in-row-growth-native-release-2026-12-02.tar.gz)

## GTK native affine pointer precision

Shared core `f9594dbe` keeps the native pointer coordinates in
double precision through the inverse affine transform. The
view passed 57 serial non-display component tests, including
recorded integer boundaries and actual subpixel cases. In a
separately built Anvil candidate using the identical view source,
all 17 native checks passed both with and without the GTK
geometry observer. The absolute SGR Y coordinate returned 23
before and after native resize. The precision candidate record
tracks the corresponding local product repins.
[Shared GTK source](https://github.com/beamiter/jterm_core/commit/f9594dbe5d34fa593c6ddc0b9c84382c0bb903b6)
[Serial component results](evidence/in004-gtk-native-affine-pointer-components-2026-12-02.log.gz)
[Installed native Anvil evidence](evidence/jtc-in-004-anvil-affine-f64-native-correction-l2-receipt.json)

## Native Fcitx5 over ordinary OpenSSH

Released Anvil, Forge, Ember and Frost each passed six native
X11 checks through ordinary OpenSSH. The remote foreground
PTY received zero bytes during preedit and cancellation. One
candidate key committed the exact UTF-8 bytes for “你好” once.
English, Return, Backspace, Up and Ctrl+C also matched the wire
oracle. The client and server used separate network namespaces
on the same physical machine.
[Native Anvil and Forge](evidence/e2e003-gtk-fcitx5-ordinary-ssh-2026-12-02.tar.gz)
[Native Ember and Frost](evidence/e2e003-winit-fcitx5-ordinary-ssh-2026-12-02.tar.gz)

The exact native Aether `98ee7b79` desktop also passed all six
ordinary OpenSSH Fcitx5 controls. Its remote foreground PTY
received one literal `你好` commit, zero preedit and cancellation
bytes, and the exact direct key and terminal-control sequence.
All five products have passing software namespace journeys.
The independent physical-host gate remains open.
[Exact Aether remote IME receipt](evidence/jtc-e2e-003-aether-native-fcitx-ordinary-ssh-l3-receipt.json)

## Ember and Frost native pressure and PTY retirement

Ember `42457357` and default Frost `065890b5` each seeded
12,001 archive rows and kept replying to status queries while
native Find located the retained marker. A separately owned
PTY received one exact 2,048-byte bracketed clipboard record.
Ember's visible multiline confirmation admitted the paste
only after a separate Enter. Each application then created and
retired 100 distinct PTY process incarnations through its
normal native tab entry point. Every round restored the original
PTY master descriptors. The original PTY remained interactive
and final retirement removed the last application-owned PTY
master descriptors.
[Exact Ember wires and lifecycle records](evidence/res006-ember-native-pressure-and-100-pty-lifecycles-2026-12-02.tar.gz)
[Exact default Frost wires and lifecycle records](evidence/res006-frost-native-pressure-and-100-pty-lifecycles-2026-12-02.tar.gz)

## GTK native pressure and PTY retirement

Anvil `17a9b325` and Forge `6922c128` searched a 6,001-row
archive while its foreground PTY kept producing output and
answering status queries. Each independent second PTY received
one exact 2,048-byte bracketed clipboard record. Both products
then completed 100 native creates and natural retirements.
The two master descriptors belonging to the original PTY
returned after every round and reached zero after its final
exit. At a saturated archive's advancing retention boundary,
the native Find cursor reported that its saved source had
changed. These runs complete the five native PTY pressure and
retirement routes. The remaining JTC-RES-006 scope covers
parser work accounting and allocation ledgers under load.
GTK mixed-row conceal timing remains under the rendering work.
[Native wires, process incarnations, descriptors and controls](evidence/res006-gtk-continuous-native-pressure-and-100-pty-lifecycles-2026-12-02.tar.gz)

## Shared native width policies

The shared engine now includes Ember's verified no-wrap
margin growth and same-row single-width neighbor handling.
It checks the saved cells, annotations and underline
metadata before moving the grapheme. Frost's separate in-row
policy requires an untouched neighboring cell. Rust 1.86
passed 1,155 engine and integration tests, including exact
Frost refusal and Ember original-text, displacement and
geometry controls. The native Ember release still requires
an exact frontend pin and installation test.
[Full Rust 1.86 test output](evidence/uni003-shared-ember-width-and-frost-policy-msrv-2026-12-02.log.gz)

## Frost native pointer ownership at two software scales

The installed Frost default at X11 scale 1 and the feature-built
precision candidate at scale 1.5 each passed 11 native controls.
Matching press and release bytes, a physical drag and wheel, an
exact wide-tail hit, and the next click after actual PTY resize
used the active geometry. XQueryPointer confirmed the original
button remained held during mode and viewport changes. The old
release produced no report. Holding Shift selected and copied
`A中B` locally, and the wire contained no corresponding mouse
bytes. Both separate point scans advanced one pixel per step.
[Default package](evidence/jtc-in-004-frost-base-native-pixel-controls-l2-receipt.json)
[Precision package](evidence/jtc-in-004-frost-precision-native-pixel-controls-l2-receipt.json)

## Zero-byte parser work and post-wrap engine placement

The shared feed loop uses a finite step budget. A genuine incomplete
UTF-8 carry produced a replacement at offset zero and left the next
byte available. A bounded callback challenge dispatched 18 zero-byte
steps and stopped. Charging only consuming steps in the isolated
negative failed at the nineteenth dispatch.
[Exact parser work receipt](evidence/jtc-res-006-shared-parser-zero-byte-work-budget-l0-receipt.json)

Core `2218a47e` captures the Frost growth checkpoint after the host
finishes the real wrap, before idle and write callbacks. The original
core failed four new cases. All 19 focused native engine tests passed
on current stable and Rust 1.86. The tests account for the original
history rows and charge after physical scroll, and retain the exact
neighbor and callback refusal rules. The optimized product follows
under a separate exact pin.
[Exact Frost post-wrap engine receipt](evidence/jtc-uni-003-core-frost-post-wrap-l0-receipt.json)

The exact GTK precision component binary also passed four displayed
resource tests for each of Cairo and NGL. A shared image budget
rejected a second owner, retained the original charge over 1,000
offscreen paints, and returned to zero when the last backing hold
was released. Synchronized image transitions, rectangle snapshot
retirement, and GTK color-tag reuse and release passed independently.
[Displayed GTK resource component receipt](evidence/jtc-res-006-gtk-native-component-resource-bounds-l0-receipt.json)

## Installed Frost post-wrap and retained width

Exact Frost `0c36073` on core `2218a47e` passed both real-PTY
wrap placements. The first head triggered the wrap in one run.
An ordinary B triggered the wrap before the head in the control.
Both heads grew to two live cells and kept their width after a
38-to-65-column history reflow. Native pointer copy returned
`✈️X` byte for byte in each. Independent private package staging
reproduced the same bytes and kept configuration and state through
install, upgrade and rollback. The integrated local engine commit
`732dada` passed all 1,164 Rust 1.86 tests.
[Installed Frost exact receipt](evidence/jtc-uni-003-frost-2218-installed-post-wrap-reflow-l2-receipt.json)
[Integrated Rust 1.86 test output](evidence/p06-integrated-frost-post-wrap-engine-msrv-2026-12-02.log.gz)

## Native GTK texture lifetime under output pressure

Exact Anvil `752114af` on Cairo and Forge `c83becd9` on NGL each
completed 24 normal alternate-screen image upload/delete pairs.
Independent PTY replies and mapped color checks verified every
phase. A passive weak-reference observer counted the marked
64×64 fixture textures. Each application created and finalized
24 of them, peaked at one and returned to zero after every
deletion. The foreground producer continued changing terminal
text while the image operations ran.
[Exact Anvil texture witness](evidence/jtc-res-006-anvil-precision-native-texture-lifetime-l2-receipt.json)
[Exact Forge texture witness](evidence/jtc-res-006-forge-precision-native-texture-lifetime-l2-receipt.json)

## Installed GTK pointer releases

Anvil `72a5d325` and Forge `8731b844` pin core `f9594dbe`.
The installed executables each passed 17 native observed
controls. The absolute SGR pixel and wheel coordinates matched
the independent GTK geometry before and after a real resize.
The two packages reproduced independently and passed private
installation, upgrade and rollback. Their SHA-256 digests
are `e7ddfec23624977064fe6814c9f569dabd658b199ff74b43f469fa60f622f04a`
and `4bb8e2535ba866069cffa85664dbcb2409bb580a2e45bd3d3e81df7491a7d2dd`,
respectively.
[Exact installed mouse bytes and release packages](evidence/in004-native-gtk-affine-release-2026-12-02.tar.gz)

Default Frost `065890b5` also extended a real held native
selection while its original PTY admitted and parsed 12
additional rows. The painted anchor remained current, and
native PRIMARY and CLIPBOARD returned the exact row text.
[Frost selection chronology and clipboard proof](evidence/in004-frost-native-held-drag-2026-12-02.tar.gz)

## Delayed GTK IME callback and font geometry

Exact Anvil and Forge each changed their active font metrics
after switching from an actual Fcitx5 preedit in A to B. The
rectangle passed to GTK matched the independent cursor
geometry within the one-device-pixel tolerance, with zero
observed error. A deliberately delayed native GTK signal
reached the original connected commit handler after the
switch and again after A retired. The old text reached none
of the three PTYs. Fresh input reached B and the new C owner.
[Exact GTK rectangle and stale callback receipts](evidence/in003-gtk-held-native-callback-2026-12-02.tar.gz)

The released Frost X11 test changed font size from 24 to 18
during native B preedit. The drawn caret stayed within the
predeclared one-pixel tolerance against its PTY marker.
[Frost native font and drawing controls](evidence/in003-frost-native-font-change-2026-12-02.tar.gz)

## Alternate-screen grapheme separation and component cache bounds

The same installed Frost `0c36073` exercised an orphan VS16 on
both real alternate transitions. The active alternate head grew
to two cells and copied `✈️Y`. The old primary head returned at
the same measured pixels and copied `✈X`. Only the two expected
cursor reports reached the owned foreground PTY.
[Native alternate-screen width and clipboard](evidence/jtc-uni-003-frost-2218-installed-alternate-width-l2-receipt.json)

Exact Aether renderer components passed 83 tests for raster
cache reuse and eviction, canvas dimensions and received
frame budgets. The exact Ember and Frost default components
passed six and 17 tests of owned cache, image admission and
projection work bounds, respectively. The results cover the
named component limits and their input and eviction controls.
[Aether renderer cache](evidence/jtc-res-006-aether-controlled-client-cache-bounds-l0-receipt.json)
[Ember cache and image admission](evidence/jtc-res-006-ember-controlled-client-cache-bounds-l0-receipt.json)
[Frost projection work](evidence/jtc-res-006-frost-controlled-client-cache-bounds-l0-receipt.json)

## Captured-output scheduler and Aether pointer components

Runtime `c2b74c5` passed all 121 session-actor library tests.
A deterministic control demonstrated a pending query reply being
overtaken by the quit bytes, then verified the corrected order when
the captured output extent was applied and its response published.
A reader waiting on a full channel contributes to that fixed extent.
Future output, cancellation and close passed separate controls.
Ember's frontend cohort and the native quit test remain separate.
[Exact runtime component logs](evidence/p07-ember-captured-output-runtime-component-2026-12-02.log.gz)

Exact Aether precision pointer and selection modules passed all 33
component tests, including capture across an edge, stale attachment
and scale rejection, and the 64-pulse wheel admission budget.
[Aether current component receipt](evidence/jtc-in-004-aether-precision-pointer-components-l0-receipt.json)

## Staged GTK mixed conceal baseline

The fixed-mask GTK prototype `782de686` reproduced its high
preparation cost on 32×240 alternating conceal cells. For five
fresh Cairo samples the median total was 244.057 ms, with
241.226 ms in extraction. A separate native tag-range scan
measured 80.383 ms for 3,840 spans. The measurements belong to
the staged complete-mask path. The original pixel controls
remain the independent reference for any extraction optimization.
[Exact staged Cairo executable, source and raw timing](evidence/gtk-staged-conceal-32x240-baseline-2026-12-02.tar.gz)

A matched owned-Pango prototype preserved every mask-union and
full-surface pixel comparison across Cairo and NGL. For the
32×240 mixed checker, median preparation including Pango layout
construction fell from 116.635 to 46.400 ms on Cairo and from
161.565 to 62.629 ms on NGL. The fully hidden Cairo control
rose from 0.362 to 0.978 ms. This prototype exercised staged
ASCII rows and left production integration open.
[Owned Pango geometry source, timings and pixel controls](evidence/gtk-staged-conceal-owned-geometry-prototype-2026-12-02.tar.gz)

The next matched prototype walked Pango character geometry once
per owned layout. All 16 Cairo and NGL pixel comparisons passed.
Checker preparation including layout construction fell from
164.234 to 10.614 ms on Cairo and from 164.331 to 11.506 ms
on NGL. The fully hidden control still rose from about 0.36 to
0.92 ms. The staged experiment leaves production integration
and complex-text verification open.
[Linear staged prototype, exact timing and pixel controls](evidence/gtk-staged-conceal-linear-owned-geometry-prototype-2026-12-02.tar.gz)

A separate guarded prototype checked ten native Cairo and NGL
processes. The proportional ASCII checker used the new walk.
Fully hidden, multibyte LTR, mixed RTL and missing-family font
trials used the original native extraction and retained exact
mask unions and surface pixels. These controls verify the fallback
routing in the staged adapter. Production integration remains open.
[Guarded ASCII admission and native complex-text fallback](evidence/gtk-staged-conceal-guarded-routing-prototype-2026-12-02.tar.gz)

The current-based GTK port `b93e2b8` passed 60 non-display tests
and 14 fresh Cairo and NGL processes. The native controls covered
concealed color glyphs, selection, neighboring ink, ligatures,
palette updates, dense rows and direct host edits to the mounted
buffer. This establishes the current correctness baseline.
[Exact GTK port, executable and native controls](evidence/gtk-current-complete-mask-component-2026-12-02.tar.gz)

The first integrated linear probe preserved the exact masks and
direct-edit fallback. The per-run native tag verification kept
the preparation cost at 243.328 ms on Cairo and 268.737 ms on
NGL, above the matched 236.551 and 261.376 ms baselines. The
experiment was retired.
[Integrated probe, full masks and fresh timing samples](evidence/gtk-integrated-linear-negative-probe-2026-12-02.tar.gz)

Exact isolated `16fb3e83` derives style runs from the owned
publication and verifies mounted GTK mutations. In a real blank
startup followed by a 32×240 mixed conceal update, Cairo mask
preparation fell from 255.573 to 10.848 ms and NGL from 250.750
to 11.025 ms. The masks and the full painted surfaces were exact.
Uniform hidden preparation stayed around 0.22 ms. An actual
native tag change moved character advance from 10 to 12 pixels
and correctly retired the fast path. The ordinary stylesheet
letter-spacing request had no effect in the measured environment.
All 18 fresh native processes and 60 non-display tests passed.
[Exact owned-publication implementation and native timings](evidence/jtc-res-006-gtk-owned-publication-linear-l0-receipt.json)

The current upstream `9031970` native row cache passed 60 library
tests and eight independent Cairo and NGL controls. A paired run
measured both approaches after the same mounted blank-to-mixed
update. On 32×240, upstream preparation took about 48 ms for
repeated mixed rows and 59–60 ms for distinct rows. The guarded
preparation took about 11 ms in all four mixed cases. The matched
uniform-hidden controls stayed at about 0.41 ms. The local core
contains the exact upstream GTK baseline.
[Twelve fresh paired measurements and native baseline controls](evidence/jtc-res-006-gtk-current-native-and-owned-row-l0-receipt.json)

The guarded path was then ported onto the exact upstream native
cache and compositor. Local core `486e634` has the tested GTK
tree and the combined Frost engine. All 60 non-display and 20
fresh native controls passed again on the combined source. The
32×240 checker prepared in 10.882 ms on Cairo and 11.213 ms on
NGL. Mixed ASCII and multibyte rows used both routes and matched
the complete native masks and rendered pixels. Uniform hidden
preparation remained near 0.23 ms. Installed product repinning
and release measurements remain open.
[Isolated upstream port source and native fallback controls](evidence/jtc-res-006-gtk-903-owned-linear-l0-receipt.json)
[Exact local-core build, timings and native controls](evidence/jtc-res-006-gtk-guarded-conceal-integrated-core-l0-receipt.json)

Anvil `3ef88d2` and Forge `8bd38f95` now pin the exact integrated
`486e634` source in isolated release candidates. All four main
and helper Cargo graphs resolved with the committed locks. The
Flatpak update and check passed for each product. Vendor source,
bundle and Nix archive identities also passed preflight. The
Anvil optimized application entered immutable compilation.
Installed product measurement remains a separate gate.
[Exact Anvil and Forge release graph and package preflight](evidence/gtk-dual-486e-release-graph-preflight-2026-12-02.tar.gz)

## Aether attachment-generation IME and caret

Exact installed Aether `50dfe536` recovered the same real PTY
from attachment generation 1 to 2. The old input method's
actual delayed commit reached WebKit and was canceled before
DOM delivery. The obsolete backend owner was also rejected in
an independent request. The current owner committed fresh native
Chinese plus a physical key, and the PTY byte comparison passed.
The fresh caret matched the predeclared logical tolerance at
1.5× in the private software compositor. The delayed DOM-handler
path and the physical display scope remain open.
[Exact Aether recovery, native IME and caret receipt](evidence/jtc-in-003-aether-attachment-caret-l2-receipt.json)

## Linux foreground PTY reply ownership

The bare Bash reproduction traced a Vim XTGETTCAP reply into
the restored canonical input state. Readline entered reverse
search before the next command. The shared actor's optional
Linux route associates reply input with the observed foreground
incarnation and input mode. The writer checks its live owner
again before every write, including a partial suffix. An
observed return to canonical mode retires that same owner
until a new eligible state settles. Normal same-owner CPR
and XTGETTCAP still work. This implementation samples
operating-system state around the I/O boundary.

Rust 1.89 passed 193 runtime tests. A scoped Ember
development executable repeated the full bare Bash native
Vim9, less, fzf, top resize, split and retained-copy sequence.
The official frontend build and install gate are still open.
[Exact runtime test log](evidence/e2e001-pty-reply-owner-runtime-msrv-2026-12-02.log.gz)
[Original failure, raw PTY controls and repaired development run](evidence/e2e001-ember-native-reply-owner-regression-2026-12-02.tar.gz)

## Exact native grapheme release

Released Ember `d8b198f7` passed 18 native CPR and byte-exact
clipboard trials on Glow and 18 on WGPU. Each actual render
matched all 177 opaque pixels of an independent Pango
reference. The feature binary with the runtime profile unset
and the separately built default binary matched all 18
previous-release default results. Both packages reproduced and
passed private installation and rollback. The six edge and
neighbor controls also passed on both renderers.
[Exact Ember builds, native bytes, pixels and packages](evidence/uni002-ember-native-grapheme-exact-2026-12-02.tar.gz)

Frost `065890b5` repeated flag and modified-ZWJ geometry and
original-byte copying under whole, scalar and bytewise input.
The five-product native matrix and earlier shared engine
evidence close JTC-UNI-002.
[Exact Frost regional indicator and modified-ZWJ proof](evidence/uni002-frost-native-regional-indicators-exact-2026-12-02.tar.gz)

## Delayed Aether native commit continuation

In two native Aether `98ee7b79` runs, real Fcitx input created
the original DOM adapter continuations. The fixture delivered
one after focus switched to B and another after A retired and
C attached. The actual PTYs received fresh b and c in their
current owners and no delayed text. Native backend rectangle
measurement remains open.
[Exact native continuations and raw PTY wires](evidence/in003-aether-native-delayed-commit-2026-12-02.tar.gz)

## Reversible same-row Frost placement

The exact installed Frost `0c36073` baseline retained its
advertised same-row growth policy. At the penultimate column,
VS15 remained a two-cell proposal. At the final column, VS16
kept the existing one-cell head. Four native probes verified
both DECAWM settings, literal CPR, copy and preserved neighbors.
[Installed baseline and reusable native probes](evidence/frost-uni003-native-edge-baselines-2026-12-02.tar.gz)

Core `461bc51` adds an explicit reversible same-row path for
penultimate VS15 contraction and final-column VS16 growth into
an unwritten left cell with DECAWM disabled. It emits the
restored tail in the row mutation and checks callback source
identity before restoring a checkpoint. Rust 1.86 passed 530
library, 23 Frost and 26 native history tests. The optional
Frost product `f604c20` passed both locked type checks and the
Git package-source export for this core.
[Exact scoped engine tests](evidence/jtc-uni-003-core-frost-reversible-in-row-l0-receipt.json)
[Exact product preflight](evidence/frost-reversible-product-preflight-2026-12-02.tar.gz)

## Combined Ember response ordering runtime

The isolated Ember `5c7269f` frontend passed its two keyboard
cohort tests and four previous protocol and ordering checks
on exact `c2b74c5`. Runtime `b324040` combines captured output
and foreground receiver protections. Rust 1.89 passed 192
library tests and four Linux PTY integrations. An integrated
control slices an owned query through byte budgets and keeps
the same reply receiver in the FIFO before the subsequent key.
[Exact keyboard cohort component evidence](evidence/p07-ember-c2b-keyboard-cohort-component-2026-12-02.tar.gz)
[Combined runtime MSRV and PTY results](evidence/p07-ember-combined-reply-owner-runtime-msrv-2026-12-02.log.gz)

## Ordinary OpenSSH to an independent Linux guest

Released Anvil `72a5d325` connected through ordinary
OpenSSH to a separately booted Linux guest on a private
bridge. The boot identity distinguished the two kernels.
Eleven native wire controls passed. Remote Vim 9.2 saved
the exact UTF-8 text, and a second SSH client reattached to
the original tmux PTY and process.

The guest also emitted two real OSC7 reports for existing
directories using localhost and its guest hostname. A live
CPR witnessed receipt of each report. A subsequent native
local terminal kept the original scoped working directory
according to both its shell and its process record. The
guest and client shared one physical machine. This evidence
and the earlier native OpenSSH product matrix close
JTC-E2E-003.
[Independent kernel, native application wires and cwd controls](evidence/e2e003-native-openssh-independent-kernel-2026-12-02.tar.gz)

## Native Aether pointer epochs and Ember comparison

Exact installed Aether `50dfe536` passed all seven actual native
WebKit pointer phases. The captured pixel release clamped at the
painted edge. Held releases emitted no old SGR data after a real
reporting-mode change or an actual 86-to-72-column PTY resize.
A separate Channel drag retired its local selection on alternate
entry and preserved the original PTY through fresh recovery input.
[Installed Aether pointer evidence](evidence/jtc-in-004-aether-precision-native-pointer-l2-receipt.json)

The exact Ember `5c7269f` keyboard-cohort candidate passed the
ordinary native Vim return to less. Its controlled VimLeavePre
fixture reproduced the retiring application's Co reply in Bash.
Exact combined source `afcb26bc` carries both protections and passed
all test-target type checks. The exact privately installed debug
binary passed the ordinary and forced Vim exits, six independent
reply and keyboard controls, and the full bare Bash application
sequence. The composed engine and runtime on local master have
the same respective Git trees as `461bc51` and `b324040`.
[Native cohort comparison and controlled failure](evidence/jtc-e2e-001-ember-c2b-installed-exit-owner-failed-l3-receipt.json)
[Combined frontend preflight](evidence/p07-ember-afcb-combined-reply-owner-component-2026-12-02.tar.gz)
[Installed combined debug executable and native controls](evidence/jtc-e2e-001-ember-combined-reply-owner-debug-l3-receipt.json)

## Installed Frost reversible width candidate

The exact optimized Frost `f604c20` package passed all six native
reversible-width controls on core `461bc51`. VS15 contraction
restored the prior styled Q in both wrap modes. With DECAWM
disabled, VS16 grew into the final two cells when the left cell
was unwritten. Occupied and written-space neighbors retained
their data. Native cursor reports and both head and tail copy
matched exact expectations. Two independently staged archives
reproduced, and private upgrade and rollback preserved settings.
[Installed optimized artifact and exact native bytes](evidence/jtc-uni-003-frost-reversible-native-l2-receipt.json)

An audit against the integrated engine identified the remaining
DECAWM-on edge. A physical wrap may archive a restored source row
before the host returns control. A later destination or owner change
cannot safely use a row-local checkpoint to roll back that archive.
The audit records the proposed source, destination and callback
invariants and exact narrow-screen wire and history expectations.
[Frost physical-autowrap source audit and acceptance vectors](evidence/frost-autowrap-design-audit-e93009f-2026-12-02.tar.gz)

The exact current callback contract admits arbitrary host
mutations between `Wrap` and the destination write. Its print
checkpoint also holds complete row annotation and copy metadata.
The follow-up design describes an opt-in host operation that
reserves placement before restoring the source and defers
mutating observers through the canonical wrap, archive and
destination write. It includes controls for callback replacement,
width metadata and already committed scrolls. Implementation and
native acceptance remain open.
[Exact callback source, relocation contract and oracle vectors](evidence/frost-physical-wrap-seam-design-2026-12-02.tar.gz)

Shared core `b8400929` now implements a separate Frost reversible
wrap entrypoint with host checks before the narrow print and
before relocation. It restores and republishes the source, runs
one canonical wrap and admits the wide destination. It preserves
earlier archived row identities when a callback interrupts the
committed wrap. Rust 1.86 passed 1,193 engine tests. The eight
new cases cover a styled source, no-scroll and bottom-wrap
placement, one-row history, exact flag and keycap copying, and
source, owner and destination invalidation. The installed
frontend and wider host ownership cases remain open.
[Exact shared engine, literal cursor/copy and archive controls](evidence/jtc-uni-003-frost-late-wrap-core-l0-receipt.json)

## Live pointer scale and legacy reporting

Exact installed Aether `50dfe536` held a real native pointer
through a private Wayland output scale change from 1 to 1.5.
WebKit DPR moved from 1 to 2. The same real PTY retained its
42×129 cell geometry and changed its physical backing from
1548×1008 to 3096×2016. The old release added no mouse bytes.
The next trusted press and release used the current pixel
coordinates. An independent X11 run produced exactly the X10
press wire, followed by the ordinary key and no motion or
release report. The recorded controllable wire and five-product
pointer and selection matrix close JTC-IN-004. Physical display
latency measurement remains a separate experiment.
[Exact live software DPI and X10 proof](evidence/jtc-in-004-aether-live-scale-and-legacy-wire-l2-receipt.json)

## Ember foreground receiver release

Released Ember `5c0eae5b` completed the full native bare Bash
combination with the receiver-scoped runtime. The retiring
Vim termcap request left no reply in canonical input. The
first subsequent less command started, and the independent
six-mode input and reply controls preserved their literal
bytes. The optional renderer passed 18 native copy and CPR
checks on each of Glow and WGPU. Both packages reproduced
and passed installation and rollback. This closes
JTC-E2E-001 with the four earlier product runs.
[Exact native default, feature and package evidence](evidence/e2e001-ember-exact-pty-reply-owner-release-2026-12-02.tar.gz)

## Aether native IME rectangle on resize

In Aether `98ee7b79`, the real GTK3 provider kept its previous
cursor rectangle during a window resize with an active
Fcitx preedit. Its Y position differed from an independent
caret layout by 49.5 pixels. A private trial of the public
WebKit input-method area notification restored the provider
rectangle to within 0.5 pixels without ending the real
composition or emitting PTY bytes.
[Native resize regression and WebKit API trial](evidence/in003-aether-native-geometry-reproduction-2026-12-02.tar.gz)

The same read-only GTK observer then reproduced the 49.5-pixel
offset on exact optimized `50dfe536`. Exact locked optimized
candidate `226c761` refreshed the area on the normal product
path to 0.5 pixels at software scale 1 and 1 device pixel at
scale 2. No text reached the PTY during preedit. A received
one real `你好` commit and the independent B received `b`.
Two real native composition continuations released after a pane
switch and after A retired did not write the old text, and B and
C received fresh keys. The retry neutralized the input method
before creating C after the initial fixture timed out. The
isolated candidate passed all 565 frontend and 126 optimized
Rust unit tests.
[Exact optimized candidate, raw GTK rectangles and PTY wires](evidence/jtc-in-003-aether-optimized-native-caret-refresh-l2-receipt.json)

The separate optimized `73c53b3` candidate repeated the same
native resize and literal PTY controls at both software scales.
Two extracted-state controls showed that its request gate accepts
a late lower-numbered request from an older owner and can cancel
the newer owner's work. Ordinary clearing also loses the request
watermark. Those controls exercise request ordering in the exact
state implementation. The native runs exercise the normal resize.
[Newer optimized candidate and request-order controls](evidence/jtc-in-003-aether-owner-fenced-resize-l2-receipt.json)

Exact optimized `3076eb1` retains request order across owners and
ordinary clears. Native navigation retires the previous attachment
before it resets the request sequence. The old attachment's request
2000 was rejected after a real WebKit reload. The new sequence was
observed at request 2. During Fcitx preedit, GTK followed a 96-pixel
movement from real PTY output to within 0.5 pixels. The two delayed native
composition controls also passed. The 2× resize remained within one
device pixel. All 158 optimized Rust tests and 591 frontend tests
passed. The candidate resides on an isolated Aether branch.
[Exact request-order patch, navigation, caret and PTY controls](evidence/jtc-in-003-aether-request-order-native-reload-l2-receipt.json)

On the `0b85c81` frontend cut, exact candidate `db476db` repeated
ordinary native Fcitx resize and WebKit reload from its extracted
Debian package. The caret stayed within 0.5 pixels at scale 1
and one device pixel at scale 2. Desktop and SSH helper bytes
matched the immutable optimized builds. Two normalized packages
reproduced and private upgrade and rollback preserved preferences.
The exact Rust binary passed 181 tests on ext4. On tmpfs, one
existing independent SSH file-move source-preservation test
failed. Both outputs are retained. The frontend passed all 668
tests.
[Exact installed Aether candidate, package and native measurements](evidence/jtc-in-003-aether-current-installed-ime-reload-l2-receipt.json)

The request-order patch also applies to the newer `fb45a0c`
committed source as `e0abc5b4`. The locked check of all desktop
test targets passed in the separate worktree.
[Newer Aether source preflight](evidence/in003-aether-fb45-ime-order-preflight-2026-12-02.log.gz)

## Frost Wayland IME geometry and owner controls

Exact installed Frost `f604c20` supplied a backend caret
rectangle that matched the independently measured painted caret
at software scale 1 and deviated by at most 1.5 pixels at 1.5.
The native preedit stayed local and the real commit reached
the original PTY. After the owner changed, Sway forwarded
the replayed IM helper request with a current application
serial. Rejection of a queued obsolete application callback
remained outside that control.
[Wayland protocol, painted caret and literal per-PTY bytes](evidence/jtc-in-003-frost-native-wayland-caret-l2-receipt.json)

A second fixture delayed an actual compositor callback on
Frost's application connection. Twice it held the original
`done(5)` batch while the old PTY was active and released the
same bytes after a real owner switch at application commit
count 11. The new PTY received the old text, then the fresh
commit and a physical key. The locked vendored Winit handler
does not examine the serial. The correction needs to reject
batches from before the owner boundary while preserving earlier
replies within the current owner lifetime.
[Repeated application-facing stale input reproduction](evidence/jtc-in-003-frost-stale-app-batch-baseline-l2-receipt.json)

Isolated Frost `f863e21` added a committed native input-owner
boundary in the vendored Wayland backend. Eight focused state
tests and the locked Winit check passed. In the exact privately
installed optimized candidate, two current compositions showed
native preedit without early PTY text. Each committed once and
ordinary pane switching routed fresh keys to their independent
PTYs. The package reproduced and private upgrade and rollback
retained state. The normal native journey leaves late callbacks
outside this result.
[Exact Frost Wayland current-owner and package controls](evidence/jtc-in-003-frost-current-wayland-normal-l2-receipt.json)

## Released Winit physical pointer coordinates

Ember `896f5067` and Frost `82071d55` preserve the native
pointer displacement through cell projection. The old native
executables sometimes reported two adjacent horizontal
pixels as the same SGR pixel. The exact releases passed
13 controls per lane in Ember Glow, Ember WGPU and Frost,
with native grapheme profiles also exercised. Each actual
resize retained the original PTY and used its new measured
geometry. The native driver verified the press before moving
and the movement before releasing. Wide-tail hits, native
modifiers, X10 policy and local Shift selection matched their
wire contracts. The four packages reproduced independently
and passed private installation and rollback.

These results, the installed GTK pointer controls and the
native Aether Channel and polling drag evidence close
JTC-IN-004.
[Exact Winit native geometry, wires and package provenance](evidence/in004-winit-native-physical-pointer-release-2026-12-02.tar.gz)

## Ember simultaneous native Vulkan allocation ledger

Exact privately installed Ember `afcb26bc` passed 600 native
image uploads across two visible PTY panes with the software
Vulkan renderer. Both PTYs progressed through all three rounds.
Each pane matched its expected pixels. The Vulkan layer recorded
one 64 MiB requested `VkDeviceMemory` allocation, transient peaks
of 220 images and 239 buffers, and zero tracked objects or bytes
before device destruction. A separate replay agreed with every
captured live counter. Under different frame retention timing,
each pane rejected its 101st image with `ENOSPC`. The successful
pressure run used 100 per pane per round. The receipt covers
Vulkan API requests and object lifetimes. Process rendering-cache
budgets and graphics residency remain separate measurements.
[Two-owner native image pressure, rejection and retirement](evidence/jtc-res-006-ember-simultaneous-vulkan-ledger-l2-receipt.json)

The same exact executable's native F12 diagnostic exposed a
separate counter gap. One loaded pane reported 100 texture
entries and retained that count after clearing the decoded source
images. Two loaded split panes passed 100 ACKs each, while the
copied `Tex Cache` field reported zero. The diagnostic reads the
single renderer and omits the renderer instances used by splits.
[Native copied diagnostics, exact renders and source identity](evidence/jtc-res-006-ember-native-split-diagnostic-baseline-l2-receipt.json)

Exact privately installed debug candidate `729e416` passed the
single and split native controls. F12 reported 100 entries and
1,638,400 logical RGBA bytes for one loaded pane. The two-pane
result reported 200 and 3,276,800. Active decoded backing dropped
to zero after source clear, while the measured renderer charges
remained. Both native processes exited normally. The candidate
uses the existing cache budget and adds no graphics residency
measurement.
[Exact source patch, both native diagnostics, and literal acknowledgements](evidence/jtc-res-006-ember-semantic-cache-diagnostics-729e416-l2-receipt.json)

Optimized Ember `47bedf5` carries the diagnostic onto the exact
released `896f5067` source and its existing `edef259` core pin.
The released baseline reproduced the split omission. The candidate
passed the locked test-target check, exact single and split native
measurements, and private install, upgrade and rollback with an
unchanged preferences file. Two normalized installer constructions
using the same optimized ELF produced identical packages. The
separate test prerequisite corrects five existing mutable test
bindings. The exact candidate is retained as a local Ember ref.
[Optimized release-lane source, native counters and package controls](evidence/jtc-res-006-ember-release-semantic-diagnostics-47bedf5-l2-receipt.json)

The exact optimized Frost `199c64a5` diagnostic build added a
second product to the simultaneous graphics ledger. Two visible
native PTYs completed four image and cursor reply checks. Each
painted region matched 6,561 pixels. Both settled pane frames
held 32 KiB of shared RGBA owner bytes, with a 48 KiB peak and
zero bytes after clear. Independently, the same app's Vulkan
API requests peaked at 48 MiB and returned to zero before
device destruction. All 843 events agreed with the passive
independent handle replay. The earlier Wayland attempt retained
the portable driver's incompatible-surface failure. The completed
measurement used private X11 and software Vulkan.
[Exact Frost semantic owner and Vulkan lifecycle](evidence/jtc-res-006-frost-simultaneous-semantic-and-vulkan-l2-receipt.json)

Exact installed Anvil `752114af` presented two visible native
PTYs in one Cairo process. Both real wire controls passed and
each source produced its own visible image. The passive GTK
observer recorded two creations, independent clears through
2→1→0 live marked textures, and two finalizations while both
PTY output counters continued increasing.
[Two real Anvil PTYs, simultaneous pixels and marked texture lifetimes](evidence/jtc-res-006-anvil-two-visible-native-pty-textures-l2-receipt.json)

Installed Forge `c83becd9` passed the same native scope with NGL.
Both visible panes held 12,544 exact colored pixels in their
independently observed regions. The first clear left the other
image visible. The second cleared it. Marked texture counts
followed the two real lifetimes and returned to zero.
[Matched Forge PTY, pixels and passive texture receipts](evidence/jtc-res-006-forge-two-visible-native-pty-textures-l2-receipt.json)

Exact installed Aether `db476db` used the ordinary local Channel
for a real foreground PTY image upload and delete. Both actions
returned their literal ACK and cursor reply. The WebView Canvas
showed 36,864 exact red pixels and then zero after delete.

The separate exact source run passed 84 cache and frame tests.
The current frontend bounds the shared offscreen raster cache by
32 MiB and 64 entries. The native upload and delete fixture
observes its user-visible output. Its live cache ownership needs
the diagnostic snapshot and scene controls documented in the
component record.
[Exact real PTY and Canvas image controls](evidence/jtc-res-006-aether-db476-normal-image-functional-l2-receipt.json)
[Exact cache source, component tests and remaining measurement seam](evidence/jtc-res-006-aether-db476-cache-source-l0-receipt.json)

## Released Aether IME geometry and Winit native ownership

Aether `73c53b36` updated the actual GTK3 cursor rectangle
during live Fcitx preedit on native X11. At scales 1 and 2
the provider stayed within one device pixel of the
independent caret after a real resize. The native deferred
commit controls fenced the B owner and the new C attachment.
An exact extracted Debian package repeated the native test.
The original bundles had matching payloads and different
archive metadata. Two independent normalized builds were
byte-identical. Private install, upgrade and rollback passed.
[Exact Aether source, native IME receipts and package reproduction](evidence/in003-aether-native-ime-exact-release-2026-12-02.tar.gz)

Frost and Ember supplied real Wayland text-input-v3
rectangles that stayed within one device pixel across a
pane switch and font change. A native input-method helper
sent the old original serial after the handoff. Sway 1.9
discarded it before application delivery and sent the valid
new commit to B exactly once. Sway 1.7 relabeled the
retired request with the current application serial and
delivered it to B in the independent comparison. The
Frost X11 callback-style control exercised the declared
spot point, and the provider rejected its spot attribute.
The current Frost correction's delayed application path
remains open in the local ledger.
[Native Wayland provider and exact old/current application wires](evidence/in003-winit-native-wayland-geometry-and-serial-2026-12-02.tar.gz)
[Frost X11 spot point and provider scope](evidence/in003-frost-x11-xim-spot-scope-2026-12-02.tar.gz)

## Shared Frost narrow continuation

The explicit Frost contraction path captures the eligible
primary-row print and its bounded owner metadata before
writing it. Retraction checks the source and owner again,
restores the saved tail, advances the owner state and writes
the original narrow grapheme bytes. Later control boundaries,
stale source and unsupported geometry retain typed outcomes.
Rust 1.86 passed 1,172 engine tests. The private actual Frost
adapter passed locked default and optional compilation and
its independent component gates. Exact installed native
selection remains the release gate.
[Shared engine results](evidence/uni003-frost-retraction-shared-engine-msrv-2026-12-02.log.gz)
[Actual Frost adapter and component checks](evidence/uni003-frost-retraction-owner-adapter-2026-12-02.tar.gz)

## Released Frost native grapheme contraction

Frost `3e4d72cf` exposes the optional
`in-row-retraction-v1` profile. Whole, scalar and bytewise
native PTY input restored the same occupied tail and copied
the original VS15 bytes. Alternate-screen and committed
scroll tests retained the prior wide row and fenced its old
continuation. Native last-column and penultimate-column
controls preserved the complete prior wide grapheme and
cursor position. The earlier growth profile reproduced nine
exact checks and the default build reproduced the previous
nine scalar results. Both packages reproduced and passed
installation and rollback. This qualifies the installed
contraction profile.
[Exact native frames, raw copy bytes, edge controls and packages](evidence/uni003-frost-native-retraction-exact-release-2026-12-02.tar.gz)

## Installed Frost physical final-column continuation

Exact optimized Frost `1cb4831` on shared core `b8400929` passed
six real native X11 growth scenarios with original UTF-8 clipboard
bytes. The styled source and neighbor stayed exact. Virgin and
written-space soft seams retained their respective copy behavior.
Flag and keycap selections matched from both head and tail. The
bottom wrap kept previously archived text and moved only the
expected current rows. Four old or unset profile controls retained
their established behavior. The independent twelve-member package
reproduced, and private upgrade and rollback preserved state and
configuration.

Ordinary 1049 switching fenced the continuation from the previous
screen. An independent real LF control moved the previous narrow
source one row and preserved its exact displayed pixels and native
copy bytes after the later selector. The installed contraction
and growth receipts plus the exact core suite complete the local
JTC-UNI-003 case.
[Exact installed six-case matrix, legacy profiles, and package proof](evidence/jtc-uni-003-frost-native-physical-wrap-exact-l2-receipt.json)
[Independent native scroll boundary and original source copy](evidence/jtc-uni-003-frost-physical-wrap-intervening-scroll-l2-receipt.json)

## GTK native conceal and bounded row preparation

The shared GTK view suppresses concealed color-font ink while
retaining terminal text, selection, paper and permitted
decorations. The snapshot reuses native horizontal geometry
only for identical ASCII rows with the same active shaping
tags, line state and selection. Its inventory is bounded.
Other rows continue through the original native geometry.
The native renderer matrix passed 14 checks across Cairo and
software NGL.

The repeated 32×240 input reduced median geometry and mask
preparation from 162.536 ms to 22.368 ms in Cairo and from
153.344 ms to 22.465 ms in NGL. The independent nonrepeating
32×240 test reduced the same cost from 118.068 ms to
38.897 ms and from 119.165 ms to 45.175 ms, respectively.
Both retained the exact pixel reference. Full hidden Cairo
rows added 0.008 ms in the paired measurements. The figures
measure the component and its renderer scope.
[Native pixel references, raw costs and cached-row tests](evidence/p05-gtk-native-conceal-row-cache-2026-12-02.tar.gz)

## Forge native virtual presentation cohorts

Exact Forge `8731b844` recorded 1,288 unique native input,
PTY, VT, GTK buffer and matching Wayland feedback witnesses.
The 1,000-input cohort used the compositor's virtual
60,000 mHz mode. Its PTY-read-to-feedback p95 was
11.752 ms and p99 was 13.936 ms. Separate requested virtual
120 and 144 Hz configurations reached their configured mode
metadata. The feedback records returned zero for the
refresh-period and presentation flags. The retained timing
data includes the native pixel instrumentation overhead.
It distinguishes the post-admission accounting mark from
entry to the keyboard handler.

Active physical refresh cohorts and calibrated optical
measurements remain unavailable on this host. The two
connected DRM outputs were disabled during the audit.
[Actual virtual modes, frame association and timing distributions](evidence/e03-forge-native-virtual-presentation-cohorts-2026-12-02.tar.gz)

## Published common-core family

The family uses core `a4873dd0`. The merged source combines
the verified Aether transport and scoped clipboard behavior,
the shared Linux reply-owner path, the native grapheme
policies, the GTK pointer geometry and concealed color
glyphs. The exact combined engine passed 1,176 cases on
Rust 1.86. Rust 1.89 recorded 199 passing runtime cases and
three nested child invocations, with one existing optional
terminfo case ignored.

| Frontend | Published source | Exact release controls |
| --- | --- | --- |
| Anvil | `e72a783b` | Native pointer, installed Cairo and NGL conceal and byte-exact copy |
| Forge | `9411221f` | Native pointer, installed Cairo and NGL conceal and byte-exact copy |
| Ember | `866aa919` | Bare Bash native application sequence, six receiver modes, optional Glow and WGPU copy and CPR |
| Frost | `60d406e5` | Native contraction, alternate, committed scroll, margin and default controls |
| Aether | `e459c884` | Native rectangle and retired owner, local tab from active SSH, 669 frontend tests |

The seven production Cargo graphs resolve the same exact
core source. Vendored adapter provenance records the adapter
baseline and frontend pin separately. The Frost package
restored the previously reviewed bytes of the dialogue-save
file after an earlier formatting pass changed its recorded
digest. Both forms have the same canonical Rust formatting.

Seven Linux packages passed the actual release checks. The
tar packages reproduced byte for byte. Independent Aether
Debian payload builds reproduced after normalization. The
Aether private rollout used the verified `73c53b36` package
for its initial installation and rollback. The version
manifest records exact source commits and lockfile digests.
[Verified family source and lock manifest](family-published-2026-12-02.json)
[Package checksums](family-package-sha256-2026-12-02.txt)
[Exact common-core native and package evidence](evidence/p08-family-common-release-2026-12-02.tar.gz)
[Shared Aether transport merge and source checks](evidence/p08-family-shared-aether-transport-merge-2026-12-02.tar.gz)
