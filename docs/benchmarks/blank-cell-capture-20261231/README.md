# Reusing a certified empty cell row (2026-12-31)

Baseline `792e901179390c7de5a40a1a5597b32c3b3fbf6d` with the
independent Clippy needless-borrow correction applied to both measured
builds. Rust 1.101.0 verified from the official manifest and component
SHA-256s. Locked engine dependency SHA-256:
`be230d0724483eef22d0ed4e40cee12986386470f7a3e3910cafc3e182adde47`.

A zero tracked grid content bound proves that every raw cell is default;
a visually empty row with written spaces, nondefault style, or a
conservative nonzero bound does not enter the fast path. Keep one
immutable default-cell Arc per terminal at the current column width.
Only raw cells share the allocation. Wrap, underline, annotation,
copy suffix, cursor and publication identity remain independent.
Clear the cache on width change; held frames retain their own Arcs.
No change to the conservative delivery charge or protocol checks.

## Actual public output recordings

The six existing public captures and SHA-256s are specified in
[recorded-frame-replay](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility).
Same six recordings, actual engine Release parse/capture/delta/live
receiver, fixed repacketization (not original PTY boundaries). The
receiver was required to reconstruct each frame. At 4,096 bytes both
builds returned identical complete Debug and raw reply / retained
text witnesses (including initial held frame):
40x120 SHA-256 `4d71cb6f009e2c48a7aafa4dfe1d973b309000b819a07e16fd7c855f8c0f6576`;
128x256 `2bf6d5600cc02926d02c0c9750de47a35655b79f04a96869f2c0785cff8e992e`.
All timed and allocation pairs preserve the per-packet patch count,
logical delivery charge, and within-build reconstruction equality.

Separate allocation-counted binaries count successful-call requests
around frame capture only; System allocator, no claim about RSS.
Three pairs each at CPU 2 and 6, all per-configuration totals
identical across all six pairs:

| grid | bytes per packet | packets | allocation calls old → new | requested bytes old → new |
|---|---:|---:|---:|---:|
| 40x120 | 64 | 15380 | 66024 → 63532 | 73800848 → 68976336 |
| 128x256 | 64 | 15380 | 65595 → 63173 | 179849040 → 169889776 |
| 40x120 | 4096 | 242 | 9803 → 9740 | 17987312 → 17865344 |
| 128x256 | 4096 | 242 | 13125 → 13063 | 52268432 → 52013488 |

For 64-byte packets that is about 6.5% and 5.5% fewer total requested
capture bytes, not a whole-terminal memory reduction. The initial
capture-local-only alternative saved just 3–5 allocation requests per
configuration and was not adopted. Each terminal may retain one
additional immutable width-sized blank row even if no visible row is
blank; ordinary frame charge intentionally remains unchanged.

Uninstrumented wall-clock replay uses eight measured alternating pairs
after one warmup per grid/packet/CPU, retained in b-ab.csv and b-aa.csv
(64 measured AB, 64 AA). The host had substantial scheduling noise:
capture sum median at CPU2 40x120/64B 45.03→52.17 ms, CPU6
37.03→29.89 ms; CPU2 128x256/64B 97.25→84.56 ms, CPU6
95.83→88.12 ms. A/A itself shows large shifts (e.g. CPU6 40x120
64B 52.03→36.03 ms). No general speed or P95 claim.

## Reproduction

Use clean isolated baseline and candidate checkouts, copy the same
allocation example from this directory into both engine example folders.
Compile both with `cargo build --locked --release --manifest-path
crates/jterm_engine/Cargo.toml --example actual_capture_alloc --example
actual_frame_replay`; use the example executables printed by Cargo.
Extract the same six captures as in the linked documentation.
Then run:

```sh
python3 measure.py /path/old/actual_frame_replay /path/new/actual_frame_replay captures ab.csv AB
python3 measure.py /path/old/actual_frame_replay /path/new/actual_frame_replay captures aa.csv AA
python3 alloc_measure.py /path/old/actual_capture_alloc /path/new/actual_capture_alloc captures alloc.csv
```

The scripts require logical CPUs 2 and 6 or adjustment to available
affinity. Do not compare across dissimilar hosts. Ordinary product
code contains no benchmark allocator. The actual new two Rust
regressions exercise nonadjacent default blank reuse, visually blank
negative controls, full-erase reuse across arbitrary frames, wide and
combining text, exact delta application, alternate screen and old-width
snapshot protection. Native display and physical input remain separate.

Separate thread-CPU-clock builds (`actual_capture_cpu.rs`, copying the
example into the engine's existing examples directory so its
`support/operation_clock.rs` is available) used the same 64 retained
AB and 64 AA pairs. Only measured capture CPU includes two clock reads.
At 64B CPU2 40x120 median 38.64→31.01ms (6/8), 128x256
85.07→82.32ms (4/8). At CPU6 those medians were 42.74→43.41ms
(3/8) and 167.11→152.43ms (3/8). For the 128x256 4KiB arm CPU2
7.60→12.07ms (2/8) while CPU6 6.16→4.92ms (5/8); A/A CPU2
9.12→5.65ms and CPU6 9.04→10.23ms. These CPU controls are also mixed;
the adoption is for reproducibly fewer allocations, not throughput.
Use `cpu_measure.py` with the same arguments as `measure.py`.

Final production checks: strict engine all-target Clippy, 991 release
library tests, 20 frame-budget and two new frame-capture tests, all
passed. Earlier direct Clippy on the exact parent independently
reproduced the needless-borrow failure before its one-line correction.
