Actual cargo-tree PTY diagnostic
===============================

The capture runs `cargo tree --offline --locked --workspace --edges normal --charset utf8 --color always` in a 120×40 PTY with OPOST and ONLCR. Its 9,661 bytes contain 137 lines and 565 box-drawing scalars. The capture records the command, tool version, workspace lock hash and payload digest. The original workspace manifests and lockfile are archived alongside it.

One replay produces 104 saved rows on all three engines. Complete live and saved text, nonblank columns and cursor match. Jterm and Ghostty also match styled heads, decorated blanks and backgrounds. The VTE helper exposes text, columns and cursor for the comparison.

| Prior ordinary baseline diagnostic | Jterm | Signed Ghostty tip | Actual VTE widget |
| --- | ---: | ---: | ---: |
| History disabled, feed MiB/CPU s | 121.94 | 149.36 | 122.42 |
| Requested 360 rows, observed saved | 360 | 136 | 360 |
| Requested 360 rows, feed MiB/CPU s | 58.51 | 159.16 | 70.97 |

Each regime uses six rotated trials per engine on CPU 20, with 869 repeats (8,395,409 bytes) and 4,096-byte feed chunks. The regimes alternate by trial. This diagnostic uses the ordinary Jterm release binary from the crop-query comparison. The newer build has its own [no-history receipt](../complete-palette-line-20261212/cargo-tree-h0-final.json).

The retained measurements use the engines' observed depths. Ghostty's page-based limit leaves 136 saved rows. All six trials match the complete shared 136-row suffix plus the 40 live rows. The first trial also confirms full text, column and cursor equality for the 360 saved rows in Jterm and VTE. The VTE adapter measures a GTK widget, and the Jterm and Ghostty adapters are headless. The archive preserves CPU times, row counts, binary hashes and complete projection receipts.

The box-drawing scalars exercise width-one UTF-8 writes and styled non-ASCII archive paths.

Reproduction
------------

Replay `cargo-tree.bin` with the adapters and arguments in `probe.py` and `measure.py`. Use a private Xvfb display for VTE. The scripts preserve the original adapter paths. `one-replay.json` records the first-payload checks, and `diagnostic-throughput.json` records the rotated timings and comparisons. Gzipped text receipts preserve every observed row, column head and available style.
