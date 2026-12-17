# Continuous input and output in the GTK viewport, 17 December 2026

The [split reply measurement](../interactive-scheduling-20261217/README.md)
covered a single key followed by two writes. Here the Anvil and Forge
GTK adapter receives additional keys while its first response is still
waiting for GTK, or a stream of status updates before the final reply.
The parser, PTY drive loop's read budget and other frontends are unchanged.

## Scheduling

An eligible input can authorize one refresh of a successful live capture
even when it is already waiting for GTK. Inputs arriving before a worker
turn share the same permission. Once the slot has been replaced twice,
further input cannot authorize another replacement until GTK takes the
slot. An explicit viewport request still takes priority. The pane keeps
its focus, visibility, selection, scroll and recent paint cost checks.

During sustained output GTK can request an updated capture for each
notification. The first replacement is immediate. After a replacement
the worker coalesces subsequent GTK requests for that same occupied live
slot until 2 ms after the replacement started. New bytes cannot move the
deadline. The worker wakes at the deadline even if the child stops
writing. A running child’s final update can thus wait for the remainder
of this interval. Taking a stale frame wakes the worker immediately for
a fresh capture. Scroll requests and child exit bypass the interval.
The separate delivery budget retry still applies.

There is one response slot. An input hint never displaces an error,
an explicit request or a budget retry. The worker reserves the new
delivery before giving up the old one. Tests exercise blocked delivery,
held publication, input bursts, deadline expiry, scrollback and exit.

## Paired results at 60 Hz

The starting point is the previous scheduling checkpoint with identical
measurement code in both builds. Each scenario and renderer has four
pairs of fresh processes, alternating build order. Each process collects
30 numbered responses then 30 additions of a two-column Han character
after a shell prompt. The first five batches of each case are warmups.
P50 and P95 below are medians of four per-process statistics in ms.
Per-process P95 is the 24th of 25 sorted times. Paired change is the
median of the four within-pair P50 ratios minus one.

**Burst** submits three one-byte inputs without dispatching the main
context between calls. It sleeps 0.6 ms between keys and 1 ms after the
third. The PTY child writes a different status for each of the first
two keys and the expected text for the third. Time starts immediately
before the last input call. The reports also retain the first timestamp.

**Stream** submits one byte. The child writes 32 different status lines
with 0.5 ms sleeps, then the final reply. GTK continues dispatching.
Times include the child sleeps and start before the input call.
Scheduling can combine writes into a single read in either scenario.

| Workload | Renderer | Case | P50 prior → current | P95 prior → current | Paired change |
| --- | --- | --- | ---: | ---: | ---: |
| Burst | GL | Echo | 26.663 → 18.997 | 42.794 → 20.379 | −25.2% |
| Burst | GL | Han append | 31.831 → 20.257 | 42.449 → 21.264 | −36.1% |
| Burst | Vulkan | Echo | 31.887 → 19.505 | 42.335 → 20.208 | −39.5% |
| Burst | Vulkan | Han append | 29.825 → 19.885 | 43.140 → 20.856 | −33.3% |
| Stream | GL | Echo | 60.610 → 46.445 | 68.796 → 63.906 | −23.4% |
| Stream | GL | Han append | 60.319 → 48.224 | 68.408 → 65.433 | −19.9% |
| Stream | Vulkan | Echo | 60.349 → 45.429 | 68.201 → 65.072 | −24.7% |
| Stream | Vulkan | Han append | 59.459 → 46.757 | 68.105 → 55.343 | −21.9% |

Every paired P50 fell in these eight rows. Individual processes still
show outliers. In particular the first Vulkan burst run reached a
Han P95 above 46 ms. The largest change for the stream was between
the expected text reaching the GTK buffer and the matching snapshot.
That stage's median went from 15.7–16.5 ms to around 0.06 ms. A stale
frame can still be consumed before the final packet arrives.

### Work per 400 timed batches

| Workload | Worker captures | Replacements | GTK deliveries | Intermediate preparations |
| --- | ---: | ---: | ---: | ---: |
| Burst | 795 → 1,190 | 218 → 786 | 577 → 404 | 177 → 4 |
| Stream | 12,697 → 5,087 | 11,571 → 3,755 | 1,126 → 1,332 | 726 → 932 |

A successful capture can replace a waiting response or be taken by GTK.
The test counts these events separately and checks the balance for
every recorded batch. An intermediate preparation is a GTK update
before the expected reply. It need not reach the compositor.

Burst latency trades 49.7% more successful captures for fewer GTK
deliveries. The stream saves 59.9% of worker captures while GTK takes
206 additional intermediate deliveries. These counts give no direct
measure of CPU time, power, or total work across threads.

## Controls and measurement scope

