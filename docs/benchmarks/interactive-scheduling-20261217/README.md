# Split PTY replies and refresh scheduling, 17 December 2026

The previous [mapped pane experiment](../mapped-and-search-20261217/README.md)
observed roughly one refresh period between a GTK snapshot and Wayland
presentation. This comparison separates the time before GTK begins
the matching snapshot from the time after GTK's after-paint signal. It
also exercises an additional delay when a single input produces two
distinct PTY reads.

## Scheduling change

The runtime worker can finish a status update, prefetch its viewport,
then receive the actual reply before GTK has consumed that viewport.
Previously GTK could take the obsolete frame and spend its early
presentation opportunity on the status update. The final text would
then wait for another frame.

The Anvil and Forge GTK adapter now allows the worker one replacement
of an unconsumed prefetched live frame after eligible input. Both the
pane and the worker must consider the live view available. The pane
checks focus, mapping, selection, scroll position and the most recent
paint cost against its existing half-refresh budget. A preexisting
capture or request at input admission prevents arming this optimization.

The replacement requires a new output revision and a successful older
live capture. Explicit viewport requests and budget retries take priority.
The worker reserves delivery space before replacing the old frame. If
publication is held, the refresh fails or the budget is full, the old
frame stays available for GTK. There is still one queued response and
one early paint opportunity per GTK frame. The worker does not extend
a timer to wait for more output. Tests exercise sustained traffic,
real PTY contents, synchronized output and memory pressure.

An earlier experiment kept a stale capture in the queue and deferred
the early GTK poll until a replacement was ready. It could let GTK
start an empty frame. In a single GL pilot, the split echo median rose
from 21.3 to 35.5 ms. That strategy was discarded before the paired
comparison below.

## 60 Hz split-response comparison

The controlled PTY child writes a status line, waits 0.5 ms, then
writes the requested reply. The test holds GTK's main thread for 2 ms
after submitting input to simulate a busy interface. This delay is
included in the totals for both builds. The worker remains free to
process the two writes. The ordinary control has neither delay nor
the status update.

Each row summarizes six pairs of fresh processes with alternating build
order. A process submits 30 numbered echoes followed by 30 Han appends.
The first five samples per case warm up the test. Times are milliseconds
from the call to submit one byte through the compositor's matching
presentation timestamp. P50 and P95 are medians of the six process
summaries. Per-process P95 is the 24th of 25 sorted observations.
Paired change is the median of the six within-pair ratios minus one.

| Renderer | Reply | P50 prior → current | P95 prior → current | Paired change | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| GL | Echo | 33.605 → 20.199 | 44.140 → 21.169 | −36.4% | 6/6 |
| GL | Han append | 34.139 → 20.535 | 44.274 → 21.393 | −39.5% | 6/6 |
| Vulkan | Echo | 33.760 → 19.917 | 43.621 → 20.983 | −41.4% | 6/6 |
| Vulkan | Han append | 34.034 → 20.183 | 42.868 → 20.706 | −40.0% | 6/6 |

All four cases show the largest difference between matching text in
the mounted buffer and the start of GTK snapshot construction.
Intermediate counts measure preparations before the expected reply
appeared. A queued stale observation records an existing live frame
with a different revision when the replacement was already requested.
The counts need not match. A preparation does not prove that its
contents were presented.

| Renderer | Reply | Ready to snapshot P50, ms | Intermediate preparations | Queued stale observations |
| --- | --- | ---: | ---: | ---: |
| GL | Echo | 11.070 → 0.336 | 81 → 13 | 135 → 0 |
| GL | Han append | 12.445 → 0.305 | 77 → 2 | 134 → 0 |
| Vulkan | Echo | 11.287 → 0.304 | 55 → 3 | 139 → 0 |
| Vulkan | Han append | 12.877 → 0.310 | 62 → 3 | 142 → 0 |

