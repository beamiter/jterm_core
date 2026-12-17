# Wayland presentation and scrollback search, 17 December 2026

## Input through a mapped GTK pane

This measures the GTK path used by Anvil and Forge, including the
application's frame clock and the compositor's presentation feedback.
The [earlier offscreen tests](../unicode-edits-20261217/README.md)
end at a synchronous texture download. This experiment issues no
texture download and uses a different endpoint. The two sets of totals
are not directly comparable.

The [Linux fixture](../../../crates/jterm_gtk_view/src/pane/transcript_tests/mapped.rs)
runs a raw-mode Python child in a real PTY through `RuntimeShell` and
`TerminalPane::with_runtime`. A fresh private Weston 16 compositor maps
the pane to a 1152 × 820 virtual output. The grid was 155 × 55 with a
12 px monospace font. The probe enables pane input focus, disables
cursor blinking and theme animations and submits one byte at a time.
The first 30 replies are numbered status messages. The next 30 append
one Han character per response after a colored prompt. Between inputs,
a deterministic 0–16 ms delay varies the phase within the frame cycle.

For each request the fixture first matches the expected text in the
mounted GTK buffer. At the start of the corresponding widget snapshot
it requests a separate `wp_presentation_feedback` on that window's
Wayland surface. Only a matching presented response allows the next
input. A discarded frame, missing response, unexpected renderer,
non-monotonic timestamps, nonzero process exit or a mismatched device
fails the run. The probe takes all timestamps directly on the clock
advertised by the compositor, here CLOCK_MONOTONIC_RAW. The GTK
presentation trace alone did not supply a usable timestamp in the pilot.

The machine used an i9-14900K, an RTX 4090 D with driver 570.153.02,
GTK 4.20.3 and Rust 1.97.1. The launcher and client inherited logical
CPUs 4, 6, 8 and 10. Both client backends used the same NVIDIA OpenGL ES
compositor. Each backend ran five processes, each with five warmups
and 25 timed inputs per case. All 600 requests received presentation
feedback. The table summarizes the 500 timed requests. Each cell gives
the median across the five process summaries in milliseconds. Per-process
P95 is the 24th sorted sample out of 25.

| GTK renderer | Case | Input to matching text | Text to snapshot | Snapshot to presented | Total P50 | Total P95 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| OpenGL | Echo | 0.431 | 0.151 | 17.099 | 17.608 | 18.764 |
| OpenGL | Han append | 0.469 | 0.182 | 17.176 | 17.754 | 18.427 |
| Vulkan | Echo | 0.574 | 0.320 | 17.629 | 18.515 | 19.260 |
| Vulkan | Han append | 0.646 | 0.376 | 17.831 | 18.842 | 19.511 |

Most elapsed time follows the snapshot hook. That stage includes GTK
snapshot construction, rendering and compositor scheduling. All receipts
reported a 16,666,666 ns refresh interval and zero presentation flags.
The GPU rendered the frames, but the virtual output supplies neither a
hardware timestamp nor a hardware-completion flag. These measurements
exclude physical keyboard dispatch, display scanout and pixel response.
They check the text at snapshot time and the associated surface commit.
No displayed pixels are sampled. The backend series ran sequentially
on a shared host and do not establish a renderer ranking.

Early exploratory Vulkan clients intermittently crashed during process
exit, even after printing a successful test result. Explicitly closing
the display on the test thread resolved this in the measured Vulkan
runs. Applying the same teardown to GL caused EGL cleanup crashes.
The GL probe retains the normal GTK display lifetime. All final test
and compositor processes exited cleanly. No application teardown
policy or production renderer selection changed.

## Scrollback search

`ScrollbackLine::search_text` now borrows the checked UTF-8 text of
eligible compact rows and preserves the encoded row's identity column
map. Multispan ASCII rows trim only spaces following the last painted
background and graphic. Ordinary run-length encoded rows with at most
one stored byte per physical column build text and column offsets
directly from runs. The omitted tail is default padding. Wider payloads
retain the materialized decoder. Physical width, wide continuation
handling and non-default background spaces match the original search
contract.

