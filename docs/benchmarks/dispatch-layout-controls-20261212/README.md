# Rejected dispatch layout and admission experiments

Baseline is the authoritative packed-styled-ripgrep final ordinary image SHA `c57c20bca7846ccb44440779d8dc06db2975442aa5a947f4dd9624a33c073871`. A fresh unchanged-source rebuild produces the identical binary. The exact source and adapter are retained here. All experiments are scratch-only; **none was applied to shared production**. Concurrent root archive certificate and replay sampling changes remain separate.

The latest [baseline profile](../packed-styled-ripgrep-20261212/profile/final-ripgrep360-cum.txt) has1721samples,with feed driver11.3%self and palette-reset helper7.9%cumulative/2.8%self. Three hypotheses were tested:

- `outline`: move the zero-ASCII escape/UTF8 branch to an out-of-line helper. Monomorphized driver machine code shrinks4927→3088bytes (−37.3%),with1578bytes in the extracted helper. Driver local stack reservation shrinks712→664bytes. Exact symbol/prologue receipts are retained.
- `sgr-outline`: outline only CSI/SGR,leaving direct UTF8 dispatch in the original hot wrapper. Driver becomes3232bytes;helper1479bytes. This reduces forwarding on non-SGR input but still changes code layout.
- `admission`: retain ASCII-batching and fitting-length checks,but express redundant parser bounded/Ground/UTF8-carry checks as debug preconditions immediately after the preceding SGR already admitted those states. This was tested only in scratch and rejected; production retains all prior checks.

These are ordinary-target CPU18 E-core assays,not a native-target CPU22 reproduction. Eight-MiB targets,12trials,internal processCPU feed clocks excluding projection. Real capture pairs alternate order; the four-arm control panel rotates all images through every order position. Every projected terminal/history/style field matches byte-exactly across images and trials (only elapsed/CPU timing fields are excluded from digests). This does not prove arbitrary unexposed terminal state or rendering behavior.

| Case / retained scope | Outline | SGR-only outline | Admission |
| --- | ---: | ---: | ---: |
| Actual ripgrep,0 |+1.54%|+0.50%|+0.55%|
| Actual ripgrep,360 |+1.35%|+0.65%|+0.54%|
| Actual primary Git,360 |−3.23%|−3.81%|−0.68%|
| Actual word-diff,360 |+4.05%|+1.16%|−0.53%|
| Retained CJK,473 |−4.53%|−0.33%|−0.05%|
| Mixed emoji history,473 |+2.02%|+0.45%|−1.26%|
| Sustained mixed emoji,1024 |+4.05%|+3.69%|+0.37%|
| Changing UTF8,1024 |+8.86%|+5.49%|−1.18%|
| SGR-stripped mixed emoji,473 |−1.70%|−2.65%|+0.04%|

All ratios are median paired feedCPU throughput changes. Full results include ASCII/redraw and other controls. The plain mixed-emoji fixture is an explicitly synthetic control made by removing only SGR from the generated colored fixture;other framing is retained. It is not an actual application capture and is not compared for absolute speed against a differently encoded fixture.

**Verdict:** reject all three. Smaller driver code/local stack did not produce a balanced win: outlining recovers one sustained emoji case while regressing primary Git,and the wider split also regresses CJK. The plain emoji control fails to establish a general non-SGR recovery. No hardware cache-miss counters were collected,so code-layout/cache explanations remain hypotheses rather than demonstrated causal attribution. Admission saves only about0.5% on the target while introducing small regressions elsewhere;there is no reason to relax production checks for this result. Rejected variants were not advanced to a conformance/adoption claim.

`base-engine.tar.gz` plus each rejected patch reconstructs its source. Build independently with ordinary release flags,RUSTFLAGS unset,then compile `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. No sampling/codec/graphics changes are present in these patches. `fixtures.zip` retains actual ripgrep/Git captures plus exact generated controls and their scope/history manifest. For a fresh baseline/candidate pair after extracting fixtures:

```sh
python3 replay.py --baseline BASELINE --candidate VARIANT --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

The replayer compares all fixture pairs;the archived original control panel used four-arm rotating order instead. Projections occur after the timed feed. Raw arrays,projection digests,build/symbol identities and source deltas are retained. No production change should be inferred from these negative receipts.
