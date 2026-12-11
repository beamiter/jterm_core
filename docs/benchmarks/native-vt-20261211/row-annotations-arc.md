# Row annotation ownership experiment

This experimental migration uses `triomphe 0.1.16` for immutable shared
`RowAnnotations` owners. Text and image resources keep their existing
`std::sync::Arc` ownership. Row byte accounting keeps the previous conservative
Arc header charge, preserving admission identities.

The baseline profile contains 7,490 CPU samples. Arc clone/drop account for
9.2% of own samples, and `RowAnnotations::make_mut` accounts for 1.6%.
The experiment replaces its weak-reference locking with the upstream
implementation's strong-count uniqueness check. Internal row metadata type
adaptations are included in the measured variant.

Twelve alternating fresh-process pairs on CPU 6, with approximately 24 MiB
per trial, produced these median paired throughput changes. All tested cell
and cursor states matched.

| Workload | Change |
| --- | ---: |
| Mixed emoji history | +1.88% |
| Cluster history | +1.86% |
| Singleton annotation redraw | +1.84% |

The variant remains outside production. The improvement is small for the
additional dependency and private ownership migration. Full private test type
migration, broader performance controls, MSRV and runtime/GTK validation
remain unverified. An initial scratch run used an old baseline executable
after a compile failure. That run was aborted and excluded. The archived
samples use the successfully built, distinct variant executable.

`row-annotations-arc.json` contains raw timings, state checks, executable
fingerprints and sibling CPU activity. `row-annotations-arc-profile.txt`
contains the baseline profile's leading entries. Source, compiler, profiling
and dependency details are in `row-annotations-arc-provenance.json`.

## Reproduce

Start from revision `1d427dad76d4d0bb4255cee8b87820c707b288ec`. Apply the
baseline patch from the extracted repository root and build its executable.
Preserve that executable before applying the experimental patch and rebuilding.
The patches also preserve the benchmark adapter and runner versions used.

```sh
gzip -dc /path/to/row-annotations-arc-baseline.patch.gz | git apply
RUSTFLAGS='-C target-cpu=native' cargo build --locked --release \
  --manifest-path crates/jterm_engine/Cargo.toml --example native_peer_ingest
cp crates/jterm_engine/target/release/examples/native_peer_ingest /tmp/row-arc-baseline
gzip -dc /path/to/row-annotations-arc.patch.gz | git apply
RUSTFLAGS='-C target-cpu=native' cargo build --locked --release \
  --manifest-path crates/jterm_engine/Cargo.toml --example native_peer_ingest
python3 scripts/terminal-performance/native-peer-ingest.py \
  --jterm crates/jterm_engine/target/release/examples/native_peer_ingest \
  --baseline /tmp/row-arc-baseline --cpu 6 --trials 12 --mib 24 \
  --extended-history --complex-unicode --workload mixed-emoji-history \
  --workload cluster-history --workload singleton-annotation-redraw \
  --output /tmp/row-arc-result.json
```

The patches were applied to a fresh extraction of the recorded revision.
All 72 build source, manifest, lock and adapter files matched the measured
variant, and its release build passed.

Run in an isolated checkout. Build paths can affect executable fingerprints
and code placement. The recorded measurements belong to the original source
snapshot and machine identified in the provenance file.
