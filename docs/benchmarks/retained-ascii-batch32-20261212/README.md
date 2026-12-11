Larger retained ASCII batches: isolated evidence
================================================

Raising only unobserved retained ASCII batches from8 to32 lines improved native retained-ASCII process-CPU throughput by **15.48%**, then **14.43%** in a separate repeat. Sustained ASCII history improved **11.86% /12.24%**. Ordinary release confirmed **13.88% /13.42%** on those two workloads. Every measured styled projection matched.

| CPU6 workload | Native | Ordinary release |
| --- | ---: | ---: |
| Retained ASCII | +15.48%; repeat +14.43% | +13.88% |
| Sustained ASCII history | +11.86%; repeat +12.24% | +13.42% |
| Retained styled spans | +9.60%; repeat +9.27% | — |
| Retained scroll | +0.12% | — |
| Retained CJK | +1.51% | −1.16% |
| Sustained Greek/multilingual UTF-8 | −0.23% | +0.39% |
| No-history ASCII scroll | −1.12% | — |
| Actual Git history0 /360 | −1.39% /−0.04% | −0.20% /+0.90% |

Synthetic controls used12 alternating process-CPU pairs of at least16MiB. Git used12 pairs of8MiB (8,784,375 bytes/sample), at120×40 in4,096-byte chunks. Native used `target-cpu=native`; ordinary builds omitted it. Both libraries used the same styled adapter. The host was busy; small control differences are scoped estimates, not general regression/gain claims. Raw timings, binary/payload hashes and exact styled-state comparison are retained.

The64-line exploratory cap did not show a consistent additional benefit: retained ASCII+13.06%, sustained ASCII+12.15%, styled spans+8.77%. The smaller32-line cap was chosen. No byte/codec/queue/retained-sidecar or graphics implementation changed. Parent's four-way-match formatting and final composition are separate from this isolated nested-conditional source freeze.

Semantics and volume
--------------------

Only `(capture=true, command observer absent)` changes, to `min(rows−1,32)`. The history-free/unobserved cap remains64, observed retained cap remains8, and observed history-free cap remains16. The existing scanner still requires complete same-pen printable ASCII lines ending in CRLF, a full-screen scroll region, literal charset, no insertion or partial margins, and the other original admission guards.

The `rows−1` bound matters: every outgoing row is already present before any following line is painted. The first input line is painted into the old bottom row before capture, and that row survives this batch. Outgoing rows are archived in original order; the existing shift, identity allocation, row reset and ASCII writer then handle the same logical lines. Processing more lines amortizes physical row-metadata movement/reset work and dispatch overhead without changing the per-row archive operation.

Validation
----------

A focused public differential compares against one-byte feeding with rows10/40/80, history limits1/8/16/64, observers on/off and chunks7/47/4096/whole. Annotated Unicode prefill precedes three160-line ASCII waves. It checks replies, cells/styles/clusters, cursor, history text and charge, copy/wrap metadata and projected bytes. Transcript tracking is enabled and both numeric source identities and their current lookup coordinates match across the entire retained/live range. The test passed in1.94seconds.

The existing decorated routing witness's no-observer expected batch size was updated8→32. All679 library tests, strict all-target Clippy and Rust1.86 all-target checking passed. No direct renderer change is involved; parent integration performs the complete release/GUI compatibility validation.

Reproduction
------------

Extract `baseline-source.tar.gz` into a fresh directory, apply `batch32.patch` with `patch -p3`, then `batch32-tests-final.patch`. The archive contains the exact standalone sources, manifest, dependency lockfile and styled adapter; source hashes identify the freeze.

Build native with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`, then link the archived adapter with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib` and `-L dependency=DIR/target/release/deps`. Ordinary builds use empty `RUSTFLAGS` and omit the adapter CPU option. Name the binaries `git-baseline`, `git-batch32`, `ordinary-baseline`, `ordinary-batch32` in a scratch output directory.

Decompress `runner.py.gz` beside the packaged runners. From the repository root run `taskset -c6 python3 PATH/pairs.py OUTPUT_DIR`; run `repeat.py` and `ordinary-pairs.py` similarly. Original scripts and the64-line probe runner are also archived. The exact Git payload is `../git-codec-negative-20261211/git-output.bin.gz`; run `taskset -c6 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. Its generic `timings_ns` fields contain process CPU time.

Scratch `/tmp/jterm-history-batch-x8crlmyp`. No binaries or modifications to existing signed manifests are included.