A version that visited every cell individually was slower on colored
and repeated rows. Even run-at-a-time decoding was slower on large
payloads with many one-cell runs. Those experiments motivated the
sparse-row admission test. The retained implementation was compared
with the preceding checkout on logical CPU 10. Each of eight process
pairs alternated build order. Each workload discarded 200 batches and
recorded 1,000 batches of 100 calls. Values are medians of each process's
501st sorted batch in microseconds. Wins count faster paired batches
at that order statistic.

| Input, 120 columns | Previous | Current | Change | Wins |
| --- | ---: | ---: | ---: | ---: |
| Compact single foreground | 18.610 | 3.707 | −80.1% | 8/8 |
| Compact eight color spans | 26.090 | 4.035 | −84.5% | 8/8 |
| Compact painted backgrounds | 24.267 | 10.639 | −56.2% | 8/8 |
| 96 repeated colored characters | 19.788 | 5.787 | −70.8% | 8/8 |
| Seven colored characters | 15.156 | 4.489 | −70.4% | 8/8 |
| Per-cell RGB | 49.039 | 48.723 | −0.6% | 6/8 |
| Multibyte RLE | 53.266 | 54.059 | +1.5% | 3/8 |
| Ordinary plain text | 0.571 | 0.566 | −0.9% | 4/8 |

This benchmark times search text and column-map construction. It
excludes archive compression, query matching, UI work and scrolling.
The multibyte control uses alternating multibyte and ASCII scalars.
Wide continuation cells are covered separately by differential tests.
The API is used in Ember's retained-row search. Hosted and Frost search
also have separate streaming readers. Which of these gains applies
depends on the caller and codec. These are not whole-application gains
across five frontends.

## Verify and replay

The [scheduling follow-up](../interactive-scheduling-20261217/README.md#environment-and-checks)
provides reverse patches for checking this earlier version's source
digests. The JSON verifier accepts both report generations.

From the repository root extract the [measurement archive](measurements.zip)
and check both reports and the search summaries offline.

```sh
work=$(mktemp -d)
unzip -q docs/benchmarks/mapped-and-search-20261217/measurements.zip -d "$work"
python3 scripts/terminal-performance/gtk-wayland-panel.py \
  --verify "$work/gl.json" "$work/vulkan.json"
python3 "$work/search/check.py"
sha256sum -c "$work/candidate.sha256"
git apply --check "$work/restore-sources.patch"
```

For a fresh presentation run, use a local NVIDIA driver, a Weston
build with headless GL, a Linux PTY, Python at `/usr/bin/python3` and
GTK with Wayland and Vulkan support. Build the GTK library test binary
with `cargo test --locked --no-run --lib --manifest-path crates/jterm_gtk_view/Cargo.toml`.
The measured test profile used optimization level 2 and debug info
off. Set `binary` to that test executable and `weston` to the compositor
executable. Choose an appropriate CPU mask.

```sh
for backend in gl vulkan; do
  taskset -c 4,6,8,10 python3 scripts/terminal-performance/gtk-wayland-panel.py \
    --binary "$binary" --weston "$weston" --renderer "$backend" \
    --trials 5 --output "$work/new-$backend.json"
done
```

The launcher removes desktop display variables, creates a separate
runtime directory and starts only a headless kiosk compositor. The
measured host used a private loader path combining its Nix GTK and
Wayland dependencies with the system NVIDIA provider libraries and
selected the NVIDIA Vulkan ICD. Use `--library-path` for a custom loader
path shared by the isolated client and server. A software fallback
is rejected.

For the Rust release benchmark make two disposable source copies.
Apply `restore-sources.patch` only in the earlier copy. In both copies
make `ScrollbackLine::compress_hosted_preserving_blink` public solely
for the example and place `search/probe.rs` at
`crates/jterm_engine/examples/search.rs`. Build each using
`cargo build --locked --release --example search --manifest-path crates/jterm_engine/Cargo.toml`
with separate target directories. Run the two examples once for warmup
and alternate the order for eight pairs on the same CPU.
