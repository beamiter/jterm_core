# Five-host terminal roundtrip baseline

This Linux standard-library probe runs **inside an actual Aether, Ember, Frost,
Forge or Anvil terminal**. It emits a fixed public scrolling log workload (ASCII, SGR color,
UTF-8) and requests cursor position after each batch. A DSR response is a
PTY/parser processing barrier, **not a GPU-present fence**. This is not a parser-only
microbenchmark, but is also not a complete application benchmark or a Vim workload.

The PTY test responder validates the measuring harness. Native product runs
provide the roundtrip performance results.

## Run protocol

Use the same otherwise-idle Linux host, kernel/boot, display backend, monitor,
window grid (e.g. 120x40), scale, font, history limit, release build profile and
shell integration setting. Start a fresh, single-window process per sample run;
close other terminal workloads. Do not compile while collecting. Record these
settings, CPU model/governor, system RAM and display/compositor versions with the
results. Use the exact executable built from the declared full commit, verify that
build separately, and pass its actual process PID (not the shell or probe PID).
The executable digest and PID start time are recorded; the declared revision is
operator metadata, **not automatically proven source provenance**. Pass the
expected digest with `--binary-sha256` to check the running executable before
timing. For a candidate built from a working tree, supply that digest and omit
`--revision`. The default `--rss-scope single-process` excludes renderer/helper RSS.
Use `--rss-scope process-tree` for the explicitly limited descendant accounting
below; neither mode measures total physical memory or a high-water mark.

Within that terminal, run (replace all example values):

```sh
python3 terminal-baseline.py --host ember --host-pid 12345 \
  --revision FULL_40_HEX_COMMIT --samples 100 --output ember-round1.json
```

Repeat for all five hosts in rotating order for at least ten rounds, with each
host starting the round twice. Retain failed runs;
never count a timeout as zero latency or rerun until lucky. Do not type, paste or
resize during measurement. An unsupported DSR is a blocked measurement, not poor
performance. Probe timeout includes output-write backpressure; terminal settings
are restored on Python-handled errors and KeyboardInterrupt. SIGTERM/SIGKILL do
not run that cleanup; use `stty sane` in the affected terminal if necessary. Failed
reports retain status/error, not partial timing samples or a successful summary.
The probe does not enter alternate screen: it deliberately exercises scrolling
and bounded history. It visibly fills the terminal and changes cursor position.

## Metrics and noise

* One warm-up batch is excluded; 100 recorded batches follow.
* Each latency encloses the complete output write and matching DSR read. P95 and P99
  use nearest rank, preserving every raw sample. It is **batch barrier
  latency**, not keystroke latency, frame latency, startup, or a responsiveness SLA.
* Throughput is sum of public payload bytes / sum of measured intervals, MiB/s.
  DSR query/response bytes are excluded from the numerator, included in elapsed
  time. Backpressure, terminal processing, scheduling and PTY roundtrip are included.
* `host_cpu_ms` measures user and system CPU time for the desktop host process
  from the end of warm-up through the last measurement boundary. It includes
  work between batches and excludes other processes, including WebKit helpers.
* RSS is sampled immediately before/after each batch from the actual host PID.
  `rss_sampled_max_kib` is **not peak RSS**, allocation accounting, or a hard memory
  ceiling. Transient peaks and helper processes are missed. Sampling overhead is
  outside each timed interval, but perturbs inter-batch pacing. Executable hashing
  is outside timing and can warm file cache.
* Load averages and boot ID help identify incompatible runs, not eliminate noise.
  Report per-round medians, p95 and ranges; don't pool away between-round variation.
  Compare only matched configuration/revision/binary/source identities. Shared-cloud
  CPU contention and DVFS remain possible. No absolute performance CI gate yet.

## X11 key-to-pixel companion probe

`terminal-key-to-pixel.py` measures XTEST key injection through the application's
PTY to a visible color change read with `XGetImage`. Run it in a separate Xvfb
display with a fresh instance of the application. It requires Python Pillow,
ImageMagick `import`, `xprop`, `libX11` and `libXtst`. Keep the same grid, screen,
scale, software renderer, terminal profile and font for each baseline and
candidate. The grid is fixed at 120 columns by 40 rows.

Create a private directory with `mktemp -d` and run the witness in the terminal
being measured. Enter the directory's absolute path and leave the terminal focused.

```sh
python3 terminal-key-to-pixel.py witness /path/to/witness-dir --samples 100
```

From the process driving the same X11 display, run the observer. Supply the
actual focused top-level window ID, its desktop process PID and the SHA-256 of
the executable under test.

```sh
python3 terminal-key-to-pixel.py measure /path/to/witness-dir --samples 100 \
  --window-id 0x400001 --host-pid 12345 --binary-sha256 EXPECTED_64_HEX_DIGEST \
  --output key-to-pixel-round1.json
```

The witness acknowledges each exact input byte by alternating two background
colors, checks the grid at both ends, and records successful consumption of the
entire input sequence. The observer checks process identity and focus, excludes
five warm-up inputs, and retains all intervals and P50, P95 and P99. The intervals
include X11 readback sampling and are scoped to Xvfb. The fixed 60 Hz device,
compositor presentation timing, real Vim workloads, process-tree high-water
memory and sustained flood response require separate measurements.

Pass `--stage-timing` to both commands to include foreground PTY timestamps.
`family-pixels.py` enables this automatically. Each transition must be
observed strictly before the two-second deadline, including warm-up. A
timeout fails the trial even if the matching pixel arrives during the
additional five seconds of diagnostic polling. Failed trials contribute
no percentiles. Inspect `measurement.json` or the trial's entry in
`summary.json` for the `failure` object. It records timings and match flags
without capturing input contents or sampled colors.

* `index` starts at zero and includes the five warm-up events. Check that
  `deadline_ns - key_injected_ns` equals 2,000,000,000 and
  `last_observed_ns >= deadline_ns`. The last observed pixel change up to
  that read is `last_change_ns`, or null for an unchanged pixel.
  `longest_gap_ns` equals `gap_end_ns - gap_start_ns`. The first interval
  includes injection, X11 synchronization and the first read. A long gap
  means the observer could have missed an earlier change.
* `final_observed_ns` and `final_change_ns` include diagnostic polling.
  `late_seen_ns` is the first match at or after the deadline, or null.
  These are X11 observations, not hardware presentation timestamps.
* Use `failure.pty` only after checking `clock_verified` and `status`.
  The Linux boot ID, clock implementation, time namespace when available,
  grid and sample count must agree. The observer accepts an ordered prefix
  of read, write-start and flush-completion times between injection and
  capture. The status is `not_read`, `read`, `write_started` or `flushed`.
  Missing, misordered or mismatched evidence cannot establish a stage delay.
* The witness preallocates a shared mapping and stores only three timestamps
  per input with no synchronous log writes during the loop. On failure,
  inspect `pixel-stages.bin` at byte offset `24 * index` with Python
  `struct.unpack_from('=3Q', data, 24 * index)` on the measuring host.
  Zero means absent. The witness may advance after the observer's snapshot.
  Successful trials retain the usual JSON traces and remove the mapping.

## Optional descendant RSS census (schema 2)

Pass `--rss-scope process-tree` to sample the host and its current descendants
before/after each DSR batch. The default remains `single-process`. Each successful
sample retains PID, parent PID, start ticks and RSS for every selected process,
alongside the sum. The measurement process and its descendants are excluded; its
shell and other host descendants are included. Compare only the same scope and
matching shell/workload setup. The host PID must not be this measuring process.

This is **summed RSS**, not distinct physical memory: shared pages can be counted
  in multiple processes. It does not include a helper launched by a pre-existing
external service or a daemon reparented away from the host, and cannot observe
short-lived children entirely between scans. It is not peak RSS, process-tree
high-water memory, PSS, or proof of a resource ceiling.

The census checks parent/start identity around each RSS read, then rescans tree
membership. Observed PID reuse, reparenting, child birth/exit during a census,
missing RSS and access errors fail the entire run rather than fabricate zero or
publish a partial success. `/proc` must expose the same host PID namespace and
readable process metadata; hidden processes can invalidate the declared scope.
These checks detect observable races, not an atomic OS snapshot. A new child
between completed samples is allowed and recorded in the next sample. Persistent
process churn can make this conservative mode unusable; retain the failure rather
than silently fall back to a smaller memory scope.

The census is outside timed intervals but can perturb pacing; it scans `/proc`
twice per sample boundary and has safety caps of 65,536 census records and 4,096
selected processes. Keep raw membership in reports and report these limits.

## Harness verification

```sh
python3 -m unittest discover -s . -p 'test_terminal_baseline.py' -v
```

Tests cover descendant selection, real parent/child sampling, PID reuse, census
churn, missing RSS, full payload/backpressure, fragmented replies, timeout, extraneous
input, terminal restoration, PID reuse, RSS and metric sample plumbing. They install
nothing and do not launch or impersonate any of the five terminal applications.

## Shared engine frame publication

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example frame_publication_baseline > frame-publication.csv
```

This component probe records separate feed, capture and delta timings for
query-only input, cursor movement, a single edited row, full and regional scrolling,
palette and hyperlink changes, grapheme changes and alternate-screen switching. It warms up each
workload and then records 400 observations at 120×40 and 256×128, with styled
rows and grapheme annotations already present. For revision comparisons use
the same example source, CPU, Rust toolchain and release profile on both
source revisions. The CSV records a skipped delta as `changed_rows=-1` and identifies
screen/layout changes with `full_frame=1`. Outside the timed intervals it checks
that applying each delta reconstructs the complete captured frame. `shared_rows`
counts immutable cell allocations reused across any row relocation.
`retained_delivery_bytes` is frame delivery accounting. Native pixel, selection,
and history viewport evidence have separate probes.

Sparse deltas reuse the row changes recorded during capture when both frames
belong to the same terminal and the recorded revisions cover the receiver's
base. Twelve counterbalanced release pairs against `1d427dad` on CPU 12 of an
Intel Core i9-14900K used the same default Rust 1.97.1 build and 400 samples per
case. The table shows the median of the process medians for delta creation.

| Grid | One edited row | Grapheme edit |
| --- | ---: | ---: |
| 120×40 | 212.5 → 71.0 ns | 233.0 → 68.5 ns |
| 256×128 | 457.0 → 75.5 ns | 523.5 → 70.0 ns |

Every measured delta reconstructed its full frame. Full and regional scroll
delta medians moved by less than 3%. Cursor-only delta medians increased by
4.0 to 4.5 ns. The probe times frame delta generation before transport encoding
or presentation.

To measure the receiver in isolation, run the release delta application probe
on both builds with the same CPU affinity. It verifies frame reconstruction for
cursor-only, sparse row and dense redraw updates before timing each case.
Retain the CSV from each round and alternate the baseline and candidate order.
Set `JTERM_COUNT_ALLOCS=1` in a separate run to record allocation calls and bytes.

```sh
cargo run --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example delta_apply_baseline > delta-apply.csv
```

Hyperlink collection checks eight cells at a time before collecting IDs
from a nonempty block. In paired CPU 12 runs, the dedicated OSC 8 workload
edited every row, with one linked cell per row. Frame capture took 13.8% to
15.5% less time in the native build and 22.6% to 25.9% less in the default
build at 120×40 and 256×128. The generic builds' no-link controls took
2.5% to 2.8% more time in this probe. Captured cursor, cells, and resolved
targets matched across the sparse, dense, scrolling, and no-link cases.
The combined default build reduced capture time for this workload by 21.7%
to 28.4%. On CPU 12, the combined native replay retired 10.9% fewer
instructions and used 7.8% fewer cycles in the linked redraw. Rebuilding
the combined source with the previous link scan put the no-link control
at 4.35% more cycles than the preceding source, versus 4.10% with the new
scan.

## Native VT ingestion against libghostty-vt

This Linux comparison feeds the same bytes in 4096-byte chunks to both engines
at 120×40. The timer covers input through the VT state update. The final checks
cover cursor coordinates and a checksum of glyphs, widths, bold flags, and RGB
foreground colors across every live and retained cell. The redraw and ordinary
scrolling workloads disable history. The retained-history workload clears the
archive before each batch and verifies exactly 473 retained rows at the end.
Report throughput for these streams and use frontend probes for presentation
and PTY timings. Process peak RSS comes from Linux `VmHWM` immediately after the
timed replay and includes process startup, the engine, and its adapter.

Use the signed libghostty-vt 1.0.2 source and dependency archives. Build the
native library with Zig 0.17 `ReleaseFast` and use the install prefix below.
The adapter links the static library so its executable digest includes the
reference engine. Keep the compiler settings and the archive and library hashes
alongside the output. Choose an idle CPU and leave its SMT sibling idle.
[Upstream build and signature verification](https://lib.ghostty.org/vt/installing.html)

```sh
RUSTFLAGS='-C target-cpu=native' cargo build --locked --release \
  --manifest-path crates/jterm_engine/Cargo.toml --example native_peer_ingest
cc -std=c11 -Wall -Wextra -Werror -O3 -march=native -DGHOSTTY_STATIC \
  -I "$GHOSTTY_PREFIX/include" scripts/terminal-performance/native_peer_ingest.c \
  "$GHOSTTY_PREFIX/lib/libghostty-vt.a" -o /tmp/ghostty-peer
python3 scripts/terminal-performance/native-peer-ingest.py \
  --jterm crates/jterm_engine/target/release/examples/native_peer_ingest \
  --ghostty /tmp/ghostty-peer --cpu 2 --trials 10 --mib 16 \
  --output /tmp/native-peer-ingest.json
