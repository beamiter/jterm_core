Four wide archive templates: isolated evidence
=============================================

The isolated cache change improved process-CPU throughput on the captured real Git graph/diff stream by **10.83%**, then **10.41%** in a separate repeat, with 360 retained rows. History disabled decreased throughput by 2.07% and 1.89%. Every measured styled projection matched the frozen baseline. These measurements isolate the cache change; they do not include the root agent's later default-suffix proof or establish a named-peer speed result.

| CPU 6 workload | Median paired throughput change |
| --- | ---: |
| Git, history 360 | +10.83%; repeat +10.41% |
| Git, history 0 | −2.07%; repeat −1.89% |
| Retained Unicode | +0.28% |
| Retained CJK | −1.89% |
| Mixed emoji history | +0.39% |
| Retained styled spans | +0.67% |
| Fixed-shape entropy | +0.34% |
| Cluster entropy history | +0.31% |

Git runs used twelve alternating pairs per history limit, 15 repetitions of the 585,625-byte payload (8,784,375 bytes per sample). Controls used nine alternating pairs, each at least 8 MiB. The same optimized styled adapter and native release compiler options were used for both libraries. Timing is `CLOCK_PROCESS_CPUTIME_ID`, not wall time; the host was busy. Small control differences should not be interpreted as general regressions or gains. Raw per-run times, payload hashes, binary hashes and projection equality are retained in JSON. The source freeze predates subsequent parent integration.

Mechanism and bounds
--------------------

`four-wide.patch` preserves the existing codec and validators. It adds three alternate wide templates beside the primary, promotes an alternate hit by swapping it with the primary, and preserves the previous primary when recording a new shape. A familiar shape can enter a spare slot after three observations; replacement of a full cache retains the existing bounded-miss policy. The ASCII slot remains separate. All template data shares the existing allowance (8 KiB less archive scratch capacity), with primary wide, alternate wide and then ASCII trimming priority. Fixed inline cache size increases by 24 bytes; retained row encoding and charges are unchanged.

A one-payload untimed diagnostic on this exact four-slot source with history limit 360 recorded 5,656 cache probes, 4,339 primary hits, 379 alternate hits, zero ASCII hits and 34 recordings. Peak residency was four templates and 4,454 accounted template bytes. Final shapes had active widths 48/47/61/48 and two wide continuations each. `diagnostic.patch` and `diagnostic.counts` preserve the measurement; counters were absent from timing binaries. The earlier 2,162-hit histogram in `../git-codec-negative-20261211/` used an earlier source snapshot and history64, so it is **not a matched baseline for these hit counts**.

A second wide slot alone and a second slot with earlier spare admission were neutral/negative on Git360 (−0.88% and −1.23%); their raw reports are retained. Four slots provided the measured benefit.

Correctness
-----------

The frozen production source passed all 667 engine library tests and all-target Clippy with `-D warnings`. The final test-only delta passed all 26 compact-wide tests. It checks 512 alternating four-shape writes against fresh compression, including exact encoded bytes, retained charge and reflow geometry capacity; invalid flags/spaces, wrapped-state mismatches, full-cache cooldown, three-observation spare admission, ASCII coexistence, 64 actual wide/ASCII interleave cycles, and descending budget trimming. The final interleave strengthening was added after the full-library/Clippy run and reran the complete 26-test compact-wide group. Parent integration and its separate validation are outside this isolated artifact.

Reproduction
------------

`baseline-source.tar.gz` contains only the frozen standalone engine sources, dependency lockfile, manifest and styled adapter. `baseline-source-hashes.json` identifies every source file. Extract into a fresh directory; apply `four-wide.patch` there using `patch -p3` (the archive starts at `src/`). Apply `four-wide-tests-final.patch` afterward for tests. Build baseline and candidate with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`. Link the archived `styled-app-native.rs` with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib`, and `-L dependency=DIR/target/release/deps`.

The exact payload is `../git-codec-negative-20261211/git-output.bin.gz`; its digest is recorded in `summary.json`. From the repository root, run `taskset -c 6 python3 PATH/cpu-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. For controls, decompress `workloads.py.gz` beside `controls.py`, create an output directory, then run `taskset -c 6 python3 PATH/controls.py OUTPUT_DIR BASE_BINARY CANDIDATE_BINARY`. Runners use the repository projection parser. CLI/path conveniences in these packaged runners are separate from the archived original runner sources. Generic `timings_ns` fields in Git reports contain process CPU time.

Original scratch: `/tmp/jterm-wide-slots-oclo3fuc`. No binaries or changes to existing signed manifests are included.
