# Isolated jq compound/inherited-pen admission

This pass is pinned to `direct-history-viewport-20261212/final-engine.tar.gz`,SHA `5f7341a4c58ef8c132c739dcf775257be7cb53ed30538bb619f119fe64dd259f`,ordinary baseline `8a43c143446e7dd1fb89ebcae08959e4e1edca104965b830b6f8055ea21ec17a`. It replays the exact [actual jq1.6 PTY capture](../jq-pty-comparator-20261212/README.md),not a synthesized replacement. No shared production source was edited by this agent;root handles its independently verified selected composition.

The existing certified-row Grid/Screen APIs are reused unchanged. A new terminal preflight at column0 considers inherited bold/default pen plus leading indentation,or the exact compound1;39prefix. Admission requires a clean default suffix,primary history,normal literal ASCII,no insertion/pending wrap/single shift/hyperlink,only bold/protection flags,default background/foreground,default underline sidecar state,and no active/provisional grapheme. It verifies the entire fitting CRLF-terminated row before painting. Unsupported controls/styles,UTF8,overlong rows and other modes fall back before mutation.

The local admitted compound forms cover jq's0;32,0;39,34;1,1;39 and1;30,with reset semantics/protection preserved. Each span receives its exact pen;inherited bold indentation remains bold. The final pen is restored after normal CRLF handling. Span/control budgets remain8/16. Both old reset-led and new inherited variants use separate const-generic monomorphs;compound arms compile only for inherited admission.

## Correctness fix and proof scope

Root review caught a real early bug: a valid SGR-only CRLF row could leave span count0 and underflow the last-span index. Both frozen measured v2/v3 sources contain explicit count0 rejection. Control-only rows fall back untouched;the empty/control-only split regression passes. The unguarded initial prototype is not a frozen candidate here and must not be substituted.

Three added typed tests pass: a direct admission witness plus every-split ordinary-dispatch oracle checks full frames/raw cell rendition (including blank indentation),decompressed history/search text,charge,current pen,REP,unsupported events and ordered replies;it includes protected cells,hyperlinks,UTF8/keycap/invalid/NUL fallback,narrow wraps and stale completed-command tracking. A guard test uses an invalid active-anchor sentinel,a provisional checkpoint and UTF8 carry and verifies no preflight mutation. The count0 test covers empty/control-only rows at every split. `final-oracles.log` has these3tests plus an existing unrelated inherited-cursor test selected by the filter. Tests are expanded after the performance binary builds;library source is unchanged and separately hashed.

## Separate isolated v2/v3 receipts

V2 is the guarded const-generic library SHA `0e7a74a294ed7c3beb0ad87774ac3ac2484a7c2e75606d460f0eb2c9f9859f4b`,binary `43d8d605c4b8ad527dd87ffec7b44c1d3cec35efd0bbb448a6609d4b8b0fe7ba`. It tests history/cursor/pen before the input-prefix witness. V3 reorders only the algebraically equivalent gate to reject nonmatching input before those field reads;its source/binary are separately pinned. V2 source was reconstructed by that exact inverse ordering change and its library hash was verified against the measured freeze.

Ordinary release,12alternating pairs per case,8MiBtargets,120×40,4096-byte feeds,internal feed processCPU clocks. Every projected terminal/history/style digest matches. The broad isolated panel is the comparison below;smaller preliminary panels remain separately retained.

| Case | v2 CPU8 | v2 CPU18 | v3 CPU8 | v3 CPU18 |
| --- | ---: | ---: | ---: | ---: |
| Actual jq,history0 |−3.42%|−1.51%|−1.60%|−1.54%|
| Actual jq,history360 |+29.91%|+28.52%|+30.38%|+28.75%|
| Primary Git,history360 |−0.35%|+0.01%|+0.40%|−1.21%|
| Ripgrep,history360 |−0.25%|−0.08%|+0.28%|−2.32%|
| Retained CJK,473 |−3.26%|−5.28%|−1.40%|−5.08%|
| Changing styled UTF8,1024 |−1.04%|−6.05%|−0.04%|−7.72%|

The large jq gain is not presented as a balanced isolated win. Reordering the witness did not remove ordinary E-core blockers. The broad raw receipts also retain word-diff,ASCII,mixed emoji,repeated/changing RGB and all no-history counterparts. No native-target performance was measured by this assay,and no hardware-cache causal explanation is claimed for unrelated control movements.

Root independently measured an additional short certified-span writer with v2 and reported native E28 changing styled−2.18%,CJK−0.77%,and P14 retained jq+33.46%. Root's pressure/five-width viewport proofs and final Kitty/short-writer composition are **separate** from these isolated images. Those results are not silently substituted into this table. Root selected its combined v2 path;v3 was not selected. This archive records the independent source/performance/correctness evidence only.

Extract the base and apply the desired version's `candidate.patch`. Build ordinary `cargo build --locked --offline --release --lib`,RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS unset,in an independent target;compile archived `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. Extract fixtures,then:

```sh
python3 replay.py --baseline BASELINE --candidate CANDIDATE --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

Repeat on CPU8. The replayer checks exact fixture hashes and complete post-feed projection digests. Source archives,versioned patches,binary identities,raw timing arrays,expanded test source and proof logs are retained. Graphics,Grid archive code and projected viewport code were not edited by this agent.