```

The report retains input and binary digests, raw timing and memory samples,
median throughput for each engine, and the median paired throughput ratio of
jterm to the reference. Trials start fresh processes and alternate engine
order. A cursor or cell mismatch fails the comparison.
On SMT cores the report also records per-pair busy and total `/proc/stat`
ticks for each sibling. Those samples enclose the whole pair, including
validation, and can flag other CPU activity without attributing it to a process.

For a jterm before-and-after comparison, pass `--baseline PATH` with the earlier
`native_peer_ingest` executable in place of `--ghostty`. Build both executables
with the same compiler and target CPU flags. The runner uses the same streams,
state checks, alternating order, and process memory measurement.

Pass `--extended-history` to add retained plain ASCII, several style spans,
per-cell style changes, and mixed Unicode. Each added stream also verifies
473 retained rows and checks the final cursor, live cells, and retained cells.

Pass `--dense-cjk` to add redraw and retained-history streams containing runs
of adjacent styled Han ideographs. These streams exercise dense CJK separately
from the mixed Unicode workload, which includes combining marks and emoji.

Pass `--archive-variability` to add two retained CJK streams with the same row
width, styles, and UTF-8 length. One varies the four trailing ideographs and
one varies every ideograph. Both use a fixed seed and check 473 retained rows.

Pass `--complex-unicode` to add mixed Greek, Cyrillic, Latin, and emoji,
repeated emoji sequences with variation selectors and joiners, and a seeded
corpus of letters with varied combining marks. A separate seeded emoji corpus
exercises both history and redraw. A changing-frame stream varies the emoji
and moves their columns before erasing each line's remainder. A corpus of 810
distinct joined emoji tests cache misses, and a one-annotation-per-row corpus
exercises complete annotation replacement. The retained streams check 473
rows and all streams check the final cell state.

For jterm A/B runs, add `--sustained-history` to exercise eviction at the
1,024-row limit with plain ASCII, styled ASCII, CJK, and joined emoji. Input
keeps appending without clearing the archive. Each stream verifies all
1,024 retained rows alongside the live screen. The libghostty-vt 1.0.2
line limit prunes whole pages, so this exact-row comparison uses `--baseline`.
Repeat `--workload NAME` to time only selected enabled streams.

Pass `--without-history` with a retained workload to replay the same bytes
with scrollback disabled on both engines. The report preserves its input
digest and verifies zero retained rows. This controls for archive work while
keeping the parser, live grid, and scroll operations in the measured path.

The 2026-12-10 comparison used ten alternating trials at 16 MiB per stream on
CPU 8 of an Intel Core i7-13650HX. The jterm build includes grouped ASCII line
feeds and circular grid rows. All six final cursor and cell checks matched.

| Stream | jterm MiB/s | libghostty-vt 1.0.2 MiB/s |
| --- | ---: | ---: |
| ASCII redraw | 826.1 | 1,221.3 |
| ASCII scroll | 351.1 | 932.1 |
| Styled redraw | 175.1 | 502.9 |
| Styled scroll | 189.1 | 363.4 |
| Mixed Unicode redraw | 27.6 | 81.2 |
| Retained-history scroll | 52.0 | 162.0 |

A separate same-machine jterm A/B on CPU 2 measured 2.45× ASCII redraw and
2.00× ASCII scrolling relative to the build before those two changes. Retained
scrolling rose from 45.6 to 51.1 MiB/s. All six state checks also matched in
that run.

In a CPU-time sampling run on the same jterm binary and retained-history
stream, row compression accounted for 61% of 5,797 stacks. The legacy
cell-by-cell encoder accounted for 41%, including 25% in its byte copies.
The retained rows mix plain text with styled spans and fall back from the
single-style ASCII codec.

After adding the multi-style archive codec and short ASCII batching, eleven
alternating 16 MiB trials on CPU 8 increased styled redraw from 178.6 to
272.2 MiB/s, retained styled scrolling from 52.9 to 73.6 MiB/s, and retained
plain ASCII from 128.9 to 137.2 MiB/s. The ten extended-corpus state checks
matched. ASCII redraw, ASCII scroll, and densely styled history were slower
by 2.9%, 1.6%, and 2.8% respectively in this pair.

The styled fixtures retain 473 rows in both builds. The ordinary styled
fixture's charged history decreases from 373,316 to 94,127 bytes, and the
fixture with several style spans decreases from 457,983 to 122,034 bytes.
In a separate same-CPU comparison against libghostty-vt 1.0.2, ordinary
styled history ingestion reached 74.5 versus 168.8 MiB/s. Retained Unicode
reached 25.8 versus 91.4 MiB/s.

The subsequent Unicode write changes check the first ASCII boundary after a
non-ASCII grapheme and copy shared annotations only when an erased span owns
an annotation. In eleven alternating 16 MiB trials on CPU 8, Unicode redraw
rose from 30.0 to 37.4 MiB/s and retained Unicode from 25.3 to 27.9 MiB/s.
Retained plain ASCII fell from 137.1 to 129.0 MiB/s. All ten state checks
matched. The separate same-CPU libghostty-vt 1.0.2 comparison measured 37.6
versus 81.3 MiB/s for Unicode redraw and 27.8 versus 91.3 MiB/s for retained
Unicode.

With bounded mixed UTF-8 dispatch, short SGR, and a wide-row history palette,
eleven alternating 16 MiB trials on CPU 8 moved styled redraw from 280.0 to
405.2 MiB/s, Unicode redraw from 38.1 to 48.6 MiB/s, and retained Unicode from
27.8 to 33.1 MiB/s. ASCII redraw and scrolling fell by 2.0% and 6.0% in this
comparison. All ten cursor and cell checks matched. A second run with command
observation enabled measured styled scrolling at 108.0 versus 136.8 MiB/s
on CPU 16.

Replaying the Unicode rows without clearing history between batches retained
12,710 physical rows within the 8 MiB limit, up from 6,460 at the same
absolute end row. The separate libghostty-vt 1.0.2 comparison measured 403.1
versus 506.9 MiB/s for styled redraw and 32.3 versus 89.4 MiB/s for retained
Unicode.

In seven alternating runs of a 10,000-line mixed-style history probe, both
builds retained 12,501 physical rows. The wide palette reduced the initial
history charge from 5,026,392 to 3,786,322 bytes. Cold projection used 4.9%
less CPU time. Present and absent searches used 7.2% and 4.8% more CPU time
with identical match and page receipts.

The next build recycles the old top cells directly on a contiguous full-height
upward scroll, skips constructing unused departure and row records in Hosted
motions, and keys the V4 archive palette by packed colors, raw style flags, and
hyperlink ID. Eleven alternating 16 MiB trials on CPU 8 measured ASCII scroll
at 492.0 versus 340.1 MiB/s (+44.7%), styled scroll at 308.0 versus 249.2
MiB/s (+23.6%), and retained Unicode at 35.8 versus 33.2 MiB/s (+7.8%). Styled
redraw and three retained ASCII or styled fixtures ran 1.7% to 2.5% slower.
All ten cursor, grid, and history receipts matched.

The separate libghostty-vt 1.0.2 comparison on CPU 8 again matched all ten
receipts. It measured 491.2 versus 943.8 MiB/s for ASCII scroll, 307.4 versus
370.0 MiB/s for styled scroll, and 35.1 versus 89.0 MiB/s for retained Unicode.

The V4 encoder produced identical bytes and admission decisions across 4,560
rows with varied widths, colors, palette sizes, and rendition flags. Both
builds retained 12,710 rows and reached 8,388,600 charged bytes in the 8 MiB
history stress replay. In the 10,000-line mixed-style operation probe, cold
projection used 8.4% more CPU time on CPU 12 and 6.2% more on CPU 18. Both
comparisons used nine alternating runs with matching history, copy, and page
receipts.

The next build locates both wide-cell boundaries from one physical row,
clears metadata across the painted span in one operation, and reports the
printed columns from Hosted scalar writes. The V4 palette keeps the common
default and RGB keys in its lookup loop. Cold history layout emits complete
hard rows directly and reads the cached underline endpoint from the row record.

In eleven alternating 16 MiB trials on CPU 8, Unicode redraw reached 55.7
versus 48.3 MiB/s (+15.2%), retained Unicode 41.1 versus 36.0 MiB/s (+14.2%),
and densely styled history 138.6 versus 120.7 MiB/s (+14.8%). ASCII redraw and
scroll were within 0.2%. All ten cursor, grid, and history receipts matched.
Against libghostty-vt 1.0.2 on the same CPU, Unicode redraw reached 54.2
versus 80.4 MiB/s, retained Unicode 40.3 versus 89.9 MiB/s, and ASCII scroll
489.2 versus 941.3 MiB/s. All ten receipts matched in that run as well.

In nine alternating 10,000-line mixed-style trials on each of two CPUs, cold
projection fell from 262.0 to 219.0 µs on CPU 12 and from 276.1 to 232.2 µs on
CPU 17. Resize and anchor recovery used 15.9% and 12.9% less CPU time. Hot
projection stayed within 1.1%. Full absent search used 1.8% and 3.0% more CPU
time. All operation receipts matched. In the standard 1,000,000-line replay,
both builds retained 28,387 physical rows at 8,387,964 charged bytes and
matched all 300 operation receipts across the three input volumes.

Nine alternating E07 launches on CPU 16 reduced cold feed CPU time by 15.1%
for Chinese, 9.6% for flags, and 12.0% for mixed styles. Each operation kept
the same corpus and copy receipts. The probes assert exact original Unicode
bytes after both cold and warm feed.

The following build groups consecutive full-screen ASCII lines ending in CRLF.
It moves the grid and row metadata once, paints into the recycled rows, and
clears the unpainted suffixes. It limits a group to sixteen lines, or eight
when the outgoing rows enter history. The command-output observer receives
the original events and byte positions. The compact Unicode archive uses a
fixed stack buffer to stage indices and UTF-8 for rows up to 128 cells.

In eleven alternating 16 MiB trials on CPU 8, ASCII scroll rose from 490.8
to 852.7 MiB/s (+73.8%) and retained ASCII from 135.3 to 188.2 MiB/s (+39.1%).
ASCII redraw declined 4.3%. All ten cursor, grid, and history receipts matched.
The same-machine libghostty-vt 1.0.2 comparison measured 845.2 versus 955.3
MiB/s in ASCII scroll, 189.9 versus 237.2 MiB/s in retained ASCII, and 40.6
versus 90.7 MiB/s in retained Unicode, with ten matching receipts.
At 240 columns, seven alternating trials on CPU 16 measured 2.6% lower
throughput for long Unicode history rows and 1.1% lower throughput for dense
Unicode rows using the legacy encoding. Both workloads matched their receipts.

In nine alternating CPU 17 trials of 160 short log lines per observed shell
command, ingestion rose from 146.9 to 260.4 MiB/s with history disabled and
from 64.3 to 80.7 MiB/s with a 512-row history limit. This probe checks the
exact captured command text and its original byte interval, along with the
final cursor, grid checksum, history extent, and transcript row identity.

Search now uses checked UTF-8 spans for V4 rows with ordinary copy boundaries.
In nine rotating 10,000-line mixed-style trials on CPU 12, the complete absent
search fell from 6.49 to 5.18 ms and the first present hit fell from 36.7 to
29.0 µs. Match and page receipts agreed. In the operation cycle that interleaves
search with resizing and projection, cold projection rose from 222.5 to
241.7 µs, and exact copy rose from 9.90 to 10.38 µs. CPU 17 repeated the same
direction, with absent search 22.3% faster, cold projection 11.2% slower,
and exact copy 5.3% slower. In a separate fixed-width probe with fresh
processes, cold projection used 3.7% to 5.5% less CPU time and exact copy time
stayed within 0.7%.

The next build scans printable ASCII in 32-byte blocks on x86-64 with SSE2.
The Hosted ASCII writer uses the admitted column range directly, and wide-edge
repair and painting share one physical row offset. Adjacent core Han ideographs
use the fixed width and grapheme boundary properties of the pinned Unicode
tables. The first scalar and other grapheme boundaries use the general path.

Eleven alternating 16 MiB trials on CPU 8 measured ASCII redraw at 1,024.0
versus 875.0 MiB/s, ASCII scroll at 932.7 versus 855.2 MiB/s, and styled scroll
at 368.6 versus 317.1 MiB/s. Dense CJK redraw rose from 54.6 to 67.7 MiB/s and
retained CJK from 34.5 to 40.5 MiB/s. Mixed Unicode history rose from 40.7 to
42.6 MiB/s, while densely styled ASCII history declined 1.9%. All twelve
cursor, grid, and history receipts matched. In a separate seven-trial run
at 240 columns on CPU 17, long Unicode rows and dense Unicode rows using the
legacy encoding gained 6.4% and 9.0%, respectively, with matching receipts.
The same-CPU comparison against libghostty-vt 1.0.2 matched all twelve states.
It measured 66.7 versus 52.7 MiB/s for dense CJK redraw, 938.7 versus 952.2
MiB/s for ASCII scroll, 365.8 versus 371.5 MiB/s for styled scroll, and 40.5
versus 93.6 MiB/s for retained dense CJK.

The V4 search formatter reserves the checked UTF-8 payload length in its
reused row buffer before it appends spans. In nine rotating trials of the
10,000-line mixed-style probe on each of two CPUs, median cold projection
fell from 239.4 to 221.9 µs on CPU 12 and from 259.7 to 229.0 µs on CPU 17.
Exact copy fell from 10.44 to 9.98 µs and from 11.32 to 10.56 µs, respectively.
All operation receipts matched. Complete absent search took 4.7% and 0.8%
more CPU time than the preceding build. On CPU 12 it still took 18.3% less
CPU time than the build before the V4 search optimization.

The next build writes the resolved width and protection flags directly to
the lead and continuation cells. The Hosted UTF-8 path reuses cached natural
width and presentation decisions after checking whether a scalar extends the
preceding grapheme. A primary range copy now borrows live cells and decodes
archived rows into one reusable buffer. Its text formatter walks the row's
annotations in column order.

Eleven alternating 16 MiB trials on CPU 8 measured dense CJK redraw at
95.2 versus 67.4 MiB/s and retained CJK at 47.9 versus 40.2 MiB/s. Mixed
Unicode redraw rose from 56.3 to 60.0 MiB/s and retained mixed Unicode from
41.0 to 42.4 MiB/s. All twelve states matched the preceding build. In nine
separate 12 MiB trials with seeded row lengths and style changes, retained
CJK improved 11.3% and retained mixed Unicode improved 3.2%, with exact
state matches.

A separate same-CPU comparison had exact state matches on all twelve
streams against libghostty-vt 1.0.2. Dense CJK redraw ran at 96.0 versus
52.3 MiB/s. ASCII scroll reached 97.8% and styled scroll reached 99.0% of the
reference throughput. Retained CJK ran at 48.0 versus 94.0 MiB/s, and
retained mixed Unicode ran at 43.5 versus 91.9 MiB/s.

In nine paired trials on CPU 12, the median thread CPU time for a 117-row
mixed-width range fell from 208.6 to 115.1 µs in the archive and from 209.2
to 110.8 µs across the archive and live screen. The archive-only range used
2 allocations and 6 reallocations, down from 236 and 10. Copy output and
source mappings matched across 92,644 ranges. Copying a selection from an
already materialized 80-row page added 1.45 µs for raw rows and 0.98 µs for
reflowed rows. The median paired difference for UTF-16 offset calculation
stayed within 1%.

Hosted V4 archive capture now considers one prior row as a template when
successive encoded rows agree on layout and an interior byte sample. A hit
checks each physical cell's rendition and accepts a limited number of
non-space scalar changes of equal UTF-8 length. The prior row's palette and
reflow geometry can then be copied, and the current row supplies decorations
and identity. The template shares the 8 KiB retained scratch allowance with
the archive encoder. Exact archive and ledger comparisons include resizing,
eviction, and process charge after the terminal closes.

Eleven alternating 16 MiB trials on CPU 8 measured retained CJK at 59.5
versus 47.8 MiB/s and retained mixed Unicode at 49.8 versus 43.5 MiB/s.
Fixed-shape rows with changing fields rose from 47.7 to 57.0 MiB/s. Fully
varied text in that same shape fell from 46.9 to 45.2 MiB/s, and retained
plain ASCII fell from 198.8 to 194.3 MiB/s. All fourteen states matched. A
separate same-CPU comparison against libghostty-vt 1.0.2 also matched all
fourteen states. Retained CJK reached 63.5% of the reference throughput,
retained mixed Unicode reached 54.6%, and the fully varied fixed-layout
CJK stream reached 48.2%.

Page selection copies initialize only the ASCII prefix they append and
allocate its stack buffer inside the ASCII helper. In nine rotating trials
on CPU 12, the median mixed raw page selection fell from 39.14 to 34.98 µs
and its reflowed counterpart fell from 17.54 to 15.34 µs. The 320-column
reflowed ASCII page fell from 29.48 to 26.27 µs and the 117-row range across
the archive and live screen fell from 110.87 to 100.68 µs. All 92,644
boundary and offset receipts matched.

The next Hosted build paints consecutive fixed-width Han ideographs that
fit on one row in a single grid write. The first scalar uses normal
grapheme handling. The batch applies wide-pair repair and row decorations
over the affected columns, while command tracking still sees each scalar
at its original byte offset. Pending wraps and insert mode use the
existing scalar writer.

Eleven alternating 16 MiB trials on CPU 8 measured dense CJK redraw at
225.8 versus 94.6 MiB/s and retained CJK at 89.6 versus 57.8 MiB/s.
Retained CJK with fixed layout and fully varied text rose from 45.1 to
65.2 MiB/s. Retained plain ASCII rose from 186.6 to 191.3 MiB/s and the
ordinary retained styled stream fell from 89.7 to 85.8 MiB/s. All fourteen
states matched. The retained styled stream rose from 53.8 to 54.6 MiB/s in
nine separate CPU 18 trials. Seeded changes in row length and style raised
retained CJK from 48.3 to 53.4 MiB/s and retained mixed Unicode from 29.2
to 30.3 MiB/s on CPU 8.

Against libghostty-vt 1.0.2, all fourteen states also matched. Dense CJK
redraw ran at 231.2 versus 51.6 MiB/s and retained CJK at 91.7 versus
93.7 MiB/s. The fixed-layout stream with fully varied CJK reached 69.4%
of reference throughput, and retained mixed Unicode reached 55.4%.

In nine alternating trials on CPU 16 with OSC 133 command tracking, CJK
output rose from 29.9 to 43.8 MiB/s with history disabled and from 22.8 to
30.1 MiB/s with a 512-row history limit. Captured command text, byte
intervals, final cursor row and history charge matched.

V4 template admission now waits for three consecutive matching eligible
observations.
Rows without a wide continuation bypass template observation and still
trim the cache to the available scratch budget. V4 search calculates cell
spans from the lead bytes of validated UTF-8. In nine rotating operation
trials, an absent search took 5.06 ms with the reader and 5.39 ms with the
writer changes alone at 10,000 input lines. At 100,000 lines it took
13.96 and 14.35 ms, respectively, versus 13.73 ms on the prior complete
build. All operation and standalone search receipts matched.

The next build uses a dedicated Hosted write when a fixed-width glyph fits
in the current row outside insert mode. Adjacent Han can use the row batch
at the start of a run when there is no active grapheme. The UTF-8 lookahead
scans ASCII controls eight bytes at a time and keeps its existing bounds
for malformed and incomplete input.

A V4 template now stores the physical cells through the last non-default
cell. Each hit verifies the omitted suffix against the default cell and
checks the explicit rendition before considering scalar substitutions.
Projection emits intact hard rows directly and runs the wide-cut logic
on groups that need wrapping. The planner stores source rows as offsets
within the retained extent.

In eleven alternating 16 MiB trials on CPU 8, dense CJK redraw rose from
230.0 to 294.8 MiB/s and retained CJK from 90.0 to 104.9 MiB/s. Retained
mixed Unicode rose from 48.9 to 51.1 MiB/s, non-CJK history from 26.5 to
28.1 MiB/s, and the grapheme-rich stream from 15.1 to 15.3 MiB/s. All
sixteen final states matched. Styled ASCII scroll fell 7.3% in that run.
Focused trials with the same executables measured a 0.5% gain on CPU 8
and a 0.9% decline on CPU 18.

The same-CPU libghostty-vt 1.0.2 run matched all sixteen states. Dense CJK
redraw measured 294.0 versus 52.2 MiB/s and retained CJK measured 109.2
versus 95.0 MiB/s. Retained mixed Unicode reached 57.2% of the reference
throughput, non-CJK history reached 26.3%, and grapheme-rich history
reached 24.7%.

In nine alternating E05 trials on CPU 12, median cold projection time fell
from 206.6 to 194.2 µs at 10,000 input lines and from 400.0 to 366.0 µs at
100,000 lines. The median paired setup time for the 100,000-line fixture
increased 5.8%. Copy, search, projection, and retention receipts matched.

### Grapheme ingestion, archive reuse, and retained export

Hosted grapheme input shares identical annotation text through a 32-entry
cache. Common combining marks use a Unicode 17 GB9 shortcut after verifying
the preceding scalar. A reversible print can leave earlier annotations in
the row when its overwrite footprint and suffix contain none. A later width
change accounts for those earlier annotations before it rewrites the glyph.

Dense V4 rows reuse a template even when most glyphs change. Reuse checks
every changed cell's rendition and UTF-8 length, verifies the default
suffix, and applies the existing RLE admission bound. Retained text export
shares the borrowed-row copy formatter for the viewport and handles single
physical cells directly in archived rows.

In eleven alternating 16 MiB trials on CPU 8, grapheme-rich history rose
from 15.24 to 20.51 MiB/s, fixed-layout CJK history with randomized text rose
from 71.83 to 92.73 MiB/s, and ordinary retained Unicode rose from 52.55 to
54.57 MiB/s. All sixteen cell and cursor states matched. Nine alternating
12 MiB trials on CPU 10 put varied grapheme history at 14.10 versus 11.78
MiB/s and varied grapheme redraw at 16.74 versus 15.75 MiB/s. In thirteen
focused 24 MiB trials on CPU 8, median paired throughput fell 5.2% for
dense styled history and 2.6% for styled scroll.

The separate libghostty-vt 1.0.2 comparison on CPU 10 matched all sixteen
states. Grapheme-rich history measured 20.79 versus 62.69 MiB/s, CJK redraw
297.46 versus 52.78 MiB/s, and fixed-layout randomized CJK history 90.36
versus 91.93 MiB/s.

At the 8 MiB history budget, the dense grapheme fixture retained 4,029 rows
after previously retaining 3,401. The 777,440 shared trailing export bytes
matched at input chunk sizes of 19, 4,096 and 32,749 bytes. All 300 E05
copy, search, projection, and retention receipts matched. With archive
history fixed at 2,048 rows, nine alternating CPU 12 pairs reduced median
paired streamed export time by 13.4% for dense graphemes, 9.5% for mixed
text, and 19.7% for ASCII. Live-only export time fell 53.3%, 44.8% and
60.9%, respectively. The full exports and bounded-write prefixes matched
byte for byte in both export benchmarks.

Whole-terminal export also uses the checked wide-palette text formatter
for dense wide pairs with ordinary copy boundaries. The embedded
selection reader groups writes in a 4 KiB buffer before calling the
application's size- and time-bounded clipboard writer. A sink error ends
the copy, and the caller controls flushing.

In seven alternating runs per release configuration on CPU 12, exporting
2,048 retained dense Han rows into a reusable byte vector took 78.5% less
thread CPU time in the native build and 79.0% less in the default build.
The native ASCII and mixed text controls changed by +0.3% and +0.6%.
With a fresh deadline-checking writer on each copy, grouping writes used
51% to 53% less CPU time in ASCII, 35% to 36% less in styled ASCII, and
15% to 16% less in the mixed fixture in the isolated grouping comparison.
The complete exports and bounded output prefixes matched byte for byte.

### Singleton ASCII output, Unicode width lookup, and archive search

Hosted output admits a single printable ASCII glyph to the existing in-row
writer under the same charset, placement, and grapheme checks as a longer
run. The short SGR parser confirms that every decimal operand is explicit, which
lets its color handler read numeric zero without examining the raw spelling.
Legacy RGB foreground records with an ASCII glyph and default background
append their fixed layout directly. The Unicode width cache uses 128 slots
and records the natural width and presentation in one lookup. Its fixed
narrow range is gated on the Unicode table versions and tested against the
general width rules. Archived wide-row search skips empty text fragments
and appends the validated suffix directly.

In eleven alternating 16 MiB trials on CPU 8, dense styled history rose
from 133.90 to 162.74 MiB/s, non-CJK history from 29.82 to 37.92 MiB/s,
and styled redraw from 477.70 to 503.71 MiB/s. Another nine 10 MiB trials
on CPU 18, with changing RGB triples and explicit zeros, put dense styled
history at 86.74 versus 71.57 MiB/s. The varied multilingual history and
redraw rose from 8.04 to 10.23 MiB/s and from 9.68 to 12.94 MiB/s.

In thirteen focused 24 MiB trials on CPU 8, styled scroll was within 0.1%
of the preceding build and 2.3% below the build before the grapheme
changes. Dense styled retention was 15.9% faster than that earlier build.
Relative to the preceding build, multi-span styled history fell 1.8%,
CJK redraw fell 1.7%, and fixed-layout randomized CJK history fell 1.0%.
These percentages use the median paired throughput change.

All sixteen ingestion states matched the preceding build and libghostty-vt
1.0.2. On CPU 10, dense styled history measured 163.53 versus 200.12 MiB/s,
non-CJK history 38.45 versus 108.85 MiB/s, and CJK redraw 292.03 versus
52.98 MiB/s. The four styled and mixed retention fixtures kept their exact
history and budget receipts through resize. All 3,072 legacy archive records
matched byte for byte.

Nine alternating E05 pairs on CPU 14 at 10,000, 100,000, and 1,000,000
input lines matched all 300 operation receipts per run. Median paired CPU
time for an absent search fell 1.3% at 10,000 lines and 4.0% at 100,000.
The fixed 24,576-row mixed-history control on CPU 13 measured a 5.0% drop
for absent search and a 0.71 µs increase for hot projection. The search
result and progress digests matched at both tested window budgets.

An isolated one-cell ASCII store raised native dense styled throughput by
about 3% with history and 4% without it. Multi-pen and non-CJK controls in
the default build declined by about 2% to 2.5%. A second prototype gated the
store on Hosted mode, absent optional row metadata, and ordinary neighboring
cells. Its dense styled gains were smaller and native multi-pen history
declined by 4.5%. Across the two prototypes, all 728 paired states and
history charges agreed.

### Single-column Unicode runs and styled history spans

The Hosted UTF-8 writer batches fixed one-column runs of selected Latin,
Greek, Cyrillic, Armenian, Hebrew, and Arabic scalars on the pinned Unicode
tables. It keeps the final glyph available to the normal grapheme path and
uses the same row span writer as fixed-width Han. The classifier was checked
against 1,086 scalars and 1,179,396 adjacent pairs. The scalar comparison
also exercises wide-cell repair, underline colors, and copy provenance.

The V3 encoder scans each run with its first cell's pen and counts the
legacy records needed for its admission check. An 8,192-case comparison
matched the previous encoder's admission and bytes. The V4 decoder checks
its palette selectors with a maximum reduction. A regression test rejects
each possible position of an invalid selector in a 137-column row.

In eleven alternating 16 MiB trials on CPU 8, non-CJK history rose from
37.84 to 48.86 MiB/s, multi-span styled history from 83.80 to 96.56 MiB/s,
and ordinary styled history from 89.02 to 107.49 MiB/s. Nine alternating
trials on CPU 18 put varied multilingual history at 11.39 versus 10.00
MiB/s, redraw at 15.35 versus 12.58 MiB/s, and varied styled spans at 49.27
versus 47.42 MiB/s. Focused CPU 8 and CPU 10 reruns measured paired declines
of 2.4% to 4.5% in ASCII, styled, and mixed Unicode redraw. Paired dense
styled history throughput was within 0.5% of the preceding build.

All sixteen ingestion states matched the preceding build and libghostty-vt
1.0.2. On CPU 10, non-CJK history measured 49.48 versus 108.79 MiB/s,
multi-span styled history 101.55 versus 159.88 MiB/s, and CJK redraw
294.75 versus 52.62 MiB/s. Six retention and resize corpora matched in
content, metadata, and budget charge. All 3,072 legacy archive records
matched byte for byte.

Across nine alternating E05 pairs on CPU 14 with 300 exact receipts per run,
absent-search CPU time improved 8.3%, 5.1%, and 3.9% at 10,000, 100,000,
and 1,000,000 input lines. For the separate fixed 24,576-row workload,
uninterrupted absent search improved 6.5% on CPU 13 and fixed-width cold
projection improved 5.1% on CPU 12. Interleaving the large absent search
with resizing and projection increased absent-search CPU time by 3.2% to
4.7% on those two CPUs. Search and projection receipts matched in both
workloads.

### In-viewport line feed and interleaved history search

Hosted line feed moves the cursor directly when there is no pending wrap
and the cursor is away from the scrolling boundary. The shared motion path
handles a pending wrap and region shifts. Contiguous output only clears
grapheme checkpoints and retained text when present. The UTF-8 dispatcher
checks the following lead byte before classifying a possible narrow run.
The Indic width probe skips pages outside the pinned InCB consonant table.

Plain ASCII archival stages rows with default rendition and a uniform
literal-space marker. It checks the suffix first and uses the generic
codec for other rows. V3 stages the style records before allocating the
final encoded row. The V4 search formatter reads space markers back from
the tail only when the formatted row ends in spaces.

In eleven alternating 16 MiB trials on CPU 8, ASCII redraw rose from
987.64 to 1,144.16 MiB/s, styled redraw from 482.53 to 527.12 MiB/s, mixed
Unicode redraw from 71.17 to 74.05 MiB/s, and CJK redraw from 293.76 to
310.00 MiB/s. The same matrix measured paired declines of 4.9% in ordinary
styled history and 3.5% in multi-span styled history. The separate
libghostty-vt 1.0.2 comparison measured 1,123.87 versus 1,208.18 MiB/s for
ASCII redraw, 519.96 versus 500.31 MiB/s for styled redraw, and 299.58
versus 51.26 MiB/s for CJK redraw. All sixteen states matched in both runs.

The nine-pair CPU 18 archive control measured paired gains of 13.4% for
retained plain ASCII, 2.3% for multi-span styled history, and 2.6% for
varied styled spans. The late-tab control fell 1.1%, and rows with late
color changes gained 1.5% to 2.6%. The eighteen retention and resize
corpora matched in viewport text, copy offsets, metadata, and budget
charge. All 3,072 legacy archive records matched byte for byte.

Removing only the direct plain ASCII entry in a seven-pair ablation
changed the CPU 10 multi-span result from 2.6% below the preceding build
to 5.6% above it. On CPU 18 the same ablation reduced the plain ASCII
history gain from 12.6% to less than 0.1%. The final build keeps the
direct entry and the measurements from both cores.

With history fixed at 24,576 rows, nine alternating E05 pairs on each of
CPU 12 and CPU 13 reduced interleaved absent-search CPU time by 5.1% and
5.0%, respectively. All eighteen pairs improved. The direct large mixed
search improved 2.2%. In the default E05 matrix on CPU 14, absent search
improved 1.8% at 100,000 lines and 3.7% at 1,000,000 lines. Cold projection
took 2.9% to 3.2% longer in that matrix. All 300 E05 operation receipts per
run, 32 full search digests, and nine projection receipts matched.

### Single-row scrolling, grapheme reuse, and history projection

Hosted vertical motion sends a captured row directly to the retained-history
ledger. The same cursor motion and grid shift preserve row identities, wrap
metadata, and rectangular scrolling. Grapheme extension reads the attached
text from the active print. A second exact-match entry per cache bucket can
reuse colliding cluster text. Tests cover failed REP attachment, a rejected
extension, and a width change that relocates the active anchor. Projection
skips a continuation lookup when the boundary falls past the last wide
continuation in the source row.

In eleven alternating 16 MiB trials on CPU 8, ordinary styled history rose
from 102.88 to 111.41 MiB/s and multi-span history from 99.98 to 106.12 MiB/s.
The paired median throughput gains were 8.3% and 6.7%, with all eleven pairs
faster for both workloads. On CPU 18, nine alternating 12 MiB trials measured
paired gains of 4.7% and 3.9%. The same CPU 18 run measured a 1.5% decrease in
plain retained ASCII and a 2.9% decrease in CJK redraw. The initial CPU 8
ASCII redraw medians were 1,140.89 and 1,065.75 MiB/s. The paired median was
1.6% slower, and two focused reruns measured paired decreases of 0.7% and
1.8%. Focused runs on CPU 10 and CPU 11 were within 0.1%.

Nine alternating 10 MiB trials on CPU 16 raised varied grapheme history
throughput from 9.90 to 11.03 MiB/s and redraw from 10.97 to 11.57 MiB/s.
High-entropy grapheme history rose from 10.39 to 10.53 MiB/s. Eleven focused
CPU 8 trials measured paired gains of 14.0% for varied grapheme history and
6.2% for its redraw, with a 1.5% decrease for high-entropy history. All
sixteen standard ingestion states matched the preceding build and
libghostty-vt 1.0.2. In the CPU 6 comparison, styled redraw measured 485.52
versus 449.23 MiB/s, CJK redraw 290.80 versus 51.39 MiB/s, and retained
cluster history 19.50 versus 58.61 MiB/s.

Nine default E05 pairs on CPU 13 reduced cold projection CPU time by 3.9%,
3.7%, and 3.1% at 10,000, 100,000, and 1,000,000 input lines. Complete absent
searches were 3.2% to 3.6% faster. At 1,000,000 lines, anchor mapping took
5.7% longer, and exact copy took 0.06 to 0.23 µs longer across the three
scales. All 300 receipts per launch matched, including the retained bytes
and process history peak. The nine-width layout comparison, thirteen
retention and resize inputs, and 3,072 legacy archive encodings matched
exactly. Six Aether PTY scenarios, eight xterm query vectors, and 31 native
screen checkpoints passed.

### Combining mark runs and history anchor lookup

Hosted input groups consecutive U+0300–U+036F marks after a plain ASCII letter
on the pinned Unicode tables. It commits one annotation when the full run
fits the cluster and row limits. Scalar dispatch handles a run whose prefix
may fit a tighter row budget. The grid uses the position validated during
admission to write the annotation. The scalar boundary cache retains two
exact break pairs per slot.

Eleven 16 MiB CPU 8 pairs raised throughput from 15.74 to 32.78 MiB/s for
the seeded combining-mark corpus, from 20.24 to 21.58 MiB/s for the fixed
complex-grapheme corpus, and from 47.81 to 54.35 MiB/s for non-CJK history.
The paired median changes were +109.5%, +8.4%, and +8.4%. Ordinary styled
history fell 4.6%, multi-span styled history fell 1.3%, and CJK redraw fell
2.7%. Nine 12 MiB CPU 16 pairs measured +102.2% for the seeded corpus,
+8.0% for fixed complex graphemes, and +3.7% for non-CJK history. ASCII and
styled redraw were 2.5% and 2.4% slower on CPU 16.

On CPU 6, libghostty-vt 1.0.2 and jterm matched all seventeen ingestion
states. The seeded corpus measured 27.34 versus 43.21 MiB/s, fixed complex
graphemes 22.44 versus 61.53 MiB/s, and CJK redraw 307.39 versus 52.75 MiB/s.

History uses a packed source-row and column key for the binary search.
Reverse mapping validates the held layout against the current cache identity
without constructing a new projection. Five paired CPU 13 trials reduced
held-layout lookup time by 51.7% on ordinary history and 56.2% on one long
soft-wrapped group. Reverse mapping was 37.9% and 33.9% faster. Nine default
E05 pairs on CPU 12 reduced anchor mapping CPU time by 1.7%, 4.0%, and
7.9% at 10,000, 100,000, and 1,000,000 input lines. At 100,000 lines,
exact copy was about 0.25 µs slower. The nine-width layout comparison and
all E05 operation receipts matched, including history extent, retained
bytes, and process peak charge.

### Complete emoji writes and bounded narrow projection

Hosted UTF-8 input can paint an emoji once at its final two-column width
when its following grapheme boundary is already visible in the input span.
The 16-entry cache verifies the cluster text and the exact next scalar before
reusing a boundary. The direct write requires room on the current row and
checks the existing row annotations and byte budget. The scalar path handles
margin writes, edits over existing annotations, and graphemes split across
feeds. Styled archive spans now emit their encoded records during the scan,
and compact archives skip unmarked default blank tails in blocks.

In eleven 16 MiB CPU 8 pairs, fixed complex-grapheme history rose from
21.73 to 33.41 MiB/s and seeded emoji history from 18.99 to 24.87 MiB/s.
The paired gains were 53.3% and 30.2%. Nine 12 MiB CPU 16 pairs measured
46.5% and 28.2%. CPU 8 ordinary and dense styled history gained 1.8% and
7.0%. The same run measured 3.8% slower mixed Unicode redraw and 2.4%
slower seeded emoji redraw. On CPU 6, all nineteen states matched
libghostty-vt 1.0.2. Fixed complex-grapheme history measured 32.48 versus
58.65 MiB/s, seeded emoji history 23.85 versus 53.19 MiB/s, and seeded
emoji redraw 17.00 versus 56.30 MiB/s.

For two- to four-column viewports, a dense source prefix can establish
that projection will exceed the existing row cap. Seven CPU 12 pairs
reduced planning time for such inputs by 93.7% to 96.5%. Layout and anchor
receipts matched for nine widths. In nine default E05 pairs on CPU 13,
fixture setup was 7.6% to 8.5% faster and cold projection stayed within 1%.
Interleaved complete absent search took 2.5% to 5.6% longer, and the
million-line anchor operation took 4.6% longer. All E05 receipts and
process history charges matched. The fifteen retained-history and resize
corpora matched, as did 3,072 legacy records. Six Aether PTY scenarios and
31 native screen checkpoints passed.

### Complete emoji overwrites

The Hosted direct write can also cover an existing row annotation. Admission
uses the same two-column displacement and byte budget as a full-width
rewrite. A naturally wide glyph whose original path takes a checkpoint keeps
the corresponding annotation row shared through the write. For immediate
widening from one column, the direct write releases the previous checkpoint
at the same stage as the scalar path. This preserves the allocation charge
and immutable frame contents when either type of print replaces old text.
The admission check can skip span lookups when the row already has enough
space for the new text without crediting the displaced annotations.

In eleven 16 MiB CPU 8 pairs, redraw of seeded emoji rose from 17.56 to
34.20 MiB/s, and redraw with changing content and position from 19.21 to
28.68 MiB/s. The paired gains were 94.5% and 48.1%. Nine 12 MiB CPU 16 pairs
measured 88.6% and 45.1%. Fixed complex-grapheme history gained 11.4% and
12.8% on the two CPUs. CPU 8 non-CJK history fell 2.9%. CPU 16 retained CJK
and the CJK corpus with varying trailing fields fell 5.5% and 4.8%.

All twenty ingestion states matched the preceding engine build and
libghostty-vt 1.0.2. On CPU 6 the two emoji redraws measured 34.00 versus
56.95 MiB/s and 28.48 versus 50.15 MiB/s. Fifteen history and resize corpora
matched, and the 260-cycle image and pinned-frame test preserved the frame
contents, history pages, and charges. The 3,072 legacy records and six
Aether PTY scenarios matched the previous acceptance results.

Nine default E05 pairs on CPU 13 reduced complete absent search CPU time by
0.4% to 1.7%, and the million-line anchor operation took 1.3% less time.
Cold projection took 1.8% to 2.3% longer and exact copy took about 0.1 to
0.2 µs longer. Operation receipts and nine-width layout results matched.

The changing frame stream uses EL so stale wide partners at its varying
right edge have consistent foreground metadata. A separate no-EL diagnostic
matches the preceding jterm build. It differs from libghostty-vt in the
foreground attribute on the blank cell created by wide-partner repair.
Five [xterm wire vectors](../../tests/terminal-family/alternate/query-wire.json)
confirm the Hosted foreground and background on the cleared cell when ASCII
or a wide glyph overwrites either half. The replies match xterm398 when fed
in one chunk and one byte at a time.

### Emoji boundary reuse and dense CJK suffix validation

The Hosted emoji cache retains two entries per bucket. A hit first matches
the complete UTF-8 prefix. When the following scalar changes, the cache
checks its boundary against the pinned Unicode rules, with an exact
grapheme-cursor check for cases outside the classified ranges. The cached
text still has to pass the row overwrite and byte-budget checks. Prefix
matching is outlined to keep the fixed-width and ASCII paths compact.

The V4 archive reuse and rewrite paths validate the implicit default suffix
in eight-cell blocks using the same full cell equality as archive trimming.
Flags, color, and hyperlink changes still invalidate that assumption.

The native i7-13650HX comparison used eleven 16 MiB pairs on CPU 4
(performance core) and nine 12 MiB pairs on CPU 16 (efficiency core).
All twenty ingestion states matched the preceding build. Throughput changes
are medians of same-trial ratios.

| Stream | CPU 4 | CPU 16 |
| --- | ---: | ---: |
| Repeated emoji redraw | +9.5% | +7.3% |
| Changing emoji redraw | +7.3% | +4.5% |
| Mixed emoji history | +8.1% | +6.5% |
| Retained CJK | +0.4% | +9.9% |
| Fixed CJK with varying fields | +0.8% | +9.5% |
| Fixed CJK with varying glyphs | +0.2% | +6.1% |

Fixed complex-grapheme history throughput fell 4.0% on CPU 16. A separate
seven-pair CPU 0 holdout with 810 distinct emoji clusters fell 3.4%, while
the repeated and changing emoji controls gained 9.0% and 7.6%.
Dense styled history fell 4.8% on CPU 4 by paired ratio and 2.4% by
median throughput in a separate nine-pair CPU 8 run. Styled history spans
and ordinary retained scrolling were within 0.5% by median throughput on
CPU 8.

The separate CPU 6 run matched all twenty libghostty-vt 1.0.2 ingestion
states. Repeated and changing emoji redraw measured 36.00 and 29.39 MiB/s,
compared with 56.36 and 48.31 MiB/s for libghostty-vt. Retained CJK measured
105.60 and 83.11 MiB/s, respectively. All fifteen retained and resize
corpora, 3,072 legacy records, and the 260-cycle held-frame trace matched.
Six live Aether PTY scenarios passed.

Nine default E05 pairs on CPU 12 reduced cold projection CPU time by 2.0%
at 10,000 and 100,000 lines, with a 0.1% increase at one million lines.
All 5,400 operation receipts and eleven layout phases across nine widths
matched. A separate dense 31-column fixture took about 9.7% longer on
CPUs 12 and 13, including 665 to 726 µs on CPU 12. Its layout matched and
the planner source was identical.

### Joined emoji cache misses and full annotation erases

On a cache miss, Hosted can prove a two-pictograph ZWJ boundary directly
under the pinned Unicode tables. The bounded form covers an optional
modifier or emoji selector before the joiner and an optional emoji selector
after the second pictograph. The same helper runs general grapheme segmentation
when the fast proof cannot establish the boundary. Painting and row byte
admission use the resulting grapheme as before.

An erase that covers every annotation drops the live row reference. An
outstanding frame or print checkpoint keeps the previous row's contents.
An erase that leaves annotations in the grid still uses copy-on-write.

Nine 8 MiB pairs on the i7-13650HX matched all twenty-two ingestion states
against the preceding build. High-cardinality emoji redraw gained 23.6% on
CPU 4 and 27.0% on CPU 16. The singleton-annotation redraw gained 15.6% and
8.1%. A longer run measured 26.3% for the high-cardinality stream on both
cores. The seven-pair libghostty-vt 1.0.2 run matched all twenty-two states.
The high-cardinality stream reached about 54% of Ghostty's throughput
by median rate on the same core.

On CPU 4, dense CJK redraw and dense styled history fell 6.9% and 3.9%
in the nine-pair run. A separate three-pair hardware-counter run found
2.7% more cycles and approximately twice the branch misses for dense CJK
redraw, with retired instructions within 0.1%.

Fifteen retained and resize corpora, 3,072 legacy records, and the 260-cycle
held-frame trace matched. Six live Aether PTY scenarios passed. A separate
native differential checked the new ZWJ admission route at 1,298 split
positions under six configurations.

In nine CPU 12 E05 pairs, cold projection CPU time changed by +0.8%, +0.3%,
and −0.9% at 10,000, 100,000, and one million lines, respectively. The 5,400
operation receipts matched across all pairs. A seven-pair CPU 13 run placed
the dense 31-column cold projection within 0.1% of the preceding build by
paired ratio. A sparse 80-column fixture took 5.8% longer, and a 2-column
fit fixture took 5.1% longer. The nine-width layout digest matched.

A fixed-window continuation lookup tested in isolation reduced dense
31-column projection time by 33.7%. Default E05 cold projections took 4.3%
to 7.6% longer, so the production planner stayed at the preceding revision.

### Core Han decoding, emoji annotation replacement, and short RGB SGR

At a grapheme boundary, the Hosted decoder can validate and decode a run
of at least four core Han scalars in one pass. Admission uses the pinned
Unicode layout rules and the available columns. The decoder leaves the
rest of the input for the ordinary parser, including incomplete triples,
malformed input and following combining scalars.

A complete emoji memo miss now allocates the text used by the annotation,
memo, and REP directly. When painting displaces part of an annotation row,
the replacement can reuse the first displaced slot. Shared rows take the
same copy-on-write step and preserve the charged allocation capacity.

The short SGR path directly sets explicit RGB foreground, background, and
underline colors when the only parameters are a color plane, mode 2, and
three valid components. The short parser checks field grammar first.

The isolated Han and emoji-cache build matched the dense CJK redraw state
in four paired hardware-counter runs on CPU 4. It retired 21.8% fewer
instructions and 34.6% fewer branches and used 29.6% fewer cycles.

Eleven 16 MiB pairs on CPU 4 and nine 12 MiB pairs on CPU 16 matched all
twenty-two ingestion states against the preceding build. The table gives
median paired throughput changes.

| Stream | CPU 4 | CPU 16 |
| --- | ---: | ---: |
| Dense CJK redraw | +48.1% | +37.0% |
| Retained CJK | +15.7% | +15.6% |
| Retained dense styles | +11.0% | +8.9% |
| High-cardinality emoji redraw | +15.6% | +16.5% |
| Mixed emoji redraw | +7.9% | +12.3% |

On CPU 4, singleton-annotation and changing emoji redraw fell 5.2% and
2.0% in the same run. The single-annotation slowdown also measured 5.2%
in a separate seven-pair process-CPU check. Their CPU 16 results were within
0.8%.

On CPU 6, nine pairs of the final build and libghostty-vt 1.0.2 matched
all twenty-two ingestion states. Dense CJK history measured 136.28 versus
94.25 MiB/s. High-cardinality emoji redraw measured 39.21 versus
60.46 MiB/s, about 65% of Ghostty's median throughput.

Sixteen wire cases passed against xterm398, including three new cases for
Han REP, Han wrapping, and explicit RGB foreground and background. Fifteen
history and resize corpora, 3,072 legacy archives, and the held-frame edit
trace matched the previous build. Six live Aether PTY scenarios passed.

The final build matched all 5,400 E05 operation receipts and the
nine-width layout digest. In nine CPU 13 pairs, mixed-history setup CPU
time increased 4.8%, 6.1%, and 6.3% at 10,000, 100,000, and one million
input lines. Cold projection increased 2.6%, 1.3%, and 1.3% at those sizes.
In separate seven-pair CPU 12 tests, sparse 80-column and short 2-column
projection took 7.8% and 7.0% less time. The 31-column dense fixture was
within 0.1%, and the long wrapped 31-column fixture took up to 12.1% longer.

### Immutable emoji annotation reuse

An overwrite can keep its row annotations when the cached text, occupied
column, and expected post-write capacity match. Cell rendition still updates
through the regular paint path. Other overwrites use copy-on-write or create
the replacement row with the initial four-entry capacity. A partial overwrite
walks the affected entries once to find the end and account for their text.
When no entries are displaced, the insertion reuses the position from that
lookup and happens after the prior provisional reference is released. This
preserves the allocation and archive charge of the original write order.

When UTF-8 validation stops at an invalid or split scalar, the Hosted parser
uses the prefix the validator already checked. The remaining bytes stay with
the same parser recovery path.

Four CPU 8 hardware-counter pairs on the isolated reuse build matched the
single-annotation redraw state. Retired instructions fell 18.8% and cycles
fell 22.4%.

Eleven 16 MiB pairs on CPU 4 and nine 12 MiB pairs on CPU 16 matched all
twenty-two ingestion states against the preceding release. The rates below
are median paired throughput changes.

| Stream | CPU 4 | CPU 16 |
| --- | ---: | ---: |
| Single-annotation emoji redraw | +39.6% | +24.1% |
| Mixed emoji redraw | +15.1% | +15.1% |
| Changing emoji redraw | +3.5% | +1.5% |
| High-cardinality emoji redraw | +3.4% | +3.4% |

Nine CPU 6 pairs against libghostty-vt 1.0.2 matched all twenty-two ingestion
states. Single-annotation redraw measured 125.72 versus 92.73 MiB/s, mixed
emoji redraw measured 47.69 versus 58.55 MiB/s, and high-cardinality redraw
measured 39.61 versus 60.66 MiB/s.

In seven paired 12 MiB runs on CPU 12, reusing the insertion position with
the Hosted Standalone and Embedded options raised mixed emoji history
throughput by 2.2% and 2.8% in the native build and by 2.2% and 2.9% in the
default build. Changing emoji redraw improved by 0.9% to 3.6% across those
four combinations. Screen, cursor, color and retained-charge digests matched.
Three separate corpora also matched through retained frames, reflow, and
image lease checks.

The combined build with the Hosted rectangle changes improved changing
emoji redraw by 2.2% to 4.4% across the same four profile and build
combinations. The default Standalone build lost 2.8% on mixed emoji history.
Five 48 MiB hardware-counter pairs measured 2.3% more cycles on that history
stream and 2.2% fewer cycles on changing emoji redraw. The screen and
retained-charge checks matched in both streams.

Nine CPU 13 E05 pairs matched all 5,400 receipts. At 10,000, 100,000, and
one million input lines, cold projection took 3.2%, 5.2%, and 3.2% less CPU
time, respectively. Setup changed by −0.2%, +1.3%, and −1.6%. The exact
nine-width layout digest matched. In a separate seven-pair CPU 12 run,
the dense 31-column projection took 7.6% less time and the single-column
fit fixture took 8.1% longer.

Five direct CPU 12 pairs against the release before the Han, fused emoji,
and RGB changes measured 3.4%, 2.6%, and 4.1% longer setup at the same
three sizes. All 3,000 receipts matched. Fifteen retention and resize
corpora, 3,072 legacy archives, the 260-cycle held-frame test, sixteen
xterm398 wire cases, and six live Aether PTY scenarios passed.

### Styled scrollback, single-column projection, and varied emoji

Hosted archive compression uses the failed plain-text check to identify rows
eligible for the multi-pen ASCII format. It builds the row record from the
encoder's rendition flags and writes any drawn-space bitmap at the original
charge. Hosted short SGR applies a leading bold field and an explicit RGB
foreground, background, or underline color together. The joined-emoji scanner
proves more transport pictographs and following Latin characters with the
same Unicode 17 boundary rules.

The single-column projector counts visible cells before allocating and emits
the ranges between wide continuation cells. Empty logical lines, soft-wrap
anchors, and uncertain reference boundaries are preserved. In seven paired
runs on each of CPUs 12 and 13, single-column short rows took 49.1% to 50.3%
less CPU time, dense wide rows took 58.8% to 59.3% less, and long soft-wrapped
rows took 73.9% to 74.1% less. Sparse 80-column and dense 120-column controls
took 2.1% to 3.7% longer. All 21 geometry cases and the nine-width layout
digest matched.

The default ASCII and erase cell templates are aligned to 16 bytes. Across
three CPU 18 hardware-counter runs per build, aligning an otherwise identical
intermediate build reduced split loads from 132.9 million to 10.0 million.
In seven paired throughput runs, ASCII scrolling recovered from 443.50 to
539.79 MiB/s. The baseline measured 535.85 MiB/s.

Eleven 16 MiB pairs on CPU 4 and nine 12 MiB pairs on CPU 16 matched all
twenty-two ingestion states. The table reports median paired throughput
changes against the preceding release.

| Stream | CPU 4 | CPU 16 |
| --- | ---: | ---: |
| High-cardinality emoji redraw | +6.01% | +4.43% |
| Styled redraw | +3.12% | +2.89% |
| Dense CJK redraw | +3.80% | +2.99% |
| Retained styled scroll | +9.62% | +6.54% |
| Retained multi-pen ASCII spans | +7.04% | +6.55% |
| ASCII scroll | −0.60% | +0.85% |
| Retained dense styles | −2.70% | −3.62% |
| Mixed emoji history | −1.41% | −3.98% |

Nine CPU 6 pairs against libghostty-vt 1.0.2 matched all twenty-two states.
Retained CJK measured 125.76 versus 90.19 MiB/s. High-cardinality emoji
redraw measured 42.25 versus 58.77 MiB/s, and mixed emoji history measured
29.07 versus 54.44 MiB/s.

Nine CPU 17 E05 pairs matched all 5,400 operation receipts. Cold projection
took 3.6% to 4.1% less CPU time at 10,000, 100,000, and one million input
lines. Setup changed by −0.8%, −0.1%, and +0.2%. Full absent search took
0.9%, 4.8%, and 3.1% longer. Fifteen retention and resize corpora, 3,072
legacy archives, 260 held-frame cycles, sixteen xterm398 query cases,
thirty-one alternate-screen reference checkpoints, thirty Ghostty Unicode
width cases, and six live Aether PTY scenarios passed.

Five direct E05 pairs on each of CPUs 12 and 17 compared the final build
with the release before the Han, fused emoji, and RGB changes. Setup took
4.2% to 4.3%, 6.4% to 6.5%, and 6.2% to 6.3% longer at the same three input
sizes. Cold projection took 3.9% to 5.4% less CPU time. All 6,000 receipts
matched across the two runs.

### Emoji stream boundaries and ASCII-prefixed history search

Hosted reuses the proven boundary when a complete emoji cluster is followed
by ASCII. A span starting with `F0 9F` can borrow up to 256 validated UTF-8
bytes, and the ordinary span limit stays at 128 bytes. Append-only cluster
painting attaches preflighted annotations directly after releasing the
previous grapheme checkpoint. Hosted consumes complete, unobserved OSC 8
packets directly and parses explicit RGB channels in the short SGR reader.
The multi-pen ASCII encoder writes its records after the row passes the
span-count check.

Eleven 16 MiB pairs on CPU 4 and nine 12 MiB pairs on CPU 16 matched all
twenty-two native ingestion states against the preceding release. The table
reports median paired changes in throughput.

| Stream | CPU 4 | CPU 16 |
| --- | ---: | ---: |
| Complex grapheme history | +32.90% | +35.33% |
| Mixed emoji history | +14.94% | +13.45% |
| Mixed emoji redraw | +17.17% | +17.72% |
| High-cardinality emoji redraw | +18.98% | +16.52% |
| Retained dense styles | +1.84% | +9.27% |
| Retained ASCII | +1.12% | +0.01% |
| ASCII scroll | −0.08% | −0.01% |
| Styled redraw | −3.51% | +0.87% |
| Unicode redraw | −4.34% | −0.10% |

Nine CPU 6 pairs against libghostty-vt 1.0.2 matched all twenty-two states.
High-cardinality emoji redraw measured 50.77 versus 60.55 MiB/s, mixed emoji
redraw measured 52.41 versus 55.11 MiB/s, and mixed emoji history measured
33.17 versus 53.81 MiB/s. Retained CJK measured 145.70 versus 94.41 MiB/s.

The wide-palette search formatter skips printable ASCII before the first
wide continuation or grapheme annotation. In nine E05 pairs on CPU 17,
absent searches took 22.0%, 18.3%, and 8.5% less CPU time at 10,000,
100,000, and one million input lines. Present searches took 16.5%, 15.1%,
and 10.4% less time. Mixed-history setup took 4.9%, 6.9%, and 4.8% less
time, while cold projection changed by −0.4%, +1.3%, and +4.8%. All 5,400
operation receipts matched. Five paired runs against the release before
the Han, fused emoji, and RGB changes put setup at −1.2%, +1.1%, and +1.0%
at those volumes, with all 3,000 receipts equal.

In direct full-scan controls with no ASCII prefix, dense CJK and emoji-heavy
searches took 1.8% and 10.2% longer on CPU 13. The 32 exact query digests and
the nine-width layout digest matched. The V3 codec matched 8,192 frozen
encoding decisions and payloads. Fifteen retained and resize corpora,
3,072 native legacy archives, and 260 held-frame cycles matched. The
expanded UTF-8 and RGB split checks, sixteen xterm398 wire cases,
thirty-one native reference checkpoints, thirty Ghostty width cases, and
six live Aether PTY cases passed.

### SIMD validation for long Hosted UTF-8 spans

Hosted sends printable spans of 96 bytes or more to the SIMD-compatible
validator. Shorter spans keep the standard Rust validator in their existing
path. The parser uses the validated prefix length to preserve error recovery
and feed boundaries.

The final build includes the xterm mode-admission correction. Seven paired
12 MiB trials on CPU 4 of the i7-13650HX matched all 22 ingestion states
against the preceding engine. Eight focused 8 MiB pairs on CPU 16 used
generic x86-64 builds and matched all nine states. Both sets used Rust 1.97.1.
The changes below are medians of paired throughput ratios.

| Stream | Native CPU 4 | Generic CPU 16 |
| --- | ---: | ---: |
| Mixed Unicode redraw | +3.9% | +1.2% |
| Mixed emoji redraw | +8.5% | +5.3% |
| Mixed emoji history | +7.4% | +6.6% |
| Changing emoji redraw | +6.3% | +3.4% |
| High-cardinality emoji redraw | +6.3% | +4.9% |
| Non-CJK history | +5.7% | +7.1% |

Retained CJK and the fixture that varies the trailing four ideographs were
3.8% and 4.1% slower on CPU 4. Generic styled redraw was 1.0% slower.
The initial inlined SIMD dispatch slowed generic mixed Unicode redraw by
7.6%. Moving long-span validation to a separate call recovered that loss.

Seven 12 MiB pairs on CPU 6 matched all 22 states with libghostty-vt 1.0.2.
Hosted measured 59.59 versus 56.85 MiB/s for mixed emoji redraw, 36.54 versus
55.65 MiB/s for mixed emoji history, and 139.84 versus 93.99 MiB/s for
retained CJK.

### Short emoji cache matches

For cached emoji texts of 4–16 bytes, Hosted compares fixed-width slices
from both ends. Those slices cover the entire cached text. It decodes the
following scalar once and checks its grapheme boundary when it differs from
the cached follower. Consuming a validated Hosted span advances the feed
offset without updating the incremental UTF-8 decoder's expected width.

The isolated change matched every cursor, live cell, and retained cell
checksum in six 9 MiB pairs on CPU 4 and eight 8 MiB pairs on CPU 16 of the
i7-13650HX. The table reports median paired throughput changes.

| Stream | CPU 4 | CPU 16 |
| --- | ---: | ---: |
| High-cardinality emoji redraw | +3.1% | +3.0% |
| Mixed emoji redraw | +4.2% | +2.4% |
| Complex grapheme history | +4.8% | +4.5% |
| Styled redraw | −1.5% | −0.03% |
| Dense CJK redraw | −4.9% | +0.7% |

On CPU 16, mixed emoji history rose 2.7% and ASCII scrolling fell 1.1%.

The final build also includes the DEC extended cursor report fix. Nine
12 MiB pairs on CPU 6 matched all 22 states against the preceding build.
Complex grapheme history gained 6.2%, mixed emoji history gained 3.6%, and
emoji redraw workloads gained 3.8%–5.4%. CJK redraw gained 1.9%. Mixed
Unicode redraw, retained CJK, and styled scrolling fell 3.8%, 3.5%, and 2.9%.

Seven further 12 MiB pairs on CPU 6 matched libghostty-vt 1.0.2 in all 22
state checks. Hosted measured 63.47 versus 58.64 MiB/s for mixed emoji
redraw and 38.47 versus 56.27 MiB/s for mixed emoji history.

### Fixed-width Unicode runs and wide history search

Hosted starts a fixed-width run at a proved single ASCII grapheme boundary.
This lets narrow two-byte scalars and Han ideographs enter the existing run
writes immediately. In isolated tests, non-CJK history ingestion gained
10.8% in seven 10 MiB pairs on CPU 4 and 8.2% in six 8 MiB pairs on CPU 16.
Mixed Unicode redraw gained 1.1% and 0.2%. Both runs matched every tested
cursor, live cell, and retained cell checksum.

The wide-palette decoder uses SIMD to validate UTF-8 payloads of 96 bytes
or longer. Find can omit the single-byte continuation in each dense wide
pair after checking its physical column and the three-byte scalar boundary.
Rows with text annotations or other shapes use the general formatter.

Seven paired CPU 13 trials on 30,000 input lines reduced dense CJK absent
search CPU time from 23.60 to 8.87 ms. Dense emoji absent and complete
present searches took 20.2% and 10.0% less CPU time. On 100,000 ordinary
mixed input lines, absent and present searches took 0.8% and 1.3% less.
Search steps, matches, history extent, and retained bytes agreed.

The general E05 probe matched all 3,000 operation receipts in five CPU 13
pairs. At 100,000 input lines, the median complete absent scan rose from
7.39 to 7.99 ms. At one million input lines, median exact soft-wrap copy
rose from 5.64 to 6.16 µs and cold projection rose from 341 to 355 µs.
The retained and process peak history charges agreed in all trials.

The final build includes both changes and Hosted mode 1046. Seven paired
CPU 13 trials measured dense CJK absent search at 23.43 versus 8.87 ms.
Dense emoji absent and complete present searches took 14.9% and 7.1% less
CPU time. Both ordinary mixed search controls were within 0.6%.

Seven 12 MiB pairs on CPU 6 matched all 22 state checks against the previous
engine build. Non-CJK history ingestion gained 11.3% and mixed Unicode
redraw gained 4.0%. Retained multi-pen ASCII and CJK gained 5.5% and 2.2%.
Mixed emoji history gained 1.4% and high-cardinality emoji redraw fell 1.7%.

Seven 12 MiB pairs on CPU 6 matched libghostty-vt 1.0.2 on all 22 state
checks. Non-CJK history measured 66.09 versus 109.95 MiB/s and mixed emoji
history measured 38.89 versus 56.37 MiB/s. Mixed Unicode redraw measured
84.37 versus 83.06 MiB/s.

### SIMD reverse literal matching

Find checks the first and last query bytes at 16 candidate starts at a
time on x86-64 with SSE2. A byte-for-byte check verifies each match.
Eight unsuccessful candidates trigger the standard reverse string matcher
on the remaining prefix. The search budget still charges the input window,
including the prefix needed for matches across a soft wrap.

Seven paired CPU 13 trials against the preceding engine found every
occurrence of the joined emoji in the dense corpus in 6.31 ms of CPU time
versus 9.56 ms. Complete present search in 100,000 mixed input lines took
12.7% less CPU time. Dense CJK and dense emoji absent scans took 2.3% and
5.0% less, and the mixed absent control differed by 0.1%. All five probes
matched their search steps, hit counts, retained bytes, and history extents.

Seven paired E05 trials on CPU 4 matched all 4,200 operation receipts.
Complete absent scans took 3.5%, 3.0%, and 4.6% less CPU time at 10,000,
100,000, and one million input lines. Exact soft-wrap copy changed by
−2.1%, −0.5%, and +4.2%, respectively. The one-million copy medians
were 2.96 and 3.03 µs.

The combined build with Hosted DECERA and the UTF-8 observer guard reduced
dense joined emoji complete present search from 9.33 to 6.20 ms on CPU 13.
The ordinary mixed absent and complete present scans took 9.3% less CPU time.
Dense CJK and dense emoji absent scans took 3.5% and 9.6% less CPU time.

The combined CPU 4 E05 run matched all 4,200 receipts in seven pairs.
Complete absent scans took 4.5%, 2.1%, and 0.5% less CPU time at the three
input sizes. Copy medians remained close to 3 µs. At 100,000 input lines,
anchor mapping went from 143.4 to 150.4 µs and the median paired CPU time
increased by 7.1%.

### Wide archive text for Find

The wide-row search decoder keeps only the palette flags used for copying
text. It shares validation of colors, selectors, and UTF-8 with the cell
decoder. Dense rows with three-byte wide glyphs omit their continuation
cells four at a time after checking the byte pattern and saved column
geometry. Other rows continue through the general text formatter, including
rows with annotations and synthetic margins.

Seven alternating runs on CPU 12 compared the preceding and updated engine
using identical 120×40 fixtures. The dense fixtures fed 30,000 logical lines
of 78 Han characters or repeated joined and modified emoji with combining
marks. The mixed control used 100,000 input lines of the E05 corpus. All
five workloads matched their search step counts, hits, history extent,
and retained-byte charge. The table reports median thread CPU time for a
complete scan.

| Search workload | Before | After |
| --- | ---: | ---: |
| Dense CJK, absent | 9.70 ms | 7.81 ms |
| Dense emoji, absent | 5.47 ms | 4.87 ms |
| Dense emoji, all hits | 7.67 ms | 7.05 ms |
| Mixed, absent | 8.09 ms | 7.65 ms |
| Mixed, all hits | 9.46 ms | 9.20 ms |

The interleaved E05 run matched all 3,000 operation receipts. Complete
absent-search CPU time rose by 9.4% and 6.6% at 10,000 and 100,000 input
lines and fell by 8.8% at one million. Fixture setup took 7% to 10% longer
in that run. A separate five-pair ingestion run at 8 MiB per workload
matched all 22 final states, with paired throughput changes from −2.4%
to +2.7%.

The next wide-row formatter walks the archived continuation columns and
grapheme annotations in order. It seeks UTF-8 scalar boundaries at those
columns and copies the intervening spans together. Copying still handles
continuations that hold non-ASCII scalars, annotations on continuation
columns, and trailing written spaces. The dense three-byte path remains
available.

Seven alternating pairs on CPU 12 matched the focused workloads' search
steps, hits, retained rows and byte charges. For the formatter change
alone, median paired CPU time fell 14.7% for dense emoji with an absent
query and 9.8% for dense emoji with all matches. Dense CJK was within
0.1%. The standalone mixed fixture changed by −2.8% for an absent query
and +0.4% for all matches.

The interleaved E05 run matched all 4,200 receipts. Single search slices
took 4.3%, 3.3%, and 3.0% less CPU time at 10,000, 100,000, and 1,000,000
input lines. Complete absent queries changed by −2.1%, +0.7%, and −4.6%.
Fixture setup was 2.1% to 3.5% slower in that run.

With the V3 archive change also applied, seven alternating pairs again
matched all 4,200 E05 receipts. Single search slices used 3.0%, 2.3%, and
3.2% less CPU time. Complete absent queries changed by +1.1%, −1.7%,
and −2.9% at the same input sizes. Dense emoji scans used 10.5% less
CPU time for an absent query and 10.4% less for all matches. The first
combined CJK run was 7.3% slower. Twelve additional alternating runs
on each of CPUs 12 and 14 both measured a 0.1% increase.

An isolated follow-up compared eight continuation columns at a time and
tried reserving the whole UTF-8 destination before packing dense wide
pairs. In seven alternating native trials on CPU 12, the pre-reserved
writer used 2.9% less CPU time on the 30,000-line dense CJK absent search.
Grouping continuation columns used 1.9% less. Combining both reduced that
scan by 2.1% and increased mixed absent search by 4.7%. Search steps,
matches, retained rows, and byte charges matched in all five workloads.
In the generic build, grouping continuation columns used 2.0% less CPU
time on dense CJK and 4.9% more on the mixed complete present scan.

### Hosted UTF-8 command observation

Hosted captures whether command-block tracking is active before dispatching
each validated UTF-8 span. It constructs text events only when an observer
is active and supplies the same byte offsets for ordinary and batched text.

Adding Hosted DECERA initially reduced singleton-annotation redraw by about
14% on the Intel P cores in the native build. On CPU 10, retired instructions
changed by −0.12% and decoded-stream-buffer to legacy-decoder penalty cycles
rose from 86.8 million to 239.1 million for the same replay.

The observer guard recovered throughput in eight 12 MiB pairs on CPU 10 and
seven 8 MiB pairs on CPU 16. Relative to the preceding engine, singleton
redraw gained 1.1% and 3.3%, and mixed Unicode redraw gained 4.2% and 5.8%.
Non-CJK history gained 3.7% and 8.0%. The retained-scroll control changed by
−4.5% and +3.1%. Every compared cursor and cell checksum matched.

Seven 12 MiB pairs on CPU 6 matched all 22 state checks against the preceding
engine. Median paired throughput rose 1.0% in singleton redraw, 2.8% in
mixed Unicode redraw, and 4.0% in non-CJK history. Mixed emoji history gained
0.5% and the retained-scroll control declined 0.6%. The default release build
on CPU 2 gained 5.1% in mixed Unicode redraw and 4.5% in non-CJK history.
Singleton redraw declined 0.8% in that build.

Seven 12 MiB pairs on CPU 6 matched libghostty-vt 1.0.2 on all 22 state
checks. Non-CJK history measured 68.47 versus 109.66 MiB/s, mixed emoji
history measured 39.08 versus 56.31 MiB/s, and mixed Unicode redraw measured
87.85 versus 83.55 MiB/s.

### Complete Emoji grapheme boundaries

Hosted paints the complete Emoji cluster into the row when a following
scalar proves its boundary in the current UTF-8 span. The row owns the
cluster text directly. The next scalar establishes the new extension and
repeat state. A cluster at a feed edge uses the streaming path so later
feeds can extend or repeat it.

In seven 16 MiB pairs on CPU 4, the isolated change improved mixed Emoji
history by 4.1%, complex cluster history by 6.0%, and singleton annotation
redraw by 11.0%. High-cardinality Emoji redraw gained 4.6% and styled ASCII
redraw declined 1.5%. On CPU 14, the same workloads changed by +3.2%, +3.2%,
+4.0%, +3.8%, and −2.3%, respectively. All ten compared state receipts
agreed on both cores.

### Native peer checkpoint after complete emoji ingestion

Ten paired 16 MiB trials on CPU 6 of the i7-13650HX matched libghostty-vt
1.0.2 on all 22 final cursor and cell checks. The jterm build used Rust
1.97.1 with `target-cpu=native`. Selected median ingestion throughputs are
shown below.

| Stream | jterm MiB/s | libghostty-vt MiB/s |
| --- | ---: | ---: |
| Styled redraw | 578.60 | 509.29 |
| Mixed Unicode redraw | 86.18 | 83.05 |
| Dense CJK redraw | 479.82 | 52.91 |
| Retained dense CJK | 145.92 | 94.10 |
| Retained styled spans | 115.78 | 162.33 |
| Non-CJK history | 69.27 | 109.46 |
| Mixed emoji history | 39.57 | 55.58 |

Median process peak RSS for mixed emoji history was 3,908 KiB for jterm and
4,582 KiB for libghostty-vt. For retained dense CJK it was 3,322 and 4,056 KiB.

### Variable-length text in wide history rows

Hosted reuses the V4 archive palette and row geometry when repeated
interleaved wide rows vary in UTF-8 length. It checks every raw pen and blank
position before re-encoding the text and reevaluates the legacy run-length
admission bound at the new size.

In seven paired 12 MiB trials on CPU 6, changing only the codec raised mixed
emoji history from 40.13 to 45.73 MiB/s with `target-cpu=native` (+14.0% median
paired) and from 40.69 to 46.01 MiB/s with the default x86-64 release build
(+13.0%). Ten workload states matched in both builds. Retained mixed Unicode
changed by +0.5% and +0.6%. In the native build, retained CJK, changed-field
CJK, and retained styled spans declined by 2.6%, 3.1%, and 3.2%. The same
controls gained 3.0%, 3.7%, and 5.7% in the default build.

For the mixed emoji measurement, build the two codec revisions with the same
Rust settings and use `--baseline` with `--complex-unicode --workload
mixed-emoji-history --cpu 6 --trials 7 --mib 12`. A separate state comparison
of the combined engine against signed libghostty-vt 1.0.2 matched all 22
workloads in three 4 MiB pairs.

On the later combined build, `WideTemplate::reuse` accounted for 12.1%
of Embedded non-CJK history samples. Its cell proof accounted for 87.1%
of the samples within that function. An isolated RGB equality change and
a cached same-color interval both matched the canonical archive and charge.
The interval covered 72 cells in the measured row, but native retained
throughput fell 1.7% to 3.4% in the two Hosted profiles. The default build
gained 0.8% to 1.0%, with slower no-history controls in both profiles.

On sparse counter changes, the existing pen-run lower bound already proved
V4 admission in all 7,550 hits that patched glyphs in each of three corpora.
Caching another lower bound saved no scan in those replays. Fixed byte
offset checkpoints reduced retired instructions for the changed-field CJK
fixture but native CJK retained throughput declined in the paired controls.
Both alternatives remain isolated.

### Mixed single-column writes

Hosted can write selected fixed-width Unicode scalars and neighboring ASCII
as one admitted row span. The batching path preserves printed spaces, wide
cell repair, and the final grapheme and REP state. Command observers continue
to receive separate ASCII and scalar events.

In nine paired 16 MiB trials on CPU 6, the isolated writer change raised
non-CJK ingestion with scrollback disabled from 91.49 to 111.68 MiB/s
with `target-cpu=native` (+21.7% median paired) and from 90.65 to 108.48
MiB/s with the default x86-64 release build (+19.2%). With 473 retained rows,
the paired gains were 17.3% and 13.8%. The mixed emoji controls changed by
less than 0.7% in both builds and retention modes. Twelve additional control
states matched on both builds. The default release's ASCII redraw and
cluster history changed by −2.9% and −1.7%, respectively.

For reproduction, pass `--baseline BASELINE_BINARY --complex-unicode
--workload non-cjk-history --cpu 6 --trials 9 --mib 16`. Include
`--without-history` for the live-grid-only control.

The combined engine matched signed libghostty-vt 1.0.2 across 22 workloads.
In nine additional live-grid-only pairs on the same CPU, non-CJK ingestion
measured 109.69 MiB/s for jterm and 131.19 MiB/s for libghostty-vt. All three
live-grid-only workload states matched.

In a 256 MiB replay of the same non-CJK stream, sampled user cycles fell from
7.29 billion to 6.05 billion. The ASCII row writer accounted for 18.0% of
the baseline and 10.5% of the candidate's sampled cycles.

The following change scans the already validated UTF-8 bytes when extending
a narrow run. It decodes only admissible two-byte leads and printable ASCII
and still checks each non-ASCII scalar against the pinned narrow set. The
ASCII write path and narrow-run scanner use the same ASCII keycap predicate.
The scalar differential extends across a non-admitted two-byte scalar and
combining marks at the Cyrillic and Arabic boundaries.

On CPU 12, twelve alternating 16 MiB pairs with `target-cpu=native`
improved non-CJK ingestion by 4.9% with history disabled and 4.2% with
473 rows retained. The default build improved 5.0% and 3.0% in nine
16 MiB pairs. All compared screen, cursor and retained-row states matched.
In the default build, mixed emoji history gained 0.5% and the styled-span
history control declined 2.3%. In a 256 MiB live-grid replay, the narrow
scanner's share of sampled user cycles changed from 15.8% to 12.8%.

Hosted uses the combining-mark run path for one admitted mark after an ASCII
letter. It consumes only the mark bytes before continuing with the next
grapheme. The scalar differential covers a following letter, a split UTF-8
scalar, byte and row limits, and REP.

On CPU 12, twelve alternating 16 MiB pairs with `target-cpu=native` raised
non-CJK throughput by 4.5% with history disabled and 3.1% with 473 retained
rows. The default x86-64 release build gained 1.8% and 3.3% in nine 16 MiB
pairs. Cluster history gained 2.6% and 2.8%. Across both builds, all eight
workloads matched the baseline screen, cursor, and retained-row state. The
native cluster-entropy control changed by −0.3% and the default Unicode
redraw control changed by −0.4%.

The combined engine gained 4.2% with history disabled and 5.8% with 473
retained rows in nine additional native 16 MiB pairs against the preceding
engine. It matched all 22 libghostty-vt 1.0.2 workload states in five 8 MiB
pairs. Non-CJK and multi-pen retained throughput reached 84.6% and 79.7% of
the reference on the same CPU.

Hosted graphic writes skip an update to the default underline color when
the active grid has no underline color storage. Existing colored overlays
still clear on repaint. Non-CJK throughput gained 1.5% to 4.1% with history
and 2.9% to 5.6% without history in seven 12 MiB pairs on CPU 12, across
Standalone and Embedded with native and default builds. The default
colored-underline controls declined 1.7% to 2.0%. In five 48 MiB pairs on
CPU 6, non-CJK retention used 1.6% to 2.3% fewer cycles and the colored
controls retired about 0.1% more instructions. Screen and history checks
matched. Native Aether also verified a two-cell default-color repaint with
explicit underline color retained on both sides.

### V3 styled ASCII archive staging

For bounded styled ASCII rows, Hosted stages text while validating V3 spans.
It derives drawn-space words from the contiguous text and each span's raw
space flags. The existing encoded bytes and retained charges match across
plain, printed, untracked, and tab-padding space modes.

In nine alternating 12 MiB pairs on CPU 6, the isolated codec change raised
native multi-pen history from 116.13 to 124.63 MiB/s (+7.3% median paired).
Ordinary and sustained styled retention gained 12.5% and 13.3%. Native
dense-style history and styled redraw declined by 3.5% and 2.6%. With the
default x86-64 release build, ordinary and sustained styled retention gained
6.0% and 5.8% in the focused 12 MiB controls. An additional nine 16 MiB pairs
raised default multi-pen history from 118.47 to 124.21 MiB/s (+4.8%). The
256 MiB native replay reduced sampled user cycles from 5.72 billion to 5.43
billion with matching state and zero lost samples.

The native dense-style difference also appeared with history disabled.
In twelve 32 MiB pairs, its throughput changed by −4.9% with history
disabled and −2.9% with 473 retained rows. Relinking the same engine rlibs
with LLD's `--shuffle-sections=.text.*=815` changed those results to +4.7%
and +4.1%, with matching final states. The front-end fetch penalty changed
with the link order while retired instructions remained within 1.8% of the
baseline in both layouts. The normal release measurements above use the
default link order.

Hosted now counts the legacy run bound from the staged text, eight adjacent
byte pairs at a time, after validating the spans. The count can stop once it
proves V3 is smaller. Equal glyphs split by a pen change still count as
separate legacy runs. The fallback and encoded bytes match the scalar check.

On CPU 6, nine alternating 16 MiB pairs raised retained multi-pen throughput
by 6.4% with `target-cpu=native` and 3.8% with the default x86-64 build.
Ordinary styled retention gained 4.1% and 3.1%. Sustained styled retention
gained 2.5% and 3.3%. With history disabled, multi-pen throughput changed by
+0.3% and +2.8%, and the default build gained 3.7% on the ordinary styled
stream. Native dense-style throughput declined by 2.6% with retention and
2.5% without it. The dense live replay retired the same number of
instructions within 0.01%. The default build's dense retention gained 3.0%
and its plain ASCII retention declined by 1.3%.

The 256 MiB native multi-pen replay at 473 retained rows used 5.19 billion
user cycles, down from 5.49 billion, and retired 23.55 billion instructions,
down from 24.30 billion. The default build used 5.18 billion cycles and
23.88 billion instructions, down from 5.42 billion and 24.55 billion. Both
builds matched signed libghostty-vt 1.0.2 across all 22 workload states.
The combined engine also matched all 22 final states in five 8 MiB pairs
on CPU 12. In nine 16 MiB pairs against the preceding engine on that core,
its multi-pen and ordinary styled retention gained 4.8% and 5.9%.

Use `--baseline BASELINE_BINARY --extended-history --workload
retained-styled-spans --cpu 6 --trials 9 --mib 12`. Use `--mib 16` for the
staged run-count comparison. The fixture payload SHA-256 is
`3b5bc9b4bb14414d778ed9cd726b4c639c79d24d90cd0809477d32533ecee530`.
Add `--sustained-history --workload sustained-history-styled` for the
1,024-row eviction control. The combined engine matched the signed
libghostty-vt 1.0.2 final states on all 22 workloads.

An isolated V3 prototype recorded up to eight style spans while appending
ASCII to a row. Its writer retired the record on general cell mutations.
It used the existing archive admission bound and was measured under the
Hosted Standalone and Embedded configurations, including underline colors.
In seven paired 12 MiB trials on CPU 12, retained multi-pen throughput gained
9.3% and 9.6% with `target-cpu=native`, and 10.7% and 10.1% in the default
build. All paired screen, cursor, color, and retained-charge checks matched.
Dense styled retention declined 2.9% to 5.6% across the four build and profile
combinations.

In two paired 128 MiB native Embedded trials, the dense control retired 6.4%
more instructions. The same profile retired 1.4% more instructions when
replaying the multi-pen fixture with history disabled. A separate validity-mask
prototype reduced ring access on invalid rows. The default build still lost
3.4% and 3.6% on dense retention and about 2.5% on plain ASCII retention.

A second prototype enabled recording after two consecutive V3 captures and
stopped after eight misses beyond the first viewport. It matched 227,976
archive rows byte for byte and 72 state and charge receipts, including
bytewise input. CPU 6 continuous styled retention gained about 14% in the
native build and 26% in the default build. The native dense control retired
1.31% more instructions and the history-disabled control retired 1.36% more.
Both controls recorded zero table allocations. With 97-byte input, default
plain ASCII retention declined about 5% in both profiles.

The V3 scan now checks printable ASCII, color and link before checking
space rendition, and advances the staging slice with the input cells.
An audit of 12,000 shapes matched the direct encoders and complete archive
records byte for byte, including flags, occupancy and retained charge.
In seven 12 MiB pairs on CPU 12, multi-pen retention gained 3.1% to 3.8%
across native and default builds with Hosted Standalone and Embedded
options. Sustained styled retention gained 2.9% to 4.8%. Dense, plain and
non-CJK controls ranged from −1.2% to +2.2%.

The general V3 encoder now stages active prefixes of up to 128 cells
in the same span pass that validates rendition. It counts legacy runs from
the certified bytes and reuses those bytes for emission. Longer prefixes
keep the scalar path. The caller that uses drawn-space occupancy still
collects that mask. All 25,284 paired codec checks matched admission and
encoded bytes, and all 22 final states matched signed libghostty-vt 1.0.2.

In ten counterbalanced 24 MiB pairs on CPU 6 with the Hosted Standalone
and Embedded options, retained multi-pen throughput gained 4.9% in the
default builds and 3.1% to 3.2% with `target-cpu=native`. In the native
Embedded 32 MiB replay, the same retained stream retired 3.7% fewer
instructions. The history-disabled native multi-pen controls declined
2.1% and 1.3%. The Embedded history-disabled run used 1.1% more cycles
with unchanged retired instructions. In an independent four-pair
64 MiB replay, the untracked native adapter's retained ASCII control
used 3.38% more cycles with unchanged retired instructions.

A separate Hosted parser prototype batched complete styled rows after an
ASCII prefix, with command observers disabled. At 4 KiB input, multi-pen
throughput gained 22.7% to 24.1% across the four Standalone and Embedded
build combinations. In the default build, dense styled retention declined
about 4.8% and colored-underline retention declined 3.8% to 4.5%. The
prefix-triggered batch remains an experiment. Independent differential
coverage of the initial version matched 49,776 state and reply checks
and 2,140 raw archive rows.

Moving the probe to the completed CRLF raised multi-pen throughput by
23.4% to 25.6% at 4 KiB, and by 8.4% to 11.5% at 512 bytes. The default
build still lost about 4% on dense styled retention. Moving the probe
after the ordinary tail write and bounding the remaining slice at 128
bytes gave 18.9% to 20.7% higher multi-pen throughput on the newer source
freeze. Dense retained controls used 7.4% to 9.4% more CPU cycles, so
both CRLF variants remain in isolated experiments.

## Repeated component experiments and source identity

`experiments.json` defines E01 through E08, their scopes, workloads, proposed
targets, preconditions and missing probe dependencies. Catalog entries begin with
`not_run`. Individual execution reports carry their own status.

`engine-experiments.py` builds the standalone engine example from each declared
checkout, locates the executable from Cargo's artifact messages, and verifies
the source tree and binary before each process trial. It retains commit, dirty
state, source tree digest, manifest/lock hashes, example and runner hashes,
toolchain, selected build environment, build logs, raw CSV, stderr and each
trial's failure. Working-tree builds are identified by their actual source hash.
The output directory must be outside the measured source trees.

```sh
python3 scripts/terminal-performance/engine-experiments.py \
  --source baseline=/path/to/baseline-checkout \
  --source candidate=/path/to/candidate-checkout \
  --experiment E01 --trials 10 --output /tmp/parser-comparison

