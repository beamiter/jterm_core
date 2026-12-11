Stable-wide + ASCII-span paint: isolated evidence
=================================================

Fusing a stable two-column scalar and its following literal ASCII span improved actual Git process-CPU throughput by **8.92%** with history disabled and **4.61%** with360 retained rows. A separate repeat measured **8.11% / 4.53%**. All measured styled projections matched the frozen baseline. These are isolated paint results before the root agent's archive-annotation composition, not named-peer results.

| CPU6 workload | Median paired throughput change |
| --- | ---: |
| Git, history0 | +8.92%; repeat +8.11% |
| Git, history360 | +4.61%; repeat +4.53% |
| Retained Unicode | +0.65% |
| Retained CJK | −0.05% |
| Mixed emoji history | −1.44% |
| Retained styled spans | +1.57% |
| Fixed-shape entropy | +1.89% |
| Cluster entropy history | −0.56% |

Git used12 alternating pairs,15 repetitions of the585,625-byte payload (8,784,375 bytes/sample), separately at history limits0 and360. Controls used9 alternating pairs of at least8MiB. Both builds used native optimized release options and the same styled adapter. The busy host motivates process-clock timing and repeats; small control differences do not establish general gains/regressions. Raw timing JSON records binary/payload hashes and styled projection equality. Only the final guarded variant is reported; the initial unguarded draft and dormant checkpoint-elision probe are excluded.

Mechanism and safety
--------------------

The actual corpus repeatedly paints shapes such as `界 e` and `🙂 old 0286";`. Previously the wide scalar and ASCII span used separate grid writes. The new path writes the wide head/continuation and then calls the existing ASCII cell writer on the remainder, marking the row and extending archive content once. The final ASCII cell owns active grapheme/REP state. Existing underline application covers the complete painted span.

Admission requires a fully fitting span with room left before the write limit, no pending wrap/IRM/partial margins, literal ASCII charset, no command observer, at least2 printable ASCII bytes, and a final ASCII byte that cannot grow into a keycap/other presentation. Natural width must be `(2,false)` or pinned fixed-layout Han. Non-Han scalars additionally use the existing cached `scalar_extension(base,firstASCII)` check to prove the boundary; the path never assumes all wide scalars break before ASCII. The fixed-width branch only probes width2.

The grid rejects resize/copy/underline sidecars and any annotation at or after the span start. The first old cell cannot be a wide continuation, preventing a repair to its left outside the span. The last overwritten cell cannot be a wide head, preventing a partner outside the right edge; rejecting a last continuation is additionally conservative. Every interior old wide pair is wholly overwritten. Thus old wide-cell repairs cannot escape the admitted span, and no annotation erase/COW is skipped. `mark_row_changed` invalidates existing ASCII archive/repaint certificates; the archive extent equals the ordinary writes' final endpoint. Unadmitted cases retain normal painting.

Validation
----------

All672 engine library tests and all-target Clippy with `-D warnings` passed. Two focused integration tests compare the candidate against one-byte feeding, which cannot admit the multi-byte ASCII span fast path. They compare both the captured prefix and completed stream at every split, including replies, cells/flags, cursor, cluster text, underline colors, wrap/copy provenance, history extent, charged history bytes and projected retained bytes.

The matrix covers17 sequences across13 setup modes, widths12/32, grapheme mode on/off and underline tracking on/off: combining marks, selectors, keycaps, flags, modifiers, ZWJ/Indic/Prepend contexts, REP, SGR, DECSCA, OSC8, wrap/IRM/margins, legacy charset/single shift and wide-pair overwrite. A separate48-line scrolling witness compares ordinary and physical-resize-backfill modes, including repeated width changes. Final focused tests passed in2.47seconds. Source and logs are included.

Reproduction
------------

Extract `baseline-source.tar.gz` into a fresh directory. It contains the frozen standalone engine sources, lockfile, manifest and adapter. Apply `fused-guarded.patch` using `patch -p3`, then `fused-tests-final.patch` for the integration tests. Build with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`; link `styled-app-native.rs` using `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib`, and `-L dependency=DIR/target/release/deps`.

The exact payload is `../git-codec-negative-20261211/git-output.bin.gz`, digest recorded in `summary.json`. From the repository root run `taskset -c6 python3 PATH/cpu-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. For controls, decompress `workloads.py.gz` beside `controls.py`, create an output directory and run `taskset -c6 python3 PATH/controls.py OUTPUT_DIR BASE_BINARY CANDIDATE_BINARY`. Packaged runners add CLI/path conveniences; original runner sources are archived. Generic `timings_ns` fields contain process CPU time.

Scratch: `/tmp/jterm-closed-scalar-4i2n0jmd`. No binaries or changes to existing signed manifests are included.
