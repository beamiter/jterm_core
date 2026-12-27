# Recorded terminal output replay: round 13 frame changes
Independent headless replay with Rust 1.101.0 (4fe83d837), locked engine
release builds on logical CPU 4 of a shared AMD EPYC 9V74 host.
Baseline 028e3062150dad67e69e144ba2b8f251ef0ba526; candidate
38f52a932dc9ff6ab4c677dbacb5a3b1aa8c4a66. Only compare same configuration
within this run. Input is recorded application output, not a live application
or native/physical rendering test. Packet sizes are deliberately fixed; they
are not the original PTY read boundaries.

| packet / grid | packets | full-height patches | delta + apply P50 (ms) | delta + apply P95 (ms) | faster pairs | total P50 (ms) |
|---|---:|---:|---:|---:|---:|---:|
| 4096 / 40×120 | 242 | 222 | 0.7035 → 0.3930 | 6.1524 → 1.9853 | 12/15 | 13.2916 → 10.9657 |
| 1024 / 40×120 | 963 | 836 | 2.0106 → 1.4524 | 2.4943 → 1.8375 | 15/15 | 14.9164 → 13.6246 |
| 4096 / 128×256 | 242 | 208 | 1.5938 → 0.9909 | 18.2387 → 1.3820 | 15/15 | 15.1083 → 12.9194 |

Times are sums of per-packet Rust Instant intervals over all six recordings,
then median and nearest-rank P95 over 15 alternating fresh process pairs
after one warm-up pair per configuration. Total includes feed, capture,
delta creation and immediate receiver application, not rendering or
assertion/logging. Each receiver reconstructs the full frame exactly.
The retained initial frame stays alive. In the separate verification pass
both revisions agree byte-for-byte on the serialized public Debug frame
witness, raw replies, history/counts, patch counts, delivery charge, and
final retained text (1447 packet witnesses across the three configurations).
Debug is not a serialization of every private field; full frame equality
within each build is also tested after every packet. No host frame budget
or protocol gate changed.

The baseline/baseline control uses eight measured pairs after one warm-up
pair. Total medians (A → B) 10.9193→9.8588, 17.5611→16.5916 and
13.3844→13.9807 ms; delta/application P50 0.5852→0.6100,
2.3571→2.2204 and 1.4428→1.6190 ms respectively. This host shows large
wall-time spikes, especially in the 4096-byte arms. Do not interpret
tail ratios or aggregate feed-to-apply rates as a general speedup. The
1 KiB delta/application median improvement is repeated in every pair,
whereas individual workloads such as cargo-tree and Vim do not uniformly
improve. No end-to-end latency, physical display or five-host claim.
[Run totals](run-totals.csv) include warm-up pair 00, old/new and A/A.

## Inputs and reproducibility

Extract the existing public capture fixtures from the candidate checkout:

```sh
mkdir captures
cp docs/benchmarks/cargo-tree-pty-20261212/cargo-tree.bin captures/cargo-tree.bin
cp docs/benchmarks/git-worddiff-20261212/git-output.bin captures/git-worddiff.bin
unzip -p docs/benchmarks/git-styled-history-20261211/application-capture.zip git-output.bin > captures/git-styled.bin
unzip -p docs/benchmarks/jq-pty-comparator-20261212/application-capture.zip jq-output.bin > captures/jq.bin
unzip -p docs/benchmarks/vim-tui-20261211/capture.zip output.bin > captures/vim.bin
unzip -p docs/benchmarks/ripgrep-palette-parity-20261212/context-capture.zip rg-output.bin > captures/rg.bin
```

SHA256:
- cargo-tree ff79b4e1594b70e91ae100da35453af48568b10c1fee7a8577fe62d54f45f5b4
- git-styled 8f6e8f2ec9d56065810f9f558ebfeaedcbeb9dfe414878c67e70e5631d2748f8
- git-worddiff 57e8c6e0c31bce601cccaf8eef4b85ce72ffc61df2cb8c74fb7ce115d774dcd9
- jq 5b5dd8062dcd688e9a8e408e9062a59d560c90fbd0255051b30d04e5ffab0a8d
- rg 2c23b4093665678abf9d5067fb7725d35dcae76238256a3a42b5ad49895e0e6d
- vim 44daf6330a07239542195d177e4aa52de71177f89cb2283e47fe2bc009b30170

Copy the same `crates/jterm_engine/examples/actual_frame_replay.rs` into
both pinned worktrees. Build each with
`cargo build --locked --release --manifest-path crates/jterm_engine/Cargo.toml --example actual_frame_replay`.
Copy the resulting example binaries to replay-old/new. Use the same
alphabetically ordered files each time:

```sh
taskset -c 4 ./replay-old verify 4096 40 120 captures/*.bin | sha256sum
taskset -c 4 ./replay-new verify 4096 40 120 captures/*.bin | sha256sum
taskset -c 4 ./replay-old time 4096 40 120 captures/*.bin > old.csv
taskset -c 4 ./replay-new time 4096 40 120 captures/*.bin > new.csv
```

Repeat with the other two configurations. Rotate pair order each time.
The verification hashes in the order above are
4d71cb6f009e2c48a7aafa4dfe1d973b309000b819a07e16fd7c855f8c0f6576,
91d0c8b1d85274e760a5ff848a7332c245811de5241f3f83817c73605f3fe6c4,
2bf6d5600cc02926d02c0c9750de47a35655b79f04a96869f2c0785cff8e992e.
