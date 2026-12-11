Three rejected Git codec experiments (2026-12-11)
================================================

No production candidate was adopted. On the captured 585,625-byte Git graph/diff stream, each variant preserved the baseline physical rows, cluster heads, cursor and styled projection in every measured run. This is scoped state equivalence, not full encoded-byte or retained-charge proof; no new unit tests or broad peer suite were warranted after the negative timings.

| Isolated change | History 0 | History 64 |
| --- | ---: | ---: |
| Ninth changed scalar falls back to existing interleaved-wide text rewrite | −0.72% | −0.68% |
| Above plus interleaved heuristic admits one or more wide continuations | −0.36% | −0.78% |
| Encoder reuses previous color/pen key after raw pen equality | −1.07% | −2.27% |

Figures are median paired process-CPU throughput changes, candidate/base−1, on CPU 6. Twelve alternating pairs used 15 payload repetitions (8,784,375 bytes) per sample for each history limit. Both builds used native optimized release libraries and the same optimized adapter. The host was busy; CPU time reduces descheduling noise, but these small differences do not establish a general regression. Raw times and binary hashes are in the three `*-git-cpu.json` files. The smaller initial wall-time pilot is separately retained as `interleaved-git.json`.

The untimed baseline histogram explains why extending the ninth-change path did not help. Of 3,203 fresh V4 observations, 3,061 had two wide continuations, 128 had four, and 14 had one; none met the existing interleaved threshold of eight. There were 5,495 calls with a wide template present, 666 cooldown skips and 2,162 successful reuse operations. All 2,162 operations that entered the scalar loop succeeded. The other 2,667 attempts failed the early pen/end-geometry guard. There were **zero ninth-scalar-change exits**. Single-template shape turnover is a more plausible next investigation than the patch-count limit for this payload. Counts describe one payload with history limit 64 and include no timing claims.

`diagnostic.patch` contains the counter implementation. Counters were absent from all timed variants. `profile.txt.gz` is the baseline gperftools profile (3,161 samples); compilation used debug information and frame pointers. It is evidence for where to investigate, not a timing comparison.

Reproduction
------------

`baseline-source.tar.gz` is a source-only standalone engine freeze, with dependency lockfile and the styled adapter. `baseline-source-hashes.json` records every engine source file. Its source tree matched `/tmp/jterm-git-retention.7ggNqn/base/crates/jterm_engine/src` exactly; HEAD and compiler details are recorded in `summary.json`. No binaries are included. The original scratch directory remains `/tmp/jterm-git-archive-yq89hut6`.

Extract the source archive into a fresh directory. For a candidate, apply its patch there with `patch -p3 < PATH/VARIANT.patch` (the source archive starts at `src/`). Build with `CARGO_BUILD_JOBS=1 RUSTFLAGS='-C target-cpu=native' cargo build --locked --release --manifest-path DIR/Cargo.toml --lib`. Link `styled-app-native.rs` using `rustc --edition=2021 -C opt-level=3 -C target-cpu=native`, `--extern jterm_engine=DIR/target/release/deps/libjterm_engine-HASH.rlib`, and `-L dependency=DIR/target/release/deps`.

Decompress `git-output.bin.gz` to a payload file. From the repository root, run `taskset -c 6 python3 PATH/cpu-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`. The runner uses the repository's `scripts/terminal-performance/libvte-unicode-compare.py` projection parser. Its optional final payload argument is a packaging-only convenience; original runs used the frozen path recorded above. `timings_ns` in these reports contains process CPU time, despite retaining the upstream runner's generic field name.
