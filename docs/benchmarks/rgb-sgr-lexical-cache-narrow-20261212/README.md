# RGB lexical cache qualified against the current narrow-UTF8 freeze

**Verdict: reject integration on this base. No shared source was edited.** Functional projection equivalence does not compensate for the new-base performance regressions.

The experiment is rebased onto `narrow-utf8-history-20261212/final-engine.tar.gz`,source SHA `55b30e20a50c420effea795101621cf9a47ff2ef472b4419132ce9ae0d4dd8f2`,ordinary baseline SHA `f2534e0d43130a46c95eebc69ed1e7334ce288a12b77b8825f8be73e2cee1a48`. The baseline was located by matching the authoritative digest (`git-current-ordinary`),copied before measurement,and recorded in `scope.json`. Earlier positive results under the complete-palette a00f1aec source remain in the separate [old working receipt](../rgb-sgr-lexical-cache-20261212/README.md);they are not current-base proof.

Only parser.rs changes. The four-entry cache maps exact RGB SGR bytes to raw end/count/parameter fields;it stores no final rendition,cell,history or graphics state. It retains the existing parser admission guards and existing semantic application. After16consecutive misses,it pauses255lookup attempts to bound changing-style overhead. All cache copies are fixed-size/bounded. The scratch source plus new focused tests is reconstructible from the base archive and `rejected.patch`.

Ordinary release builds,12alternating paired trials,8MiBtargets,CPU8(P)/CPU18(E),120×40,4096-byte chunks. Internal synchronous feed processCPU clocks exclude projection. Every projected terminal/history/style digest matches between baseline/candidate and across trials,excluding only elapsed/CPU fields. Native-target,presentation latency and arbitrary unexposed state are not certified here.

| Actual capture / history | CPU8 change | CPU18 change |
| --- | ---: | ---: |
| Primary Git,0 |+2.25%|+0.12%|
| Primary Git,360 |+0.28%|+0.34%|
| Word-diff,0 |+2.97%|+0.25%|
| Word-diff,360 |+2.33%|−0.96%|
| ripgrep,0 |+1.45%|−2.50%|
| ripgrep,360 |−1.57%|+0.20%|

The distinct generated color controls use identical ASCII message structure but either two recurring RGB bodies or512changing six-channel colors. They are not application captures. Changing RGB loses3.80%P/2.79%E without history and0.13%P/1.54%E at360;repeated RGB gives+1.37%P/+1.85%E without history and+4.63%P/−0.53%E at360.

The stronger blocker is the broad UTF8 panel: E18 sustained changing unstyled UTF8−10.02%,changing styled−8.78%,repeated styled−1.93%;CPU8 changes are−1.88%,−2.73%,−1.91%. Mixed-emoji redraw changes+0.91%E/−1.27%P. All raw control results and projection hashes are retained. These are not a balanced win,and no source merge is requested.

Two targeted tests pass. Warm-cache/fresh-parser results compare complete fields,raw prefix/count,offset,feed-start and snapshots over92160capacity/spelling/structural comparisons,including paired RGB,bold,underline/indexed/colon fallback,padded numbers,changing channels,missing/overflow fields,and12/13-field boundaries. Cached entries cannot bypass bounded/Frost,partial UTF8/CSI,or pending replacement guards;batching/C1 compatibility is checked against the cold parser.84selected integration tests pass for SGR/colon forms,bounded parser/trace,Frost,ASCII,history,graphemes,observers and every-prefix/every-split fusion boundaries. Logs are retained.

Memory is measured,not inferred as a throughput explanation: cache payload464bytes,entry104bytes,optional cache pointer8bytes;Parser264→272bytes,Terminal4112bytes in both images. The payload is fixed and cannot grow with stream length. Allocator overhead is excluded. These are not history-charge or RSS measurements. Parser layout/codegen coupling is a hypothesis for the non-RGB regressions;no cache-miss hardware counters or isolated layout-only ablation establish it causally.

Reconstruct by extracting `base-engine.tar.gz` and applying `rejected.patch`. Build ordinary `cargo build --locked --offline --release --lib` with RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS unset,in an independent target;compile `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. Extract fixtures and reproduce:

```sh
python3 replay.py --baseline BASELINE --candidate CANDIDATE --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

Repeat on CPU8. The fixture manifest retains history limits and input hashes;`real-*`,`colors-*`,`wide-*` retain all CPU samples and projected-state digests. Source/build/binary identities and memory receipts are pinned in provenance. Subsequent mainline archive/Kitty work is outside this exact scope.
