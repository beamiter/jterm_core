Rejected certificate-table deque
=================================

No production change adopted. The latest palette proof expands the private per-row certificate, so this isolated probe changed only its table from Vec to VecDeque. Existing full-screen Up-by1 specialization pops the old first proof and appends None in O(1). Generic shifts normalize logical storage and use the original copy semantics; reset visits the logical range. Codec/certificate contents, history and graphics metadata were unchanged.

CPU20 first native panel (12 alternating8MiB process-CPU pairs) matched all styled states: ripgrep history0/360 +0.60%/+0.31%, primary Git +1.88%/+6.30%, worddiff +3.49%/+5.30%. **These Git gains did not reproduce on CPU6** using the identical binaries: primary +0.34%/+0.22%, worddiff +2.52%/−0.44%. H0 gains despite absent retention also warrant CPU/code-layout uncertainty rather than attributing the first result solely to transport.

CPU6 controls (12×16MiB pairs) were retained ASCII+0.35%, styled spans+2.55%, CJK−0.90%, Unicode−0.04%, sustained Greek/multilingual UTF-8−4.00%, ASCII redraw+0.98%. All styled projections matched; all690 existing library tests passed, including generic/partial/invalid shift routing tests. Performance was not robust enough for adoption; no additional production proof or MSRV/renderer checks were pursued.

The exact baseline is certified-palette-history-20261212/final-engine.tar.gz, before the root's subsequent edge-cell/flat writer. Baseline source hashes, source-only archive, narrow patch, raw times/binary hashes and test log are included. No shared engine edits were made.

Reproduce by extracting baseline-source.tar.gz and applying certificate-deque.patch with patch -p3. Build locked release with target-cpu=native and link the archived styled adapter against the resulting rlib. From repository root run taskset -c20 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD, then repeat on CPU6. For controls decompress runner.py.gz beside pairs.py, place git-baseline/git-cert-deque in an output directory and run taskset -c6 python3 PATH/pairs.py OUTPUT_DIR. Git timing fields contain processCPU ns. Application payload digests are pinned in JSON; the existing Git/worddiff/ripgrep benchmark folders retain their bytes.

Scratch /tmp/jterm-cert-transport-ojyztdiq. No binaries or changes to signed manifests.
