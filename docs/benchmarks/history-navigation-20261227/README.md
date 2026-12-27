# Short history queries and GTK navigation, 27 December 2026

The engine can use an exact set of bytes to exclude a window even when
the query shares a leading UTF-8 byte with text in that window. If every
byte is present, the filter still needs trigram evidence or a normal scan.
The existing 512 entries fit within the same 104 KiB limit. Repeated row
suffixes only need to contribute their bytes once.

## Search CPU time

Each cell is the median of 32 process totals in milliseconds of thread
CPU time. Each process starts with a fresh terminal. The first query in
each corpus builds hints, and later queries can reuse them. Timings cover
the public history cursor through the first match or exhaustion. They
exclude populating the archive.

| Corpus and queries | Before | Updated | Change |
| --- | ---: | ---: | ---: |
| Mixed, first short query | 3.640 | 3.704 | +1.7% |
| Mixed, next 24 short queries | 13.635 | 1.095 | −92.0% |
| Styled, first short query | 3.784 | 3.938 | +4.1% |
| Styled, next 24 short queries | 13.995 | 1.144 | −91.8% |
| Mixed, next 33 general queries | 3.003 | 2.942 | −2.0% |
| Styled, next 33 general queries | 3.077 | 2.966 | −3.6% |

The short series starts with 界. Later inputs include Han characters,
three-letter codes, punctuation, accented letters and combining marks.
The first query incurs some extra work. The larger gain depends on
looking for several short terms in the same archive. The general,
stationary and appending workloads showed smaller changes in both
directions. For example, the last 17 searches during repeated-line
appends took 1.425 and 1.528 ms (+7.2%). The host was shared and busy.
Treat the small differences as observations for this run.

Both release binaries used the same
[history operation fixture](../../../crates/jterm_engine/examples/history_operation_baseline.rs)
on Linux x86-64, Rust 1.96, Intel Core Ultra 7 270K Plus, logical CPU 5,
nice level 10. The reference was `c9295f52`. The updated binary included
the search changes in this tree. Each arm ran first 16 times. All 370
rows per pair agreed on every field except the two clocks, including
the query, extent, step count, result offsets and text. The
[archive](measurements.zip) records the common fields once, the binary
digests and both clocks for every observation.

Run from this directory to read the included results. For a fresh
comparison build `history_operation_baseline` with `cargo build --locked
--release --example history_operation_baseline` in each engine directory.
Choose a logical CPU available to both processes.

```sh
python3 compare.py
nice -n 10 taskset -c 5 python3 compare.py --pairs 32 \
  --before "$BEFORE" --after "$AFTER" --file local.zip
python3 compare.py --file local.zip
```

## GTK history navigation

The view returns control to the main loop at each search step. A ready
idle source replaces a fixed one-millisecond timer. In the 4,096-row
missing-literal test the median wall time went from 74.67 to 6.11 ms
on the first query and from 66.92 to 0.22 ms on subsequent queries.
This is the elapsed time in a GTK test process through completion of the
search. It excludes drawing a frame. The timing includes the effects of
the engine and the view together.

The [timings in execution order](gtk-search.csv.gz) cover 15 alternating
process pairs without CPU affinity, GTK 4.14.5, Xvfb, Cairo and debug test
profiles. Each process made seven queries. The repeat statistic uses the
median of the last six. To measure the older code, port the same test and
its setup helpers to the reference tree, using its original
`view.search(Rc::downgrade(pane), true)` call to start each new search.
Run from the repository root with the display isolated from other GTK tests.

```sh
xvfb-run -a env GTK_A11Y=none GSK_RENDERER=cairo GDK_BACKEND=x11 \
  G_DEBUG=fatal-warnings cargo test --locked \
  --manifest-path crates/jterm_gtk_view/Cargo.toml --lib \
  history_search::tests::missing_literal_yields_and_scans_the_entire_allowance \
  -- --exact --ignored --nocapture --test-threads=1
```

A second test selects 63 more matches on an unchanged page. The view
updates only the selection. Clearing, editing or replacing the displayed
text invalidates this reuse. Revisiting a result checks that the original
source is still valid, including after scrolling, history eviction,
backfill or a clear.

## Small viewport scrolls

After a viewer drops its previous page, the history cache can move up to
eight rows in either direction without allocating a new row list. It
decodes only the rows entering the window. An active viewer can still
hold a page while the next is delivered. Such readers keep their exact
snapshot. When the incoming edge exceeds the byte budget, the caller
receives the requested page and the old cache stays in place.

The [raw observations](viewport.csv.gz) cover 32 alternating pairs using
the same public fixture against the engine immediately before and after
this cache change. The fixture checks rows, cluster text and selection
against independently materialized pages before timing. Each table cell
below shows median thread CPU nanoseconds per page request, before → after,
at 40 rows with the previous page released.

| Input | One row | Three rows | Eight rows |
| --- | ---: | ---: | ---: |
| ASCII | 844 → 151 | 915 → 321 | 1116 → 636 |
| Wide and combining | 1307 → 311 | 1682 → 778 | 2625 → 1844 |
| Styled | 1028 → 328 | 1470 → 848 | 2560 → 2046 |

