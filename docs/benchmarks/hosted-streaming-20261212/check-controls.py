"""Measure process CPU for the same 31 deterministic native controls as the wall-clock run."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import runpy
import statistics
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=10)
    parser.add_argument("--mib", type=int, default=12)
    parser.add_argument("--workload", action="append")
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    folder = Path(__file__).resolve().parents[3] / "scripts/terminal-performance"
    streams = runpy.run_path(str(folder / "native-peer-ingest.py"))["workloads"]
    cases = streams(True, True, True, True, True)
    if args.workload:
        cases = {name: cases[name] for name in args.workload}
    executables = [args.baseline.resolve(), args.candidate.resolve()]
    result = {"cpu": args.cpu, "trials": args.trials, "mib": args.mib,
              "sha256": [hashlib.sha256(exe.read_bytes()).hexdigest() for exe in executables],
              "cases": {}}
    with tempfile.TemporaryDirectory() as temp:
        for name, (data, col, depth) in cases.items():
            count = math.ceil(args.mib * 2**20 / len(data))
            path = Path(temp) / name
            path.write_bytes(data)
            cpu = [[], []]
            digest = None
            for i in range(args.trials):
                for j in (i % 2, 1 - i % 2):
                    output = subprocess.check_output([executables[j], path, str(count),
                                                      "1024" if depth else "0"], timeout=90)
                    header, state = output.split(b"\n", 1)
                    _, wall, timing, *fields = header.split()
                    if list(map(int, fields)) != [39, col, depth, 120, 40] or min(int(wall), int(timing)) <= 0:
                        raise ValueError((name, header))
                    current = hashlib.sha256(state).hexdigest()
                    if digest is not None and current != digest:
                        raise ValueError((name, "projection changed", j))
                    digest = current
                    cpu[j].append(int(timing))
            ratio = statistics.median(x/y for x, y in zip(*cpu))
            result["cases"][name] = dict(cpu_ns=cpu, sha256=digest, bytes=count * len(data),
                                         median_paired_ratio=round(ratio, 5))
            print(name, round(100 * (ratio - 1), 2), flush=True)
    with args.output.open("x") as output:
        json.dump(result, output, separators=(",", ":"))
        output.write("\n")


if __name__ == "__main__":
    main()
