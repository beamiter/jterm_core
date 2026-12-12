"""Run the same history operation example against three frozen engines."""
import argparse
from hashlib import sha256
from itertools import permutations
import json
import os
from pathlib import Path
import subprocess
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

ENGINES = ("before", "indexed", "updated")
ORDERS = tuple(permutations(ENGINES))
SERIES = ("query", "stable", "append")
FIXTURE = Path(__file__).resolve().parents[3] / "crates/jterm_engine/examples"
HEADER = (
    "corpus,rows,bytes,query_index,query_hex,wall_ns,thread_cpu_ns,steps,found,"
    "revision,offset,total_rows,row_count,start,end,text_hex,extent_start,extent_end"
)


def split_result(raw, name):
    header, *rows = raw.decode("ascii").splitlines()
    if header != HEADER or len(rows) != (68 if name == "query" else 126):
        raise ValueError(f"incomplete {name} output")
    witness, times = [], []
    for row in rows:
        fields = row.split(",")
        if len(fields) != 18:
            raise ValueError("unexpected history output")
        witness.append(fields[:5] + fields[7:])
        times.append([int(t) for t in fields[5:7]])
    return witness, times


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for label in ENGINES:
        parser.add_argument("--" + label, type=Path, required=True)
    parser.add_argument("--cpus", type=int, nargs="+", required=True)
    parser.add_argument("--trials", type=int, default=12)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.trials < len(ORDERS) or args.trials % len(ORDERS):
        parser.error("use a positive multiple of six for balanced launch order")
    if len(set(args.cpus)) != len(args.cpus) or not set(args.cpus) <= os.sched_getaffinity(0):
        parser.error("choose distinct available logical CPUs")
    binaries = {key: getattr(args, key).resolve() for key in ENGINES}
    report = {
        "cpus": args.cpus, "trials": args.trials, "header": HEADER,
        "binaries": {k: sha256(p.read_bytes()).hexdigest() for k, p in binaries.items()},
        "sources": {p: sha256((FIXTURE / p).read_bytes()).hexdigest()
                    for p in ("history_operation_baseline.rs", "support/operation_clock.rs")},
        "witness": {}, "runs": [],
    }
    for cpu in args.cpus:
        for i in range(args.trials):
            for name in SERIES:
                for label in ORDERS[i % len(ORDERS)]:
                    binary = binaries[label]
                    if sha256(binary.read_bytes()).hexdigest() != report["binaries"][label]:
                        raise ValueError(f"{label} binary changed")
                    raw = subprocess.check_output(
                        ["taskset", "-c", str(cpu), binary, f"--{name}-series"]
                    )
                    witness, times = split_result(raw, name)
                    if report["witness"].setdefault(name, witness) != witness:
                        raise ValueError(f"history changed in {label} on CPU {cpu}, trial {i}, {name}")
                    report["runs"].append([cpu, i, name, label, sha256(raw).hexdigest(), times])
            print(f"CPU {cpu} trial {i+1}/{args.trials} matched", flush=True)
    item = ZipInfo("search.json", (2026, 12, 13, 0, 0, 0))
    with ZipFile(args.out, "x") as archive:
        archive.writestr(item, json.dumps(report, separators=(",", ":")), ZIP_DEFLATED)


if __name__ == "__main__":
    main()
