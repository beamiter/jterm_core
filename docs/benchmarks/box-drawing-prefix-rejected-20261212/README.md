Box Drawing batching: isolated gains, rejected integration
=========================================================

**Rejected and withdrawn from production.** Isolated cargo-tree gains and correctness proofs passed, but final combined changing controls failed. Parent reported E22 repeat changes of−13.67% changing UTF-8,−7.06% changing styled UTF-8 and−5.68% mixed emoji. Moving the probe to the caller also failed (−18.94% /−9.70% on the changing controls). These integrated results override the isolated positive selection. Parent's combined source/receipts are authoritative for those trials.

| Isolated raw-prefix cargo-tree | History0 | History360 |
| --- | ---: | ---: |
| Native P6 |+14.92%|+8.35%|
| Native E20 |+15.59%|+3.80%|
| Ordinary P6 |+13.95%|+8.12%|
| Ordinary E20 |+17.50%|+4.80%|

All were12 alternating8MiB process-CPU pairs,120×40/4096-byte feed, exact styled projections. Native P6 non-box application controls were primary Git−2.25% /−0.57%, worddiff−1.45% /−0.68%, ripgrep+1.68% /−2.08% (history0/360). Standard16MiB controls ranged−1.25% ASCII redraw to+4.70% styled spans; repeated UTF-8 was+1.37%.

**Coverage limitation:** the preferred isolated performance panel covered repeated UTF-8, not both changing sustained variants or mixed emoji. This gap was reported when integrated tests exposed it. The broader loop variant had already regressed repeated UTF-8 by8.74%; outlining/gating still regressed7.62%. Restoring the old loop with a prologue probe repaired that one control but did not establish broad integration safety. Source/code-layout interactions remain possible, not a proven general explanation.

Versioned experiments
---------------------

`broader-loop.patch` adds pinned U+2500..U+257F to the width1 fixed-loop path. `outlined-loop.patch` moves its helper out of line and excludes two-byte scalars from box probes. `box-prefix.patch` is the preferred **isolated, now rejected** design: restore the original UTF-8 loop, probe raw E2-94/95 triples before it, validate Box triples/known non-growing literal ASCII, then use the existing fixed-run painter. These are alternatives against the baseline, not sequential patches.

The prefix rejects pending wrap/IRM, invalid parser state, checkpoint metadata/provisional state and unsafe left contexts. Unicode width18/segmentation17 pins admission. It introduces no unsafe code or layout/codec/queue/graphics metadata. Ordinary fallback remains; observed cases batch only Box scalars with three-byte event offsets.

Correctness proofs
------------------

All128 Box members have natural layout(1,false);28,544 Box→printable-ASCII/Box pair boundaries were checked independently. Public prefix/final captures at every split match one-byte feeding across widths8/12/32, grapheme/underline toggles, styles, IRM/wrap/LR margins, charset/single shift, existing annotations/wide pairs, protection/hyperlinks, selectors/combining/keycaps/Prepend/ZWJ/REP. Cells, cursor, clusters, copy/wrap/underline metadata and history/projected charge match. All693 library tests, strict all-target Clippy and Rust1.86 checks passed. Correct output did not make the integrated performance regressions acceptable.

Reproduction and scope
----------------------

Extract the source-only baseline and apply one implementation patch with `patch -p3`; prefix tests apply afterward using `box-prefix-tests.patch`. This reproduces the timed isolated source before parent formatting/caller trial. The caller implementation is not reconstructed here; those numbers are explicitly parent-sourced.

Build release with native CPU flags for native, empty RUSTFLAGS otherwise, and link the archived styled adapter against the resulting rlib. Original CPU runners are retained. Exact cargo-tree bytes are `../cargo-tree-pty-20261212/cargo-tree.bin`; other application digests are pinned in JSON. Generic timing fields contain process CPU ns. The initial unguarded draft is excluded from versioned final evidence.

Scratch `/tmp/jterm-box-run-gj3y2y31`. No binaries or signed-manifest changes. No shared-source changes were made after parent's rejection/withdrawal decision.