python3 scripts/terminal-performance/engine-experiments.py \
  --source candidate=/path/to/candidate-checkout \
  --experiment E01 --instrumented --trials 10 --output /tmp/parser-allocations

python3 scripts/terminal-performance/engine-experiments.py \
  --source baseline=/path/to/baseline-checkout \
  --source candidate=/path/to/candidate-checkout \
  --experiment E06 --trials 10 --output /tmp/frame-comparison
```

For a comparison, use the identical example source on both engine revisions.
The runner suppresses comparison ratios when example, toolchain or selected build
environment identities differ. It alternates source order per trial and summarizes
each process trial before summarizing trial statistics. Ratios compare the median
of trial statistics. Timing values use nanoseconds. A zero measured denominator
produces a null ratio. Failed trials remain in the report and make the execution
fail. Incomplete sample/workload coverage also fails. `--smoke` uses reduced
inputs and samples and records `acceptance_run=false`. At least ten full process
trials are required for `acceptance_run=true`, which identifies the requested
component protocol and does not establish a native performance target.

`--instrumented` builds `parser_allocation_baseline` as a separate executable.
Its single-threaded system allocator wrapper counts successful allocation and
reallocation calls, total requested bytes, maximum simultaneously live requested
bytes and remaining bytes after replay. Each parser step samples retained scanner
carry. Input corpus construction and printing are outside this accounting.
Allocated bytes include complete reallocation requests. These are requested byte
counts and exclude allocator metadata, capacity rounding and process RSS.
Instrumented timing includes counter and carry sampling overhead. Compare it only
against the same instrumented probe. The ordinary parser baseline retains its
uninstrumented allocator and timing path.

The runner obtains CPU and maximum RSS from `wait4` for the exact benchmark child
on Linux. The examples launch no subprocesses. Builds and other trials are outside
that resource scope. Source hashing, child polling and raw output collection are
outside the Rust component intervals and can still affect shared-host scheduling.
Keep host load and trial distributions with the result. Significant regressions
require interpretation per workload. The proposed targets remain outside an
automatic percentage-based CI gate.

## Flood fixture

Use a separate pane for the public E04 fixture. Measure its sustainable rate first,
then choose 25%, 50%, 90% and saturation runs while the controlled input witness is
active in another pane.

```sh
python3 scripts/terminal-performance/flood-fixture.py \
  --workload unicode --bytes-per-second 1000000 --seconds 60 \
  --report /tmp/unicode-flood.json
