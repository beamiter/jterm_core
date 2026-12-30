# Software Glow, input and native text follow-up

This continues the [scroll and heartbeat measurements](follow-up.md) on
Linux Xvfb with no hardware GPU. The five applications used local development
builds with reduced optimization on some dependencies. External terminals
used distribution binaries. Differences include dependency optimization,
font selection, application chrome and rendering backend.

## Matched input measurements

The two passes used reverse order, 120 × 40 cells, five warmup keys and
24 measured XTEST key transitions per trial. The observer read a color
change on the X11 root window. Values below are milliseconds. P95 is the
23rd sample after sorting each group. The observer now rejects any match
at or beyond two seconds and preserves the late observations separately.

| Program | Median 1 | Median 2 | P95 1 | P95 2 |
| --- | ---: | ---: | ---: | ---: |
| Anvil | 27.9 | 31.3 | 77.2 | 169.0 |
| Forge | 20.6 | 24.8 | 205.2 | 246.1 |
| Ember before | 198.0 | 261.5 | 1131.7 | 756.2 |
| Ember 61ec59c | 78.5 | 62.4 | 209.8 | 184.0 |
| Frost before | 28.5 | 18.4 | 380.9 | 26.3 |
| Frost b632a64, reverted | 40.1 | 38.4 | 1036.7 | 89.2 |
| Aether | 29.6 | 28.7 | 78.6 | 228.5 |
| xterm | 1.6 | 2.0 | 3.5 | 10.8 |
| Alacritty | 7.9 | 6.2 | 24.9 | 9.2 |
| Kitty | 80.6 | 62.9 | 275.3 | 273.3 |

All twenty trials completed. Linux guest-wide steal accounted for about
24.5% of CPU time during the panel. This is end-to-end sampling with
substantial variability. The figures include VM scheduling and X11 readback.
The sampler makes no correction for either. Physical display timing,
release desktop builds and GPU performance still require separate trials.

### Ember

The retained software Glow path redraws changed triangle bounds on the
original back buffer. An earlier experimental offscreen drawing path
changed pixel values in all twelve scenes. On 61ec59c, all twelve stable
1680 × 1200 root captures matched full painting byte for byte. Static
wallpaper and disabled workspace discovery avoid changes between scene
captures. The latency panel kept ordinary wallpaper behavior enabled.
Use `EMBER_DISABLE_GLOW_DAMAGE=1` for the full-paint control.

### Frost

The raw Block ASCII key-release experiment also ran four additional
pairs. The candidate median was lower each time. Its P95 was higher
in three pairs. Commit 2fc9dcd reverted the change. A separate two-batch
PTY experiment delayed the final mixed-text marker in both matched pairs.
It was left out of the product.

Both native frontends reached at least four wheel positions with 10,000
mixed rows and held the reading anchor within zero pixels during appends.
One Frost scrollbar drag failed the 400 ms check under build load. The
failure image later reached row 243. The isolated repeat passed the
original check. The updated script records additional late samples after
a miss without allowing them to pass the test.

### Aether and Unicode

The unchanged local command host and WebKit survived stopping WebKit
for 13 seconds, and a second run stopping both processes and resuming
the host about 603 ms later. The two rebuilt native applications passed
24 cursor reports across the two profiles plus two Fcitx5 composition
sessions. See [the previous coverage notes](follow-up.md) for the scope
of the Unicode compatibility profile and the remaining differences.

## Reproduction

From the repository root, substitute absolute paths to the local candidate
binaries and choose fresh output directories. Use the same sampling mode
on both sides of a comparison. The asynchronous stream probe keeps at most
one capture in flight. It records key injection intervals, the capture
timestamps and the time at which the keyboard driver observed a match.

```sh
python3 scripts/terminal-performance/ember-glow-compare.py --binary "$EMBER" --output "$OUT/visual"
ICED_BACKEND=tiny-skia python3 scripts/terminal-performance/family-pixels.py \
  --rounds 2 --samples 24 --output "$OUT/panel" ember.new="$EMBER" frost.new="$FROST"
python3 scripts/native-pty-burst-smoke.py --output "$OUT/stream" \
  --mode block --ember-renderer glow --frost-renderer tiny-skia --cadence-ms 25 \
  --async-capture --stream-lines 8192 --workload mixed --timeout 100 frost="$FROST" ember="$EMBER"
```

## Native allocation control

The local release libraries at efd904c and 25e45c4 used the Frost host
from `crates/jterm_engine/tests/native_frost_rich.rs`, with two rows of
four cells. Each case warmed up separately, then fed 4,097 identical
single-cluster rows into the reversible native path, causing 4,096
archive events. Rust's process allocator counted allocation, zeroed
allocation and reallocation requests during feed. The two measurements
of each case agreed. Copying every row still retained after eviction
reproduced the original text in both versions.

