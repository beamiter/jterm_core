# Runtime input and helper events, 27 December 2026

## Reproduction

Run from a Linux checkout containing commit `c9295f52`. The client probe
uses synthetic JSON. No viewer, network connection or desktop is needed.

```sh
python3 docs/benchmarks/runtime-evolution-20261227/run.py --cpu 13 --pairs 10
```

[run.py](run.py) builds [probe.rs](probe.rs) in a temporary directory.
It reads the baseline private modules with `git show` and copies the same
modules from the working tree for the second build. Both use the current
engine and the same dependency versions from the root lockfile. Omit
`--cpu` to leave affinity unrestricted. Cargo needs its dependencies
cached for offline use.

Each sample uses the calling thread's CPU clock after 16 warmups. The table
reports median nanoseconds per operation across 20 runs of each release
binary, with ten AB and ten BA rounds in a seeded shuffle. A separate
instrumented build counts allocations and reallocations and sums their
requested sizes. These counts include the full replacement size of a
reallocation. RSS and retained memory are measured separately.

## Input queue and remote helper

The machine ran Rust 1.96 on shared x86-64 Linux, with no frequency or
CPU reservation. The queue probe allocates an owned input record, enqueues
it and accepts every offered prefix through a callback. Only the cold case
constructs a fresh queue each time. This omits terminal parsing, PTY
syscalls and rendering. The remote probe starts from serialized bytes
and includes decoding and destruction of the event. The largest catalog
has 1,024 sources and a 55,581-byte line, including its final newline.

| Workload | Baseline ns | Current ns | Change | Requested bytes before → after |
|---|---:|---:|---:|---:|
| One key | 21.8 | 20.5 | −5.9% | 1 → 1 |
| 256 keys | 4,040.4 | 3,910.5 | −3.2% | 256 → 256 |
| Two 8,192-byte records | 555.4 | 566.8 | +2.0% | 16,384 → 16,384 |
| One 8,192-byte record | 277.0 | 148.8 | −46.3% | 8,192 → 8,192 |
| 65,535-byte paste | 2,196.5 | 1,129.0 | −48.6% | 65,535 → 65,535 |
| Cold 65,535-byte paste | 2,233.1 | 1,148.3 | −48.6% | 131,086 → 65,551 |
| Command result | 190.0 | 175.6 | −7.5% | 265 → 9 |
| Snapshot without catalog | 176.0 | 171.5 | −2.5% | 615 → 359 |
| 1 source | 1,640.8 | 1,309.8 | −20.2% | 3,798 → 566 |
| 16 sources | 3,926.1 | 3,013.1 | −23.3% | 9,213 → 1,661 |
| 128 sources | 22,099.2 | 15,311.8 | −30.7% | 51,269 → 11,461 |
| 1,024 sources | 186,416.6 | 117,711.1 | −36.9% | 389,109 → 91,253 |

A large admitted input can supply its own queue storage. Two consecutive
8 KiB records still need the larger warm queue and ran slightly slower.
The helper scans the event tag and validates the whole line before
decoding the selected payload. This avoids an intermediate tree for the
catalog. At 1,024 sources the allocator saw 1,041 calls per event, down
from 2,076. Small differences are sensitive to host load.

## Local integration checks

```sh
cargo test --locked --manifest-path crates/jterm_remote_client/Cargo.toml --all-targets
cargo test --locked --manifest-path crates/jterm_runtime/Cargo.toml --all-targets --all-features -- --test-threads=1
cargo run --locked --release --manifest-path crates/jterm_runtime/Cargo.toml \
  --features linux-pty --example session_resource_baseline -- \
  --seconds 2 --lifecycle 100 --soak-seconds 120
```

The Unix tests exercise a blocked helper stdin, ordered command lines,
event EOF and an inherited stdout descriptor. Cancellation uses
nonblocking controller pipe ends on Unix. Other targets retain the
existing blocking fallback.

The resource example used the same engine at `c9295f52` for both builds.
The 64-session request admitted 32 sessions and reported 32 capacity
refusals. Both probes finished 100 lifecycle iterations and a 16-session
120-second soak, then returned to two threads, four file descriptors and
zero current history, frame and input bytes. Process RSS remained above
startup in both runs. Concurrent machine load varied throughout, so the
resource checks provide no end-to-end throughput comparison.

The same candidate also completed a 30-minute soak with 16 sessions
and one continuously writing child. Replace the example arguments after
`--` with `--seconds 2 --lifecycle 300 --soak-seconds 1800 --soak-only`
to repeat it. Shutdown again left two threads, four file descriptors and
zero current history, frame and input bytes.
