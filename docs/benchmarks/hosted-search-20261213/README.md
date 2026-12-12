# History search during scrollback eviction, 13 December 2026

Three versions of Jterm ran the same public search fixture on a shared
Linux x86-64 host. The first version, `5d39958b`, formats and searches
each window. The first index, `7c8f9c0d`, can exclude previously visited
windows at identical coordinates. The updated index, `5120ffba`, can
also exclude shifted windows using adjacent records, byte counts and
a check at the join. The full 320-query result set also matched the
merged engine at `30a93baf` after integrating the archive counter fix.

## Median thread CPU time in milliseconds

Each cell is the median of 12 per-process totals, with lower values
indicating less CPU time. The last column divides the first version's
median by the updated median. CPU 6 is a performance core and CPU 28
an efficiency core of an Intel Core i9-14900K.

| Series | CPU | Before | First index | Updated | Speedup |
| --- | ---: | ---: | ---: | ---: | ---: |
| 68 mixed queries | 6 | 85.928 | 12.236 | 11.449 | 7.51× |
| 68 mixed queries | 28 | 163.953 | 20.943 | 20.262 | 8.09× |
| 126 stationary queries | 6 | 141.116 | 25.147 | 16.414 | 8.60× |
| 126 stationary queries | 28 | 254.475 | 39.302 | 27.342 | 9.31× |
| 126 queries with appends | 6 | 140.644 | 243.600 | 19.631 | 7.16× |
| 126 queries with appends | 28 | 254.063 | 374.397 | 33.025 | 7.69× |

The first scan pays to build the index. Across the two mixed archives,
the sum of the first searches rose from 3.992 to 5.165 ms on CPU 6 and
from 7.815 to 9.614 ms on CPU 28. Later mixed misses fell from 74.889
to 5.885 ms and from 141.088 to 9.902 ms. Later mixed hits fell from
6.976 to 0.376 ms and from 13.719 to 0.632 ms. Each group has its own
median. Search timings depend on text composition, query order and the
frequency of appends. These results compare Jterm revisions only.

The mixed series uses 30,000 input lines each with and without extra
styles. The other two series run the same 18 probes on each of seven
inputs covering short lines, service logs, repeated lines, random
printable bytes, CJK, graphemes and soft wraps. The appending run feeds
236 additional logical lines per input in bursts of 1 to 65. Feeding
and result serialization are outside the timer. Each query creates a
fresh cursor with a 256 KiB window limit and stops at the first match
or end. It includes every step needed to reach that result.

The shifted lookup requires exact row byte lengths and rejects ambiguous
padding. A possible match or collision goes through the ordinary search.
The newest 32,768 rows are eligible. The index allocates 16-entry pages
on demand, with at most 104 KiB of entries and a 256-byte directory on
this host. This storage is separate from the 8 MiB archive charge.
No source text or query is held in an index entry.

## Verification and reproduction

Run `python3 -B docs/benchmarks/hosted-search-20261213/check.py` from the
repository root. The [records](measurements.zip) preserve one shared set
of non-timing fields per series and both clocks for every query. The
runner required byte-identical non-timing fields across builds, CPUs
and trials, including the complete UTF-8 result window, byte range,
revision, steps, archive extents and charge. The checker reconstructs
all 216 CSV outputs and checks each SHA-256 digest. It prints wall and
thread CPU medians for first searches, later misses, hits and totals.

To repeat with Rust 1.97.1 and Python 3.12 on Linux, use two available
logical CPUs. The commands below build the three release libraries
separately and link one example source against each. All six launch
orders run twice per CPU.

```bash
set -eu
work=$(mktemp -d)
bench=docs/benchmarks/hosted-search-20261213
engine=crates/jterm_engine
for pair in before=5d39958b indexed=7c8f9c0d updated=5120ffba
do
    label=${pair%=*}
    revision=${pair#*=}
    mkdir "$work/$label"
    git archive "$revision" "$engine" | tar -x -C "$work/$label"
    cargo build --release --locked --lib --target-dir "$work/$label/target" \
        --manifest-path "$work/$label/$engine/Cargo.toml"
    lib="$work/$label/target/release"
    rustc --edition=2021 -D warnings -C opt-level=3 --crate-name history_operation_baseline \
        --extern jterm_engine="$lib/libjterm_engine.rlib" -L dependency="$lib/deps" \
        "$engine/examples/history_operation_baseline.rs" -o "$work/$label/run"
done
python3 -B "$bench/measure.py" --before "$work/before/run" --indexed "$work/indexed/run" \
    --updated "$work/updated/run" --cpus 6 28 --trials 12 --out "$work/new.zip"
python3 -B "$bench/check.py" "$work/new.zip"
```
