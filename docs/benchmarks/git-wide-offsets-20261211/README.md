Cached UTF-8 offsets: isolated Git evidence
==========================================

Precomputing byte offsets inside each encoded-row template improved retained Git process-CPU throughput by **3.32%**, then **3.52%** in a separate repeat. History-disabled controls improved 1.12% and 0.48%. Every measured styled projection matched the frozen baseline. These results isolate the offset change after the four-slot/suffix integration; subsequent preservation-policy changes and named-peer results are outside this artifact.

| CPU 6 workload | Median paired throughput change |
| --- | ---: |
| Git, history360 | +3.32%; repeat +3.52% |
| Git, history0 | +1.12%; repeat +0.48% |
| Retained Unicode | +0.66% |
| Retained CJK | +0.79% |
| Mixed emoji history | −0.61% |
| Retained styled spans | −0.59% |
| Fixed-shape entropy | −1.42% |
| Cluster entropy history | +2.82% |

Git measurements used twelve alternating pairs, 15 repetitions of the 585,625-byte payload (8,784,375 bytes per sample), separately for history limits0 and360. Controls used nine alternating pairs of at least8MiB. Both builds used the same native optimized release options and styled adapter. The host was busy; timing uses `CLOCK_PROCESS_CPUTIME_ID`. Small control differences do not establish general gains or regressions. Raw times, payload hashes, binary hashes and projection equality are retained in JSON.

The admitted scalar-patch path previously validated the row, then walked unchanged prefixes again to locate changed scalars in encoded UTF-8. The template now records a128-entry `u16` offset table once. After the same full raw-pen, blank, UTF-8-width, suffix and legacy-admission checks, each changed scalar writes directly to its recorded offset. Variable-width and dense rewrite paths remain unchanged. No additional allocation is introduced. Auxiliary template size increases256bytes, included automatically by the existing `size_of` accounting under the shared8KiB allowance. Encoded row bytes and retained-row charges remain unchanged.

An untimed diagnostic on the **exact frozen baseline**, before offsets, with one complete payload/history360 found23 exact wide hits and4,695 patched wide hits; varied/dense rewrite hits were both0. Thus99.51% of these wide hits changed scalars. This is scoped evidence against assuming immutable exact hits dominate this workload. `diagnostic.patch` and `hits.counts` preserve the counter implementation/results; all timing binaries excluded counters.

Validation
----------

All670 engine library tests, all27 compact-wide tests and all-target Clippy with `-D warnings` passed. The new focused witness patches every64 wide-glyph head in a128-column mixed3-/4-byte row under both wrap states, including offsets greater than255, and compares exact encoded bytes, retained charge, geometry and decompression against fresh compression. Existing tests cover ASCII formats, patch-count boundaries, archive scratch limits, four-shape reuse and interleaved ASCII budgets.

Reproduction
------------

`baseline-source.tar.gz` is a source-only standalone engine freeze with lockfile, manifest and adapter; every source hash is recorded. Extract into a fresh directory, apply `offsets.patch` with `patch -p3`, then `offsets-tests.patch` for tests. Build baseline/candidate with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`. Link `styled-app-native.rs` using `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib`, and `-L dependency=DIR/target/release/deps`.

The payload is `../git-codec-negative-20261211/git-output.bin.gz`, digest recorded in `summary.json`. From the repository root run `taskset -c6 python3 PATH/cpu-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. For controls, decompress `workloads.py.gz` beside `controls.py`, create an output directory, then run `taskset -c6 python3 PATH/controls.py OUTPUT_DIR BASE_BINARY CANDIDATE_BINARY`. Packaged runners add CLI/path conveniences; original runner sources are also archived. Git JSON's generic `timings_ns` fields contain process CPU time.

Scratch `/tmp/jterm-wide-offsets-go_fserz` preserves original binaries and data. No binaries or changes to existing signed manifests are included here.
