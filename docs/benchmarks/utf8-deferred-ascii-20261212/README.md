# Defer only the unstable final ASCII scalar

The exact preceding final ordinary adapter SHA256 `113bc834b37be0226fcf11ff959cb48778e8759cf5b1dfbc4f0ee17d6912f621` is the baseline. Source came from the authoritative `archive-twelve-patches-20261212/final-engine.tar.gz`; an independent durable copy is retained here as `base-engine.tar.gz`. This task changed only the UTF8 terminal route and its regression fixtures, with no Grid/archive codec or history mutation changes.

Previously, wide+ASCII fusion rejected the entire ASCII suffix when its final digit,`#`,or`*` could later form a keycap. The candidate leaves that final scalar for the existing streaming writer and fuses the preceding known prefix. A following printable ASCII scalar proves a boundary for that prefix even when its final character is also a keycap base. The final scalar still receives the existing provisional treatment for later VS/keycap growth,including when input splits there. At least two ASCII characters remain required for fusion; existing width,margin,charset,observer and grapheme guards remain.

The candidate was approved and applied for **final combined verification**, not adopted solely on these isolated numbers. `fusion.patch` records the measured source delta and `applied-formatted.patch` the shared formatted form. Exact isolated candidate adapter SHA `8bb5edea1024ddf0169ee192a8617210c50ca022d5cbd9615c0f6ae6382c2cf5`; `candidate-engine.tar.gz` pins its library source and expanded tests. The root combined image includes separate concurrent work, so these are not measurements of that final composition.

Fresh exact-baseline feed-window profile on sustained changing unstyled UTF8:CPU18,8192×37,888bytes=310,378,496bytes,3982samples. The validated shim records two main-executable processCPU clock reads and excludes projection. Full final state/style projection hash matches the A/B baseline. Dispatcher63.6%cumulative/7.2%self; narrow batching11.0%cumulative/6.2%self; hosted UTF8 parsing/validation6.9%cumulative; replay preparation4.1%cumulative/1.4%self. Cumulative shares overlap and must not be summed.

Two initial isolated hypotheses were rejected despite improving the target: plain-line replay backoff+3.25% changing UTF8 but−6.64% real primary Git; uninitialized-prefix SmallVec batching+4.72% target but−4.21% changing styled UTF8 and−2.47% mixed emoji. Their patches and screen receipt are retained. Neither entered production.

The narrow deferral candidate uses ordinary release flags with RUSTFLAGS unset. Twelve rotating paired trials per configuration,8MiB targets,internal synchronous feed processCPU clocks; all raw complete terminal/history/style projections are byte-identical. The visible-state hash excludes only elapsed/CPU timing fields. Input bytes are unchanged. Real Git main and word-diff are actual captured PTY application output.

| Input,retained limit | P-core CPU8 change | E-core CPU18 change |
| --- | ---: | ---: |
| Changing unstyled UTF8,1024 |+10.46%|+17.69%|
| Repeated UTF8,1024 |−0.07%|−0.09%|
| Changing styled UTF8,1024 |+0.75%|−2.48% initial|
| Mixed emoji,473 |+0.61%|+1.70%|
| Actual primary Git,1024 |+1.32%|+4.71%|
| Actual word-diff,1024 |+0.07%|+1.57%|

**Scoped regression:** focused24paired E18 trials at16MiB confirm changing styled UTF8−2.28%. This exact fixture has no newly eligible growable-ASCII tail after its wide scalars. The indirect codegen/branch-layout explanation is a hypothesis,not measured causal attribution. The regression is retained and must be considered in the root combined panel.

Both isolated and shared formatted source pass96 selected integration tests: ASCII/history,grapheme clusters,width/contraction,parser conformance,command-block observers and wideASCII fusion. Expanded every-prefix/every-split fixtures include long numeric suffixes,`#`/`*`,VS15/VS16,keycaps,combining marks,ZWJ,malformed/truncatedUTF8,wrap widths1/2/3/7/32,insert/autowrap-off,underline,REP,margins and charsets. The existing oracle compares cells,cursor,all saved history,cluster/underline/wrap metadata and ordered replies against byte-at-a-time ingestion. Both test logs are retained. These checks do not prove every terminal behavior.

Rebuild each archived engine with ordinary `cargo build --locked --offline --release --lib` (RUSTFLAGS unset); compile archived `adapter.rs` using `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. Extract `fixtures.zip` and reproduce:

```sh
python3 replay.py --baseline BASELINE --candidate CANDIDATE --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

Use CPU8 for the P-core repeat. The focused styled repeat used only the styled-changing fixture,16MiB,24pairs. Timed feed uses4096-byte chunks. Raw receipts retain every CPU sample and complete-state/style digest; source and binary identities are pinned in provenance. The standalone profile uses the earlier validated feed-window shim from `../git-feed-profile-20261211` and gperftools; it is not a paired speed benchmark.
