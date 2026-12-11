# Actual Git retention trajectories

The same captured real Git PTY bytes as `../git-styled-history-20261211/application-capture.zip` were replayed 15 times (8,784,375 bytes), 120×40, 4096-byte feed chunks, grapheme mode on. CPU8. No production changes. `provenance.json` pins the ordinary-release fused engine snapshot, rlib, matrix ELF, signed libghostty-vt1.1.0 library and adapters. This frozen engine is not necessarily the latest worktree.

Ghostty requested64 and360 produce identical 2,145 depth samples: final360, range1–383, 222 observed decreases, input-byte-weighted mean of post-chunk samples191.36. Native fixed360 yields mean359.23 and no decreases. Final360 equality therefore conceals a substantially different retention trajectory. This sampling is neither continuous-time residency nor memory consumption; multiple per-line events inside a chunk are hidden.

Ghostty requested550 yields final360 and sampled mean358.31 (range19–550), close to native360's mean359.23. It retains a different eviction schedule. Request512 yields mean320.81;720 yields527.22. These are controls, not changes to production semantics or exact capacity equivalents.

Ten rotated process-CPU replay samples per configuration give native191 181.94, native360 185.69, Ghostty64 356.71, Ghostty550 358.97 MiB/s. The smaller native fixed depth does not eliminate the throughput gap. The near-mean-depth control also leaves it. These are synchronous core feed scopes, not GUI latency; state projection occurs after timing. Rates are specific to CPU8 and this capture, not a comparison against earlier CPU4 rates.

`mean-depth-control.json.gz` retains timing and full projections. The native360/Ghostty550 pair matches all360 saved rows plus live40: text, nonblank physical column heads, styles, decorated blanks and every background column. All configurations match the common191-row suffix plus live grid. `checkpoints.json.gz` additionally verifies five earlier input prefixes, including both sides of pruning: native/Ghostty depths360/377 before pruning,360/33 after, and360/8 later. Their available common suffixes and live grid match. Differences in dropped rows are retained, not normalized away in raw evidence.

Reproduce trajectory binaries with the archived `native.rs` linked to the frozen ordinary-release engine and `ghostty.c` linked to the pinned signed1.1.0 library:

```sh
rustc --edition=2021 -C opt-level=3 native.rs --extern jterm_engine=RLIB -L dependency=DEPS -o native
cc -std=c11 -O3 -DGHOSTTY_STATIC -I PREFIX/include ghostty.c PREFIX/lib/libghostty-vt.a -o ghostty
taskset -c 8 ./native git-output.bin 15 360 > native360.csv
taskset -c 8 ./ghostty git-output.bin 15 64 --grapheme-mode=on > ghostty64.csv
taskset -c 8 ./ghostty git-output.bin 15 550 --grapheme-mode=on > ghostty550.csv
```

Each CSV row is cumulative input bytes, actual public saved-row count. To reproduce timing use the normal `styled-app-native.rs` / `styled-app-ghostty.c` adapters, same arguments and 10 trials, rotating four configurations native191/native360/Ghostty64/Ghostty550 each trial. Neither trajectory-query nor CSV-print overhead is included in the separate timing receipt.
