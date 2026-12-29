# Live log searches, APNG scanlines, Quick Open and combining marks

The baseline for this round is [Round 16](round-16.md) at `2a5997f`.
Comparisons used Rust 1.101.0 on shared Linux x86-64 hardware.
Each pair ran on the same logical CPU in alternating order. The baseline
used the new fixtures with the original library code. Tables report
median thread CPU times. Compare within each row. These workloads
exclude GUI rendering.

## Log search during output

Appending a row shifts the 64-row search windows relative to the cached
index. A query ending in `2` could continue into a newer row starting
with `2026`. Once the index rules out an interior match, the engine checks
the [physical wrap flag](../../../crates/jterm_engine/src/terminal/history_view.rs)
at the shifted boundary if a suffix could still match. A hard line break
rules out that continuation. Soft wraps keep the ordinary scan.

The example holds 32,000 timestamped rows. The rolling case appends one
line and evicts one before each query after the first. The static case
leaves the archive unchanged. The table gives median per-run sums over
24 pairs on logical CPU 4 after a warm-up pair. The binary includes
both changes to the engine. All 24 rows per pair agreed apart from
the clocks.

| Queries | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Rolling, six misses ending in `2` or `202` | 5.089 | 1.679 | 24/24 |
| Rolling, `errno=2` alone | 0.947 | 0.046 | 24/24 |
| Rolling, `status=202` alone | 0.660 | 0.733 | 6/24 |
| Rolling, three other warm misses | 0.829 | 0.776 | 16/24 |
| Rolling, two hits | 0.970 | 0.966 | 12/24 |
| Rolling, all 12 queries | 8.352 | 4.777 | 24/24 |
| Static, six misses ending in `2` or `202` | 2.610 | 2.600 | 12/24 |
| Static, all 12 queries | 5.020 | 4.972 | 15/24 |

The largest consistent gains came from misses at shifted boundaries.
Some individual misses such as `status=202` still cost more. In two
earlier runs with the search change alone, total rolling search time
fell by 42.1% on CPU 3 and 46.7% on CPU 4. Timings for the two hits
varied from 2.657 to 3.169 ms on CPU 3 (16/32 faster) and from 1.017
to 0.879 ms on CPU 4 (19/24 faster).

```sh
cd crates/jterm_engine
cargo test --locked --lib history_search
cargo run --locked --release --example history_operation_baseline -- --rolling-log-series
```

## Full-frame APNG blending

For full-canvas `Over` frames the [decoder](../../../crates/jterm_media/src/apng.rs)
checks both foreground and retained background before blending a run
of identical scanlines once. It copies the result into the following
rows. Images narrower than 16 pixels keep the single pass. The decoder
still charges the entire frame against the byte budget.

Each of the first five RGBA8 clips has 64 frames of 512 × 256 pixels.
Every clip retains 32 MiB. A local timing harness decoded once to compare
pixel and delay digests, then averaged two in-memory decodes including
frame release. The table gives medians over nine pairs of processes.
The example below reports the pixel hash and peak RSS.

| Clip | Earlier (ms) | Updated (ms) | Faster pairs |
| --- | ---: | ---: | ---: |
| Identical rows (`dense`) | 296.193 | 58.084 | 9/9 |
| Eight-row bands (`strips`) | 286.287 | 90.436 | 9/9 |
| Varying rows (`varied`) | 300.584 | 296.954 | 3/9 |
| Same foreground over different backgrounds (`backdrop`) | 303.015 | 309.505 | 2/9 |
| Opaque rows (`opaque`) | 77.772 | 69.110 | 6/9 |
| Large replacement (`source`) | 59.456 | 55.993 | 5/9 |
| Sparse overlays (`sprite`) | 10.805 | 11.329 | 4/9 |

A repeated foreground with a changing background incurs comparisons
without saving any blends. The `backdrop` median rose by 2.1%.
A separate differential check compared 4,096 generated RGBA8 and
RGBA16 animations with an independent compositor. All 49,152 frames
and delays agreed. A separate unit test changes only the last pixel of
each affected row, including RGB values hidden by zero alpha.

```sh
cd crates/jterm_media
cargo test --locked --lib apng
cargo test --locked --test apng
cargo build --locked --release --example apng_patch
for clip in dense strips varied backdrop opaque source sprite; do
  target/release/examples/apng_patch encode "$clip" rgba8 "/tmp/$clip.png"
  target/release/examples/apng_patch measure "/tmp/$clip.png"
done
```

## Quick Open ranking

Once the [picker](../../../src/vim9_project.rs) has enough results, it
compares a candidate's best possible path score with the last retained
row. That comparison includes the length and alphabetical order of the
display path. If the path cannot win, only a better filename match can
move the candidate into the list. Exact names outrank subsequences,
which outrank matches found only in the path. Even an exact name still
has to match the display path. For example, a project snapshot can
supply a different display name.

The [score bound](../../../src/picker_query.rs) applies to queries of
1–16 Unicode scalars on paths shorter than 2,048 bytes. Only a match
at the first character can earn the extra starting bonus. The picker
allows that bonus whenever the first UTF-8 bytes agree after ASCII
case folding. Other queries retain the existing scorer.

