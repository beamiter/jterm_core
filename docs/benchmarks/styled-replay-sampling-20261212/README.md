Styled replay sampling on the packed final engine
=================================================

The sampling-only change rebased onto the exact `packed-styled-ripgrep-20261212/final-engine.tar.gz` improved retained ripgrep process-CPU throughput by **2.34%**, then **2.85%** in an ordinary-release repeat; native measured **3.34%**. All sampled styled projections matched. This is additive to the final bounded palette helper and packed named archive, not the earlier minimal-helper baseline.

| CPU20 actual application | Ordinary history0 /360 | Native history0 /360 |
| --- | ---: | ---: |
| Ripgrep | +0.20% /+2.34%; repeat−0.08% /+2.85% | +0.28% /+3.34% |
| Primary Git | −0.11% /+2.02% | +0.08% /+2.87% |
| Worddiff Git | +0.09% /+0.00% | +0.06% /+0.81% |

Ordinary stable/changing controls were neutral: retained styled spans−0.00%, retained Unicode+0.08%, sustained changing UTF-8−0.04%, mixed emoji history+0.07%. A deliberately transitional stream (two changing styled rows then24 repeated rows per block) declined **1.52%** with473 retained rows, while history-disabled was+0.07%. This tradeoff is retained explicitly: longer sampling can delay relearning a newly stable short burst.

Actual applications used12 alternating process-CPU pairs of at least8MiB; standard controls used12 pairs of at least16MiB. Geometry120×40,4,096-byte chunks, identical styled adapter/runtime settings. Ordinary omitted `target-cpu=native`; native enabled it. Small differences on the busy host are scoped estimates, not universal speed claims. Raw times and binary/payload hashes are included.

Policy and scope
----------------

Only two literals change: styled mismatch cooldown7→31 sampling opportunities, and failed SGR capture delay8→32 shift revisions. The one-candidate confirmation, full byte/context/shape checks, ending controls, stable replay hits and rendering remain unchanged. The startup match path is unchanged; the longer delay applies after mismatches/rejected admission. No cache structure, parser/palette helper, archive codec/accounting or graphics implementation changes.

The exact final baseline archive digest and every source hash are recorded. The variant was applied to shared production only after parent approval and checks, by precisely replacing the two literals; shared terminal source hash at freeze is in `summary.json`. Parent's subsequent combined bundle is authoritative for release.

The earlier minimal palette helper also showed+3.34% retained ripgrep twice. Its data/source archive are separately prefixed `prior-minimal`; they predate final bounded palette lookahead and packed named archive, and must not be conflated with the final-baseline measurements above. The separate rejected archive-finisher ABI experiments are in `../archive-finisher-negative-20261212/`.

Validation
----------

All688 engine library tests, strict all-target Clippy and Rust1.86 all-target checking passed on the exact final baseline plus sampling delta. Application/control comparisons checked live/retained styled projections. The burst input is preserved so the warmup tradeoff can be exercised rather than hidden by only always-stable workloads. Parent integration owns final renderer/PTY/release validation.

Reproduction
------------

Extract `baseline-source.tar.gz`, containing the exact standalone sources, manifest, dependency lockfile and styled adapter, then apply `sampling.patch` using `patch -p3`. Build release with empty `RUSTFLAGS` for ordinary or `RUSTFLAGS='-C target-cpu=native'` for native. Link `styled-app-native.rs` with `rustc --edition=2021 -C opt-level=3`, adding `-C target-cpu=native` only for native, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib` and `-L dependency=DIR/target/release/deps`.

From the repository root run `taskset -c20 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. The application payloads are pinned by JSON: primary `../git-codec-negative-20261211/git-output.bin.gz`, worddiff `../git-worddiff-20261212/git-output.bin`, and ripgrep `../grid-shift-specialization-20261212/ripgrep-output.bin.gz`. For the transitional control decompress `stable-bursts.bin.gz` and use `burst-ab.py`, which requests history0/473. Generic `timings_ns` fields contain process CPU time.

For standard controls decompress `runner.py.gz` beside `pairs.py`, place binaries `ordinary-baseline`/`ordinary-sampling` in a scratch output directory, then run `taskset -c20 python3 PATH/pairs.py OUTPUT_DIR`. Original scripts are also archived. `prior-minimal-source.tar.gz` is a separate preliminary baseline; its same two sampling literals reproduce the preliminary variant.

Final scratch `/tmp/jterm-replay-final-1xevoxym`; prior scratch `/tmp/jterm-replay-sampling-bnw4vgca`. No binaries or changes to signed manifests are included.
