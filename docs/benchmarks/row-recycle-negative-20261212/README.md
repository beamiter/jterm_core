Rejected normal-scroll prefix clearing
======================================

No production change was adopted. An isolated Grid movement fast path reduced modeled default-cell clear volume substantially, but real Git feed throughput did not improve enough to justify it.

| CPU6 native sample | History0 | History360 |
| --- | ---: | ---: |
| Primary actual Git | −0.71% | +0.45% |
| Actual word-diff | −0.12% | +0.63% |

Twelve alternating process-CPU pairs used at least8MiB per sample. Four16MiB controls also matched styled projections: retained CJK+3.04%, wrapped retained Unicode+1.24%, cluster history+0.71%, ASCII scroll+1.06%. Small differences on the busy host are not a general gain/regression claim. The real-workload result is inconclusive rather than a demonstrated high-ROI improvement.

The motivating final profiles are in `../archive-rgb-scan-20261212/profile/`: shifts accounted for10.5% cumulative on primary and5.9% on word-diff. The prototype snapshots the tracked raw-default suffix bound of the outgoing top row **before** metadata moves. Only normal full-screen upward shifts by one row with a raw-default blank and available bounds use it. It clears that old prefix, leaves the already-default suffix, and rebases the same cell window. Metadata/IDs/wrap/sidecar handling remains in the existing shift implementation. Other cases retain complete original clearing. No WideTemplate, codec or queue edits were made.

Untimed instrumentation on one payload with history limit360 found:

| Payload | Normal full-screen single-row Up calls | Old modeled clear cells | Candidate clear cells | Reduction |
| --- | ---: | ---: | ---: | ---: |
| Primary |5656|678720|279503|58.82%|
| Word-diff |177|21240|10918|48.60%|

All these calls had shorter available bounds. This counts the requested clear ranges, not retired hardware stores. The single-payload diagnostic is separately scoped from the repeated throughput runs; its final history may be below360. Diagnostic I/O overhead is not included in any timed variant. The evidence suggests blank-store volume alone is not the dominant high-ROI part of the sampled shift cost.

Every measured primary/worddiff0/360 and wide/wrapped control matched the complete adapter styled projection. Because performance was rejected, no new mutation/partial-region unit matrix, MSRV or renderer validation was pursued; this is an experimental patch, not production-ready proof.

Reproduction
------------

`baseline-source.tar.gz` holds the exact standalone source freeze, manifest, lockfile and styled adapter; hashes identify every source file. Apply `prefix.patch` to a fresh extraction with `patch -p3`. Build using `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`. Link the adapter with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib` and `-L dependency=DIR/target/release/deps`.

From the repository root run `taskset -c6 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. Primary payload is `../git-codec-negative-20261211/git-output.bin.gz`; worddiff is `../git-worddiff-20261212/git-output.bin`. JSON pins both digests. Generic `timings_ns` fields contain process CPU time.

For controls decompress `runner.py.gz` beside `pairs.py`, put binaries named `git-baseline` and `git-prefix` in a scratch output directory, then run `taskset -c6 python3 PATH/pairs.py OUTPUT_DIR`. Original scripts and diagnostic logs are archived. `diagnostic.patch` applies after `prefix.patch` and logs clear bounds on stderr; never use that binary for throughput.

Scratch `/tmp/jterm-row-recycle-3yuc0va1`. No binaries or changes to signed manifests are included.