The fixtures were the 5,468 paths in `2a5997f` in Git tree order and the
two [20,000-file snapshots](../../../src/vim9_benchmarks.rs). A local
optimized harness compiled the picker and snapshot matching code in
isolation. It warmed each query, checked the number and order hash of
up to 24 results, and averaged three calls per process. All 46 queries
agreed across both versions. The table shows selected medians from 31
pairs on logical CPU 4 after a warm-up pair.

| Snapshot | Query | Earlier (µs) | Updated (µs) | Faster pairs |
| --- | --- | ---: | ---: | ---: |
| Git tree | `s` | 664.4 | 81.9 | 31/31 |
| Git tree | `src/` | 862.8 | 59.6 | 31/31 |
| Git tree | `src/t` | 967.9 | 823.7 | 28/31 |
| Git tree | `mod.rs` | 252.1 | 261.2 | 12/31 |
| Git tree | `no-hit` | 394.2 | 397.1 | 17/31 |
| Large | `main.rs` | 386.5 | 127.8 | 31/31 |
| Large | `runtime` | 1,918.3 | 456.0 | 31/31 |
| Large | `src/cmd` | 703.5 | 739.8 | 13/31 |
| Large | `worker` | 2,851.7 | 2,971.3 | 12/31 |
| Multilingual | `数据` | 1,784.2 | 198.2 | 31/31 |
| Multilingual | `工作区` | 1,100.9 | 758.3 | 30/31 |
| Multilingual | `工作区模块数表` | 3,456.1 | 3,524.5 | 12/31 |

The largest gains came when early paths set a high cutoff. The extra
comparison can cost time if many later paths still need a score. The
`src/cmd` median rose 5.2%. In a second set of 21 pairs on logical
CPU 1 the same four queries `s`, `src/`, `runtime` and `数据` (multilingual)
improved in at least 20 pairs each. Other medians varied substantially
under concurrent builds.

A separate check generated 128 snapshots of 144 paths. It compared
589,824 scores against fresh Skim 0.3.7 matchers, including long paths
around the linear fallback, Unicode, mixed case and mismatched display
names. Sorting every hit gave the same output as the picker in all
36,864 comparisons across 32 queries and nine limits.

The repository replay reports wall time. The ignored benchmarks exercise
the generated snapshots through the complete library.

```sh
git ls-tree -rz --name-only 2a5997f | cargo run --release --locked --example project_picker -- s src/ src/t mod.rs no-hit
cargo test --locked --release --lib project_picker -- --ignored --nocapture --test-threads=1
```

## Combining marks

The [Hosted terminal](../../../crates/jterm_engine/src/terminal.rs)
can now write ordinary ASCII between marked letters in the same batch.
After attaching combining marks to a letter, it looks for at least two
more marked letters in the next 32 columns of the row. Only those
letters need cluster annotations. The batch stops at its final marked
letter so the next input can extend that cluster. The ordinary writer
still handles trailing text such as a digit that may start a keycap.

The [example](../../../crates/jterm_engine/examples/unicode_operation_baseline.rs)
repeats each sample up to 4 KiB of visible UTF-8 text on a 40 × 120
terminal. The cold feed uses a new terminal. The warm feed follows a
clear and cursor reset. Each process ran 100 samples per corpus. The
table gives medians of process medians across 12 pairs on logical CPU 4,
with both engine changes enabled. Exact copy and frame reuse checks
passed. All non-timing fields matched.

| Input | Cold, earlier → updated (µs) | Warm, earlier → updated (µs) | Faster pairs, cold / warm |
| --- | ---: | ---: | ---: |
| Spaced marked letters | 67.493 → 29.577 | 66.349 → 29.310 | 12 / 12 |
| French prose with decomposed accents | 50.897 → 32.972 | 51.209 → 32.296 | 12 / 12 |
| Adjacent marked letters | 26.511 → 27.374 | 26.723 → 27.324 | 0 / 0 |
| Sparse marked letters | 14.582 → 14.541 | 14.191 → 14.200 | 8 / 6 |
| French prose with precomposed accents | 14.914 → 15.430 | 14.387 → 14.908 | 0 / 0 |
| ASCII code | 2.843 → 2.819 | 2.916 → 2.844 | 6 / 11 |
| Chinese | 19.264 → 19.836 | 18.464 → 19.087 | 0 / 0 |
| Emoji variants | 122.780 → 123.039 | 122.402 → 121.717 | 3 / 9 |
| Emoji with joiners | 20.565 → 20.714 | 19.851 → 19.630 | 3 / 10 |
| Flags | 27.864 → 28.550 | 27.290 → 27.540 | 0 / 0 |
| Mixed styles | 68.405 → 70.441 | 66.155 → 69.037 | 0 / 0 |

Spaced marks and decomposed prose took 56% and 35–37% less CPU time.
The improvement depends on several marked letters fitting in a row.
Adjacent marks, precomposed text, Chinese and mixed styles took
2.2–4.4% more time. Sparse input changed by less than 0.3%.

```sh
cd crates/jterm_engine
cargo test --locked --lib marked_letters
cargo run --release --locked --example unicode_operation_baseline -- --marks
cargo run --release --locked --example unicode_operation_baseline
```
