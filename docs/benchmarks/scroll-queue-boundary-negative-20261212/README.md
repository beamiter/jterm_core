Rejected queue-slot and motion-boundary probes
==============================================

No production changes adopted. Both isolated transport experiments matched sampled styled states but failed to improve actual ripgrep throughput materially.

| Native CPU20 experiment | Ripgrep history0 /360 | Sustained ASCII | Sustained styled | Sustained CJK | Mixed emoji history |
| --- | ---: | ---: | ---: | ---: | ---: |
| Full-capacity queue slot | +0.54% /−0.04% | −1.65% | −3.53% | −3.21% | +1.73% |
| Inline Hosted motion boundary | +0.09% /+0.05% | +0.13% | −4.25% | −1.85% | +2.48% |

Twelve alternating process-CPU pairs used at least8MiB for ripgrep and16MiB for controls, at120×40 with4,096-byte input chunks. Native library and styled adapter both used target-cpu=native. The busy host limits interpretation of small differences; neither variant was an adoption candidate. Raw CPU times, payload/binary hashes and full styled-projection equality are included.

The exact baseline is `palette-certificate-cost-20261212/final-engine.tar.gz`. `slot.patch` preserves the existing equal-charge predicate and accounting paths. It shrinks the deque once on initially reaching its row limit, and only when physical capacity equals length replaces the oldest slot then rotates the full deque by1. Other cases retain pop/push or generic retention. The aim was fewer metadata transitions/header moves, not another net-charge policy. Constant-size sustained histories exercise that existing equal-charge path; results were negative.

`motion-inline.patch` is a separate alternative against the baseline: one inline(always) attribute on Hosted vertical-motion orchestration. It preserves capture→shift→append ordering and all metadata/accounting. The separate symbol disappeared, but ripgrep feed CPU did not improve. The probes are alternatives, not cumulative patches.

All sampled ripgrep0/360 and constant-size/emoji controls matched adapter styled projections. No new unit/MSRV/renderer proof was pursued after rejecting performance. Source hashes, source-only freeze, narrow patches and original runners are retained. No shared engine edits or signed-manifest changes were made.

Reproduction
------------

Extract `baseline-source.tar.gz` and apply one patch using `patch -p3`. Build locked release with `RUSTFLAGS='-C target-cpu=native'`, then link the archived styled adapter against the produced rlib with rustc opt-level3 and matching CPU option. From repository root run `taskset -c20 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`; ripgrep bytes are `../grid-shift-specialization-20261212/ripgrep-output.bin.gz`, with digest pinned in JSON. Generic timing fields contain processCPU ns.

For controls decompress `runner.py.gz` beside the packaged pair scripts, put binaries `git-baseline`, `git-slot`, `git-motion-inline` in an output directory, and run `taskset -c20 python3 PATH/slot-pairs.py OUTPUT_DIR` / `motion-pairs.py` similarly. Original scripts are also archived. Scratch `/tmp/jterm-queue-slot-osdf2gbq`. No binaries included.
