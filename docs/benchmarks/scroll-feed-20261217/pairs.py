"""Collect scroll and control measurements on each CPU in turn."""

import argparse
import hashlib
import itertools
import json
import os
import subprocess
import time
from pathlib import Path

LABELS = ("prior", "base", "final")


def schedule(cpus):
    orders = list(itertools.permutations(LABELS))
    for cpu in cpus:
        for index in range(12):
            pairs = LABELS[1:] if index % 2 == 0 else LABELS[:0:-1]
            probes = [
                ("frame-status", orders[index % len(orders)]),
                ("scroll-feed", pairs),
            ]
            if index < 6:
                probes.append(("status-redraw", pairs))
            for name, order in probes if index % 4 < 2 else probes[::-1]:
                for build in order:
                    yield cpu, index, name, build


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--cpus", type=int, nargs="+", default=[6, 28])
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    metadata = {"cpus": args.cpus, "runs": [], "binaries": {}}
    for build in LABELS:
        directory = args.work / build
        if build != "prior":
            (args.output / f"{build}.txt").write_bytes(
                (directory / "proof").read_bytes()
            )
        files = ["frame-status"]
        if build != "prior":
            files.extend(
                ["scroll-feed", "status-redraw", "observe-native", "scroll-diff"]
            )
        metadata["binaries"][build] = {
            name: digest((directory / name).read_bytes()) for name in files
        }
    for cpu, index, name, build in schedule(args.cpus):
        exe = args.work / build / name
        path = f"{cpu}-{index}-{name}-{build}.csv"
        start = time.monotonic_ns()
        data = subprocess.check_output(
            [
                "taskset",
                "-c",
                str(cpu),
                exe,
                "2000" if name == "frame-status" else str(index),
            ],
            timeout=60,
        )
        end = time.monotonic_ns()
        (args.output / path).write_bytes(data)
        metadata["runs"].append([path, start, end, os.getloadavg(), digest(data)])
        (args.output / "series.json").write_text(json.dumps(metadata))
        print(path, flush=True)


if __name__ == "__main__":
    main()
