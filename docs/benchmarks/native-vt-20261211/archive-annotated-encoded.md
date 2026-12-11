# Inline encoded-row annotations experiment

The isolated `AnnotatedEncoded` variant carries an encoded byte buffer and
annotation Arc directly in the existing archive-data enum payload. Encoded
rows with annotations and empty underline runs avoid allocating a separate
`DecoratedLineData` box. The measured row header remains 72 bytes.

The prototype preserves the previous conservative decoration reservation in
retained-byte accounting. Late copy-suffix installation promotes the value
to the boxed form so annotation lookup and existing wrapper behavior remain
consistent. Explicit underline runs and other base representations retain
the general decoration path.

| Experiment | Mixed emoji history | Retained Unicode | Retained CJK |
| --- | ---: | ---: | ---: |
| Original, 12 pairs / 24 MiB, CPU 6 | +2.22% | +5.48% | — |
| Original repeat, 16 pairs / 48 MiB, CPU 6 | +2.24% | +5.76% | — |
| Combined fenced core, 12 pairs / 24 MiB, CPU 13 | +2.28% | +2.81% | −3.20% |
| Separate CJK repeat, 12 pairs / 48 MiB, CPU 14 | — | — | −2.29% |

The patch remains outside production because the retained-CJK downside
persisted. All measured workload cell/cursor checks matched. The original
isolated core suite passed 657 tests, including two focused decoration-charge,
copy-suffix, revivable-wrapper and fallback tests. Combined full engine,
runtime and GTK suites were deferred after the performance gate failed.

Allocation instrumentation applies only to the original pre-combination
experiment. For 100 mixed-emoji fixture repeats, baseline total allocation
calls were 357,765 and the variant made 310,465 calls. Exact 56-byte calls fell
from 47,300 to zero. These are separate instrumented runs, excluded from the
throughput samples. Original executable fingerprints are recorded alongside
the counts in `archive-annotated-encoded-provenance.json`.

## Reproduce

Use an isolated checkout at revision
`1d427dad76d4d0bb4255cee8b87820c707b288ec`. The combined baseline patch
reconstructs the fenced source supplied for the control run. The final delta
contains the polished representation change and focused tests.

```sh
gzip -dc /path/to/archive-annotated-encoded-combined-baseline.patch.gz | git apply
RUSTFLAGS='-C target-cpu=native' cargo build --locked --release \
  --manifest-path crates/jterm_engine/Cargo.toml --example native_peer_ingest
cp crates/jterm_engine/target/release/examples/native_peer_ingest /tmp/archive-baseline
gzip -dc /path/to/archive-annotated-encoded.patch.gz | git apply
RUSTFLAGS='-C target-cpu=native' cargo build --locked --release \
  --manifest-path crates/jterm_engine/Cargo.toml --example native_peer_ingest
gzip -dc /path/to/archive-annotated-encoded-runner.py.gz > /tmp/archive-runner.py
python3 /tmp/archive-runner.py \
  --jterm crates/jterm_engine/target/release/examples/native_peer_ingest \
  --baseline /tmp/archive-baseline --cpu 13 --trials 12 --mib 24 \
  --extended-history --dense-cjk --archive-variability --complex-unicode \
  --workload mixed-emoji-history --workload retained-unicode \
  --workload retained-cjk --workload cluster-entropy-history \
  --workload retained-ascii --workload non-cjk-history \
  --output /tmp/archive-inline-result.json
```

The original baseline and original delta are separately preserved, together
with the earlier runner version. Rebuilding the original candidate in its
original build path reproduced its measured executable byte for byte. Build
paths and machine activity can affect new fingerprints and timing results.
Raw timings, sibling CPU activity, state receipts and binary hashes remain
in the four result JSON files.