Ordinary replies use one write and have no deliberate GTK pause.
The split control writes a status line followed by the response and
holds GTK for 2 ms, as in the preceding comparison.

| Renderer | Case | Ordinary P50, ms | Split P50, ms |
| --- | --- | ---: | ---: |
| GL | Echo | 18.822 → 18.744 | 20.948 → 20.931 |
| GL | Han append | 19.186 → 19.156 | 21.298 → 21.252 |
| Vulkan | Echo | 18.485 → 18.465 | 20.545 → 20.563 |
| Vulkan | Han append | 18.731 → 18.719 | 20.898 → 20.951 |

The largest absolute change in these control medians was 0.078 ms.
This is a small sample on a shared host. A separate single process for
each new workload and backend at 120 and 240 Hz checked ordering, text,
cursor and refresh intervals. Those runs have no paired baseline.

The probe uses an isolated 1152 × 820 Weston 16 headless virtual
output, NVIDIA GL compositor, GeForce RTX 4090 D (570.153.02),
GTK 4.20.3, Rust 1.97.1, test optimization level 2 and logical CPUs
4, 6, 8 and 10 on an i9-14900K. The 155 × 55 GTK terminal is mapped
to that private output. The probe checks the text at preparation and
again with the buffer cursor at the GTK snapshot. Only the corresponding
surface commit gets a presentation request. The new workloads also
check the terminal cursor visibility and the column after wide text.

The main series produced 4,320 presentation receipts in 72 processes.
All used CLOCK_MONOTONIC_RAW and zero presentation flags. The endpoint
is the timestamp in Wayland presentation feedback. The measurement
excludes hardware keyboard dispatch and physical panel scanout. A
separate offscreen run checked 960 previous pixel fingerprints across
the two backends.

## Final build

After this series, review identified a timing edge case. A pending live
refresh could become due while the worker published to observers. If
the worker then compared the deadline to the end of the turn, it could
add the 8 ms retry intended for a held publication. The final version
compares with the start of the capture attempt. It also tests bypass
on child exit. This fixture has no deliberately slow observer, so the
latency change in that specific race is unmeasured.

Two more pairs per backend and workload compared the baseline to the
final build at 60 Hz. The independent engine test suite ran concurrently
on other logical CPUs for part of this check. These observations are
kept separate from the four-pair series above.

| Workload | Renderer | Echo P50, ms | Han P50, ms | Worker captures |
| --- | --- | ---: | ---: | ---: |
| Burst | GL | 23.658 → 18.376 | 29.716 → 18.481 | 200 → 300 |
| Burst | Vulkan | 29.339 → 18.344 | 30.044 → 18.438 | 200 → 300 |
| Stream | GL | 58.785 → 43.046 | 54.716 → 42.441 | 3,266 → 1,283 |
| Stream | Vulkan | 56.200 → 42.861 | 58.011 → 42.458 | 3,271 → 1,283 |

In 200 timed batches per build the burst recorded 73 intermediate
preparations on the baseline and zero on the final build. For the stream
the corresponding counts were 289 and 433. The final comparison measured
6,537 → 2,566 stream captures and 400 → 600 burst captures.

## Reproduce the comparison

Extract the [measurements and replay tools](measurements.zip) from
the repository root. The checker replays the process order, verifies
the binary and record digests, validates the requested virtual refresh
intervals and recomputes every summary from the individual timestamps.
The two additional 120 Hz burst runs use the final binary.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/live-viewport-20261217/measurements.zip -d "$work"
python3 "$work/check.py"
sha256sum -c "$work/candidate.sha256"
sha256sum -c "$work/probe.sha256"
git apply --check "$work/baseline.patch"
git apply --check "$work/measured.patch"
python3 scripts/terminal-performance/gtk-wayland-panel.py --verify \
  "$work/final-gl.json" "$work/final-vulkan.json"
```

For new measurements follow the [private compositor setup](../mapped-and-search-20261217/README.md#verify-and-replay).
Build three GTK test binaries from separate copies. Keep the current
source for `final`. Apply `baseline.patch` to the second copy for
`base`, and `measured.patch` to the third copy for `candidate`.
The two patches each start from the current tree. The baseline keeps
the same counters and probe as the candidate. To recover the earlier
checkpoint's original Rust test, apply `restore-probe.patch` on top of
`baseline.patch` in a separate copy.

```sh
taskset -c 4,6,8,10 python3 "$work/pairs.py" \
  "$base" "$candidate" "$weston" "$work/new-main"
taskset -c 4,6,8,10 python3 "$work/recheck.py" \
  "$base" "$final" "$weston" "$work/new-final"
```

Use a CPU mask appropriate to the machine. Both drivers accept
`--library-path` for private GTK and Weston libraries.
