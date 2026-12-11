# Bounded UTF8 emoticon admission

A scratch experiment admits79 pinned stable-width emoticons U+1F600–U+1F64F, excluding U+1F610😐, to the existing fixed-width UTF8 route and wide+ASCII fusion. Unicode segmentation17.0.0 and width18.0.0 are explicit admission guards. This avoids repeated generic extension/presentation work for bare stable emoticons followed by ordinary text, while retaining the existing active-cluster and write guards.

The original80-scalar proposal was **rejected by the exhaustive proof**: 😐 becomes one column under VS15. `rejected-range-proof.log` records that failure. The corrected proof checks natural width, VS15/VS16 width and both boundary directions against every printable ASCII scalar for all79 admitted codepoints. The excluded scalar is explicitly checked and covered by a fallback fixture. Do not substitute the rejected80-scalar binary or its preliminary timings.

`measured-base-engine.tar.gz` and `measured-candidate-engine.tar.gz` preserve the exact isolated source snapshots. Release builds use ordinary target flags with RUSTFLAGS unset. `candidate.patch` is the measured source delta; `applied-formatted.patch` is its formatted shared-tree form. Root approved applying it for **combined measurement and tests**, not final adoption based only on isolated results. The combined root source also contains independent later archive/parser work, so these numbers are not measurements of that final combination.

Twelve alternating paired trials per configuration,8MiB targets; synchronous processCPU feed interval only. Complete final live/history state and style projections equal across both engines and all trials. Projection happens after timing. Real main Git and word-diff inputs are separately captured actual application PTY bytes, not reconstructed ANSI traces. CPU8 is a P core,CPU18 an E core.

| Actual input / history | CPU8 throughput change | CPU18 throughput change |
| --- | ---: | ---: |
| Primary Git,0 |+3.52%|+3.09%|
| Primary Git,360 |+0.39%|+3.74%|
| Word-diff,0 |+1.05%|+1.33%|
| Word-diff,360 |+0.18%|+2.18%|

The E-core control panel covers styledASCII,plainASCII,Greek,CJK,mixed Greek/Unicode,and complex emoji. Most ASCII/CJK/Greek results are near flat (−0.85% to+1.0%); mixed Greek/Unicode no-history improves4.27%. **Complex emoji no-history regresses:** initial panel−1.90%, then24paired trials at16MiB confirm−1.41%; retained control repeat−0.21%. This workload contains ZWJ/modifier/flag clusters outside the admitted range. The regression is retained as a measured tradeoff, not dismissed as noise or hidden in a mean. Final adoption requires the root combined speed/regression panel.

Three earlier compiler/admission variants showed no robust gain and were rejected (`screen.json`). A smaller dispatch-only version also failed to improve the tradeoff: focused complex E-core−1.27%/−1.50%, and weak real P-core results including word-diff history−0.92%. Their receipts are retained separately; the approved patch is the full corrected79-scalar variant.

Shared formatted source passed96 integration tests plus1 exhaustive proof (97total). Selected suites cover ASCII/history,grapheme clusters,width/contraction,parser conformance,command-block observers,and wideASCII fusion. The new hostile per-prefix/per-split oracle compares against single-byte ingestion, including columns1/2/3/7/32,wrapping,REP,insert/autowrap-off,underline,Prepend,combining,VS15/VS16,modifiers,ZWJ,keycaps,invalid and truncatedUTF8; it compares physical rows/cursor,all saved history,cluster text,annotations and ordered replies. Logs are retained. No parser.rs or terminal/tests.rs changes were made by this task.

Raw A/B receipts retain both engines' complete final state/style projections and all CPU samples. `summary.json` supplies exact paired ratios and binary identities. `control-inputs.tar.gz` contains generated control bytes; main real input is `../git-styled-history-20261211/application-capture.zip` and alternate input `../git-worddiff-20261212/git-output.bin`. For reproduction compile `scripts/terminal-performance/styled-app-native.rs` against each archived ordinary engine rlib, then replay4096-byte chunks with history0/360, repeat enough times to exceed8MiB,alternate engine order over12trials, and compare complete parsed state/style projections after feed timing. Focused mixed-emoji repeats use16MiB and24trials. Retain each paired processCPU ratio rather than comparing cross-run absolute rates.