```

Workloads are `ascii`, `sgr` and `unicode`. A rate of zero uses available output
capacity. Writes preserve every admitted byte and finish an already started
payload after the requested duration. A blocked destination can extend that
completion. Ctrl-C interrupts the fixture and records any partially written
payload. The receipt records accepted bytes, write calls and readiness wait.
Downstream parser effects, pane fairness and input presentation need their own
observations and receipts.

## Clock and presentation scope

The DSR report records its process-local monotonic clock implementation. The X11
probe records `measurement_scope=x11_root_readback` and unavailable platform
presentation feedback as null. Pass `--display-kind xvfb` or `desktop` to identify
the display. An optional positive `--refresh-interval-ns` adds readback intervals
in refresh cycles. These values preserve their X11 readback scope.

When `--stage-timing` joins the observer and witness timestamps, both processes
must report matching Linux boot and monotonic clock identities. This check runs
before sample joining. Separate hosts require a calibrated clock conversion and
cannot use this join directly.

Run all performance harness regression checks with

```sh
python3 -m unittest discover -s scripts/terminal-performance -p 'test_*.py' -v
```

## Actor input queue diagnostics

Set `JTERM_RUNTIME_TIMING=1` before starting a process to enable a fixed-size
numeric diagnostic ledger for each shared `SessionActor` FIFO. This switch is
independent of the GTK rendering timing switch `JTERM_GTK_TIMING=1`. The default
keeps the ledger absent and skips its timing samples.

`SessionActor::input_timing()` returns a live snapshot. The actor's final queue
release emits one JSON record through the `jterm_runtime::timing` log target at
info level, using the application's existing log sink. The schema is
`jterm-runtime-input-timing/1`. The diagnostic ID belongs to the process and
provides log correlation. No terminal content is stored.

Admission calls and bytes are ordered as user, parser reply and paste. Rejection
counts are ordered as full, too large and closed. Empty writes and advisory
capacity checks are excluded. Coalesced input keeps the earliest record timestamp.
Queue wait ends when the writer removes that record. Record residence ends when
the writer finishes or abandons it. A live snapshot also includes the oldest
pending record's age, with null for an empty queue. The final detached aggregate
reports null for that live observation.

The ledger records maximum accounted queue bytes and records, discarded pending
bytes, FIFO syscall accepted bytes, partial writes, would-block outcomes and
invalid-count or transport-error outcomes. Recovery-marker writes, immediate
one-byte controls, and the owner-driven native `pty_session::Session` input queue
have separate paths and are outside this FIFO ledger. Aether consumes that native
Session API, so actor FIFO metrics alone do not describe Aether input admission.

The transport lock wait histogram spans acquisition of the FIFO writer's PTY
mutex. Its critical-section histogram spans successful mutex acquisition through
the transport write call and excludes diagnostic recording and unlock overhead.
Histograms use 32 fixed buckets with upper bounds of `2^i` microseconds, with the
last bucket also collecting overflow. Counters saturate at `u64::MAX`. Live atomic
snapshots are approximate across fields. These observations identify queue and
kernel-write work. Child processing, PTY echo and display presentation retain
their separate witness scopes.

## History and Unicode operation experiments

E05 and E07 use Linux `CLOCK_THREAD_CPUTIME_ID` alongside Rust `Instant`. Each
operation records thread CPU nanoseconds and elapsed wall nanoseconds. The CPU
clock calls add small measurement overhead. Wall time also includes scheduling.
These examples have separate scopes from the ordinary parser timing baseline.

```sh
python3 scripts/terminal-performance/engine-experiments.py \
  --source candidate=/path/to/frozen-checkout \
  --experiment E05 --trials 10 --timeout 600 --output /tmp/history-operations

