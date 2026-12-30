# Five desktop hosts on Xvfb

This page preserves the first round, including failures. The
[follow-up](follow-up.md) covers the subsequent wheel, heartbeat and
Unicode checks.

This is a functional test of local candidates on Linux x86-64. The
applications were built against a private checkout of the shared engine.
The repository pins still refer to 5271d1a. The core work started at
d07bae0 and the last harness change was 1932537. Rust 1.101.0 development
builds used reduced optimization for some dependencies. No GPU device was
available. These runs cannot establish comparative rendering speed or
physical input latency.

| Host revision | Keys observed | Pinyin checks | Sampled frames during append | Max anchor drift | Wheel positions |
| --- | ---: | ---: | ---: | ---: | ---: |
| Anvil ab77331 | 12 | 6 | 7 | 0 px | 9 |
| Forge f45e096 | 12 | 6 | 11 | 0 px | 12 |
| Ember e80fc92 | 12 | 6 | 21 | 0 px | 5 |
| Frost 4a66300, WGPU with Lavapipe | 12 | 6 | 10 | 0 px | 7 |
| Aether 1280d1d, command tab | 12 | 6 | 8 | 0 px | 4 |

Match the binary hashes across [pixel results](native-pixels.json),
[IME](ime.json) and [history](native-history.json). Each keyboard
probe used the same 120 × 40 foreground grid. Each Fcitx5 5.1.12 run
typed x, composed nihao twice with a space after each composition and
then typed z. The foreground PTY had to receive exactly x你好你好z with no
change at either preedit checkpoint. This does not check candidate
window placement or Wayland. The history tests fed 10,000 mixed-script
lines, paged back and appended 24 lines. An incomplete screenshot trace
can miss a transient displacement. See the
[commands and timing boundaries](../../../scripts/terminal-performance/README.md).

## Limits and failed trials

- The first instrumented Anvil and Forge runs displaced the same visible
  row by 42 and 38 pixels respectively. Preserving verified fitted rows
  fixed the append traces. Early wheel traces still had reverse steps.
  The final tests also fit small splices before drawing. Both passed the
  two additional wheel trials. No high-refresh hardware was tested.
- Frost's unoptimized Tiny Skia path timed out on the first key. Two
  early IME runs recorded the first Latin character late. Reinstating
  the normal dev profile for tiny-skia, tiny-skia-path, iced_tiny_skia
  and softbuffer let [key delivery](frost-tiny-skia.json) and Pinyin
  pass. Both history runs with that profile observed three positions on
  the first wheel step, below the minimum of four. The Vulkan row in
  the table is a different renderer.
- An initial Aether run under load reported a missing local heartbeat.
  Subsequent harness failures involved the marker crop and the Codex
  summary resizing the live terminal. The command tab passed after the
  probe selected the original terminal and verified its geometry.
  The heartbeat issue remains open. The integrated jsh modes were not
  tested. Ember also hit an external harness timeout during compilation.
- [Pixel failures](native-pixel-failures.json) include setup timeouts
  and missed transition deadlines. Successful runs still include large
  outliers. The sample count only supports checking event delivery.

## Core controls

The [split ASCII measurements](../../../crates/jterm_engine/docs/split-ascii-scroll.md)
report instruction counts, including the short-line regression.
[GTK allocation counts](gtk-allocations.log) concern only sparse row
matching. [Paired search times](search-paired.txt) and
[instruction counts](search-instructions.txt) are from an isolated
optimized build of the real search code, with synthetic data and stubs
for discovery. Twenty [VTE controls](vte-control.json) had the same
outcomes as the starting core. Only five matched the reference exactly.

The last core test run passed 2,672 tests, ignored 14 and filtered one
systemd user scope test that failed to attach in this environment. The
GTK view ran 127 default tests and 27 additional display tests on Xvfb.
The SSH bridge passed four integration tests. A separate private OpenSSH
stdio check allowed a catalog read and rejected a request to create a chat.
No remote host or external network conditions were exercised.