| Case | Requests before | Requests after | Retained history bytes in either build |
| --- | ---: | ---: | ---: |
| ASCII | 51 | 51 | 576 |
| Decomposed accent | 24,631 | 16,438 | 1,688 |
| Emoji with modifier and ZWJ | 41,023 | 24,636 | 1,504 |
| Regional indicator pair | 24,638 | 16,445 | 1,448 |
| Keycap | 32,832 | 20,542 | 1,416 |

The grid now shares an admitted extension's immutable text on successful
placement. Frost rebuilds the column index for archived text, with the
same capacity accounting as inserting each text entry in order. Images
remain attached to their live coordinates. Capacity left by edits on the
live grid does not inflate the archive's memory charge. The allocation
counts describe the engine fixture only.

## Frost initial redraw

A later 220-row trial at 2fc9dcd showed just three positions with a gap
of 1,181 ms between samples. The wheel animation could settle straight
from its first preview after a single second-long stall. An initial
one-step allowance in cf9e2ae still failed a trial in which motion was
first observed at 2,535 ms. These sampling intervals cannot tell us when
the application began or finished drawing.

In cbe1d9a the one-step allowance checks when Iced started the first
redraw after the input. The delivery time still drives integration.
This distinguishes a preview whose paint began promptly from resuming
a window that had not started drawing within two seconds. With the same
2,535 ms delivery delay, the two cases now take different paths. The
isolated motion harness passed 34 tests. The two full CLI trials of this
build recorded six and five wheel positions and returned to the last
row on their first drag check. A separate 10,000-row run recorded five
positions and zero anchor drift but failed a supplementary 720 ms wheel
probe. The results do not establish a latency bound.

For an independent X11 input control, add `--disable-x11-repeat` to the
stream command above. The probe verifies server state and records
injected and observed key codes. In one regular run the server-side
observer counted 131 presses for 130 requested taps and the terminal
received 131 bytes. The extra byte was also seen upstream in the event
count. The exact extra key code was unavailable in that original run.
Four controls with repeat disabled delivered the exact requested bytes
and key codes. The final build's mixed stream received 115 of 115 bytes,
with P95 foreground delivery of 1,205 ms across the 114 data keys.
All counts include the final probe except the latency sample count.

## Subsequent queue and Unicode controls

A diagnostic build at Frost cbe1d9a showed two groups of eight output
messages ahead of successive keyboard updates. The second group took
about 2.26 seconds of wall time in one mixed 8,192-line run. A prototype
used per-PTY ingest cost to limit the next group, retaining full batches,
source stamps and the eight-permit ceiling. The prototype was discarded.

With X11 key repeat disabled, four pairs in ABBA and BAAB order returned
exact key codes and PTY bytes. The table shows medians of the four trial
statistics in milliseconds. The final marker took longer in **every**
pair even though three pairs showed lower P95 input latency. Some runs
overlapped Node tests. Aggregate guest steal ranged from 26% to 47%.
The instrumented binary was excluded from this comparison.

| Queue | Key P50 | Key P95 | Writer completion | Final visible marker |
| --- | ---: | ---: | ---: | ---: |
| Original | 787.0 | 1,959.3 | 2,036.1 | 5,139.6 |
| Prototype | 569.0 | 1,643.5 | 2,742.1 | 6,015.5 |

The release allocation control at engine 465925f uses the same host and
method as above, with the previous shared-text result as its baseline.
Short clusters now stay inline for up to 15 UTF-8 bytes on this x86-64
host. Longer extensions share a single allocation. A native write keeps
its own annotation identity even if the preceding checkpoint has the same
text. The mixed history test checks byte partitions, eviction under three
budgets, live resize and release of all retained charges.

| Case | Previous requests | Current requests | Retained bytes, both |
| --- | ---: | ---: | ---: |
| ASCII | 51 | 51 | 576 |
| Combining accent | 16,438 | 12,341 | 1,688 |
| Flag | 16,445 | 12,348 | 1,448 |
| Keycap | 20,542 | 12,348 | 1,416 |
| Skin tone and ZWJ | 24,636 | 12,345 | 1,504 |
| Family emoji | 36,928 | 24,637 | 1,584 |

The independent libvte 0.80.1 comparison again matched the last 40 rows
of visible text for all 20 workloads in each profile. The default matched
cursor positions in 17, saved row counts in 14 and all measured fields
in five. The VTE profile matched all 20 with equivalent saved-row limits.
These results do not establish glyph shape or end-to-end latency.
