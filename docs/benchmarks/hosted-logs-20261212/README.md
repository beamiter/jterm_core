# Scrolling mixed logs in Hosted terminals, 12 December 2026

The change from `d3121040` to `e07c157c` improved all 15 synthetic
log streams on both tested core types. The most consistent gains came
from alternating styles, fixed-width decimal fields and colored rows
with a numeric prefix. Ghostty still led on four inputs mixing one
colored row with four unrelated plain rows and on `variable-lines`,
where both the text and the line length change.

## Results

Each entry below compares median throughput in MiB per process CPU
second. The ratios are geometric means across the eligible inputs.
The paired counts compare measured CPU time in the same trial.

| Profile | Logical CPU | Comparison | Higher medians | Faster pairs | Ratio |
| --- | ---: | --- | ---: | ---: | ---: |
| Native, repeat | 10 | Previous Jterm | 15/15 | 239/240 | 3.390× |
| Native | 26 | Previous Jterm | 15/15 | 120/120 | 3.568× |
| Native, repeat | 10 | libghostty-vt | 10/15 | 160/240 | 1.313× |
| Native | 26 | libghostty-vt | 10/15 | 80/120 | 1.322× |
| Native, repeat | 10 | GTK3 VTE | 2/2 | 32/32 | 2.925× |
| Native | 26 | GTK3 VTE | 2/2 | 16/16 | 2.813× |
| Transcript | 10 | Previous Jterm | 15/15 | 120/120 | 3.419× |
| Transcript | 26 | Previous Jterm | 15/15 | 120/120 | 3.544× |

On the shared performance core (CPU 10), the first eight trials had a
median absolute deviation of up to 35.1% of an engine's median CPU time.
They gave ratios of 3.590×, 1.380× and 2.875× against the same three
baselines. We repeated the **entire** native series on that core for 16
trials with the same binaries, inputs and saved depths. The maximum
deviation fell to 2.2%, and the same ten inputs still beat Ghostty.
The table uses that repeat and the original eight trials on the
efficiency core (CPU 26). Both runs are in the archive.

### Native profile

The grid has 120 columns and 40 visible rows. The saved count is the
observed number of additional rows. The two groups of four columns
give Jterm before and after, libghostty-vt and GTK3 VTE, respectively.

| Stream | Saved | Before 10 | After 10 | Ghostty 10 | VTE 10 | Before 26 | After 26 | Ghostty 26 | VTE 26 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `mixed-1-1` | 506 | 450.5 | 605.6 | 246.2 | — | 267.1 | 368.4 | 160.3 | — |
| `mixed-5-1` | 575 | 382.7 | 607.1 | 658.0 | — | 208.6 | 344.4 | 398.7 | — |
| `mixed-1-2` | 567 | 132.4 | 661.3 | 323.2 | — | 81.9 | 448.8 | 212.2 | — |
| `mixed-5-2` | 462 | 273.2 | 555.3 | 766.3 | — | 145.7 | 315.2 | 457.8 | — |
| `mixed-1-4` | 627 | 108.2 | 599.9 | 327.4 | — | 67.5 | 401.2 | 210.1 | — |
| `mixed-5-4` | 603 | 279.9 | 549.4 | 817.6 | — | 143.3 | 295.3 | 471.7 | — |
| `mixed-1-8` | 667 | 103.7 | 534.5 | 318.8 | — | 64.8 | 364.6 | 202.4 | — |
| `mixed-5-8` | 615 | 272.8 | 508.8 | 804.5 | — | 136.5 | 277.6 | 457.9 | — |
| `prefix-no-reset` | 611 | 80.5 | 416.8 | 309.3 | — | 48.5 | 265.4 | 194.3 | — |
| `prefix-compact` | 591 | 117.0 | 585.7 | 285.6 | — | 70.6 | 390.4 | 179.3 | — |
| `prefix-explicit` | 712 | 125.0 | 608.2 | 288.6 | — | 76.6 | 389.0 | 178.1 | — |
| `variable-lines` | 588 | 106.1 | 408.1 | 538.6 | 140.8 | 69.3 | 239.8 | 326.0 | 87.4 |
| `variable-pen` | 494 | 115.6 | 359.7 | 266.5 | 121.8 | 75.2 | 226.7 | 166.2 | 78.6 |
| `rotating-sixteen` | 530 | 107.3 | 543.3 | 333.5 | — | 66.3 | 352.5 | 193.7 | — |
| `variable-number` | 450 | 95.6 | 497.7 | 355.1 | — | 53.3 | 320.2 | 217.3 | — |

