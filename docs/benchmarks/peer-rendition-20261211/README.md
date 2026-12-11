# Physical rendition diagnostics

The full hard-line corpus contains 786,720 cells per engine across 22 workloads.
The cell dumps reconstruct all 44 previously recorded physical-v1 hashes.
Eleven workload hashes differ. All 62,384 differing cells are wide continuations
whose sole differing field is bold. Ghostty's stored tail bold equals the
adjacent Jterm lead bold. Cursor, text, width, colors and other compared style
fields match. The classification counts and first cell examples are retained
in [corpus-cells.json](corpus-cells.json).

The seven small fixtures also reconstruct all 14 original hashes. Their two
known categories are wide-tail style and plain blank foreground. Negative
controls keep inverse/decorated blank foreground, background and unmatched
wide-tail rendition observable. GTK texture comparisons are retained under
[gtk](gtk). These measurements cover stored physical cells and their
classification. The physical-v1 checksum definition is preserved.

Use the frozen hard-line engine from
[its provenance](../native-vt-20261211/hard-line-provenance.json) and replace
only its native peer example with the diagnostic example. The immutable
adapter and classifier sources are in
[cell-diagnostic-sources.tar.gz](cell-diagnostic-sources.tar.gz).

```sh
RUSTFLAGS='-C target-cpu=native' cargo build --locked --release \
  --manifest-path FROZEN/crates/jterm_engine/Cargo.toml --example native_peer_ingest
cc -std=c11 -Wall -Wextra -Werror -O3 -DGHOSTTY_STATIC \
  -I /tmp/ghostty-vt-prefix/include scripts/terminal-performance/native_peer_ingest.c \
  /tmp/ghostty-vt-prefix/lib/libghostty-vt.a -o /tmp/ghostty-peer-diagnostic
gzip -dc docs/benchmarks/native-vt-20261211/hard-line-runner.py.gz > /tmp/hard-line-runner.py
taskset -c 10 python3 scripts/terminal-performance/peer-rendition.py \
  --jterm FROZEN/crates/jterm_engine/target/release/examples/native_peer_ingest \
  --ghostty /tmp/ghostty-peer-diagnostic \
  --corpus-manifest docs/benchmarks/native-vt-20261211/hard-line-rendition-v1.json \
  --workload-runner /tmp/hard-line-runner.py --output /tmp/physical-cells.json
python3 -m unittest discover -s scripts/terminal-performance -p test_peer_rendition.py
```

The diagnostic option `--dump-rendition-v1` emits a cursor record followed by
CSV cell coordinates and all physical-v1 fields. The corpus classifier checks
payload identity, row counts, cursor states and recorded hashes before
reporting field categories. Dumping and classification follow ingestion.