Across 600 timed inputs per build the intermediate preparations fell
from 275 to 21. Scheduling can still expose the first packet when the
second has yet to arrive. The control with a single response showed
no consistent gain. GL echo went from 17.818 to 17.851 ms and Vulkan
echo from 17.715 to 17.719 ms. GL Han append went from 17.899 to
18.011 ms and Vulkan Han append from 17.032 to 16.495 ms. Four pairs
per backend were measured for this control.

## Refresh rate and stage boundaries

We ran the current build with ordinary replies at three requested
refresh rates and checked the interval in each Wayland receipt. Values
are P50 in milliseconds, aggregated over four processes per row.
The stage medians need not sum to the total.

| Renderer | Hz | Echo to matching text | Ready to snapshot | Snapshot to after-paint | After-paint to presented | Echo total | Han total |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GL | 60 | 0.469 | 0.171 | 0.595 | 16.750 | 17.851 | 18.011 |
| GL | 120 | 0.447 | 0.166 | 0.560 | 8.518 | 9.758 | 9.861 |
| GL | 240 | 0.459 | 0.179 | 0.621 | 4.335 | 5.624 | 5.638 |
| Vulkan | 60 | 0.451 | 0.173 | 0.629 | 16.645 | 17.719 | 16.495 |
| Vulkan | 120 | 0.443 | 0.167 | 0.757 | 8.334 | 9.706 | 9.780 |
| Vulkan | 240 | 0.446 | 0.176 | 0.716 | 4.168 | 5.528 | 6.262 |

The interval after GTK's signal tracks the virtual output period.
After-paint is a client callback and can occur after the compositor's
timestamp. The verifier retains signed differences. GPU completion,
server scheduling and clock phase are not individually measured.
Changing refresh rate also affects GTK scheduling. The product keeps
its existing refresh policy.

## Environment and checks

The test used a shared i9-14900K, logical CPUs 4, 6, 8 and 10, an RTX
4090 D with driver 570.153.02, Weston 16 headless with the NVIDIA GL
compositor, GTK 4.20.3, Pango 1.57.0 and Rust 1.97.1. A fresh private
1152 × 820 virtual output mapped a 155 × 55 terminal per process.
The client used the requested NVIDIA renderer. All 56 processes exited
cleanly and returned 3,360 Wayland receipts, of which 2,800 were timed.
All clocks were CLOCK_MONOTONIC_RAW. All flags were zero. This endpoint
excludes physical keyboard dispatch and physical display scanout.
No texture download is in the timing loop. A separate replay checked
960 prior offscreen fingerprints.

The measured builds have identical instrumentation. A further test
of the same production path was added after the comparison. Both
renderers also ran the final binary at 120 Hz with split responses
as a correctness check. Those two reports are separate from the
timing series.

From the repository root extract the [observations and source delta](measurements.zip)
and recompute every report offline. The checker verifies sample order,
timing boundaries, refresh intervals, mode, record hashes, binary
identity, device evidence and the ordering of the processes.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/interactive-scheduling-20261217/measurements.zip -d "$work"
python3 "$work/check.py"
python3 scripts/terminal-performance/gtk-wayland-panel.py --verify \
  "$work/final-gl.json" "$work/final-vulkan.json"
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/baseline.patch"
```

To replay on an NVIDIA Linux host use the [mapped probe setup](../mapped-and-search-20261217/README.md#verify-and-replay).
Build the current GTK test binary and a second binary in a disposable
copy with `baseline.patch` applied. This patch keeps the comparison
fixture and counters in the baseline. An additional `restore-probe.patch`
after that patch restores the original test for the preceding checkpoint.

```sh
taskset -c 4,6,8,10 python3 "$work/pairs.py" \
  "$baseline" "$candidate" "$weston" "$work/fresh"
```

Use a CPU mask appropriate for the machine. The driver accepts an
optional `--library-path` when GTK and Weston need a private loader path.
