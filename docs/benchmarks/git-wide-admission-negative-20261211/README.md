Rejected wide admission/writer probes
====================================

No production change was adopted. Four isolated variants failed to improve actual Git throughput after the integrated four-slot/suffix/offset/preservation changes.

| Variant | Git history0 | Git history360 |
| --- | ---: | ---: |
| Exact legacy-run delta on changed adjacent edges | −2.84% | −2.00% |
| Cached wide admission proof for all8 possible patches | −0.26% | −2.13% |
| Cached one-byte maximum safe patch count | −0.34% | −0.60% |
| Fresh short-row encoder emits ASCII bytes directly | −0.35% | −0.19% |

These are median paired process-CPU throughput changes, candidate/base−1. Each used12 alternating pairs on CPU6,15 repetitions of the585,625-byte Git payload (8,784,375 bytes per sample), separately at history limits0 and360. Both libraries used native optimized release options and the same styled adapter. Every measured styled projection matched. The host was busy, so small differences should be treated as no demonstrated benefit rather than a general regression claim.

The edge-delta prototype caches original legacy-run count and updates only edges adjacent to admitted scalar changes, deduplicating neighboring changes. The constant proof uses the fact that8 scalar changes can remove at most16 adjacent run boundaries. The safe-count variant precomputes how many such changes remain below the existing compact-vs-legacy admission threshold, avoiding per-hit arithmetic. All three keep ASCII/full rewrite admission unchanged. The writer variant changes only direct ASCII emission in short-row staging. Patches preserve each exact experiment.

No full encoded-byte/retained-charge proof, new tests or broader controls were run after the negative measurements; none of these variants were proposed for integration. Results apply only to these whole-feed samples. They do not establish that another implementation of these mechanisms cannot help.

Reproduction
------------

`baseline-source.tar.gz` is the exact source-only standalone freeze, with manifest, lockfile and styled adapter. Extract a fresh copy per experiment and apply its patch using `patch -p3`. Build with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`. Link the archived adapter with `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib`, and `-L dependency=DIR/target/release/deps`.

The payload is `../git-codec-negative-20261211/git-output.bin.gz`, with digest recorded in `summary.json`. From the repository root run `taskset -c6 python3 PATH/cpu-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. The packaged runner adds only an optional payload argument; its original is archived. Generic `timings_ns` JSON fields contain process CPU time.

Source hashes, raw timings and binary hashes are retained. Original scratch: `/tmp/jterm-wide-edge-ic1pv5jv`. No binaries or changes to signed manifests are included.
