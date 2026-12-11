# Adjacent SGR-chain assay: two explicitly different bases

This experiment loops over consecutive already-admitted SGR controls only when there is no intervening text and no command observer. The last control before text remains on the original palette/replay path. Each consumed control advances the input and absolute offset;no recursive dispatch or unbounded no-progress loop is introduced. The actual ripgrep capture has2223adjacent pairs among5225SGRs,so this targets repeated feed-driver turns rather than another rejected function-outlining scheme. No archive/shift/graphics or replay-sampling code is changed.

**Scope correction:** the first assay accidentally reused the preceding packed-styled source/image. Those receipts are retained only under `preceding-packed`;they are not evidence about the requested current freeze. A corrected rerun using the exact certified-palette-history source and binary is retained separately under `certified-palette`. No source was integrated or production change made in either scope.

| Freeze | Baseline ordinary SHA256 | Candidate ordinary SHA256 |
| --- | --- | --- |
| Preceding packed-styled |`c57c20bc…`|pinned in subfolder provenance|
| Requested certified-palette |`e277c0a7c1ae25553f5724a8d8c2f59b00d45d777998819ef0c0a9637ceefb69`|`9ed15f8cf665a604ad1bcdaccdc80c05ff1326263bd725cd913191442e072657`|

The current source archive SHA256 is `87e526e36574f5f1916d4d0d37cc2921be92d908c5829f4b2d63bb7c36e25101`,copied unchanged from `../certified-palette-history-20261212/final-engine.tar.gz`. The preceding source is retained in `../dispatch-layout-controls-20261212/base-engine.tar.gz`;its untouched rebuild was bit-identical to its baseline. The current image uses root's authoritative source/image binding;this assay does not claim an independent bit-identical rebuild of that second baseline.

All assays use ordinary release targets,12alternating pairs,8MiBtargets,120×40,4096-byte feeds,internal feed processCPU clocks. Every raw projected terminal/history/style field matches between each baseline/candidate and across trials;only elapsed/CPU fields are excluded from the digest. These are not GUI/presentation or reference-engine measurements,or proof of arbitrary unexposed state. No native-target CPU22 fix is claimed.

| Case | Preceding packed CPU18 change | Correct requested CPU18 change |
| --- | ---: | ---: |
| Actual ripgrep,history0 |+2.66%|+1.70%|
| Actual ripgrep,history360 |+1.86%|+4.22%|
| Actual primary Git,history360 |+3.85%|+0.93%|
| Actual word-diff,history0 |−3.12%|−0.51%|
| ASCII redraw,history0 |−3.11%|−2.58%|
| Retained CJK,473 |−4.76%|+5.00%|
| Sustained mixed emoji,1024 |+6.94%|+4.34%|
| Plain mixed emoji,473 |+3.98%|+1.26%|

The plain mixed-emoji case is a synthetic control with SGR removed from generated mixed-emoji history,retaining other framing. It is not an application capture. Ratios are paired within each exact source/image scope;these separately collected scopes do not isolate a causal explanation for the changes between columns.

The preceding packed CPU8 real-input panel also exists: ripgrep+3.86%0/+0.66%360,primary Git+0.96%0/+0.02%360,word-diff+0.68%0/+0.04%360. There is **no CPU8 current-certified rerun** here;do not transfer those numbers to the current freeze. Current selected case names in the raw receipt have duplicated numeric suffixes from the exploratory runner (`ripgrep00`,`ripgrep360360`,etc.);`summary.json` preserves them without silently rewriting the raw receipt.

**Verdict:** no adoption this wave. The corrected base changes eligibility materially—CJK changes direction—but ASCII redraw still regresses2.58%. Root explicitly chose to retain both exact scopes for future continuation and proceed with its separate combined production. These were performance experiments with projection parity;no conformance/adoption claim is made for the chain patch.

To reconstruct,extract each base and apply its own `chain.patch`. Build independently with ordinary `cargo build --locked --offline --release --lib`,RUSTFLAGS unset,then compile `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. Extract `fixtures.zip` and use the archived pair replayer:

```sh
python3 replay.py --baseline BASELINE --candidate CANDIDATE --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

The fixtures include more cases than the selected current rerun;the replayer measures the full manifest. Raw arrays,projection digests,source deltas and identities are retained. Rejected outlines/admission controls remain in the separate `dispatch-layout-controls-20261212` package,not part of this source patch.
