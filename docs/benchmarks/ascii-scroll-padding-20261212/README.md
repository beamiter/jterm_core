Recycled ASCII-row padding: isolated evidence
============================================

The published `archive-annotations-20261212` integrated engine sources matched the current worktree at this experiment's start. Avoiding redundant default-padding stores recovered the ASCII-scroll regression and produced a substantially larger scoped gain. All measured styled projections matched.

| Build / CPU | ASCII scroll | Styled redraw |
| --- | ---: | ---: |
| Native /6 | +36.52% | −3.15% |
| Ordinary release /6 | +36.94% | +0.33% |
| Native /28 (E-core) | +29.19% | −1.35% |
| Ordinary release /28 | +31.14% | +0.32% |

Native CPU6 controls: ASCII redraw−1.53%, retained ASCII+1.70%, retained CJK+0.70%, sustained Greek/multilingual UTF-8−0.22%, mixed emoji history+0.78%. Ordinary CPU6 controls: retained CJK+3.22% and sustained Greek/multilingual UTF-8+2.98%. Native CPU28 ASCII redraw was+1.18%.

Actual Git CPU6 changes were−1.77% /−0.75% at history0/360 with native optimization, and+2.00% /+0.20% in ordinary release. The native styled-redraw dip remains a disclosed limitation; this change does not claim to repair that separate control. Ordinary styled-redraw stayed neutral on both core types.

Controls used12 alternating process-CPU pairs of at least16MiB, actual Git12 pairs of8MiB (8,784,375 bytes/sample). Both builds used the same styled adapter at120×40 and4,096-byte feed chunks. Timing is `CLOCK_PROCESS_CPUTIME_ID`. Native libraries/adapters used `target-cpu=native`; ordinary builds omitted it. The host was busy; results are scoped paired estimates rather than general speed claims. Raw timing, exact state comparisons, payload hashes and binary hashes are included. Parent-combined changes and peer results are outside this isolated artifact.

Mechanism and mapping proof
---------------------------

`shift_rows_impl::<true>` already skips blanking physical cells that will immediately be repainted. The old batch writer nevertheless cleared the whole suffix after every ASCII prefix. The change snapshots existing raw-default suffix bounds before row metadata reset, then clears only old content extending past the new text. Untouched cells beyond that bound are already identical raw default cells.

For a partial full-screen upward shift of `count` rows, the ring origin advances by `count*cols`; new logical rows `[rows-count,rows)` recycle old logical rows `[0,count)` in that order. For a full-screen repaint the origin stays unchanged and old/new logical rows have the same order. Thus the same saved first-`count` bounds name the recycled physical buffers in both cases, including a nonzero ring origin. No bound is inferred from text or colors. Debug assertions validate the raw-default suffix before using each saved bound.

Snapshots cover up to64 recycled rows. Larger batches retain full clearing. History-free bounds are enabled lazily only after a full-screen ASCII batch, limiting new activation to screens of at most64 rows. Tracking already enabled for history uses the same existing invalidation rules. Nondefault blanks also retain full clearing. Exact row metadata, IDs and row-paint semantics remain with the existing shift/reset path. No new struct fields or codec/queue changes are introduced; enabling the existing bound vector may allocate up to512bytes per eligible grid if capacity was absent.

Validation
----------

The private differential matrix compares against the copied prior batch implementation over84 configurations (7 row counts×3 widths×2 space modes×2 capture modes),18 iterations each, before/after mutations. It checks physical storage and ring origin, row identities, margins/wraps, annotation/underline/copy/resize sidecars, raw-default suffix validity, exact fresh archive bytes and retained charge. Mutations cover `cells_mut`, `iter_mut`, row indexing, wide pairs, annotations, underlines, shifts and resizing; inputs include right-edge spaces and nondefault foreground/background.

A public terminal differential compares47/4096/whole input chunks against one-byte feeding across rows4/40/80, columns12/120, history0/16, physical resize-backfill and underline tracking on/off. Four waves include DECSLRM, styled wide/combining output, width/height changes, hard reset, protection and hyperlinks. Replies, live/history cells, clusters, cursor, copy/wrap provenance, projected bytes and charged history match. The private and public witnesses passed in0.82s and2.39s. All674 library tests and all-target Clippy with `-D warnings` passed.

Reproduction
------------

Extract `baseline-source.tar.gz`, containing the source-only standalone freeze, manifest, lockfile and styled adapter. Apply `padding.patch` using `patch -p3`, followed by `padding-tests-final.patch` for both focused tests. (`padding-public-test.patch` is a convenience subset for an already merged private test.) Source/file hashes identify the exact input.

Build native baseline/candidate with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`; link the adapter with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib` and `-L dependency=DIR/target/release/deps`. Ordinary builds use empty `RUSTFLAGS` and omit the adapter CPU option. Name binaries `git-baseline`, `git-padding`, `ordinary-baseline`, `ordinary-padding` in a scratch output directory.

Decompress `runner.py.gz` beside the packaged Python runners. From the repository root run `taskset -c6 python3 PATH/pairs.py OUTPUT_DIR` and `ordinary-pairs.py` similarly; `ecore-pairs.py` and `ecore-ordinary-pairs.py` use the reduced panel on CPU28. Original runners are also archived. For Git, decompress the exact payload from `../git-codec-negative-20261211/git-output.bin.gz`, then run `taskset -c6 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. Its generic `timings_ns` fields contain process CPU time.

Original scratch `/tmp/jterm-ascii-padding-p61acc70`. No binaries or modifications to existing signed manifests are included.
