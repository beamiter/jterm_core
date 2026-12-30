# Follow-up on the five desktop hosts

This supplements the [initial X11 run](README.md). The Linux Xvfb results
cover delivery and sampled screen contents. The desktop programs used
development builds and partially reduced optimization. The Unicode component
comparison separately used a release engine. The published dependency pins
remain unchanged. Use the [local candidate build instructions](../../../scripts/terminal-performance/README.md#local-candidate-checks-across-the-five-hosts).

## Delayed frames and input

Two 10,000-line mixed-script trials of Frost ab0af99 with Tiny Skia
recorded five distinct wheel positions each. The same probe with WGPU on
Lavapipe recorded seven. Frost 4a66300 with Tiny Skia had previously
recorded three in both trials. Ember 7676e35 recorded six and five
positions after fixing a similar delayed-frame jump. All five of those
successful runs observed zero pixels of anchor drift during output appends.
These counts do not measure the time between physical presentations.

The longest of twelve XTEST samples for Frost ab0af99 took 1,435 ms, with
1,172 ms before the foreground PTY read. Ember 7676e35 took up to 1,323 ms,
including 1,176 ms after the PTY flushed its output. The samples identify
which stage was slow. They do not isolate a single cause. The following
revisions extend existing software-renderer wallpaper pauses to ordinary
typing on Tiny Skia and recognized software Glow drivers.

## Aether suspension

On an isolated local command tab, stopping only WebKit for 13 seconds
allowed both 1280d1d and ca49d56 to recover. Stopping WebKit and the Rust
host for 13 seconds, then resuming the host about 610 ms after WebKit,
made the older terminal read-only with a missing local heartbeat. Its
foreground process saw only the initial `x`. With ca49d56 it received
`xzk` and both post-resume echoes became visible.

A pending subscription gets up to 20 seconds. A valid event or acknowledgement
starts the regular 10-second watchdog. An overdue callback can defer the
decision by one check interval for already queued events. Stale acknowledgements
do not reset the most recent event deadline. A genuine timeout still makes the
session read-only. Integrated jsh, remote endpoints and network partitions
were outside this experiment.

## Unicode policies

A release engine at efd904c and libvte 0.80.1 received the same workload
bytes twice in each configuration. All 20 workloads matched on visible
text. Five matched on the full measured state by default. Six differed
only in nonblank head columns, three also differed in cursor position, and
six included differences in retained rows. The explicit VTE policy matched
all 20 on cursor, text, nonblank heads and history size with equal saved-row
budgets. The comparison does not check glyph shape or font fallback.

Native Ember and Frost can select scalar widths while preserving original
suffixes. The switch leaves each native host's history policy intact. See
[profile settings and the ED2 retention warning](../../../crates/jterm_engine/README.md#unicode-profiles-and-history).
The native split-input comparison covered 1,470 long ZWJ partitions over
five feed paths and 335 negative controls with nonspacing suffixes.
Over-budget nonspacing input remains bounded. An isolated Frost snapshot
fixture also exercised repeated synchronized frames, independent row IDs,
nonempty spaces with combining marks and suffix-only edits. The original
snapshot routine lost annotations. A subsequent version kept them but
still deduplicated different marks. Frost ac385fe passed all eight checks.

## Foreground cursor checks

The [two-profile PTY probe](../../../scripts/terminal-performance/README.md#unicode-cursor-reports-from-all-five-applications)
confirmed 60 cursor reports across Anvil ab77331, Forge f45e096, Aether
ca49d56, Ember 6a3c978 and Frost b142769. The first three binaries were
unchanged from the first follow-up with engine 73b8dfe. The two native
binaries used the later native changes at efd904c. With the global VTE
setting enabled, explicit native overrides also retained the default
grapheme columns in all 12 checks.

An initial fixed startup delay caught a provisional 80 × 24 grid twice for
Anvil and once for Forge. Those runs stopped at the first resize. The probe
now requests a cursor report on an empty line and checks for a stable grid
before starting. During measurement the tool still rejects any observed
resize or incorrect reply.

## Alternating X11 comparison

Two rounds ran all ten entries, reversing the order for the second round.
Each requested a fresh 120 × 40 window and 24 measured keystrokes after five
warm-ups. The first round went from Anvil through xterm, Ember old and new,
Forge, Alacritty, Frost new and old, Kitty and Aether. The two-second
transition deadline was unchanged. Only complete trials contribute times.
The table reports XTEST to root-window readback in milliseconds.

| Program | First median | First P95 | Reverse median | Reverse P95 |
| --- | ---: | ---: | ---: | ---: |
| Anvil | 29.0 | 62.2 | 20.4 | 38.7 |
| Forge | 38.3 | 78.5 | 28.2 | 50.1 |
| Ember 7676e35 | 221.4 | 749.6 | 331.0 | 763.1 |
| Ember 6a3c978 | timeout | — | 284.0 | 900.4 |
| Frost ab0af99 | timeout | — | 198.9 | 1058.9 |
| Frost b142769 | timeout | — | 31.1 | 107.4 |
| Aether | 106.6 | 674.3 | 30.5 | 116.2 |
| xterm | 9.7 | 233.8 | 1.7 | 3.6 |
| Alacritty | 11.8 | 20.9 | 7.7 | 16.1 |
| Kitty | 123.2 | 859.3 | 73.9 | 309.4 |

The failed transitions had zero-based indices 14 in Ember 6a3c978, 11 in
Frost b142769 and 14 in Frost ab0af99, including warm-up. No partial times
were used. The original witness publishes its stage array only after all
keys arrive. These failures cannot by themselves identify the delayed
stage. Even in the completed reverse round, Ember's median decreased
while its P95 increased. Sample counts, software rendering, differing
font units, development profiles and distribution builds of the external
terminals preclude a release-performance ranking.

The two updated binaries also passed an isolated 10,000-line mixed history
test. Frost drew five wheel positions, with 16 frames sampled during output
appends. Ember drew six wheel positions with only two append frames. The
largest observed anchor displacement was zero pixels in both cases. The
sparse Ember trace cannot exclude displacement between samples. A second
Ember trial recorded five wheel positions and 28 append frames, again with
zero observed drift. Its two extra wheel trials took 184 and 149 ms. Two more
wheel actions on each application in the first trial produced the first observed change after
150 and 119 ms for Frost and 140 and 242 ms for Ember. All twelve additional
Fcitx5 checks passed with exactly `x你好你好z` reaching each foreground PTY.

In separate 220-line direct command runs of the Block interface, both
native binaries passed page-up, append, wheel-up, page-down and scrollbar
dragging, including return to the latest row. Each had six wheel positions.
The foreground fixture received only the setup Escape byte, with no local
paging sequences. These runs did not request the session-boundary extension.

## Independent stall diagnosis

A separate copy of the X11 witness logged each PTY read and flush, XTEST
injection and root readback. Both Ember builds also logged the time output
was applied and the terminal widget prepared. The diagnostic treated a
two-second transition as a failure even if a later read eventually observed
the color. It ran Ember new, Frost new, Ember old and Frost old in that
order. All 96 measured keys completed. Median times were 212.1, 33.6,
274.9 and 193.8 ms respectively. These extra logs change the workload,
so the measurements remain separate from the alternating comparison.

The slowest new Ember transition took 1,267.5 ms. The PTY received the
key 983.2 ms after injection. After flushing the output, the application
applied it in 44.6 ms and prepared the terminal widget in another 27.6 ms.
The root readback observed the new pixel 201.2 ms later. The observer
itself had a 438 ms gap between polls during this sample. Frost's slowest
new transition took 405.2 ms, including 320.2 ms before PTY receipt.
These observations cannot explain the three original timeouts.

See [the software Glow and native allocation measurements](retained-glow.md) for subsequent experiments.
