# Rejected one-parameter SGR fast decode on03:43 source

**No production edits were made.** The decoder is functionally promising but was kept out of root's final build because the P-core RGB-Git tradeoff is not balanced.

Exact source archive: `crop-query-and-archive-screens-20261212/final-engine.tar.gz`,SHA `9fa0ee9a8083f68de1c9caacf2281726aa85593458b8f7155cc45e83dddac7e3`. Ordinary baseline SHA `d6a4b14053b8f69fd5eff20a27fba957bac07016f33ef97d2421db4f9c36c1ac`. `scope.json` pins these before building;the exact base tree and parser-only rejected patch are retained. This is not a measurement of root's later palette-line/graphics composition.

Observed avoidable work: `take_hosted_sgr` applies an8-byte rejection filter and then the generic decimal parser even for common complete `1m`,`31m`,`32m`,`35m` tokens. The scratch decoder recognizes only complete one/two-digit single-field forms before that filter,writes the first parameter,advances the same raw offset and returns the same borrowed prefix/count. All bounded/Frost/Ground/UTF8-carry/replacement guards,field-capacity behavior and generic/RGB fallback remain. No replay sampling,archive/shift,graphics,chain coalescing or outlining changes are included.

Ordinary targets,12alternating paired trials,8MiBtargets,120×40,4096-byte feeds,history0/360. Internal synchronous processCPU clocks exclude projection. Every complete projected terminal/history/style digest is byte-identical between baseline/candidate and across trials,excluding only elapsed/CPU timing fields. This is not proof of arbitrary hidden state or pixel/presentation behavior. No native-target or direct CPU12 recovery is claimed.

| Actual capture / history | P-core CPU8 change | E-core CPU18 change |
| --- | ---: | ---: |
| ripgrep,0 |+12.90%|+5.01%|
| ripgrep,360 |+5.31%|+3.58%|
| Primary Git,0 |−2.06%|+0.45%|
| Primary Git,360 |−0.94%|+0.35%|
| Word-diff,0 |−1.14%|+3.71%|
| Word-diff,360 |−0.68%|+3.16%|

Wide controls are mostly flat or positive: CPU18 retained CJK+4.39%,mixed-emoji history+0.98%,sustained mixed emoji+2.98%;CPU8 ASCII redraw+2.17%,CJK+5.02%,mixed-emoji history/redraw about+1%. CPU18 changing UTF8−0.70% and CPU8 plain mixed emoji−0.45% remain in the raw receipts. These gains do not erase the explicit1–2% P-core RGB-Git losses. Decoder failure checks on RGB prefixes or indirect compiler/layout effects are possible explanations,not measured causal attribution. A terminator-first variant was suggested for future investigation but is not implemented or claimed here.

Two targeted unit tests pass:9000numeric spelling/capacity cases (values0–999,ordinary/two/three-character widths,capacities0/1/12) compare accepted fields and consumed offsets against the existing generic decoder,and guard tests preserve Frost,partial UTF8/CSI and pending replacement rejection.84selected integration tests also pass across SGR/colon forms,bounded parser/trace,Frost,ASCII,history,graphemes,command observers and every-prefix/every-split wide/fusion fixtures. Both logs are retained. This is a functional proof of the tested cases,not an adoption recommendation.

Extract `base-engine.tar.gz` and apply `rejected.patch`. Build with ordinary `cargo build --locked --offline --release --lib`,RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS unset,in an independent target. Compile archived `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. Extract `real-fixtures.zip` and reproduce:

```sh
python3 replay-real.py --baseline BASELINE --candidate CANDIDATE --fixtures REAL_FIXTURES \
  --cpu 18 --mib 8 --trials 12 --output fresh-real.json.gz
```

For generated controls,extract `controls-fixtures.zip` and use `replay-controls.py` with the same options. Repeat on CPU8 for the P-core panel. Plain mixed emoji is an explicitly synthetic SGR-stripped control retaining other framing. Raw arrays,all projection digests,fixtures,source delta,tests and binary/build identities are retained. Root's whole-line palette route is a separate change and did not incorporate this helper.