python3 scripts/terminal-performance/engine-experiments.py \
  --source candidate=/path/to/frozen-checkout \
  --experiment E07 --trials 10 --output /tmp/unicode-operations
```

E05 generates 10,000, 100,000 and 1,000,000 logical input lines in each process
trial. The fixed mixed public corpus includes line identities, written trailing
spaces, Chinese, combining marks, variation selectors, ZWJ emoji, flags, styles,
hyperlinks and long soft wraps. It keeps the production 8 MiB per-terminal
compressed-history budget and records actual retained physical rows, absolute
extent, charged bytes and process history current/peak. Configured row capacity
can exceed retained capacity. Input generation and setup have their own CPU and
wall fields, repeated as dataset metadata in operation rows.

To reproduce the mixed-style archive measurements, run the history example with
`--mixed-style` on each revision. This selects 10,000 input lines and adds RGB
style boundaries within otherwise identical ASCII rows. Use the same example
source on both builds and alternate fresh processes on the same pinned CPU.

```sh
cargo build --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
  --example history_operation_baseline
taskset -c 8 crates/jterm_engine/target/release/examples/history_operation_baseline \
  --mixed-style > /tmp/mixed-style-history.csv
```

Each dataset performs 100 operations in a fixed ten-operation cycle. Each cycle
captures a cold projection, a primed cached viewport, an alternating 120/80-column
resize with anchor mapping, a present search, a complete absent search, cursor
drop and replacement, two exact soft-wrap copies, one bounded search step and
one anchor mapping. Eight operation groups contain ten samples each, and the
copy group contains twenty samples. The raw `sequence` column preserves
interleaving. Copy bytes are checked against the independently generated newest
long-line string, including its original combining characters and written
trailing spaces. Search hits validate exact matched bytes. Full absent searches
continue to their end. Each search step also records CPU duration, retaining the
maximum step as `max_search_slice_cpu_ns`. Compare that observation with the
proposed 4 ms cancellable-work target.

Cold projection releases retained viewport storage before capture. Hot projection
primes and retains the same index/window before timing. Resize uses the existing
primary reflow policy and checks that the saved physical anchor remains retained.
Cancellation here drops a component cursor before constructing a new one. UI query
generation and asynchronous callback rejection retain their native test scope.
The final fixture release must return process history charges to zero.

### Viewport refresh during steady eviction

Build the same history example on both revisions and alternate fresh processes
on the same CPU. `--viewport-eviction` fills the archive to its row limit,
then advances it by one physical row per sample. Use `--viewport-held` to keep
the previous layout alive, as the GTK scrollbar does. The timer covers layout
refresh. It excludes input, viewport cell decoding, and drawing. Each run
checks stable source-anchor mapping and compares the last layout with a cold
rebuild.

```sh
taskset -c 12 crates/jterm_engine/target/release/examples/history_operation_baseline \
  --viewport-eviction --viewport-held > /tmp/viewport-eviction-held.csv
```

Seven alternating release pairs at each reader setting on CPU 12 matched all
84,000 layout receipts against the working tree frozen before the index change.
At 49,152 retained rows, the per-run median thread CPU time for a refresh
changed as follows. The table reports the median across runs.

| Reader | Hard breaks | Soft wraps |
| --- | ---: | ---: |
| Terminal cache only | 59.60 → 1.43 µs | 809.83 → 1.61 µs |
| Previous layout held | 286.14 → 25.47 µs | 847.02 → 26.23 µs |

The first cold layout with a held reader fixture took 0.71 → 0.77 ms for hard
breaks and 1.10 → 1.23 ms for soft wraps. The cold operation has one sample
per process. That version copied the compact index when the previous layout
was still held.

Large held indexes now share 512-row pages. The first refresh converts the
dense index to pages. Subsequent refreshes retain unchanged pages and update
the affected edges. The cached layout charges the full size of its referenced
pages against the viewport budget.

Seven new release pairs against the index-copying version matched all 84,000
layout receipts. With a held layout at 49,152 rows, steady median thread CPU
time dropped from 25.18 to 3.61 µs for hard breaks and from 25.24 to 3.85 µs
for soft wraps. The separate group of 32 anchor round trips took 6.08 to 5.13 µs
for soft wraps. Cache-only refresh stayed within 0.05 µs at this size. The
first hard-break refresh, including page conversion, took 0.262 to 0.294 ms.

E07 runs seven corpora at 120×40, with approximately 4 KiB of original text per
corpus. Each corpus records 100 samples of cold feed, first frame capture, repeated
frame capture, exact copy and warm feed. Terminal construction and clearing before
warm feed are outside those feed intervals. The original expected scalar bytes
are checked after both feeds. Repeated frames must share cell storage. Workloads
cover ASCII code, Chinese, combining accents, emoji presentation selectors, ZWJ
and skin tone, regional flags and mixed styles. The fixture fits the live grid
and verifies that it produces no archived history.

These E07 measurements cover parser/grid, immutable frame and copy work.
Font fallback, shape/layout caches, scaling, GPU submit, IME geometry and actual
presentation require renderer and native measurements. A warm engine feed does
not establish a font-cache hit. Both operation probes include the supporting
clock source digest in the comparison identity.

## Real-runtime resource rounds and soak

`runtime-resources.py` builds the `session_resource_baseline` example from an
explicit source checkout with the standalone runtime's locked dependencies and
`linux-pty` feature. It preserves the source tree, engine and runtime manifest and
lock hashes, exact Cargo executable, build logs, per-trial raw samples, process
resource summary, binary digest and driver/helper hashes.

```sh
python3 scripts/terminal-performance/runtime-resources.py \
  --source /path/to/frozen-checkout --trials 10 --seconds 60 --lifecycle 100 \
  --output /tmp/session-resource-rounds

python3 scripts/terminal-performance/runtime-resources.py \
  --source /path/to/frozen-checkout --trials 1 --soak-only --soak-seconds 1800 \
  --output /tmp/session-resource-soak
```

Ten full rounds take at least 80 minutes, with setup and cleanup in addition.
The separate soak uses sixteen real PTYs for at least thirty minutes, with one
continuous producer and fifteen idle fixtures. The process and raw CSV remain
live while a report says `running`. Every raw sample flushes to its trial CSV.
`--smoke` uses brief phases and three lifecycle repetitions and records
`acceptance_run=false`.

If a surrounding exec session terminates a long-running driver, inspect the
original probe PID before recovering. A separately session-owned probe can remain
live and continue writing raw samples. Preserve it through completion. A complete
raw protocol with an unavailable process exit status retains that limitation.

`--resume-from /path/to/earlier/report.json` writes a new execution directory and
reuses the exact measured executable. It verifies source commit/tree, binary
digest and protocol, then revalidates each previously successful round against
its raw digest and observed zero exit status. Unverified rounds are excluded.
The final `completed_rounds` counts the linked verified earlier rounds and new
successful rounds. Earlier reports and samples retain their original bytes.
Run long recovery drivers in a detached process with preserved stdout/stderr and
PID/start identity, or use shorter supervised execution chunks. Retain the
driver and helper source bytes with each execution.

Each normal round requests 1, 4, 16 and 64 simultaneous real `pty_session::Session`
instances at 120×40 with a fixed 1,000-row history preference. The existing byte
ceilings remain active, and the row preference can bound retention earlier.
The pinned runtime has 32 cleanup leases. The 64-request case verifies
32 created sessions and 32 explicit capacity refusals. Each case observes idle
and continuous public ASCII/Unicode output with old decoded frames retained.
The same source-identified executable runs as each PTY child. A raw-input control
protocol starts and stops output. The fixture reports its accepted payload byte
count after stopping, and the owner verifies it against the runtime's complete
read-byte count plus known marker bytes.

Published old frames use the process frame-retention ledger. After release, every
session also exercises a local mailbox budget sized from its actual old/latest
frames. An outstanding loan prevents replacement and a second reservation,
then releasing it permits the latest revision. Local pressure and process-wide
frame charges retain separate scopes. Shutdown waits for the actual exit tail,
zero exit status, asynchronous cleanup completion and disappearance of the owned
child PID. Each round then performs 100 additional create-close cycles.

Samples record the probe process's RSS/PSS, its thread count and FD census, plus
a separate sum of exact live fixture PID RSS/PSS. Process identity is checked
before and after each memory read. Missing procfs memory evidence fails the
experiment. The FD census includes its transient `/proc/self/fd` directory
descriptor. `WakeSink` counts reflect published callbacks and include initial
registration. The probe's 5 ms polling loop and uninstrumented internal worker
poll wakeups have separate scopes. These counts cannot establish frontend idle
paint or energy behavior.

The probe initializes the intentional process-wide cleanup worker before its
baseline. Closed snapshots must restore baseline thread/FD counts and zero
history, frame and input charges. Peak charges and RSS/PSS are preserved. Allocator
retention can keep RSS above the initial value while ownership ledgers release.
The live runtime process has no window or renderer. Foreground/background window
policies, minimized behavior, shape and paint counts, glyph cache resources and
display presentation require frontend evidence.

## Native frontend window resources

`gtk-resource-experiment.py` measures one native Anvil, Forge, Ember, Frost or
Aether window through idle, mapped output, hidden output and restored idle
phases. Use a private X11/DBus session with a fresh outer HOME and XDG tree
for display helpers. Supply the executable and source digests, and a successful
build receipt when available.

```sh
python3 scripts/terminal-performance/gtk-resource-experiment.py measure \
  --app anvil --binary /path/to/anvil --binary-sha256 FULL_SHA256 \
  --source-revision FULL_APP_COMMIT --core-revision FULL_CORE_COMMIT \
  --build-receipt /path/to/build.json --cycles 2 --output /tmp/gtk-resource-profile \
  --prepare-only
```

Preparation gives the app child a fresh HOME, an empty working directory, scoped
XDG directories, an explicit product configuration and GTK settings with
animations/cursor blink disabled. The operator's environment and home stay unchanged.
The Anvil and Forge profiles enable bounded GTK timing. Each frontend uses the
same public PTY witness with a hidden terminal cursor. Omit `--prepare-only`
to execute. Each phase defaults to 60 seconds after settling. Monotonic PTY
checkpoints count successful public-payload writes during both output phases.
Use `--final-idle-seconds 300` to extend the last restored-idle phase and
observe memory for five minutes after the public output stops.
The fixture stops output before remapping and verifies a distinct latest-frame
color after restoration. It retains the observed image at each color check
and the last unmatched image on timeout. It requests `WM_DELETE_WINDOW` only
after its controlled command has exited.
A forced close is recorded as failed cleanup.

Raw JSONL retains live descendant PID and birth identities, per-process
RSS/PSS, summed scopes, witness checkpoints, and host thread/FD counts. The
collector records each observed executable basename when available, omitting
executable paths and process arguments.
Each phase reports PSS and RSS summaries, with restored-idle comparisons
across repeated cycles. The collector records reparented helpers separately.
After the GUI exits, it records any owned survivors and then reaps them as
fixture cleanup. Observable census churn fails the execution. XDamage counts
coalesced dirty notifications separately for the
owned window and the private display root. Registration and known application
marker transitions have separate records from the settled phases. Frame counts,
presentation and font cache allocations require other measurements. Missing
extension or timing data stays unavailable. Graceful application teardown
preserves any emitted `JTERM_GTK_TIMING` summaries.

Verify completed native resource recordings separately from collection:

```sh
python3 scripts/terminal-performance/e08-verify-native-resources.py \
  /tmp/anvil-resource-recording /tmp/forge-resource-recording
```

Replay recomputes phase timing, PTY byte progress, process census totals,
restored-idle PSS and compares captured window pixels with the expected marker.
Each restored-idle phase also lists per-process RSS/PSS medians, the number
of samples for that PID and birth, and any observed executable basenames.
When the kernel rollup supplies them, the replay includes private clean and
dirty bytes and proportional anonymous, file and shared-memory bytes.
Earlier recordings still yield the medians with an empty basename list.
It checks the final desktop exit, witness and owned helper receipts. New
successful recordings seal the sampled artifacts in `artifact-manifest.json`.
Replay emits digests for the artifacts it checked and reports whether it found
and matched a recording-time manifest.

For E03, set `JTERM_GTK_PRESENTATION_TRACE=1` on the exact GTK product
process running the controlled PTY witness. On graceful teardown each
runtime owner emits a bounded JSON trace. It records accepted
input revisions and GDK frame counters with the VT epoch, layout, revision,
screen and last admitted input revision. A nonzero completed presentation
timestamp and refresh interval use the GLib monotonic microsecond clock.
Unavailable feedback is emitted with a null timestamp and an explicit status.
[GDK completed timing and timestamp contract](https://docs.gtk.org/gdk4/method.FrameTimings.get_presentation_time.html)

The input revision stored with a frame is an admission watermark. Use the
controlled visual witness to establish which response the frame contains.
Each trace has an 8,192-event capacity and reports overflow. Discard a
truncated capture when computing percentiles for a full requested cohort.

On older GTK Wayland releases, a completed GDK timing value can be filled
from the frame callback before the compositor receipt arrives. The raw
trace labels that value `gdk_timestamp`. Use a separate private Wayland
client trace and `wayland-presentation-evidence.py TRACE --surface ID` to
retain compositor `presented` and `discarded` outcomes by surface commit.
The helper preserves an unavailable clock ID as null. Verify the clock and
controlled visual marker before pairing compositor timestamps with input.

The private Forge marker fixture validates one foreground PTY key, one VT
revision, one GDK frame, decoded pixels in the submitted shared-memory
buffer, and the matching compositor outcome for each input. Replay the
archived `run` directory with `python3 scripts/terminal-performance/e03-verify-wayland-markers.py /path/to/run`.
The result retains the feedback flags and reported refresh duration. It reports
nearest-rank P50, P95 and P99 in nanoseconds for each observed output, with
sample counts and separate input-request, admission, PTY-read and buffer-commit
starting points. Request timing includes the fixture's input delivery path.
Admission starts at the application's observed input watermark. Output object
IDs belong to a single client recording.

Use `--require-hardware-timing` when the evaluation requires both a hardware
timestamp and hardware completion for every matched frame. The archived
software run passes the marker and presentation checks. Its feedback carries
neither hardware flag. Hardware timing, the physical output used for the
recording, and calibrated optical timing are separate evidence.
[Wayland presentation feedback flags](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/stable/presentation-time/presentation-time.xml)
[Reproducible fixture, protocol records and verifier inputs](../../docs/terminal-plan/evidence/e03-forge-native-key-feedback-2026-12-01.tar.gz)

## Native GTK keyboard on X11

Run the keyboard oracle inside a private X11 session. It focuses the native
terminal and sets that isolated server's autorepeat to 250 ms delay and 40 ms
interval. The output includes the actual foreground PTY's negotiation replies
and received bytes for all 16 cases.

```sh
xvfb-run -a dbus-run-session -- python3 scripts/terminal-performance/gtk-x11-keyboard.py \
  --build-receipt /path/to/build.json --output /tmp/gtk-x11-keyboard
```
[GTK 4.14 frame callback](https://github.com/GNOME/gtk/blob/4.14.5/gdk/wayland/gdksurface-wayland.c)
[GTK 4.14 presentation callback](https://github.com/GNOME/gtk/blob/4.14.5/gdk/wayland/gdkwaylandpresentationtime.c)

GTK timing samples the output backlog after each runtime drive. The sample
covers reader events and the unread suffix in the owner’s current chunk,
with separate counts for drives blocked by reply reservations. It also
reports frontend input and inspection lock timing buckets. Queue peaks in
this summary are sampled and use their recorded units.

To verify and retain a completed E04 controller run, pass its root to
`e04-verify-series.py DIRECTORY --output NEW_DIRECTORY`. This recalculates
the native software-pixel quantiles and preserves the original trial bytes
and frozen tool sources. `gtk-e04-interactions.py measure --build-receipt
RECEIPT --output NEW_DIRECTORY --workload unicode --rate 0` exercises the
separate live two-PTY focus, resize, history and stop path in private X11.
The recorded stop phases use the trigger timestamp, the producer's observed
SIGINT and the producer's finish timestamp.

Seven unit checks cover profile isolation, exact build identity, PID/census changes,
the X11 close packet, memory fields, damage-event attribution and the controlled PTY witness.
They launch no frontend measurement workload. Resource acceptance jobs should
finish first when no disjoint CPU affinity is available.

## Production GTK shaping and glyph paint

Use an isolated X11/DBus software-display session with an exact Anvil or
Forge production-build receipt. Build the opt-in counter shim against
the platform Cairo, Pango and HarfBuzz headers.

```sh
cc -std=c11 -O2 -fPIC -shared -Wall -Wextra -Werror -pthread \
  $(pkg-config --cflags pangocairo cairo-ft harfbuzz) \
  scripts/terminal-performance/e07-renderer-counters.c -ldl \
  -o /tmp/jterm-renderer-counters.so
