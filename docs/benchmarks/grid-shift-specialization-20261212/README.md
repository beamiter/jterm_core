Full-screen single-row shift specialization
===========================================

Const-specializing the common full-screen Up-by1/MoveWithRows transport improved retained primary Git throughput by **2.01%**, then **2.49%** in a separate repeat. Retained worddiff improved **3.02% /2.61%**. All measured styled projections matched. This artifact isolates movement code; parent cache composition and release formatting are separate.

| CPU6 actual application | Native history0 /360 | Native repeat0 /360 | Ordinary release0 /360 |
| --- | ---: | ---: | ---: |
| Primary Git | +1.57% /+2.01% | +1.30% /+2.49% | +2.92% /+1.68% |
| Word-diff Git | +1.46% /+3.02% | +1.81% /+2.61% | +1.31% /+1.18% |
| Ripgrep | +5.86% /+1.83% | — | — |

Native wide/wrapped controls: retained CJK+4.07%, retained Unicode+2.58%, cluster-entropy history+2.42%, ASCII scroll+0.49%. Twelve alternating process-CPU pairs used at least8MiB for each actual application/regime and at least16MiB for each control. Geometry120×40,4,096-byte feed chunks, identical styled adapter and runtime settings. Native used `target-cpu=native`; ordinary builds omitted it. The host was busy: these are scoped paired estimates rather than universal gains. Raw times, hashes and exact styled-state comparisons are retained.

Diagnosis and implementation
----------------------------

The motivating final worddiff profile in `../archive-twelve-patches-20261212/profile/` attributes5.6% cumulative to shifts. Annotation rotation alone was about1%, and earlier raw-clear/representation probes did not demonstrate a high-ROI application gain. This change preserves the parallel row metadata and all copy/reset operations.

The public route checks Up, count1, MoveWithRows, a nonempty inclusive range, top0, and checked end+1 equal to physical height. Only then does the shared implementation receive a const full-Up1 parameter. It fixes top/bottom, direction/count and preservation decisions at compile time. The original generic route remains for partial/down/count/policy/invalid cases and ASCII pending-repaint batches. Exhausted inclusive ranges are explicitly rejected from specialization, even if their endpoint values look like a complete one-row range.

No row fields, storage layout, allocations, WideTemplate, codec, queue or graphics metadata changed. Both specialized and generic routes execute the same metadata copying/rotation, cell transport, blank reset, IDs and revision operations. The native linked probe grew3,856bytes; ordinary grew3,688bytes. Implementation/test patches were applied to shared Grid regions only after parent approval. Parent subsequently formatted the new routing/test regions; the final combined bundle is authoritative for release hashes, while this artifact preserves the timed isolated source.

Validation
----------

The private differential compares the public selector against the forced generic implementation over2,400 routing configurations, five repeated operations each (12,000 paired shifts). It includes rows0/1/2/4/40, columns0/1/2/12/120, full/partial/reversed/out-of-bounds/exhausted ranges, both directions, counts0/1/2/MAX and both wrap policies. Seeded wide cells, annotations, underlines, fresh-copy/copy-padding, resized boundaries and capture state are transported. Physical storage/origin, row IDs/revisions, wrapped/margin state, bounds/certificates, capture rows/origins and sidecars match.

All684 library tests, focused differential, strict all-target Clippy and Rust1.86 all-target checking passed. The intentional invalid range is spelled `RangeInclusive::new(1,0)` to preserve its routing test without a Clippy literal-range warning. The final isolated test patch contains this cleanup. Parent owns combined release/renderer certification.

Reproduction
------------

Extract `baseline-source.tar.gz`, containing the exact standalone source freeze, manifest, lockfile and adapter. Apply `specialized.patch` with `patch -p3`, then `specialized-tests.patch`. Build native with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`. Link the adapter with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib` and `-L dependency=DIR/target/release/deps`. Ordinary builds use empty `RUSTFLAGS` and omit the adapter CPU option.

From the repository root run `taskset -c6 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. Primary payload is `../git-codec-negative-20261211/git-output.bin.gz`; worddiff is `../git-worddiff-20261212/git-output.bin`; ripgrep is included as `ripgrep-output.bin.gz`. JSON pins their digests. Generic Git `timings_ns` fields contain process CPU time.

For controls decompress `runner.py.gz` beside `pairs.py`, place `git-baseline`/`git-specialized` binaries in an output directory, and run `taskset -c6 python3 PATH/pairs.py OUTPUT_DIR`. Original scripts are also archived.

Scratch `/tmp/jterm-shift-specialize-6zjmfhj7`. No binaries or changes to existing signed manifests are included.
