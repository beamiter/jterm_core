Eight-scalar Han decoder: isolated evidence
==========================================

A runtime-gated AVX2 decoder improved synthetic CJK redraw process-CPU throughput by **12.58%**, then **11.48%** in a separate repeat. Ordinary release measured **10.71%**. All measured live/history styled projections matched the frozen baseline. This isolates Han decoding; parent RGB/archive composition and peer results are outside the artifact.

| CPU6 workload | Native change | Ordinary release change |
| --- | ---: | ---: |
| CJK redraw | +12.58%; repeat +11.48% | +10.71% |
| Retained CJK | +0.12%; repeat +1.31% | +5.28% |
| Fixed-shape entropy | −0.65% | — |
| Retained Unicode | +1.27% | — |
| Sustained Greek/multilingual UTF-8 | −2.79% | −2.32% |
| ASCII redraw | +2.53% | +1.85% |
| Actual Git history0 /360 | −0.35% /+1.61% | — |

Controls used12 alternating paired process-CPU trials of at least16MiB. Git used12 pairs of8MiB (8,784,375 bytes/sample), at120×40 in4,096-byte feed chunks. Both builds used the same styled adapter. Native used `target-cpu=native`; ordinary omitted it. The busy host motivates repeated paired estimates. The Greek control decline is retained as a limitation rather than claiming no regressions. Raw timings and binary/payload hashes are included.

An exploratory four-scalar SSSE3 implementation measured+7.61% CJK redraw and+3.89% retained CJK in its initial panel. Its source/raw data are kept separately; the chosen AVX2 implementation has repeated native and ordinary measurements plus the exhaustive validation below.

Algorithm and safety
--------------------

The existing `try_print_han_prefix` already admits only literal UTF-8 ground text under pinned fixed-width/GCB Han tables. It still supplies the same glyph buffer, room limit and fixed-run writer. The new helper optionally decodes eight triples before the existing scalar loop. It does not change archive, paint, width, row, observer or control processing.

Each step loads two16-byte windows at byte offsets0 and12, making two independent128-bit lanes within the256-bit vector. Only the first12 bytes of each lane are interpreted. The loop requires28 available input bytes and8 output slots, so both unaligned loads and the32-byte store remain inside their slices. Four lookahead bytes are ignored. Masks check every lead and continuation byte; E4 additionally requires a middle byte of at least B8. Accepted triples are exactly E4 B8 80 through E9 BF BF, decoding to U+4E00..U+9FFF, below the surrogate range. Shuffle/shift/or produces eight valid `char` representations on x86_64.

The helper stops before a failed group and writes no portion of it. The original scalar loop resumes at the consumed byte/glyph offset, including valid scalars preceding a failure inside that group. Hence the maximal admitted prefix and subsequent parser state remain those of the original algorithm. Short input/room, non-AVX2 CPUs and non-x86_64 targets retain scalar processing. Runtime feature detection also checks OS AVX state support through the standard library.

Validation
----------

Two decoder tests compare against an independent standard UTF-8/range oracle for200,304 calls: all20,992 core-Han scalars in each of8 lanes,6,144 single-byte corruptions, and26,224 input-length/output-capacity/alignment combinations. Output canaries cover unaligned stores and unchanged tails; lookahead includes invalid UTF-8 to prove it is not interpreted.

A public terminal test compares both prefix and final projections at every input split against one-byte scalar feeding. It covers five widths including tight row boundaries, SGR/underline/IRM/wrap, selectors, combining marks, adjacent emoji, REP and a non-Han boundary. It compares cells/flags, cursor, clusters, underline/wrap/copy metadata, history text and charged/projected bytes. All677 library tests, strict all-target Clippy and Rust1.86 all-target checking passed.

This artifact proves complete cell/style projections, not a direct GPU/pixel capture. Parent integration owns actual renderer pixel validation before adoption; use at least8 adjacent Han with4 trailing bytes, or a longer Han run, to exercise AVX2 rather than the scalar tail.

Reproduction
------------

Extract `baseline-source.tar.gz` into a fresh directory. It contains the exact standalone source freeze, manifest, lockfile and adapter. Apply `han-avx2.patch` using `patch -p3`, then `han-avx2-tests.patch`. The exploratory SSSE3 patch is an alternative against the baseline, not an additional patch.

Build with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`; link the adapter with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib` and `-L dependency=DIR/target/release/deps`. Ordinary builds use empty `RUSTFLAGS` and omit the adapter CPU option. Put binaries named `git-baseline`, `git-han8`, `ordinary-baseline`, `ordinary-han8` in a scratch output directory.

Decompress `runner.py.gz` beside packaged runners. From the repository root run `taskset -c6 python3 PATH/pairs.py OUTPUT_DIR`, `repeat.py` and `ordinary-pairs.py` similarly. Original runners are also archived. For Git, decompress `../git-codec-negative-20261211/git-output.bin.gz`, then run `taskset -c6 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. Generic Git `timings_ns` fields contain process CPU time.

Scratch `/tmp/jterm-han-vector-8eyktisq`. No binaries or changes to existing signed manifests are included.