python3 scripts/terminal-performance/gtk-e07-renderer-experiment.py measure \
  --build-receipt /path/to/build-receipt.json \
  --shim /tmp/jterm-renderer-counters.so --output /tmp/jterm-e07-trial \
  --font 'JetBrainsMono Nerd Font Mono 12' \
  --font-file /path/to/JetBrainsMonoNerdFontMono-Regular.ttf \
  --font-file /path/to/NotoSansCJK-Regular.ttc
```

The first font file identifies the requested primary face. Later files
are scoped fallbacks. Retain the recorded resolved face and source
digest for both primary and CJK requests. The hexadecimal family counter
labels observed FreeType family metadata. Glyph text stays private to
the application.

Keep the shim's results separate from normal release timing. The counter
records interposed whole-process calls and distinguishes same-text
suppression, actual glyph painting under forced repaint, ink changes
and font-only changes. The alternate foreground fixture rewrites text.
An unstable optional descendant census is recorded as unavailable while
loss of the production identity fails the run. A symbol that records no
calls is marked as an unobserved entry. Pango's private cache counts and GPU submission or
physical presentation require separate measurements.

Run `gtk-e07-palette-control.py measure` with the same arguments in a new output
directory to measure pure palette changes. Each corpus is preloaded using the
indexed color. The measured write updates only OSC 4 index 200 and adds a DSR
for acknowledgement. The driver checks the real window pixels, unchanged PTY
geometry and counter identities. Its reference background strip makes the color
change observable alongside intrinsic color emoji.

### Adjacent background runs with editor line spacing

At the 1.15 line spacing used by the Anvil and Forge editor panes, GTK
extends the terminal backgrounds into the added line padding. Adjacent
colored runs now share one GTK iterator-coordinate lookup. A paper or
transparent run clears the saved boundary.

The mapped GTK 4.18.6 probe on Debian Trixie used 32 rows of 124 cells with
CJK and Latin combining marks, Noto CJK coverage, and alternating colors.
The view test crate was compiled with `-C opt-level=2`. Each run measured
36 paint callbacks in `snapshot_line_padding`. Each cell below gives the
before and after medians of three interleaved runs in milliseconds. The
backend was verified on the mapped window, with Mesa software rendering
for NGL.

| Renderer and background | Dense redraw | Selection | Find | Scroll |
| --- | ---: | ---: | ---: | ---: |
| NGL, paper gaps | 7.234 → 4.588 | 15.708 → 12.326 | 30.681 → 25.887 | 7.249 → 4.591 |
| NGL, solid | 8.344 → 4.599 | 17.240 → 12.387 | 32.609 → 25.858 | 8.353 → 4.641 |
| Cairo, paper gaps | 7.198 → 4.560 | 15.619 → 12.199 | 30.384 → 25.664 | 7.253 → 4.606 |
| Cairo, solid | 8.323 → 4.615 | 16.968 → 12.260 | 32.082 → 25.984 | 8.328 → 4.636 |

At 1× and 2× GTK scale, all 64 paired render textures matched byte for
byte. An X11 root-window readback with `xcompmgr` also matched RGB in all
16 pairs of paper-gap frames, covering 35,389,440 physical pixels in total.

### Find highlights on dense rows

Find restores native GTK ink and paper on the rows crossed by its highlights.
The remaining rows keep their dense paint path. Native styles retain their
priority when the view restores rows for a selection or a buffer edit.

On GTK 4.18.6, two Find hits covered three of 32 mixed-color Unicode rows.
At 1× scale, median Find preparation fell from 15.63 to 1.61 ms on NGL and
from 24.18 to 2.54 ms on Cairo. Median line-padding paint after opening Find
fell from 28.77 to 5.85 ms on NGL and from 56.17 to 12.10 ms on Cairo. Each
opening median used 16 initializations and each padding median used 36 mapped
paint callbacks. Both renderers matched offscreen textures and composited
X11 RGB at 1× and 2×, covering 36 frame pairs and 79,626,240 physical pixels.
The comparison includes Next, selection, scroll, and tags applied by the host.

The guarded implementation reproduced the NGL result at 1×. Find preparation
fell from 15.50 to 1.65 ms and line-padding paint from 28.59 to 5.84 ms, with
nine exact frame pairs. After a direct buffer deletion, both buffers retained
the same current-hit tags. The guarded view immediately matched the pixels
both views produced after rebuilding the GTK layout. The preceding view
retained the old multiline highlight until the rebuild.

The current-match tag now requests line-range invalidation with a unity font
scale. On GTK 4.18.6 and 4.22.4 with Cairo and NGL, advancing from a multiline
match immediately matched a fresh layout. A host scale of 1.35 retained the
same text and line geometry.

The native line-padding painter reads active backgrounds at the start of a
row and follows tag toggles between runs. On GTK 4.18 at 1×, median selection
paint fell from 12.45 to 7.67 ms on Cairo and from 12.49 to 7.61 ms on NGL.
With restored native rows and translucent host tags, the same paint fell
from 34.33 to 12.67 ms and from 35.30 to 13.01 ms. Cairo and NGL on GTK 4.18
and 4.22 matched 120 paired render textures and 212,336,640 composited pixels,
covering retained-page Find, selection and host tag changes.

Dense foreground-heavy rows record their opaque paper when every style run
uses that color. The padding painter skips these rows when the current
opaque paper matches. In the 32-row mixed Unicode probe, foreground-only
padding fell from about 0.25 ms to 0.004–0.008 ms. The mapped main-thread
CPU time per frame fell by about 11% to 24%. The GTK 4.18 GL custom-paper
control measured 4.576 and 4.562 ms for padding before and after.

Across five Cairo and GL runs on GTK 4.18 and 4.22, the comparison matched
144 texture and composited frame pairs with 204,374,016 physical pixels.
The controls cover selection, retained Find, OSC palette and default paper,
and opaque-to-translucent theme changes. A paper key mismatch restored the
ordinary paint path and kept the same pixels.

The dense layout uses one full-row Pango color attribute when the foreground
or a custom background is uniform. The varying channel keeps its byte
ranges, including default-paper gaps. In paired mixed-Unicode fixtures,
full dense presentation preparation took 3.4% to 3.5% less time and the
three-row retained-page splice took 2.0% to 3.2% less time. The varying-both
and default-paper controls were within 0.2% in full preparation. Cairo and
GL on GTK 4.18 and 4.22 matched 208 texture and composited frame pairs,
including the clipboard, selection and retained Find controls.

### Literal Find in captured history

Find compiles escaped literals with PCRE2 JIT and Unicode matching when
the local library supports that combination. This lets validation advance
with the search instead of rechecking the remaining UTF-8 on each match.
A failed JIT compile uses the original interpreter settings.

With the same captured text and match coordinates, complete literal
matching and hit mapping took 0.19–0.40 ms versus 83.66–113.13 ms across
ASCII logs, combining text, and mixed history before and after a resize.
Across twelve paired ASCII captures, the 20 ms matching allowance covered
all captured hits with JIT, with a median of 1,029 hits versus 261 before.
These measurements start after history projection and text capture. In 32
interleaved startup trials, median compile time for an escaped 8 KiB
literal rose from 0.33 to 1.11 ms, and its first match fell from 91 to 5 µs.

Find can visit projected archive rows directly. It builds match text and
coordinates from physical cells, wrap provenance, and a single ordered
walk of grapheme annotations. In 24 paired samples per workload, complete
captures produced identical text and hit coordinates. With the standard
20 ms capture allowance, the median projected row counts rose as follows.

| History fixture | Complete capture before | Complete capture after | Rows in 20 ms before → after |
| --- | ---: | ---: | ---: |
| ASCII log | 37.78 ms | 18.06 ms | 3,151 → 6,001 |
| Latin combining characters | 59.34 ms | 15.47 ms | 800 → 2,401 |
| Mixed CJK and emoji | 86.99 ms | 57.41 ms | 528 → 812 |
| Mixed history after resize | 90.83 ms | 62.45 ms | 960 → 1,388 |

Projected Find borrows decoded cells and rebases grapheme columns when a
visual row comes from one archived source row. Rows spanning multiple
sources and single-column wide-glyph normalization use the general projector.
In GTK 4.18, the median full capture took 3.60 ms for ASCII logs, 6.97 ms
for Latin combining text, 12.40 ms for mixed CJK and emoji, and 13.60 ms
for resized mixed history. The matched baselines were 4.13, 10.58, 15.41,
and 16.99 ms. Complete text, match coordinates, and results within the
20 ms allowance matched. Cairo and NGL each matched seven native frame
pairs, including the visible pixels, selection, and clipboard text.

### Reversing a scroll within retained history

When the entire viewport shows the same immutable history layout, GTK
keeps paint for up to eight dense rows that just left the viewport. Reversing
a multirow scroll can reuse those shapes while rebuilding text and style
ranges from the current viewport. Replacing the presentation or changing
the Pango context invalidates the saved shapes.

The mapped 32-row mixed-Unicode fixture alternated three-row scrolls in
opposite directions. The median synchronous presentation time per scroll
fell by 70.4% to 75.8% across six paired runs. They covered Cairo and NGL
at 1× on GTK 4.18 and 4.22, and NGL at 2× on GTK 4.18. Median one-way
archived scroll changed by −6.7% to +3.0% and live scroll changed by −1.4%
to +2.7%. The timer covered synchronous view preparation and included input
for live scroll.

All 98 texture and composited frame pairs matched, covering 115,900,416
physical pixel positions. Controls also checked line coordinates, clipboard
text, Find, active selection, an OSC palette change, and a change to the
Pango language context.

## Matched native GTK trials

`gtk-native-experiments.py` opens the real Anvil or Forge executable from each
successful production-build receipt. It verifies the binary digest and native
window owner, puts the witness in a 120×40 PTY and runs inside a private X11
display. Use a Docker runtime that provides Xvfb, GTK, xdotool and ImageMagick,
plus a Python virtual environment with Pillow. The Python installation backing
that environment must be visible in the container at the same path.

```sh
python3 scripts/terminal-performance/gtk-native-experiments.py matrix \
  --app forge --probe dsr --rounds 10 --samples 1000 \
  --baseline /path/to/baseline/receipt.json --candidate /path/to/candidate/receipt.json \
  --venv /path/to/observer-venv --python-root /path/to/observer-python \
  --image GTK_TEST_RUNTIME --output /tmp/forge-dsr-comparison
```

For software input-to-pixel trials use `--probe pixel`. For the two-pane
witness use `--probe flood --workloads ascii sgr unicode --rate 1048576
--seconds 15`. Adjust rate and duration to the experiment. The foreground
witness receives input in one pane while the second pane writes public output.
The driver confirms both PTYs belong to the same native GUI process and
calibrates the foreground geometry before taking samples.

Each matrix records the build receipts, exact container identity, trial order,
native window coordinates, raw sample files and the observed failure. Restart
with the same inputs to keep successful trials and append a separate attempt
for each failed cell. Use `--round-offset` with a fresh output directory to
continue the alternating order across separate series. DSR measures the
PTY response. Pixel and flood probes observe software X11 readback.

Use `--rate 0` to measure available producer throughput for each corpus before
selecting paced fractions. Flood reports publish atomically and retain the
producer's monotonic start and finish. When the producer and observer clock
identities match, the trial records how many measured foreground keys were
fully observed inside the active producer interval.

For a calibration against one release, add `--variants candidate --rate 0`.
The matrix records the controller and active container identities during execution.
Use `--cpu-set 0-15` to bind the compositor, app and observer to the same Docker CPU set.
A trial's timing overlap distinguishes foreground samples observed during the
producer interval from samples observed after its output ended.

The GTK matrix v2 holds an exclusive output-directory lock and freezes its
four Python tools in the matrix directory. A restarted operator recovers a
journaled trial by checking the named Docker container and its trial identity.
Successful attempts are reused after their raw digests are checked. If Docker
no longer has the recorded container, the matrix preserves that attempt as
interrupted and gives a retry its own directory. Existing v1 runs retain
their original frozen driver and output path.

## Ghostty 1.1.0 comparison on 2026-12-11

Ten alternating 16 MiB pairs on CPU 12 of the i9-14900K matched all 22
live and retained state checks against signed libghostty-vt 1.1.0. Zig
0.17.1 built the reference with ReleaseFast. The existing C adapter
compiled unchanged. Raw samples, signed archive checksums, source patch,
binary digests and reproduction commands are retained under
`docs/benchmarks/native-vt-20261211`.

| Workload | jterm MiB/s | libghostty-vt 1.1.0 MiB/s |
| --- | ---: | ---: |
| ASCII redraw | 2434.29 | 2391.15 |
| Styled redraw | 1245.36 | 1014.60 |
| Unicode redraw | 189.75 | 167.27 |
| Retained ASCII | 435.94 | 528.61 |
| Retained Unicode | 152.44 | 182.16 |
| Dense CJK redraw | 1018.79 | 113.57 |
| Cluster entropy history | 76.91 | 95.43 |
| Mixed emoji history | 95.78 | 118.19 |

The median paired throughput favors jterm in 12 of 22 streams. Retained
ASCII, Unicode and emoji remain behind. This comparison covers ingestion
and the declared fixture state checks on one machine. Presentation and
the full VT command set have separate probes.

CPU sampling on the same host attributed about one quarter of the 511
retained-ASCII samples to staging default-paint text, and over a fifth of
the 3,773 cluster-entropy samples to sampled `Arc` clone and drop paths.
An isolated branchless ASCII staging prototype matched all five compared
states and lost about 8% on retained ASCII in nine 16 MiB pairs on CPU 8.

### Retaining rows from default ASCII batches

When Hosted paints a complete default-rendition ASCII line and erases its
tail, the grid records the exact text length and space provenance. The
archive can then pack that prefix directly. The proof moves with physical
rows and expires before ordinary mutation or resize. Wrapped state, row
identity, and copy metadata pass through the ordinary archive finalizer.

The four grid regression tests compare certified and scanned rows, including
both space policies, cell edits, partial row moves, and resize. An independent
audit compared 6,372 archive pairs across 1,296 grid states and found identical
encoding, retained charge, and decompressed cells.

The first version gained 50.68% on retained ASCII over twelve 24 MiB pairs
on CPU 12, with exact state matches across all 22 workloads. A sixteen-pair
64 MiB repeat gained 45.38% on retained ASCII and lost 3.84% on styled
scrolling. Keeping the row revision updates inline recovered 3.31% on
styled scrolling and 3.79% on fixed-shape CJK rows with changing text in a
second twelve-pair run. Retained ASCII changed by +1.19%. A separate CPU 14
run measured +2.03% for styled scrolling and −0.70% for retained ASCII.
These last two comparisons use the first version as their base.

Ten 24 MiB pairs on CPU 12 compared the resulting build, including the
shared ledger change, directly with the engine before either change. In
the five focused streams, retained ASCII improved 54.04%. Styled scrolling,
changing-text CJK, retained Unicode, and mixed emoji history declined by
1.36%, 1.04%, 0.94%, and 1.87%, respectively. All compared states matched.

Ten 16 MiB pairs on CPU 14 with the shared ledger change included matched all
22 states against the same signed libghostty-vt 1.1.0. Retained ASCII measured
668.73 versus 538.97 MiB/s, a 24.33% paired throughput lead. Median paired
throughput favored jterm in 12 of 22 streams. Retained Unicode measured
153.16 versus 184.49 MiB/s, and mixed emoji history 92.14 versus 116.84 MiB/s.
The exact source patch, binary digests and raw samples are under
`docs/benchmarks/native-vt-20261211` with the `certified-ascii` receipts.

### Physical rendition peer checks

`peer-rendition.py` selects the optional `--rendition-v1` checksum on both
the Rust and C peers. It covers stored foreground and background colors,
seven style flags, underline style, and physical wide continuation cells.
The default ingestion checksum remains available for the existing timing
corpus. Across twelve mutation checks, the new checksum detected a change
to each tested style on both engines, while the default checksum stayed
the same.

Five of seven fixtures matched signed libghostty-vt 1.1.0. In one raw
comparison, Ghostty stores the lead's style flags on the continuation,
while jterm resolves those flags during paint. The other first mismatch
is the stored foreground of an unstyled blank. The blank's background
matches. The receipts identify the first cells and fields that differ.
These checks compare physical cell state before rendering.

A mapped GTK 4.14.5 Cairo probe compared the stored variants with their
explicit paint equivalents. Both pairs produced identical pixels with
and without global reverse video and selection. The positive controls
changed pixels when the wide lead's style was removed or when inverse
made the blank's foreground visible as its background. The probe covers
these fixtures and uses software-rendered GTK textures. The observations
are retained in `docs/benchmarks/peer-rendition-20261211/gtk`.

Run `peer-rendition.py --jterm JTERM_PEER --ghostty GHOSTTY_PEER --output
RECEIPT.json`. The comparison records a mismatch exit for differing
physical states. The fixture and sensitivity receipts, adapter build
commands and all 22 default checksum matches are under
`docs/benchmarks/peer-rendition-20261211`.

### Shared history accounting under concurrent ingestion

The retained-byte ledger reads its high-water mark before attempting an
atomic write. A charge below that mark still reserves against the process
limit. A charge that may set a new peak updates it atomically. The
concurrent-reservation test checks both reuse below a previous peak and
establishing a new peak, including observations after the owners release
their charges.

Ten counterbalanced 24 MiB pairs on CPU 14 of the i9-14900K matched all eleven
state checks. Median paired retained ASCII throughput rose 2.1%. The ten
other streams, including redraw, sustained eviction and retained Unicode,
changed by −1.0% to +0.9%.

The same release configurations ran eight independent Hosted terminal owners in
one process on CPUs 16–23. Each worker consumed at least 16 MiB in 4096-byte
feeds. Workers started together, and the probe recorded the slowest worker's
feed time. In twelve counterbalanced trials, retained ASCII gained 13.25%
median paired throughput and improved in eleven pairs. The median time
went from 135.77 to 121.91 ms. The three controls, retained
styled spans and sustained ASCII and cluster history, changed by −0.63%
to −0.06%. Retained text cells, cursor positions, row counts and byte
charges agreed. Process charges returned to zero after each launch. The
probe and raw receipts are in `docs/benchmarks/native-vt-20261211`.

### Short combining clusters and wide archive patches

Hosted stores an ASCII base with up to three admitted two-byte combining
marks directly in its annotation. The row and REP state both carry the
text without a separate heap allocation. String equality, retained charges
and history projection use the same semantics for inline and shared text,
so a feed split that takes the scalar path still produces the same frame.

Ten 24 MiB pairs on CPU 14, with native code generation, matched all 22
ingestion states. High-entropy combining history gained 45.12%, retained
Unicode gained 3.80%, and mixed emoji history declined 0.85%. A separate
8 MiB instrumented replay counted 1,273,843 versus 361,997 allocations and
reallocations during high-entropy combining ingestion. Requested bytes fell
from 94.21 MB to 72.33 MB. The counters include transient allocations and
cover the feed interval. The eight-byte inline emoji prototype declined
1.22% in mixed emoji history and was left out of the combined build.

The wide archive template stores its first eight scalar patches in a fixed
array. A ninth still selects the dense rewrite. Its isolated 64 MiB repeat
gained 2.50% in retained Unicode and 0.85% in mixed emoji history. The
22-workload run measured 2.66% and 2.25% declines in ASCII scrolling and
retained ASCII, respectively. The new test compares the compressed bytes,
projection metadata and decoded cells on both sides of the patch limit.

In the combined default release build, ten 24 MiB pairs gained 48.92% in
high-entropy combining history, 2.55% in retained Unicode and 4.38% in
non-CJK history. Mixed emoji history declined 1.03% in that run.

Ten 16 MiB reference pairs on CPU 14 matched all 22 states against signed
libghostty-vt 1.1.0. Median paired throughput favored jterm in 14 streams.
High-entropy combining history measured 111.96 versus 98.00 MiB/s. Retained
Unicode measured 161.15 versus 189.89 MiB/s, and mixed emoji history
97.21 versus 123.09 MiB/s. The frozen patch, instrumented probe and raw
receipts are in `docs/benchmarks/native-vt-20261211`.

### Painting a complete emoji with its following space

Hosted can paint a complete two-column emoji and its following literal
space in one grid update when another UTF-8 scalar follows in the same
span. Admission requires room in the current row and leaves command
observation, split wide pairs, and existing copy or underline sidecars
on the ordinary path. The space takes over the active grapheme anchor and
REP source, so a later combining mark or selector still affects that cell.

The scalar-reference test compares frames, replies and retained text at
every split of a stream with Unicode selectors, ZWJ and REP. It covers
hyperlinks, protected paint, underline colors and alternate-screen rows.
An independent state comparison matched 384 cases across margin widths,
saved cursor restoration and retained rows.

Ten native 24 MiB pairs matched all 22 default states. Mixed emoji history
gained 11.20% and fixed complex grapheme history gained 10.10%. In ten
generic-build pairs, those changes were 12.35% and 6.31%. Singleton emoji
redraw declined 3.86% and 4.37%, respectively. The generic retained Unicode
and retained ASCII controls declined 2.78% and 2.49%.

Ten same-machine reference pairs matched all 22 default states against
libghostty-vt 1.1.0. Median paired throughput favored jterm in 14 streams.
Mixed emoji history measured 100.29 versus 111.35 MiB/s, and retained
Unicode 146.82 versus 174.82 MiB/s. The reference build also reproduces
the two recorded physical rendition differences. Exact source and raw
samples are under `docs/benchmarks/native-vt-20261211` in the `emoji-space`
receipts.

### Painting two cached emoji clusters together

The row writer can paint two cached wide clusters and their literal
spaces in one update. Both cache entries must prove the cluster boundaries,
and both clusters must fit the same row and annotation budget. It preserves
the cache order of two sequential hits, including when they share a bucket.
The tests cover shared-bucket order, the case where only the first cluster
fits the row's byte budget, and byte-split frame, reply and retained-text
parity against scalar dispatch.

Ten alternating 24 MiB pairs on CPU 6 compared the final build with the
previous fused-space engine. Mixed emoji history gained 6.05%, and fixed
complex grapheme history gained 4.41%. Mixed emoji redraw and singleton
emoji redraw declined 2.57% and 1.91%. All nine workload states matched.

Against signed libghostty-vt 1.1.0 on CPU 14, ten alternating 16 MiB pairs
matched all 22 default states and favored jterm in 14 streams. Mixed emoji
history measured 98.17 versus 102.75 MiB/s, a 4.92% median paired deficit.
Retained Unicode measured 135.98 versus 158.27 MiB/s. The source patch and
raw receipts are under `docs/benchmarks/native-vt-20261211` with the
`emoji-pair` results.

### Batching three cached emoji clusters

The cached write path also admits a third wide cluster with its separator.
The entire span must fit the annotation budget and preserve wide partners
and row metadata. If the third glyph fails any of these checks, the first
two can still use the paired write. Each cache bucket ends in the order
established by its last hit. Regression cases cover three hits in one
bucket, budget and wide-partner fallback, and every UTF-8 split in a
stream that combines, repeats and archives the painted cells.

Ten 24 MiB pairs on CPU 2 improved mixed emoji history by 2.21% and fixed
complex grapheme history by 4.06%. The largest measured control decline
was 2.04% for high-cardinality emoji redraw. A CPU 14 repeat improved both
history targets by 3.41% and 3.93%, respectively, with nine wins each.
The generic release build improved mixed emoji history by 2.44% and
declined 2.02% in retained Unicode. All compared states matched.

Ten reference pairs on CPU 13 matched 22 states against libghostty-vt 1.1.0
and favored jterm in 14 streams. Mixed emoji history measured 100.95
versus 104.22 MiB/s, a 3.37% median paired deficit, and retained Unicode
measured 139.26 versus 159.11 MiB/s. The sibling CPU was busy during this
run. The source patch and raw receipts are under
`docs/benchmarks/native-vt-20261211` with the `emoji-triad` results.

### Replaying a repeated UTF-8 tail during scrollback

The engine can reuse one rendered UTF-8 tail on the bottom of a primary
scroll region that admits history. The payload must repeat exactly, fit
the same clean row suffix with the same pen and column, and end with
CRLF or SGR 0 followed by CRLF. Two equal inputs warm the cache. The
replayed write restores its cells and grapheme annotations, then uses the
normal carriage return, line feed and history path. The byte-split test
checks frames, replies, retained text and memory accounting against
ordinary dispatch.

Ten alternating 16 MiB pairs against the previous engine matched all
22 state summaries. Repeated non-CJK history gained 62.61% by the median
paired ratio. Retained Unicode declined 2.51%, mixed emoji history
declined 1.83%, and singleton-annotation redraw gained 6.31%. A separate
12-pair run filled and maintained 1,024 saved rows. Repeated plain UTF-8
lines gained 43.94%, and changing lines declined 2.83%.
A generic release repeat on CPU 13 improved the non-CJK target by 63.19%.

The native comparison against signed libghostty-vt 1.1.0 matched all
22 state summaries and favored jterm in 15 workloads. The non-CJK target
reached 290.17 MiB/s against 217.32 MiB/s. A separate CPU 14 run
reproduced the lead at 298.65 versus 227.04 MiB/s. The same repeat
measured 157.50 versus 190.14 MiB/s for retained Unicode and
113.72 versus 122.32 MiB/s for mixed emoji history. The full reference run
recorded sibling activity on some workloads. The optional physical
rendition checksum matched the previous engine across all 22 workloads.
Eleven physical rendition differences with Ghostty were already present
in the previous build. The provenance includes the
exact source patch, raw samples, runner files and replay commands.
[Hard-line benchmark provenance](../../docs/benchmarks/native-vt-20261211/hard-line-provenance.json)

### Repeated UTF-8 tails with multiple SGR spans

The same scrolling-row cache can retain a tail of up to 256 bytes with
multiple complete short SGR sequences. A second exact match certifies the
printable UTF-8 and SGR boundaries before the regular dispatcher renders
the template. A replay restores the final foreground, background and
style before the line feed. Underline color sidecars and tails that wrap
use the regular writes. On changing styled output, the cache samples
less often after a mismatch to limit the cost of probing.

In ten alternating 16 MiB pairs, retained Unicode gained 82.82% and
repeated grapheme history gained 87.35% by the median paired ratios.
Twelve 24 MiB pairs reproduced gains of 85.98% and 90.81%. Retained CJK
declined 4.69% and mixed emoji history declined 1.05% in that repeat.
With 1,024 saved rows, repeated styled UTF-8 gained 61.46% and changing
styled UTF-8 declined 1.79% in a separate ten-pair run.

All 22 default state summaries matched libghostty-vt 1.1.0 and jterm led
on 16 workloads. A targeted peer repeat measured 287.67 versus 185.59
MiB/s for retained Unicode, 282.95 versus 138.24 MiB/s for repeated
graphemes, and 113.38 versus 121.23 MiB/s for mixed emoji history. The
opt-in physical rendition summary matched the previous jterm build in
all 22 streams. The exact sources, receipts and commands are retained.
[Styled-tail benchmark provenance](../../docs/benchmarks/native-vt-20261211/styled-tail-provenance.json)

### Longer cached emoji runs

The grid can paint a run of up to 16 cached emoji and their literal
separators with a single rendition setup and annotation append. The
run stops at its available columns, annotation budget or the first group
that needs wide-cell repair. Hosted can use it when underline colors
are enabled and the current color and target row admit the normal
default-color write. An exact cached grapheme at the end of a text span
can also use the fast path when immediately followed by a complete
CRLF or SGR 0. Both controls close the grapheme and clear the repeat
source.

Ten native A/B pairs gained 28.24% for mixed emoji history, 36.83%
for mixed emoji redraw and 17.57% for changing emoji redraw. With
`JTERM_BENCH_UNDERLINE_COLORS=1`, twelve pairs gained 58.52% for
mixed history. Ten additional pairs gained 70.57% with 1,024 saved
rows and ongoing eviction. Tests compare archived text, cell
frames, cursor replies and annotation charges at every byte split.

Against signed libghostty-vt 1.1.0, all 22 default state summaries
matched and jterm led on 17 workloads. The underline-enabled repeat
measured 146.99 versus 123.41 MiB/s for mixed emoji history and
186.73 versus 131.36 MiB/s for mixed emoji redraw. Changing emoji
and high-cardinality redraw remained 3.70% and 6.65% behind by the
median paired ratios. All 22 physical rendition summaries matched
the previous jterm build with underline colors enabled.
[Emoji run benchmark provenance](../../docs/benchmarks/native-vt-20261211/emoji-run-provenance.json)

An isolated inline-text experiment gained 14.68% on high-cardinality
emoji redraw and declined 5.99% on mixed emoji history. Both executables
were reconstructed with matching digests. The experiment remains separate
from the production run.
[Inline emoji experiment](../../docs/benchmarks/native-vt-20261211/emoji-inline-experiment-provenance.json)

### Uncached emoji before a complete terminal boundary

An emoji cache miss can now finish a grapheme at the end of a printable
span when a complete CRLF or SGR 0 follows. Both controls finish the
grapheme and clear the repeat source within the same feed. The cached
form still checks the following scalar when later used in a printable
run. Tests compare cold writes with ordinary dispatch across all splits
of the emoji, control and subsequent repeat command.

High-cardinality emoji redraw gained 16.74% in ten native pairs and
16.66% in a separate fourteen-pair repeat. A generic release build gained
16.20%. In the native repeat, styled scroll and singleton annotation
redraw declined 5.25% and 4.84%. All 22 default state summaries matched.
With underline colors enabled, all 22 physical rendition summaries
also matched the preceding build.

The libghostty-vt 1.1.0 comparison matched all 22 default state summaries
and favored jterm in 18 workloads. In the underline-enabled repeat,
high-cardinality emoji redraw reached 146.04 versus 133.63 MiB/s.
Changing emoji redraw measured 107.07 versus 111.41 MiB/s.
[Uncached emoji benchmark provenance](../../docs/benchmarks/native-vt-20261211/emoji-cold-provenance.json)

The isolated alternatives include larger or delayed cache admission,
reuse of evicted emoji text, and the cache policy for emoji at a
verified boundary. Skipping cache insertion for newly closed emoji
reduced throughput by 5.08% in the mixed ASCII log with emoji suffixes.
The archive carries the source deltas, raw paired trials and CPU
profile summaries.
[Isolated redraw experiments](../../docs/benchmarks/native-vt-20261211/emoji-cold-experiments.tar.gz)

### Partial annotation overwrite during redraw

When a final wide emoji replaces only part of a uniquely owned annotation
row, the engine can restore the capacity of the ordinary copy-on-write
result without cloning the row's entries. Whole-row replacements and rows
with another owner use the general path. The parity test compares charged
capacity, content, saved frames and weak references after successive writes.

Changing emoji redraw gained 7.28% across ten native pairs against the
build with uncached emoji completion and the mode 2027 fix. All 22 default
state summaries and all 22 physical rendition summaries matched that
baseline. The combined build led libghostty-vt 1.1.0 on 19 of 22 workloads
with matching default state summaries. The underline-enabled repeat
measured 107.80 versus 104.05 MiB/s on changing emoji redraw and 135.12
versus 123.58 MiB/s on high-cardinality emoji redraw. ASCII redraw and
the retained styled workloads remain behind the peer.
[Partial overwrite benchmark provenance](../../docs/benchmarks/native-vt-20261211/emoji-cow-provenance.json)

### ASCII writes and styled history

On x86-64, the default ASCII writer uses AVX2 when the CPU supports it.
It constructs four cells at a time and keeps the scalar writer for short
spans and other configurations. The test compares typed cells at each
length and alignment, including both space-tracking modes.

The line-tail replay admits a recurring ASCII tail that begins with SGR.
The prefix is parsed normally and only a certified remainder is replayed
before CRLF. The replay checks its covered cells and preserves cells beyond
the cached span. Archived styled ASCII rows also reuse an encoded template
when the pen and space geometry match and a bounded set of printable
characters changes. ASCII and wide rows retain separate templates within
the same scratch budget.

All 22 default peer state summaries matched. The physical rendition,
history extent and charged bytes also matched the preceding jterm build
on all 22 inputs. The focused comparisons with libghostty-vt 1.1.0 ran on
two core types of the same mixed-core host.

| Workload | P-core jterm / Ghostty, MiB/s | E-core jterm / Ghostty, MiB/s |
| --- | ---: | ---: |
| ASCII redraw | 2082.05 / 1918.94 | 1287.68 / 1450.30 |
| Retained styled scroll | 291.50 / 327.71 | 190.76 / 210.66 |
| Retained styled spans | 322.23 / 314.88 | 216.79 / 190.55 |

[Styled history benchmark provenance](../../docs/benchmarks/native-vt-20261211/styled-history-provenance.json)

On the real changing Git trace, the integrated native adapter measured
236.26 versus 207.85 MiB/s with zero saved rows and matching frame
projections. With history enabled, it measured 93.91 versus 291.17 MiB/s.
jterm retained 64 rows, and Ghostty retained 360 under its page-granular
limit. The latest common 64 rows and visible frame agreed in text,
columns, cursor and compared styles.
[Integrated Git trace timing](../../docs/benchmarks/git-styled-history-20261211/native-integrated.json)

### Retained Unicode experiments

The decoded narrow-run cache records the bytes that end a run, so its
proof covers both the cached glyphs and the boundary. In isolation, the
best cache variant gained 2.31% on non-CJK history and declined 1.76% on
retained Unicode. Moving cache replay before UTF-8 span validation gave
a near-neutral non-CJK result. Other isolated trials checked stack
initialization, fully admitted UTF-8 lead-byte ranges, and SGR reset with
a following CRLF.

Eight inline archive geometry words removed 47,301 allocation calls in
100 non-CJK repeats and reduced the representative row charge from 344 to
328 bytes with a 72-byte row header. The clean CPU 12 comparison measured
a 2.65% non-CJK throughput decline against four inline words with the same
SmallVec layout feature. The combined broader run measured a 3.91% decline
against the current implementation. These candidates remain experimental.
Raw paired samples and allocation evidence are under
`docs/benchmarks/native-vt-20261211` in the retained Unicode experiment
receipts.

### Packaged GTK3 libvte ASCII ingestion witness

The 2026-12-11 witness uses an unrealized 40×120 GTK3 libvte terminal with
scrollback disabled. The fixture homes the cursor, rewrites 39 ASCII lines,
and finishes the last row with a carriage return. Each process consumes
25,090,000 bytes in 10,000 repetitions. Seven fresh process pairs alternate
execution order on CPU 6 of an Intel Core i9-14900K.

`libvte-peer.c` queues the same input pieces as `native_peer_ingest`, appends
an OSC title completion marker, and services GLib until that title is observed.
Its timer includes input queue allocation, event dispatch, completion-marker
processing and scheduling. jterm's feed consumes input synchronously.
Both extract cells after timing. The default-attribute ASCII checksum and
cursor match in all 14 samples. The probe's pending-wrap field is fixed to
zero because this fixture ends in CR. Widget creation and text extraction
fall outside the timer. The widget remains unrealized, so these measurements
cover ingestion through completion without GTK painting.

The installed Ubuntu 22.04 `libvte-2.91-0` package is
`0.68.0-1ubuntu0.1`. Its median completion time was 279.475 ms, or
85.62 MiB/s. jterm's median was 10.312 ms, or 2320.35 MiB/s.
This comparison covers the packaged version and this ASCII fixture.
The reference library uses distribution compiler settings. jterm uses the
Rust release profile with `target-cpu=native`, and the C adapter uses `-O3`.
Raw samples, binary and source digests, CPU affinity and PTY identity bytes
are retained in `docs/benchmarks/native-vt-20261211/libvte-0.68.0.json` and
`libvte-0.68.0-samples.csv`.

Build against a GTK3 `libvte-2.91-dev` installation and reuse the native Rust
adapter built above. Run from the repository root with `JTERM_PEER` set to
that executable. The C probe admits printable ASCII, CR, LF and cursor home.
Its state digest assumes default attributes. The command generates a fixed
non-scrolling fixture for the comparison.

```sh
cc -std=c11 -Wall -Wextra -Werror -O3 \
  scripts/terminal-performance/libvte-peer.c \
  $(pkg-config --cflags --libs vte-2.91) -lutil -o /tmp/libvte-peer
