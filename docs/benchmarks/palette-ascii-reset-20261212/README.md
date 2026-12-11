# Fitting palette ASCII before a complete reset

Observed target: actual ripgrep PTY capture,72,134bytes,SHA `884c41764c2c6f824ac62393b6f061c3a81c685c3c75282dc75e8f264827e1cf`. It contains3002 reset controls,722bold,722red,704green and75magenta controls. The preceding [exact baseline profile](../retained-utf8-ripgrep-20261212/profile/final-ripgrep360-cum.txt) records2095feed-window samples on CPU12: driver12.3%self,ASCII print28.4%cumulative,checkpoint creation4.2%cumulative,and SGR-tail replay preparation6.0%cumulative. Nested shares must not be summed. This motivated reducing dispatch/checkpoint work around short colored tokens, independently of archive codecs.

The minimal helper applies only after a single explicit foreground-palette SGR (30–37 or90–97). It accepts a fitting literal ASCII span of at least two characters and its complete `ESC[m` or`ESC[0m` reset. It excludes insertion,pending wrap,single shift,mapped charsets,row checkpoint metadata and command observers. The known admitted reset closes the graphic under existing Hosted semantics, so the span needs no provisional final-digit checkpoint. Every other case falls back to the original path.

The old parser single-cell API and both original terminal single-cell helper bodies are byte-identical to baseline (`legacy-helper-equality.json`). Broader coalescing variants were rejected after regressing primary Git by up to7.05%; their patches and receipts remain separate. They are not the approved implementation.

Baseline exact ordinary adapter SHA `1f4b72d518036cf7fcb67bc19abe1fdcd6c624273a03243ac06fb877e7d25df7`. Rebuilding the untouched authoritative source in a fresh isolated target produced the **same binary hash**, verifying source/configuration calibration. Isolated minimal candidate SHA `0f8348ba7502e5dbb69d6bc19d9ca2659f5c3a4a2404ba33f4289eccda2f5934`. Ordinary release flags,RUSTFLAGS unset,same archived adapter source. Both engine snapshots are retained here.

Twelve alternating paired trials per configuration,8MiB targets,120×40,4096-byte feeds,history0/360. Synchronous internal processCPU feed timing excludes post-feed projection. Complete terminal/history/style projections are byte-identical across both engines and all trials; their digests retain cursor,actual saved count,raw text,physical heads,styles,decorated blanks and background columns,excluding only elapsed/CPU fields. This is a core feed comparison,not GUI/presentation latency or a fresh reference-engine benchmark.

| Actual capture / history | P-core CPU8 change | E-core CPU18 change |
| --- | ---: | ---: |
| ripgrep,0 |+52.55%|+41.16%|
| ripgrep,360 |+17.03%|+25.77%|
| Primary Git,0 |−1.72%|+0.90%|
| Primary Git,360 |−1.28%|−0.26%|
| Word-diff,0 |−1.10%|+2.43%|
| Word-diff,360 |−1.46%|+1.52%|

**Tradeoff:** the isolated P-core RGB-Git losses of about1–1.7% remain explicit. The candidate was approved/applied for final combined verification; final adoption requires the combined speed panel. These isolated ratios must not be presented as final composition measurements. The unchanged-source calibration rules out a baseline build mismatch; indirect compiler/layout effects on non-palette inputs remain a hypothesis rather than causal proof.

The isolated candidate passes84 selected integration tests across SGR/colon forms,bounded parser/trace,Frost,ASCII,history,graphemes,observers and byte-split wide fusion. The new oracle compares every prefix/every split to byte-at-a-time ingestion,including palette spans,RGB fallback,malformed/overflow/colon SGR,REP,VS16/keycaps/combining,invalid/truncatedUTF8,wrapping at widths1/2/3/7/32,insert/autowrap-off,mapped charset,underline,preexisting wide/cluster metadata and DSR replies. It checks physical rows,cursor,all saved history,clusters,underline/wrap metadata and ordered replies. Logs are retained.

**Final composition distinction:** after approval,root bounded parser lookahead to `min(tail.len(),max)` before the exact reset match. Isolated measurements/source archives above use the earlier unbounded-prefix lookahead. The dedicated hostile split oracle was rerun on the bounded parser and passed; parser SHA `4329204fbf531b9a4c9f07c05f37550a296c6430035d6e075da87aad08adb6c7` stayed stable during that test. `bounded-oracle.json` records this scope. The final combined named-archive/Kitty/parser image and its performance belong to root's separate receipt. This task changed no Grid/codec/Kitty source.

Rebuild each archived engine with ordinary `cargo build --locked --offline --release --lib`,RUSTFLAGS unset; compile `adapter.rs` with `rustc --edition=2021 -C opt-level=3 --extern jterm_engine=RLIB -L dependency=DEPS`. Extract `fixtures.zip`,then:

```sh
python3 replay.py --baseline BASELINE --candidate CANDIDATE --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

Repeat on CPU8 for the P-core panel. Raw sample arrays,exact state/style digests,source patches,baseline calibration and build identities are retained. The earlier `palette-controls-e18.json.gz` is explicitly the rejected refactor's control panel,not a performance certification of the minimal helper.
