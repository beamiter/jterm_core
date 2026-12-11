# UTF-8 dispatcher layout diagnostic (isolated; not adopted)

The exact previous/current terminal.rs files were identical. Current narrow-history changes touched archive selection and Kitty sizing. Rebuilding both snapshots through the same standalone package path reproduced changing UTF-8 E20 throughput −6.17%; changing styled UTF-8 was −0.29% in this rebuild, so the earlier −3.9% observation was not reproduced here.

The experimental patch moves the unchanged `dispatch_hosted_utf8_text` method into a private child module, preserving `#[inline(never)]`. It changes only internal visibility and source placement. No production source was changed. This is a code-layout experiment, not an algorithmic optimization.

| Exact baseline | CPU | Changing UTF-8 | Changing styled UTF-8 | Mixed emoji | Repeated UTF-8 |
|---|---|---:|---:|---:|---:|
| narrow-utf8-history final | E20 | +8.92% | +1.45% | −1.55% | ~0% |
| narrow-utf8-history final | P6 | +0.34% | +0.21% | +0.32% | +4.81% |
| packed-base | E20 | +0.93% | −1.29% | −0.88% | −0.91% |
| packed-base | P6 | −0.78% | −0.26% | +0.25% | −2.69% |

Each panel uses twelve alternating native optimized pairs, at least 16 MiB per workload, process CPU clock and exact complete styled projections. Packed cargo-tree E20 nine pairs at 8 MiB yielded +0.70% h0 / +0.75% h360. Packed primary Git E30 yielded +0.55% h0 / +11.42% h360; this isolated corpus result does not establish a broad win or repair changing workloads. Raw timings, payload hashes and executable fingerprints are retained alongside the runners. Positive means throughput improvement.

Feed-window gperftools profiling on E30 of the first current snapshot sampled 3240 baseline versus 2958 module samples. The method remains exactly 0x1680 bytes in both native ELFs but relocates from 0x64670 to 0x506c0. Similar function distributions and the disappearance of the win after packed archive composition support code-layout sensitivity; they do not establish a durable cause or recovery.

Packed candidate correctness: 695 engine unit tests passed. The isolated runtime linux-pty suite passed serially (214 unit, one ignored; 29 integration plus doctest). An initial parallel invocation failed 22 tests with process-global session-capacity exhaustion; that failed log is retained. All paired benchmark projections matched.

The module move fails the requested additive nonnegative changing-workload gate on packed-base and remains isolated. Parent may independently evaluate the patch with a later decoder; no such later result is represented here.

Sources: previous `complete-palette-line-20261212/final-engine.tar.gz`, current `narrow-utf8-history-20261212/final-engine.tar.gz`, packed `/tmp/jterm-narrow-palette-tkkop8uo/packed-base.tar.gz`. Scratch roots `/tmp/jterm-changing-repair-s0deqxf4` and `/tmp/jterm-packed-dispatch-5flcew0q` retain exact builds. Native binaries are deliberately omitted. Rebuild adapter with matching native RUSTFLAGS and invoke runners from the repository root; the scripts contain frozen local paths that must be adjusted for another checkout. `packed/module.patch` applies at repository root to packed-base. Paired runners use CLOCK_PROCESS_CPUTIME_ID; CPU affinity is supplied by taskset.