The clock covers the engine's page read, one sampled cell and release of
the previous page. GTK preparation and GPU rendering are separate. The
CSV includes delivered bytes and the sampled-cell checksum. Both agreed
for all 90 cases in every pair. With the previous page held, one-row
results ranged from −0.5% to +2.0% over the three sizes and three inputs.

Full-page jumps showed considerable sensitivity to earlier operations.
For 128 styled rows the mixed run took 32.2 → 41.6 µs per page with the
previous page released. For 128 ASCII rows it took 18.4 → 9.3 µs. A second
[check](jump-summary.csv) only ran the jump loop, starting a fresh process for each corpus
and height, with 640 requests per arm and 12 paired trials. Changes in
that check ranged from −2.5% to +2.5% at 40 and 128 rows. Full jumps keep
the original materialization path. The conflicting observations leave
the impact on jumping between distant pages uncertain. Only the medians
are available for the isolated run.

To rerun the mixed workload on Linux, build the same current example in
both engine trees. Compare the median of `thread_cpu_ns / iterations` for
each combination of corpus, row count, delta and whether a previous page
remains held. The example accepts `--smoke` for a short functional check.

```sh
cargo run --release --locked --manifest-path crates/jterm_engine/Cargo.toml \
  --example history_operation_baseline -- --viewport-scroll
```

## GTK scroll preparation

The view can prepare one entering row and its newline with one buffer
insertion. Recent shapes from an unchanged archive layout are available
when the user scrolls back. The test visits 30-row pages, moving a single
row at a time. Span 1 reverses immediately. Span 30 travels 30 steps
before changing direction.

| Input | Span 1, µs per move | Span 30, µs per move |
| --- | ---: | ---: |
| Plain | 11.1 → 8.3 | 11.1 → 8.3 |
| Dense styles | 80.6 → 13.9 | 88.9 → 63.9 |
| Wide text | 55.6 → 11.1 | 58.3 → 44.4 |
| Combining marks | 200.0 → 152.8 | 275.0 → 216.7 |

The [raw results in execution order](gtk-scroll.csv.gz) come from nine alternating pairs of
test processes with the same engine, on logical CPU 5 under Xvfb and
Cairo. Only the GTK scroll implementation differed. Each median uses
three batches of 360 moves per process after a warmup. The Linux
`/proc/thread-self/schedstat` CPU clock was coarse on this host. One
millisecond per batch is 2.8 µs per move, so small changes are uncertain.
All batches returned to the starting text. Buffer insertions went from
720 to 360 in each batch. This measures preparation of captured pages
without presentation or GPU work. For a comparison with the older view,
use the current test and fixture helpers in both builds.

```sh
xvfb-run -a env GTK_A11Y=none GSK_RENDERER=cairo GDK_BACKEND=x11 \
  G_DEBUG=fatal-warnings CARGO_PROFILE_TEST_OPT_LEVEL=2 \
  CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_INCREMENTAL=false \
  CARGO_PROFILE_TEST_CODEGEN_UNITS=16 cargo test --locked \
  --manifest-path crates/jterm_gtk_view/Cargo.toml --lib \
  view::repaint_probe::archive_scroll_preparation_cost \
  -- --exact --ignored --nocapture --test-threads=1
```

## Recent command menus

This separate workload reads the command JSONL index into a menu. Small
menus compare up to 16 entries directly. During a run of duplicates, the
reader tries the command field first, up to 4 KiB of JSON. It can discard
an older duplicate only after a newer record has passed validation. Every
entry returned to the caller still goes through complete decoding. The
4 MiB read limit, command safety rules and compaction policy are unchanged.

| Synthetic input | Limit | Before, µs | Updated, µs |
| --- | ---: | ---: | ---: |
| 2,600 distinct commands | 5 | 1.43 | 0.72 |
| 2,600 distinct commands | 2,000 | 625.72 | 388.05 |
| 52,000 records, ten commands | 2,000 | 3,748.53 | 1,683.67 |
| Repeated commands with escaped quotes | 2,000 | 5,633.63 | 3,401.98 |
| Distinct quoted Unicode commands | 2,000 | 743.27 | 624.00 |

The [fixture](recent.rs) uses an in-memory cursor, so the clock excludes
opening the index and waiting on storage. The [observations](recent.csv.gz)
include all 18 inputs at three limits, with ten process pairs in balanced
order on logical CPU 5. Within each pair the rows follow the order of
execution. For each case take the median of
`thread_cpu_ns / reps` and divide by 1,000. Output counts and serialized
record checksums agreed across all runs. Separately, the
[differential test](check-recent.rs) generated 8,000 in-memory files with
malformed, reordered, escaped and truncated entries. Menu results matched
both the old reader and an independent full-record scan. Compaction also
agreed with that scan.

To repeat, use a checkout with the root Cargo dependencies cached. Run
the same fixture from each repository root. The script builds
a temporary crate with the checkout's reader and input validation, using
a copy of the root lock. No user command files are read. The second
command also needs commit `c9295f52` available in local Git history.

```sh
nice -n 10 taskset -c 5 bash docs/benchmarks/history-navigation-20261227/run-recent.sh
bash docs/benchmarks/history-navigation-20261227/run-recent.sh --verify
```
