# Adjacent SGR chain on the authoritative03:18 freeze

**Verdict: keep both prototypes in scratch. No production edits were made.** They preserve projected state but fail the balanced performance gate.

This assay starts fresh from `palette-certificate-cost-20261212/final-engine.tar.gz`,source SHA `c970cad5a6fc9d7d87dd727e6cf15e583f8f6a00591473f4a4ce83641dfb28be`,ordinary baseline SHA `f7adb5d418d5b3af30379de240526e748a38af06d432161bde71b6ae9fff5698`. `scope.json` pins these before building;the extracted base tree and complete file hashes are retained here. This is neither of the earlier packed/certified-palette scopes in `adjacent-sgr-chain-20261212`.

The original prototype loops over already admitted consecutive SGR controls with no intervening text and no command observer. It leaves the final SGR before text on the original palette/replay path,advancing parser/input/absolute offsets for each prefix. Input shrinks on every continuation;there is no recursive dispatch. The ripgrep capture contains2223adjacent pairs among5225SGRs.

One small refinement confines loop-carried input/offset/skipped state to the CSI branch,leaving the original source-level ASCII/direct UTF8 paths outside the loop. It was tested as a third arm rather than assumed beneficial. Only terminal feed code changes;no sampling,archive/shift,or graphics implementation changes are in either patch.

All measurements use ordinary release targets,8MiBtargets,12trials,internal synchronous processCPU feed timers,120×40,4096-byte chunks. Three-arm CPU18 trials rotate every image through each order position;CPU8 pairs alternate. All raw projected terminal/history/style fields match across images and trials (only elapsed/CPU fields are excluded from digests). This is projection parity,not proof of arbitrary hidden state or pixel/presentation behavior. Native-target performance was not measured;the E-core here is CPU18,not CPU22.

| Case | Original chain CPU8 | Original chain CPU18 | CSI-only refinement CPU18 |
| --- | ---: | ---: | ---: |
| Actual ripgrep,0 |+4.96%|−0.48%|+2.10%|
| Actual ripgrep,360 |+0.46%|+2.60%|+2.11%|
| Actual primary Git,0 |−0.49%|−1.32%|−2.28%|
| Actual primary Git,360 |−0.10%|−1.12%|−4.55%|
| Actual word-diff,0 |+0.48%|+0.15%|−2.75%|
| Actual word-diff,360 |−0.14%|−1.34%|−5.91%|
| ASCII redraw,0 |−4.88%|−0.30%|+1.43%|
| Retained CJK,473 |−3.33%|−1.92%|−5.73%|
| Mixed emoji redraw,0 |−3.14%|−0.12%|+0.04%|
| Sustained mixed emoji,1024 |−1.17%|+1.99%|+0.40%|

Raw receipts also cover retained ASCII and a plain mixed-emoji control. The latter removes only SGR from the generated colored fixture and retains other framing;it is a synthetic control,not an application capture. Ratios are median paired feedCPU throughput changes;cross-run absolute rates are not compared.

The original chain's small real-input gains do not compensate for CPU8 ASCII/CJK/emoji regressions. The refinement fixes that particular source-level hot-path coupling but fails even more strongly on CPU18 Git/CJK. No hardware cache-miss counters were collected,so compiler/layout explanations are hypotheses,not demonstrated causes. No broad non-SGR or native-target recovery is claimed.

The original chain passes38selected split/REP/quiet tests: command observers,Frost,parser trace,missing-put quiet policy,and six wide/fusion oracles. Two added tests compare every prefix/every split against byte-at-a-time ingestion for adjacent SGR,REP,DSR reply order,malformed/incomplete CSI,combining/keycaps and narrow wraps. The quiet test prepends an SGR chain to missing-put requests at q0/q1/q2 and verifies exact replies plus unchanged rows/cursor. Graphics code itself is untouched. The performance-rejected CSI refinement did not advance to a separate conformance claim.

Extract `base-engine.tar.gz` and apply the desired rejected patch. Build independently with ordinary `cargo build --locked --offline --release --lib`,RUSTFLAGS unset,and compile `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. After extracting fixtures:

```sh
python3 replay.py --baseline BASELINE --candidate VARIANT --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

Use CPU8 for the original-chain pair repeat. The replayer uses pairs;the archived CPU18 assay used rotating three-arm order. `three-arm-e18.json.gz`,`pair-p8.json.gz`,source deltas,fixture bytes,hashes,and the38-test log are retained. Root's subsequent combined production is a separate source/image and contains neither prototype.