xvfb-run -a /tmp/libvte-peer --identity
taskset -c 6 xvfb-run -a python3 - "$JTERM_PEER" /tmp/libvte-peer <<'PY'
import csv
import subprocess
import sys
import tempfile

writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(["sample", "engine", "nanoseconds", "cursor_row", "cursor_col",
                 "pending_wrap", "checksum", "cpu_nanoseconds"])
with tempfile.NamedTemporaryFile() as payload:
    line = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n"
    payload.write(b"\x1b[H" + line * 39 + b"last line\r")
    payload.flush()
    for sample in range(7):
        order = ["native", "libvte"] if sample % 2 == 0 else ["libvte", "native"]
        for engine in order:
            command = [sys.argv[1 if engine == "native" else 2], payload.name, "10000"]
            if engine == "native":
                command.append("0")
            fields = subprocess.check_output(command, text=True).strip().split(",")
            assert fields[1:5] == ["39", "0", "0", "b1254979b07d5958"], fields
            if engine == "native":
                fields[-1] = ""
            writer.writerow([sample, engine, *fields])
PY
```

The final column records process CPU nanoseconds for libvte. Throughput uses
the first timing column and the 25,090,000-byte input count. The identity mode
attaches a real raw PTY, writes
`ESC [ c` and `ESC [ > c` through its slave, and reads the replies from that
slave. The installed 0.68.0 runtime returned `ESC [ ? 65 ; 1 ; 9 c` and
`ESC [ > 65 ; 6800 ; 1 c`.

The same frozen jterm source and adapter also ran inside
`five-gtk-sdk:ubuntu24-2ccc048` after installing Ubuntu 24.04's
`libvte-2.91-dev` package `0.76.0-1ubuntu0.1`. All 14 states matched again.
The seven-pair medians were 12.677 ms / 1887.54 MiB/s for jterm and
160.242 ms / 149.32 MiB/s for libvte. Host activity caused variation,
including a 60.147 ms jterm sample. Every sample is retained in
`libvte-0.76.0-samples.csv`, with package, container and library identities
in `libvte-0.76.0.json`. Both reports identify the frozen source revision and
decompressed `engine.patch.gz` digest alongside the executable digest.

libvte 0.76.0 spent a median 65.420 ms of process CPU time in the timed
interval, compared with its 160.242 ms wall median. The wall measurement
includes GLib dispatch and completion waits. The rates describe each ingestion
path through completion. Frontend presentation has its own measurement.
Its real PTY identity replies were `ESC [ ? 61 ; 1 ; 21 ; 22 c` and
`ESC [ > 61 ; 7600 ; 1 c`.

The packaged GTK3 VTE 0.84.1 reference also matched all 14 ASCII states in
seven counterbalanced CPU 12 pairs. The frozen jterm build with the ASCII
archive optimization measured 2,327.52 MiB/s, and VTE measured 183.88 MiB/s.
The VTE adapter includes asynchronous queueing, GLib dispatch and the title
completion wait. A separate real PTY witness recorded the results of ten queries,
including device attributes, version, cursor position and DEC mode status.
The exact package source, builds, samples and replay commands are retained
in `docs/benchmarks/libvte-0.84.1-20261211`.

## Native software pixel trials on 2026-12-11

The existing deployed Anvil executable and GNOME Terminal 3.44.0 with VTE
0.68.0 each completed three fresh-process, 100-key trials in one private
Xvfb display. Trial order alternated by pair. Both requested Monospace 11
at scale 1 and calibrated the actual PTY to 120×40. Every trial consumed all
keys and matched the expected visible colors. The evidence identifies the
exact executable digests and includes raw key, PTY and pixel timestamps under
`docs/benchmarks/native-gui-20261211`.

| Application | Per-process median ms | Per-process P95 ms |
| --- | --- | --- |
| Deployed Anvil | 4.66, 4.65, 4.67 | 12.90, 9.57, 13.90 |
| GNOME Terminal / VTE 0.68.0 | 10.23, 10.27, 10.24 | 12.01, 11.31, 11.33 |

These observations include XTEST input dispatch, the real PTY and synchronous
XGetImage sampling. The applications use different GTK frontends and the
Anvil executable's source revision was unverified. Font resolution inside
GNOME Terminal was unobserved. Shared-host scheduling was uncontrolled. The
Anvil tail values vary across processes. Each receipt records the application
invocation, window geometry and executable digest. Run the existing witness
and observer with the same
private Xvfb display, 120×40 PTY, `--samples 100`, `--stage-timing`, and
`--display-kind xvfb`. GNOME used `--geometry=120x40`; Anvil used
`--mode block --no-restore --execute` to launch the witness. The isolated
GSettings keyfiles are retained alongside the receipts.

A subsequent series exercised actual Ghostty 1.4.0 from the Nix binary
cache, using matching Mesa 26.3.1 EGL/DRI drivers. Three fresh processes
completed 100 keys each at the same 120×40 PTY and requested Monospace 11,
scale 1. Per-process medians were 13.16, 13.15 and 13.22 ms, with P95
14.62, 14.44 and 14.45 ms. Exact binary and Nix store identities, environment,
raw timings and application logs are retained in the `ghostty-1.4.0`
subdirectory of the native GUI evidence.

Ghostty used GTK 4.24.1 and software OpenGL, with CPU presentation fallback
recorded after DMABUF export failed. These trials followed the earlier
Anvil/VTE series and used a different GTK/Mesa stack. They establish an
independent successful GUI witness for Ghostty under this software setup.
A controlled comparison on matched hardware presentation remains pending.

### Isolated Wayland presentation feedback

An isolated Sway 1.9 compositor ran with the headless backend and Pixman
renderer. The Hosted probe received 32 `presented` and one `discarded`
feedback event across 34 surface commits. Ghostty 1.4.0 received 36
`presented` and one `discarded` across 39 commits. Both traces report
feedback flags and refresh values of zero. The VTE 0.84.1 GTK3 trace shows
50 surface commits and no `wp_presentation.feedback` requests.

The producer made 30 periodic color writes. Its writes were not correlated
with individual commits and feedback events. These receipts establish
software-compositor behavior in this session. They leave input-to-present
latency and physical display timing unmeasured.

The parser accepts legacy `@` and current `#` object ID formats. The
compressed protocol traces, parsed receipts, compositor state and replay
information are in `docs/benchmarks/wayland-presentation-20261211`.
[Wayland presentation protocol](https://wayland.app/protocols/presentation-time)

A separate 12-phase Ghostty run associated each PTY write and its DSR
reply with a unique title marker, surface commit and `presented` receipt.
The producer and compositor shared a boot ID and equal monotonic time
namespace offsets, and the compositor reported `CLOCK_MONOTONIC`. The
measured intervals from write completion to the selected presented commit
ranged from 18.28 to 27.60 ms. Pixel inclusion remains unverified. The
replayable trace and clock receipts are in the `correlated-ghostty`
subdirectory of the Wayland evidence.

A fresh Hosted GTK probe completed the same twelve-write protocol. Its
client trace omitted the clock registration. The isolated compositor
trace supplied `CLOCK_MONOTONIC` and corroborated the single binding,
the complete feedback-request sequence, and the observed presentation
outcomes. Producer and compositor time namespace offsets matched. The
selected intervals ranged from 19.35 to 32.18 ms. This run has its own
startup and scheduling conditions. The Hosted source patch, both protocol
traces and replayable receipt are in `correlated-hosted`.

### Fresh Hosted GTK build, interleaved with both peers

A release probe built from the frozen Hosted engine and GTK view used the
normal `RuntimeShell` and `TerminalPane` PTY path. It ran in three alternating
three-way rounds with GNOME Terminal and Ghostty. The applications shared a
private Xvfb display, CPUs 4, 5, 14 and 15, a calibrated 120×40 grid, and
requested DejaVu Sans Mono 11 at scale 1. All nine runs consumed 100 keys
and matched the expected visible colors.

| Application | Per-process median ms | Per-process P95 ms |
| --- | --- | --- |
| Hosted GTK 4.14 / Cairo | 2.29, 2.28, 2.36 | 2.89, 3.09, 4.05 |
| GNOME Terminal / VTE 0.68 | 10.33, 10.31, 10.48 | 10.58, 11.21, 10.79 |
| Ghostty 1.4 / software OpenGL | 29.88, 29.40, 29.49 | 68.10, 30.04, 66.08 |

Ghostty reported CPU presentation fallback at this affinity. The figures
cover software X11 readback on the stated rendering paths. The source
patch, binary digests, command arguments, and raw key, PTY and pixel records
are in `docs/benchmarks/native-gui-20261211/frozen-hosted-interleaved`.

## Exact SHM content and presentation on 2026-12-11

An isolated Ghostty 1.4.0 run now identifies the phase pixels in the exact
attached buffer of a presented surface commit. A diagnostic preload maps the
client's SHM pools read-only and records each attached buffer immediately
before forwarding `wl_surface.commit`. The verifier checks the buffer ID and
commit ordinal against the raw protocol trace, then joins that commit to its
`wp_presentation` outcome.

All twelve phases presented the complete solid 400×210 rectangle, with 84,000
opaque pixels of the unique phase color. Each phase also had an earlier
presented commit containing zero pixels of that color. Those twelve stale
commits are retained as negative controls. The producer waits for verified
content before advancing. Actual producer and compositor clock receipts
establish the same boot and MONOTONIC offsets, and the protocol reports clock 1.

`docs/benchmarks/wayland-presentation-20261211/exact-shm-ghostty` retains the raw
trace, SHM snapshots, buffer hashes, phase records, process clock identities,
source snapshot and replay commands. Extracting the archived buffers and
rerunning the analyzer reproduces the recorded JSON byte-for-byte.

The run uses headless Sway/Pixman and software Ghostty rendering. Flags and
refresh remain zero. Synchronous full-buffer capture adds substantial I/O
and copy overhead, so the intervals describe the instrumented run. Physical
monitor scanout remains unmeasured. Hosted GTK 4.14 bypassed the initial
array-marshalling hook. The public-signature extension below covers that build.

In this instrumented series, write completion to the verified presented commit
ranged from 34.89 to 44.74 ms. The preceding stale presentations ranged from
18.24 to 28.23 ms. Their snapshots contain zero pixels of the new phase color;
for phases 2–12 they retain all 84,000 pixels of the preceding phase color.

### Exact Hosted SHM capture

GTK 4.14 imports `wl_proxy_marshal_flags`; Ubuntu's libwayland binds its internal
array call locally. The diagnostic preload now decodes the public request
signature and forwards the corresponding argument array. Constructor interface
metadata covers private extensions, while exported core interfaces cover core
proxies. Unknown metadata or signature types fail the capture. Read-only pool
mappings also follow validated backing-file growth.

Both clients completed twelve exact-content phases with the same capture library
on configured CPUs 4–7, excluding 13 and 14. All selected presented commits carry
a solid rectangle of the unique phase color. The archived buffers replay
byte-for-byte through the verifier.

| Software client | Matching pixels per phase | Observed stale post-marker commits | Instrumented selected range |
| --- | ---: | ---: | ---: |
| Hosted GTK 4.14 | 64,800, rectangle 360×180 | 0 | 17.81–28.46 ms |
| Ghostty 1.4.0 | 61,200, rectangle 360×170 | 13 | 34.78–60.31 ms |

Both requested DejaVu Sans Mono 11 at scale 1. Their line metrics differ, startup
is included, and the series ran sequentially. Full-buffer capture and filesystem
I/O add overhead. These measurements establish exact software presentation
witnesses under the recorded configurations. Physical monitor timing and a
controlled cross-application latency ranking remain unverified.

`docs/benchmarks/wayland-presentation-20261211/exact-shm-hosted` retains both
series, exact executable identities, clock proofs, public-marshaller tests,
Ubuntu disassembly and a frozen probe source archive. The Hosted analysis
corroborates its missing client clock registration with the isolated server trace.
Twenty Wayland tests cover the extraction, phase association, clock checks,
SHM attachment and public-signature forwarding.

## Hosted ingestion controls and transcript anchors

`hosted-control-panel.py` replays 31 existing native controls, 17
deterministic scroll streams, 10 combining-mark streams and 15 log streams.
The scroll inputs vary field position, line
length, trailing spaces, soft wraps, hard line endings and the mix of
styles and scripts. The `--suite accents` cases pair ASCII letters with one
to four marks from U+0300 through U+036F. Zero in the case name means a mix
of one, two and three marks. The `--suite logs` cases include alternating
styles and languages, a variable numeric prefix, equivalent SGR resets,
constantly changing text, changing color and a 16-line working set.
A separate `--suite commands` sends OSC 133 boundaries
around five of the streams. Use the same `styled-app-native.rs` adapter
with both engine libraries. For example, with each revision checked out
in its own directory and no shared target directory, run the following
from the repository root.

```bash
set -eu
scripts=scripts/terminal-performance
for version in baseline candidate; do
    tree="$work/$version"
    cargo build --manifest-path "$tree/crates/jterm_engine/Cargo.toml" \
        --locked --release --lib --target-dir "$tree/target"
    rustc --edition=2021 -C opt-level=3 --crate-name styled_app_native \
        --extern jterm_engine="$tree/target/release/libjterm_engine.rlib" \
        -L dependency="$tree/target/release/deps" "$scripts/styled-app-native.rs" \
        -o "$tree/peer"
done
run=(python3 "$scripts/hosted-control-panel.py" --baseline "$work/baseline/peer"
     --candidate "$work/candidate/peer" --cpu "$cpu" --trials 8 --mib 8)
xvfb-run -a "${run[@]}" --ghostty "$ghostty" --libvte "$libvte" \
    --output "$work/peers.json"
xvfb-run -a "${run[@]}" --ghostty "$ghostty" --libvte "$libvte" \
    --match-history --output "$work/matched.json"
"${run[@]}" --suite scroll --transcript --output "$work/anchors.json"
"${run[@]}" --suite commands --tracked --output "$work/commands.json"
"${run[@]}" --suite scroll --case wrap-plain --transcript --columns 400 \
    --output "$work/wide.json"
xvfb-run -a -s '-screen 0 2600x1800x24' "${run[@]}" --suite scroll \
    --columns 182 --rows 50 --match-history --ghostty "$wide_ghostty" \
    --libvte "$wide_libvte" --output "$work/desktop.json"
```

Set `work` to the parent of the two worktrees and `cpu` to an available
logical CPU. The optional `ghostty` and `libvte` executables use the styled
Ghostty and GTK3 Unicode protocols in this directory. The default grid
is 120 columns by 40 rows. Choose 1–400 columns and 1–128 rows with
`--columns` and `--rows`. For external comparisons, build both C adapters
with matching definitions, e.g. `-DPANEL_COLS=182 -DPANEL_ROWS=50`, and
set `wide_ghostty` and `wide_libvte` to those builds. The driver and the
offline verifier both check the reported geometry. The generated input
bytes stay fixed when changing the viewport, so wrap points can move.
`--tracked` enables primary reflow, underline
colors, hyperlinks, command observation and hosted device answers.
`--transcript` also tracks physical row identities, checks both lookup
directions after timing, and includes the identities in the equality gate.

Each adapter runs in a fresh process on a pinned CPU. A discarded run
selects the history depth and captures the reference projection. The
script rotates order and reverses alternate rounds. Rates use median
process CPU time and wall time recorded by each adapter. Jterm measures
feed, Ghostty measures its VT entry point, and GTK3 VTE includes ordered
title completion. Inspect actual and selected history depths separately.
Ghostty's byte limit can retain more than the requested suffix.
With `--match-history` an additional discarded Ghostty run selects the
first budget meeting the requested minimum. Both Jterm binaries then use
Ghostty's observed row count. The GTK adapter uses the same count plus the
40 live rows. The script rejects unstable calibration and excludes a peer
if its actual depth differs. Matching final row counts does not establish
identical byte budgets, intermediate eviction behavior or memory use.

Jterm must match the baseline including cursor wrap state in every case.
For peer comparisons the common fields are cursor, physical row text
without trailing ASCII spaces and nonblank column heads. Ghostty also
exposes style and background records. A mismatch excludes that pair
from the ratios. A disagreement between the GTK3 cursor API and its
independent cursor report stays in the output as a rejected case without
timings. All other adapter failures abort the run. The two continuous
wrap inputs expose the right margin both before and after another graphic.
Use reports only when `complete` is true. These gates do not test rendering,
input latency, internal storage layouts, or complete VT compatibility.

Run `python3 scripts/terminal-performance/check-hosted-panel.py REPORT`
on a JSON report or a ZIP of JSON reports. It regenerates the current
input bytes, checks the schedule, compares the recorded projection digests
and recomputes timing ratios. Replaying the adapters is necessary to
validate the original state observations independently.


### Changing application views and native redraws

Use `--suite edits --tracked` with the Hosted control panel to replay
changing status, colored task lists, space overwrites, mixed-width labels
and progress bars. The inputs target 120 × 40 with no scrolling.
`--suite cursor` keeps the earlier four cursor workloads separate.
Neither changes the historical `all` corpus. The external projection
gate and scheduling rules are the same as the other Hosted suites.

`native-redraw.rs` uses the engine's Ember and Frost host interfaces and
exercises both ordinary and optional grapheme feeds in each process.
The adapter observes callbacks with `black_box` and verifies final text,
wide cells and cursor state. See the [recorded samples and build commands](../../docs/benchmarks/native-and-hosted-redraw-20261217/README.md).


Use `status-redraw.rs` to compare a status line that saves and restores
the cursor with one addressed by two CUP commands. It shares the native
host with `native-redraw.rs` and exercises Hosted and the public scanners.
`frame-status.rs` measures Hosted feed, capture and delta separately
and checks sampled delta reconstruction. The
[paired status measurements](../../docs/benchmarks/status-redraw-20261217/README.md)
include the build, replay commands and results on two logical CPUs.


Use `scroll-feed.rs` to compare Hosted short lines, blank lines,
positioning and frame capture with separate native screen and grid
measurements. The [scroll report](../../docs/benchmarks/scroll-feed-20261217/README.md)
includes a three-build replay of the previous feed regression, two
measurement series and the native archive comparison.

### Application capture reads and GTK pane readback

`observe-panel.py --suite captures` replays the eight existing PTY captures
and checks the same per-packet witness as the synthetic observation panel.
It repeats whole captures up to a minimum of 128 KiB to exercise the longest
read stride. The default suite remains unchanged.

`gtk-pane-readback.py --host PATH --output FILE` launches the
`native_rectangle_probe` example and its PTY witness on a private Xvfb
display. It focuses that process's mapped terminal, calibrates the PTY
to 120 × 40, then runs the existing XTEST to XGetImage measurement.
Use `--library-path` if the probe needs a distinct loader search path.
The default is 30 measured keys after five warmups. The [reader checkpoint](../../docs/benchmarks/visible-and-history-20261217/README.md)
includes paired samples and their limitations.


### GTK refresh and input stages

Use `gtk-pane-readback.py --stage-timing` to join monotonic timestamps for
XTEST injection, PTY input, output and X11 pixel readback. The optional
`--renderer` parameter requests a GTK backend. Verify the actual renderer
independently, since GTK can fall back to Cairo. The default remains Cairo.

`gtk-refresh-panel.py` compares two optimized GTK test binaries containing
the same `measure_style_refresh` test. It measures synchronous buffer
preparation and records text changes, excluding parsing and display.
The [GTK checkpoint](../../docs/benchmarks/gtk-refresh-20261217/README.md)
includes build instructions, renderer diagnostics and paired raw timings.

### NVIDIA GTK rendering and pixel checks

`gtk-gpu-panel.py` runs only the unmapped GTK terminal readback test. It
requires the requested GSK renderer and NVIDIA driver diagnostics, alternates
the two builds, and checks a separate full rebuild against incremental
frames. Pass both JSON reports to `--verify` to compare backend output and
recompute all statistics offline. The [hardware results and replay guide](../../docs/benchmarks/hardware-gsk-20261217/README.md)
include the measured binaries' digests, source delta and raw samples.

For a real PTY round trip use `gtk-gpu-panel.py --pty` on Linux with
`/usr/bin/python3` and two GTK test binaries containing
`view::pty_offscreen::gpu_pty_readback`. This runs six alternating pairs
by default. It measures a short echo, recoloring 16 rows, and changing
one foreground per row. The extra `input_to_frame` interval starts at
runtime input submission and ends at the complete numbered response in
a captured viewport. The default scene probe continues to time the view
and GPU alone. Compare reports from one mode at a time using `--verify`.
The [glyph reuse measurements](../../docs/benchmarks/glyph-reuse-20261217/README.md)
include both hardware backends and a same-binary control.

`gtk-gpu-panel.py --pty --interactive --paired-summary` compares echo,
append, erase and overwrite responses. It records the 1 ms viewport retry
count and actual wait per sample. Wait time is already included in the
input-to-frame interval. The paired summary reports candidate/baseline
median ratios and counts of faster pairs. Use `--paired-summary --verify`
with interactive reports to recompute these values offline. The
[interactive editing reports](../../docs/benchmarks/interactive-edits-20261217/README.md)
include a comparison against the same executable run twice.

Use `--pty --prompt --rotate --trials 8 --paired-summary` for three
edits after a multicolor shell prefix and an append after a prefix with
Han and combining characters. Rotation also works with `--interactive`.
It advances after each AB/BA pair of trials. Eight trials give all four
cases the first position once in each build order. The reports include
the requested rotation. Verification checks it against the observed
case and sample order. See the [styled prompts and scanner comparison](../../docs/benchmarks/styled-prompts-20261217/README.md).

Use `--pty --unicode --rotate --trials 8` to test Han input and erasure,
combining sequences and colored command text. The independent `--fixed`
mode takes a single `--candidate`, `--backend` and fresh `--output`. It
builds the echo scene once and compares full downloads, caller-owned
storage and a smaller top region. It times a second read of each texture
separately. The [Unicode and fixed-scene report](../../docs/benchmarks/unicode-edits-20261217/README.md)
includes the results, controls, measurement limits and replay commands.

### Mapped Wayland input feedback

`gtk-wayland-panel.py` starts a fresh private headless Weston compositor
and a mapped production GTK terminal pane with a controlled PTY child.
Each reply must reach the text buffer before the snapshot can request
its own surface feedback. Timestamps use the compositor's advertised
clock. The probe accepts only the requested NVIDIA backend and clean
process exits. Use `--verify` to recompute one or both saved reports
offline. The [mapped measurements](../../docs/benchmarks/mapped-and-search-20261217/README.md)
give the command, observation boundaries and hardware timing limitations.

For mapped scheduling diagnostics, pass `--refresh-mhz 120000` to
`gtk-wayland-panel.py` for a 120 Hz virtual output. Every reported
interval must match the request to within one nanosecond. The optional
`--split` workload adds a status update and a controlled main-thread pause.
Reports separate the GTK after-paint callback from compositor feedback
and count intermediate preparations. See the [paired scheduling experiment](../../docs/benchmarks/interactive-scheduling-20261217/README.md)
for the exact workload and single-write controls.

Use `--burst` for three input calls before GTK dispatch resumes or
`--stream` for one key followed by 32 status writes and the final reply.
The modes are mutually exclusive with `--split`. Both retain the first
input timestamp and report `last_input_to_presented` separately. The
`batch_work` counters track successful worker captures, replacements
of a pending response and deliveries taken by GTK. See the
[burst and stream comparison](../../docs/benchmarks/live-viewport-20261217/README.md)
for the timing boundaries, raw observations and replay procedure.

## Local candidate checks across the five hosts

Run the candidate from sibling checkouts. Leave the published revisions
and Cargo.lock files intact. `scripts/family-cargo.py` supports private
candidate builds with an effective dependency receipt. It expects an
offline Cargo cache with the locked dependencies and the native system
libraries. From the core root, with a fresh output directory:

```bash
out=$(mktemp -d)
for app in anvil forge ember frost aether-bridge aether; do
    mkdir "$out/$app"
    CARGO_TARGET_DIR="$out/target" python3 scripts/family-cargo.py \
        --candidate-receipt "$out/$app/build.json" "$app" build --release || exit 1
done
```

For a functional X11 run, use Linux with Xvfb, xauth, dbus-run-session,
xdotool, XTEST and DejaVu Sans Mono. Use the executable paths from the
receipts and keep any required helper programs beside their host.
A path must identify the actual window owner, e.g. use wezterm-gui for
WezTerm. Each invocation requires a new result directory.

```bash
p=scripts/terminal-performance
b="$out/target/release"
python3 "$p/family-pixels.py" --output "$out/pixels" --samples 100 --rounds 4 \
    anvil.new="$b/anvil" forge.new="$b/forge" ember.new="$b/ember" \
    frost.new="$b/frost" aether.new="$b/tauri-terminal-lab" \
    xterm="$(command -v xterm)" kitty="$(command -v kitty)" \
    alacritty="$(command -v alacritty)"
```

Add e.g. `anvil.old=/other/anvil` to the same run for paired comparisons.
Each pair of runs reverses order. The first entry rotates after each pair.
Use a multiple of twice the number of entries to balance all positions.
The five request 14 px and 5,000 scrollback rows. Xterm, Alacritty, Kitty
and Ghostty request 11 pt, WezTerm uses its own font defaults. Font raster
sizes and actual histories are not guaranteed identical. The harness checks
the PTY's 120 × 40 grid, host identity, keyboard focus, timestamp ordering
and each color transition. A failed trial stays in summary.json and causes
a nonzero exit. Inspect the per-run setup, application log and measurement.
Keep the temporary profiles private. X11 root readback includes dispatch
and software rendering. It cannot prove scanout, atlas throughput, sustained
output latency or IME behavior. Keep results separate from GPU and Wayland
tests. Use `scripts/native-pty-parallel-smoke.py` with `--require-live-input`
for concurrent streams and `scripts/native-long-history-smoke.py` for scrolling.

On Linux with Mesa software GL, run the following independent correctness
check against a candidate Ember binary. It needs Pillow with XCB support,
Xvfb, xdotool and dbus-run-session.

```bash
python3 -B "$p/ember-glow-compare.py" --binary "$b/ember" --output "$out/glow"
```

This starts two isolated Block sessions with the same binary, script, font
and static wallpaper. Both disable the asynchronous workspace discovery
label. The control sets `EMBER_DISABLE_GLOW_DAMAGE=1`.
The second session must exercise at least one nonempty partial redraw.
The check sends real keys to advance the foreground PTY through twelve
states including insertion, deletion, wrapping, recoloring, clearing and a
window resize. It compares every RGB pixel of the settled Xvfb images and
verifies that deleting a suffix restores the previous frame. The new output
directory holds PNG files, hashes, differing pixel counts, scissor sizes
and process cleanup records. Use a fresh directory for every attempt.
This check measures settled images only. Run the latency and scrolling
probes separately with motion enabled.

For engine comparisons build the same `actual_frame_replay` example in
two clean checkouts with separate target directories. For each checkout:

```bash
cargo build --locked --release --manifest-path crates/jterm_engine/Cargo.toml \
    --example actual_frame_replay
```

Set BEFORE and AFTER to the two absolute executable paths. Run
`python3 scripts/terminal-performance/paired-replay.py "$BEFORE" "$AFTER" --output comparison.json`.
Repeat with `--receiver` and a fresh output path for the live receiver.
Six committed recordings run at three packet/grid settings. Full verification
precedes timing. Any witness mismatch, missing/reordered packet, changed
patch count or retained size invalidates a comparison. Each case discards
one warm-up pair. The default ten timed pairs alternate order. Feed,
capture, delta and apply times exclude rendering. Preserve the raw samples
and repeat on an idle machine before interpreting a change.

For the session index, run
`cargo run --locked --release --example session_search_baseline -- --verify`
in each checkout with the same example source and compare stdout byte for
byte. Only then compare runs without `--verify`. All catalog entries are
synthetic. The ten query cases reuse one immutable index, and timings do
not include disk scanning. On non-Linux systems thread CPU time is unavailable
and the CSV column contains zeros.

### Mixed-script history while output continues

For a private foreground command in Aether, use the explicit command tab. The
integrated Block and Chat tests still need jsh. Do not combine their numbers
with the command tab. These tests inspect X11 pixels and the PTY's marker
stream. The final edge marker must be visible before paging. The optional
anchor trace checks intermediate screenshots after another 24 output lines.
Repeated wheel trials inspect the same numbered row and reject reversals.

```bash
history=scripts/native-long-history-smoke.py
for app in anvil forge ember frost; do
    python3 "$history" "$app" block --direct --binary "$b/$app" \
        --output "$out/$app-history" --workload mixed --lines 10000 \
        --trace-anchor --wheel-trials 2 || exit 1
done
python3 "$history" aether execute --binary "$b/tauri-terminal-lab" \
    --output "$out/aether-history" --workload mixed --lines 10000 \
    --trace-anchor --wheel-trials 2
```

Inspect the entire result, including skipped checks, frame counts and
teardown. A screenshot gap may miss a short excursion. A successful trace
does not guarantee that the monitor displayed every frame.

For a separate X11 regression test, queue the end of a captured drag over
the input strip. The private probe pauses only its own frontend after the
third move, waits for the child to stop, then sends moves four through eight
and releases the mouse before resuming the child. Inspect
`drag-latest.batch.positions` and the last decoded row of each sample.
Only the original check starting at 400 ms can pass. A late arrival at the
live edge stays a failure. Keep these runs separate from ordinary scrolling.

```bash
python3 scripts/native-cli-reading-smoke.py frost block --direct \
    --binary "$b/frost" --output "$out/frost-queued-drag" \
    --workload mixed --queue-drag-tail
```

Each additional `--wheel-trials` measurement tracks the same numbered row
after 400 ms of idle time. The 720 ms deadline starts before dispatch.
Only X11 reads completed strictly before that deadline contribute positions.
An overrun is recorded in `late_read`. On failure, `wheel_trials.trials`
keeps prior completed trials and `wheel_trials.failure` identifies the failed
trial. If sampling began, inspect its `trace` and `longest_gap_ns` before
attributing a delay to the application. No median is reported for an
incomplete set.

When the Codex summary occupies the top half of the Aether command
tab, the probe selects "Use original terminal" in the fixed-size test
window. It requires the numbered markers to move into the top half and
the final edge to remain visible. The initial edge time excludes this UI
transition. A change to the command header may require recalibrating the
button position. A run here says nothing about integrated jsh startup.

For Frost the history probe defaults to Tiny Skia. To compare a separate
Mesa software Vulkan run, set LVP_ICD to the installed Lavapipe ICD JSON
file. Keep each renderer's results and executable hashes separate.

```bash
VK_DRIVER_FILES="$LVP_ICD" WGPU_BACKEND=vulkan \
    python3 "$history" frost block --direct --frost-renderer wgpu \
    --binary "$b/frost" --output "$out/frost-lavapipe" \
    --workload mixed --lines 10000 --trace-anchor --wheel-trials 2
```

The requested backend is an input parameter. Confirm the GPU driver and
whether it is software separately before comparing results. For the X11
key probe set ICED_BACKEND=wgpu alongside the same two environment settings.

## Unicode projection against libvte

Use a fresh output directory and an available CPU. This example assumes Linux,
GTK 3, vte-2.91 headers, an X11 display provided by Xvfb, and a checkout with
locked Cargo dependencies. Run from the jterm_core root.

~~~sh
set -eu
out=$(mktemp -d)
tools=scripts/terminal-performance
export CARGO_TARGET_DIR="$out/target"
cargo build --release --locked --manifest-path crates/jterm_engine/Cargo.toml
rustc --edition=2021 -O "$tools/libvte-unicode-native.rs" \
    --extern jterm_engine="$CARGO_TARGET_DIR/release/libjterm_engine.rlib" \
    -L dependency="$CARGO_TARGET_DIR/release/deps" -o "$out/native"
cc -O2 "$tools/libvte-unicode-peer.c" $(pkg-config --cflags --libs vte-2.91) \
    -lutil -o "$out/vte"
cpu=$(python3 -c 'import os; print(min(os.sched_getaffinity(0)))')
for profile in vte default
do
    xvfb-run -a python3 -B "$tools/libvte-unicode-compare.py" \
        --jterm "$out/native" --libvte "$out/vte" --cpu "$cpu" \
        --mib 1 --trials 2 --profile "$profile" --output "$out/$profile.json"
done
~~~

The default profile deliberately differs on column allocation and history.
The comparator returns 1 on differences and saves both observations. Inspect
the status and all workloads, including negative receipts. The VTE profile
uses the same payloads and strict comparison of cursor, row text, nonblank
heads and retained row counts. It subtracts the 40 visible rows from VTE's
ring capacity to obtain the saved-row limit. Both actual arguments are in
the report. No rows are removed from either observation. See the
[engine notes](../../crates/jterm_engine/README.md#unicode-profiles-and-history)
for the implications of retaining cleared screens. This component check
does not measure GUI glyph quality or interactive latency.

## Unicode cursor reports from all five applications

Run from the jterm_core root on Linux with Python 3.10+, Xvfb, xauth,
dbus-run-session and DejaVu Sans Mono. Use the actual application binaries
and their companion executables from the candidate builds. Use Ember's
`native-rich-pango` and Frost's `native-grapheme-stable` default features.
Each application and profile gets a private home, X server and D-Bus session.

~~~sh
tools=scripts/terminal-performance
b=/path/to/target/release
out=$(mktemp -d)
python3 -B "$tools/family-unicode.py" --output "$out/cursors" \
    anvil="$b/anvil" forge="$b/forge" aether="$b/tauri-terminal-lab" \
    ember="$b/ember" frost="$b/frost"
~~~

Supply any subset of applications and a fresh output path. Both profiles run
by default. Select one with `--profile default` or `--profile vte`. The runner
clears inherited `EMBER_EXPERIMENTAL_NATIVE_GRAPHEMES`,
`FROST_NATIVE_GRAPHEME_PROFILE` and `JTERM_UNICODE_PROFILE` values before
setting `JTERM_UNICODE_PROFILE=vte` for the VTE trials.

The foreground PTY child first requests a cursor report on an empty
line and waits for a stable size. Initial window layout can resize a temporary
80 × 24 PTY. A grid change during any of the fifteen measured probes still
fails the trial. Both profiles receive the same fifteen probes.
Each starts in column one and requests a cursor report with CSI 6 n.
The probes cover ASCII, CJK plus a combining mark, a ZWJ emoji, a flag,
a variation selector, an overlong joined cluster, a keycap without and
with VS16, a joined emoji with a skin tone modifier and a family emoji.
Three probes place digit, hash and star keycaps between spaces
after CJK text. They also check a combining mark on the following space
and a joined emoji followed by an accented letter.
The final two probes send all ten digit keycaps followed by hash and star
keycaps, each separated by a single space. The second adds a combining
acute accent to the trailing space and repeats it twice with CSI 2 b.
The expected one-based columns are `4 4 3 3 3 10 2 3 3 3 9 10 13 42 44` by default
and `4 4 5 3 2 54 2 2 7 9 8 9 16 30 32` with VTE widths.
The probe requires at least 55 columns to avoid right-edge wrapping.
These checks cover cursor placement only. Rendering, copy, scrollback and
comparison with a running libvte instance need separate tests.

Use `--right-edge` with a separate output directory to run three margin
probes. Before measurement the child moves to row and column 9999 with
CUP and reads the clamped cursor position. Two consecutive rounds must
agree with the same PTY grid of at least 8 columns and 2 rows. A resize
during measurement fails the run and leaves the raw report on disk.
At the last column, U+231A followed by VS15 and X should end at (2, 2)
by default or (2, 4) with VTE widths. Without VS15 both should end
at (2, 4). From column one the VS15 sequence should end at (1, 3)
and (1, 4) respectively. All coordinates are one-based (row, column).

Read `summary.json` and each `<app>-<profile>/receipt.json` for the binary
digest, raw response bytes in hex, expected and observed columns, errors
and cleanup status. A failed launch, malformed reply, mismatch or incomplete
cleanup causes a nonzero exit. Other trials still run. Inspect the sibling
`<app>-<profile>.log` and the trial's `application.log` for startup failures.
Run the display-free tests with `python3 -B "$tools/test_family_unicode.py"`.
