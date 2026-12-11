# Official libghostty-vt tip reproducibility

Official signed tip asset `libghostty-vt-source.tar.gz` acquired on2026-12-12 identifies itself as **1.1.1-dev+90c6085**, release target commit `90c60853de95b1131cb560f443e429b22950bf1f`. Source SHA256 `a110fe870c350e3df397d7a379f36fc121006409924bd3e48e34dd7e4e374040` matches the official GitHub asset digest. Both minisign source and global/trusted-comment signatures were verified with the public key documented in [official packaging instructions](https://github.com/ghostty-org/ghostty/blob/main/PACKAGING-LIBGHOSTTY.md). `releases.json` preserves asset ID862334076, update time and official commit identity; the tip URL is mutable, so verify the exact digest before rebuilding.

This is a newer official **asset**, not a newer VT algorithm: every file in `src/` and the dependency manifest is byte-identical to signed1.1.0. `src-equality.json` retains file digests. Only four version/packaging files differ; `stable-to-tip.patch` records those differences. Do not attribute timing differences to a VT code improvement.

Built the real native static library using Zig0.17.1, ReleaseFast, `-Dcpu=native`, pinned existing dependency cache. The normal C adapter is compiled with `-O3 -march=native`. The fresh1.1.0 adapter uses identical flags and the pinned signed1.1.0 static library. `provenance.json` pins all binaries/library/source digests and build commands. Native jterm is the frozen ordinary inline-annotation+ASCII-padding build archived under `../archive-inline-annotations-20261212`; no source changes were made for this audit.

Actual captured Git PTY bytes,15 repeats,8,784,375 bytes,120×40,4096-byte feeds, grapheme mode on. Ten rotated trials per configuration on CPU8. Synchronous core feed processCPU only; final state projection occurs after timing. No GUI/presentation latency claim.

| Regime | jterm | Signed1.1.0 | Official tip |
| --- | ---: | ---: | ---: |
| History disabled |331.09|287.89|292.80|
| Native360 / Ghostty request550 |192.40|365.88|370.59|

Values are median MiB per processCPU second, scoped to this run. Small stable/tip differences are not a claimed performance gain; their VT sources are identical. All trials have deterministic final projections. All three match the complete live grid without history and the complete360 saved rows plus live40 in the history regime: text, nonblank physical column heads, rendition flags/colors, decorated blank cells and every physical background column.

Ghostty550 approximates the input-byte-weighted sampled mean retention of native360 on this exact stream (358.31 vs359.23) but retains a different page-pruning trajectory, as independently recorded in `../git-retention-trajectory-20261212`. Final-state parity and close sampled mean depth do not imply equal eviction schedules or memory use. The historical reference gap remains in this control; it is not explained by an obsolete adapter or a newer tip VT implementation.

Reproduce after building adapters from `scripts/terminal-performance/styled-app-ghostty.c`:

```sh
python3 replay.py --repo REPO --native NATIVE --stable GHOSTTY_STABLE --tip GHOSTTY_TIP \
  --payload git-output.bin --cpu 8 --trials 10 --output replay.json.gz
```

The payload is retained in `../git-styled-history-20261211/application-capture.zip`. `replay.json.gz` retains all raw timing metadata and complete state/style projections. Reproduction asserts state stability and styled parity. Use the pinned source hash or apply the archived four-file delta to the signed1.1.0 source; do not silently substitute a later mutable tip.