`mixed-S-N` emits a colored line every S rows and cycles among N
different messages. All streams contain 512 lines per input block.
The two prefix reset spellings are `ESC [ m` and `ESC [ 0 m`. The
third prefix stream leaves color active on the next row. The last four
streams vary printable text, RGB foreground, a cycle of 16 numbered
messages, and a trailing five-digit field.

A dash indicates a rejected comparison. In 13 streams VTE reported
different nonblank character heads, including a joined emoji split
across columns. All three engines agreed on the common fields in the
two other streams. Those two inputs alone cannot establish relative
Unicode performance.

### What the measurements cover

The Intel Core i9-14900K host ran Linux x86-64. Both Jterm release
libraries used Rust 1.97.1 with a common adapter compiled at optimization
level 3. Each fresh process was pinned to the indicated logical CPU and
received at least 8 MiB per trial in 4096-byte chunks. The harness rotates
the engine order and reverses alternate rounds. It calibrates Ghostty's
final saved depth with a minimum of 360 rows and checks that each adapter
retains that many. Equal final depth does not imply equal allocation or
eviction behavior throughout the stream.

Jterm and libghostty-vt 1.1.1-dev+90c6085 use synchronous grapheme-aware
feeds. GTK3 VTE 0.84.1 uses a realized Xvfb widget and an ordered GLib
completion barrier. The common checks compare the cursor, dimensions,
physical rows with trailing ASCII spaces trimmed and the column of each
nonblank character head. The Jterm and Ghostty comparison also checks
styles of nonblank cells, styled blanks and background columns. The
Jterm pair must match all adapter output, including pending wrap.

The transcript runs compare just the two Jterm builds at a fixed depth
of 360 saved rows, with primary reflow, underline colors, links, command
observation, device responses and row identities enabled. Both directions
of the row lookup are checked outside the timer. These controls measure
ingestion. They do not measure rendering, interaction latency or a
general ranking of terminals.

## Correctness and reproduction

The [Vim checkpoint results](vim.json.gz) compare the same nine
[recorded prefixes](../hosted-archive-20261212/vim-checkpoints.json)
through the TUI adapter with window updates enabled. All nine match
between engines on the common text and cursor projection, with zero
unsupported events for Jterm. Window title save and restore require
that configuration. The TUI comparison does not check pixels or styles.

The engine also compares the optimized dispatcher to scalar input
after every fragment, including decorated lines, changed widths, edits
while earlier frames are held, history metadata, compressed bytes and
the retained byte count. The extended release run checked 99,907
packets in 5,000 deterministic sequences. The ordinary test runs 32
sequences.

```bash
JTERM_REPLAY_CASES=5000 cargo test --locked --release \
    --manifest-path crates/jterm_engine/Cargo.toml --lib \
    replay_mixed_sequences_match_scalar -- --nocapture
python3.12 scripts/terminal-performance/check-hosted-panel.py \
    docs/benchmarks/hosted-logs-20261212/measurements.zip
```

The [raw reports](measurements.zip) include engine and script hashes,
input digests, comparison fields, the complete schedule and trial
samples. The archive SHA-256 is
`26f8dfdd249061e35709065eb35bd62d59c2abe13093dc1ba1e43a32bed51331`.

Build the adapters using the
[hosted control instructions](../../../scripts/terminal-performance/README.md#hosted-ingestion-controls-and-transcript-anchors)
at `e07c157c`, with the baseline and candidate libraries above.
Run the following from the repository root. Use 8 trials for both CPUs
and 16 for the native repeat on CPU 10. Use distinct output paths for
each run.

```bash
panel=(python3.12 scripts/terminal-performance/hosted-control-panel.py
       --suite logs --cpu "$cpu" --mib 8
       --baseline "$work/baseline/peer" --candidate "$work/candidate/peer")
xvfb-run -a "${panel[@]}" --trials "$trials" --ghostty "$ghostty" \
    --libvte "$libvte" --match-history --output "$work/logs-$cpu-$trials.json"
"${panel[@]}" --trials 8 --transcript --output "$work/transcript-$cpu.json"
```
