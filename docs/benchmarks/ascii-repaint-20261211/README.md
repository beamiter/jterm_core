# Hosted ASCII line repaint, 2026-12-11

Hosted can reuse a previously painted default-rendition ASCII prefix when the
same complete line arrives in an alternate screen or with history disabled.
The comparison uses exact input bytes and the painted-space mode. The write
keeps normal cursor, damage, and sidecar updates. A cell edit invalidates the
proof. Scrolling moves the proof with its cells. Complete `CSI m` and `CSI 0 m`
resets also call the shared rendition reducer directly.

## Native ingestion

Each pair processes the same input in 4096-byte chunks at 120×40 on an Intel
Core i9-14900K. Each of the twelve trials has approximately 32 MiB of input.
The binary order alternates between trials. Both Jterm builds use
`-C target-cpu=native`. The reference uses the signed libghostty-vt 1.1.0
artifact. Each row below reports the median paired throughput change measured
with whole-child user plus system CPU time. Raw output also includes the wall
time measured within ingestion and the SMT sibling activity. The matched cell
checksums include live and retained rows. Cursor checks include pending wrap.

| Workload | E core vs prior Jterm | P core vs prior Jterm | E core vs Ghostty | P core vs Ghostty |
| --- | ---: | ---: | ---: | ---: |
| ASCII redraw | +27.3% | +15.3% | +13.1% | +19.6% |
| ASCII scroll | −0.8% | −1.2% | +54.6% | +65.2% |
| Retained ASCII | −0.6% | −1.6% | | |
| Styled redraw | −1.0% | +0.1% | | |
| Retained styled spans | −1.7% | −3.2% | +15.2% | +3.3% |
| Changing emoji redraw | −0.8% | −4.9% | | |
| Retained scroll | | | −6.5% | −16.8% |

The ordinary release build on logical CPU 28 gained 24.0% over the prior
ordinary release on ASCII redraw and led Ghostty by 8.9%. All nine Vim
PTY checkpoints match the final Jterm build, libvte 0.84.1, and Ghostty 1.1.0
for text, nonblank logical columns, and cursor.

## Real Git output

The final ordinary build replayed the captured Git graph and changing diffs
with all five engines. Exact live and retained text, nonblank column heads,
and cursor match at both final history depths. Jterm and Ghostty also match
foreground and rendition on heads and decorated blanks, plus every background
slot. Each cell below is the median feed-phase CPU throughput in MiB/s over
ten samples at 8,784,375 bytes per sample on logical CPU 4. The two history
depths are interleaved with a rotating engine order.

| Saved rows | Final Jterm | Prior Jterm | Ghostty 1.1.0 | libvte 0.84.1 |
| --- | ---: | ---: | ---: | ---: |
| 0 | 135.39 | 143.40 | 138.96 | 94.37 |
| 360 | 61.31 | 64.40 | 166.90 | 58.18 |

The separate native Jterm pair on logical CPU 8 matched styled projections
and measured −3.0% throughput at zero saved rows and −1.5% at 64 saved rows.

One pass through the Git capture recorded 2,667 wide-template pen or
end-geometry misses and zero ninth-scalar exits.
[Codec diagnostic](../git-codec-negative-20261211/README.md)

The earlier retention measurement pins a separate engine snapshot and gives
the exact adapter build commands.
[Retention control provenance](../git-retention-controls-20261211/provenance.json)

The 1,438 engine unit and integration tests, seven engine doctests, strict
all-targets Clippy, the Linux PTY suite, and the GTK 4.14 embedded-terminal
smoke test passed. The test logs, source snapshots, CPU runners, raw per-trial
receipts, and exact Vim checkpoint projections are in this directory.
