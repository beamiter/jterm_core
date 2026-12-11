# Isolated RGB SGR lexical-cache working evidence

This pass is pinned to the preceding complete-palette source SHA `225a683e889c23eb90474823dc8fab72bde4229ff0bc7620c77db6a51e322211` and ordinary image `a00f1aec783c3cfd470f3b6399c62c9569f22b69f00e37a1920501a098ffc6f8`. It is **not** the later narrow-UTF8/Kitty integration. No shared source edits or adoption request were made. Further cross-core wide controls/additive latest-source checks are pending.

A fresh exact E18 feed-window profile of512primary Git replays has1865samples: UTF8 dispatch29.0%cumulative,wide+ASCII8.1%cumulative,short-SGR parser4.0%self. Archive reuse/rgb_patches15.1%/6.1% are separate owners. Two main-executable processCPU clock reads scope the sampled feed;projection is outside it.

The initial bounded two-entry parser cache stores exact RGB body bytes (including the terminating m),raw length and decoded parameter fields. It retains all admission guards and uses the same existing rendition application. It improves primary Git but thrashes on word-diff and changing colors. The refinement uses four entries and a cooldown after16consecutive misses,pausing255lookup attempts. It stores no terminal pen/cell/history state. One lazy boxed payload is at most512bytes by a passed unit assertion;the additional Option<Box> field is one pointer. This is not a history-charge or RSS claim,and overall Parser layout effects are not isolated.

Twelve alternating pairs,8MiBtargets,ordinary builds,120×40,4096-byte feeds,internal feed processCPU timers. All complete projected terminal/history/style hashes match;only timing fields are excluded.

| Four-entry/cooldown case | CPU8 change | CPU18 change |
| --- | ---: | ---: |
| Actual primary Git,0 |+5.63%|+2.16%|
| Actual primary Git,360 |+1.64%|+2.85%|
| Actual word-diff,0 |+6.16%|+5.63%|
| Actual word-diff,360 |+5.36%|+4.79%|
| Actual ripgrep,0 |−0.01%|+0.06%|
| Actual ripgrep,360 |+1.27%|−0.15%|
| Synthetic repeated RGB,0 |+9.85%|+5.15%|
| Synthetic repeated RGB,360 |+3.53%|+0.39%|
| Synthetic changing RGB,0 |+1.41%|−1.71%|
| Synthetic changing RGB,360 |+1.33%|−0.17%|

The initial two-entry E18 variant loses6.44%/5.12% on word-diff and5.18% on changing RGB without history;those receipts remain separate. An offline lexical-body sequence simulation—not runtime cache-hit instrumentation—finds word-diff working-set hit fractions5.76% with2entries and99.68% with4. Root replay/fragmentation can change runtime hit counts.

Two targeted unit tests pass. Warm-cache and fresh-parser results compare fields,raw returned prefix,count,offset,feed-start and parser snapshots across92160spelling/capacity/structural cases,including random channels,padded spellings,paired RGB,bold,underline/indexed/colon fallback,missing fields and overflow. Cached bodies do not bypass Frost,UTF8/CSI carry or pending replacement guards. Integration-wide tests and broad performance controls are not certified by this working receipt. Exact source patches,base source,all arrays,fixture bytes,profile and build identities are retained. All source changes stay in scratch for later current-base qualification.
