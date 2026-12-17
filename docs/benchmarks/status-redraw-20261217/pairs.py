"""Run both status probes with alternating build order on one CPU at a time."""

import argparse
import hashlib
import json
import os
import subprocess
import time
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("base", type=Path)
parser.add_argument("final", type=Path)
parser.add_argument("output", type=Path)
parser.add_argument("--cpus", type=int, nargs="+", default=[6, 28])
args = parser.parse_args()
args.output.mkdir(parents=True, exist_ok=False)
builds = ("base", "final")
commands = ("status-redraw", "frame-status")
metadata = {"cpus": args.cpus, "runs": [], "binaries": {}}


def digest(data):
    return hashlib.sha256(data).hexdigest()


for label in builds:
    directory = getattr(args, label)
    metadata["binaries"][label] = {
        name: digest((directory / name).read_bytes())
        for name in (*commands, "libjterm_engine.rlib", "esc-diff")
    }
    (args.output / f"{label}.txt").write_bytes(
        (directory / "differential").read_bytes()
    )
for cpu in args.cpus:
    for index in range(10):
        for probe in commands if index % 4 < 2 else commands[::-1]:
            for label in builds if index % 2 == 0 else builds[::-1]:
                exe = getattr(args, label) / probe
                count = index if probe == "status-redraw" else 2000
                name = f"{cpu}-{index}-{probe}-{label}.csv"
                start = time.monotonic_ns()
                raw = subprocess.check_output(
                    ["taskset", "-c", str(cpu), exe, str(count)], timeout=30
                )
                end = time.monotonic_ns()
                (args.output / name).write_bytes(raw)
                metadata["runs"].append(
                    [name, start, end, os.getloadavg(), digest(raw)]
                )
        print(cpu, index, flush=True)
        (args.output / "series.json").write_text(json.dumps(metadata, indent=2))
