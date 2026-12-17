# Native and Hosted redraws, 17 December 2026

The baseline is the preceding [cursor checkpoint](../hosted-cursor-20261217/README.md).
Rebuilding that working tree reproduced its Hosted binary SHA-256 digest.
The measurements use Rust 1.97.1 on one i9-14900K with each process pinned
to logical CPU 6 or 28. The machine remained shared, with no frequency
control. The workloads were available during development.

## Hosted

The four cursor cases and five changing views use 120 × 40, 4096-byte
feeds, no saved rows and the tracked Hosted configuration. Each adapter
ran once for state verification and 12 times for timing at 6 MiB or more
per trial. The driver rotates and reverses adapter order. The table gives
median MiB per process CPU second. The external adapter uses
[libghostty-vt 1.1.1-dev+90c6085](../ghostty-tip-20261212/provenance.json)
with grapheme mode enabled.

| Case | CPU 6 prior | Current | Ghostty | CPU 28 prior | Current | Ghostty |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sparse cursor updates | 411.1 | 432.5 | 318.7 | 249.1 | 264.2 | 183.9 |
| Relative movement | 339.3 | 364.2 | 311.6 | 173.1 | 182.2 | 163.3 |
| Chinese dashboard | 242.1 | 314.1 | 248.6 | 189.2 | 207.5 | 170.2 |
| Mixed Han blocks | 230.1 | 635.3 | 67.5 | 140.4 | 409.7 | 44.3 |
| Status and queue | 681.8 | 693.0 | 758.5 | 407.4 | 408.9 | 412.1 |
| Colored list | 411.7 | 506.4 | 434.6 | 263.3 | 299.3 | 257.6 |
| Space overwrites | 808.2 | 814.1 | 696.0 | 447.8 | 451.1 | 348.8 |
| Wide labels and accents | 150.5 | 163.3 | 118.8 | 113.3 | 113.2 | 75.2 |
| Progress bar | 816.2 | 822.8 | 774.6 | 478.1 | 484.1 | 462.0 |

Both Jterm builds produced matching final projections including pending
wrap. Ghostty matched text, nonblank column heads, cursor, nonblank styles,
styled blanks and background columns on all nine cases. Jterm had higher
median throughput on eight cases on each CPU. Ghostty led on the status
and queue stream on both. Relative median absolute deviation reached
3.15% on CPU 6 and 1.50% on CPU 28. Small differences may be noise.

Sixteen existing controls used eight trials of at least 4 MiB. The ASCII
redraw control rose from 2306 to 4653 MiB/s on CPU 6 and from 1349 to
2537 MiB/s on CPU 28. Across the other fifteen cases, the geometric mean
of candidate-to-prior rates was 0.996× and 1.001×. Variable-length random
lines saw the largest reductions, 3.1% and 1.8% respectively. See the
[raw trials](measurements.zip) for the selected control names, state
digests and wall times.

## Native

The [native probe](../../../scripts/terminal-performance/native-redraw.rs)
calls the public Ember and FrostLegacy feed methods on a small headless
host. It sends eight changing frames of 40 cursor-addressed rows per
repetition. The ASCII, mixed and Han inputs have the same column count.
The final grid check uses the source strings and known character widths,
including both halves of wide glyphs. Each trial checks for a clean parser,
the final cursor position and, when enabled, a clean grapheme report.

The table gives geometric means of the three per-input ratios of prior
to current median elapsed time. Eight alternating process pairs ran on
each CPU. Each process warms up once per input and mode. Ordinary results
use a dedicated 8 MiB replay. The optional grapheme measurements use the
1 MiB replay with both modes. Each replay rounds up to a whole input.

| CPU | Ember ordinary | Ember graphemes | Frost ordinary | Frost graphemes |
| ---: | ---: | ---: | ---: | ---: |
| 6 | 1.004× | 1.418× | 0.997× | 1.501× |
| 28 | 1.000× | 1.348× | 0.999× | 1.443× |

The first shorter run (`initial-*.csv`) showed ordinary-mode means as low
as 0.930× on CPU 28. The probe gained a flag for longer isolated ordinary
runs (`ordinary-*.csv`). Those and a repeat of the original mixed schedule
(`native-*.csv`) put ordinary performance close to parity. Both rounds
showed higher throughput with the optional grapheme feeds. The choices
of input mode in the applications remain unchanged.

These measurements cover engine work. The native host consumes callbacks
without implementing a GUI. Neither panel measures PTY transport,
compositor presentation, input latency or the performance of an installed app.

## Verification

From the repository root, validate the saved results and source hashes.

```sh
report=docs/benchmarks/native-and-hosted-redraw-20261217
python3 -B "$report/check.py"
sha256sum -c "$report/sources.sha256"
```

To rebuild in a new temporary directory, apply the [prior source patch](baseline.patch.gz)
only to the extracted baseline. Set `ghostty` to the compiled peer described
in the [adapter instructions](../../../scripts/terminal-performance/README.md).
The [binary hashes](binaries.sha256) include the initial and final native probes.

```bash
set -eu
work=$(mktemp -d)
scripts=scripts/terminal-performance
mkdir "$work/baseline" "$work/candidate"
git archive 4f0b4c84debda24e44ee8372414fa51460ae07ed crates/jterm_engine |
  tar -x -C "$work/baseline"
gzip -dc "$report/baseline.patch.gz" | (cd "$work/baseline" && git apply -)
for tag in baseline candidate; do
  tree="$work/$tag"
  source="$tree"
  if [[ $tag == candidate ]]; then source="$PWD"; fi
  cargo build --locked --release --lib --target-dir "$tree/target" \
    --manifest-path "$source/crates/jterm_engine/Cargo.toml"
  flags=(--edition=2021 -C opt-level=3 -L dependency="$tree/target/release/deps"
         --extern jterm_engine="$tree/target/release/libjterm_engine.rlib")
  rustc "${flags[@]}" "$scripts/styled-app-native.rs" -o "$tree/peer"
  rustc "${flags[@]}" "$scripts/native-redraw.rs" -o "$tree/native"
done
for cpu in 6 28; do
  for suite in cursor edits; do
    python3 -B "$scripts/hosted-control-panel.py" --tracked --cpu "$cpu" \
      --suite "$suite" --trials 12 --mib 6 --ghostty "$ghostty" \
      --baseline "$work/baseline/peer" --candidate "$work/candidate/peer" \
      --output "$work/$suite-$cpu.json"
  done
  for mode in ordinary native; do
    args=()
    if [[ $mode == ordinary ]]; then args=(--ordinary-only); fi
    echo build,trial,profile,graphemes,corpus,bytes,elapsed_ns > "$work/$mode-$cpu.csv"
    for trial in {0..7}; do
      order=(baseline candidate)
      if ((trial % 2)); then order=(candidate baseline); fi
      for tag in "${order[@]}"; do
        taskset -c "$cpu" "$work/$tag/native" "$trial" "${args[@]}" |
          sed "s/^/$tag,/" >> "$work/$mode-$cpu.csv"
      done
    done
  done
done
```

The control run uses `--suite all --trials 8 --mib 4` without an external
adapter. Supply one `--case` per case listed in `control-6.json`.
