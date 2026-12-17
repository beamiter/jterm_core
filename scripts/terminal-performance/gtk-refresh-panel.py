#!/usr/bin/env python3
"""Compare the two optimized GTK test binaries on a private Xvfb display."""
import argparse
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess

CASES = ("background", "labels", "wide", "changing", "bands", "distinct")
BUILDS = ("baseline", "candidate")


def measure(binary, cpu, library_path):
    env = dict(os.environ, GTK_A11Y="none", GDK_BACKEND="x11", GSK_RENDERER="cairo")
    if library_path:
        env["LD_LIBRARY_PATH"] = library_path
    result = subprocess.run(
        ["xvfb-run", "-a", "taskset", "-c", str(cpu), binary, "--ignored",
         "--exact", "view::repaint_probe::measure_style_refresh", "--nocapture"],
        env=env, check=True, capture_output=True, text=True, timeout=90,
    )
    records = {}
    for line in result.stdout.splitlines():
        # libtest prints the name on the first sample line on one CPU.
        line = line.removeprefix("test view::repaint_probe::measure_style_refresh ... ")
        if line.startswith("refresh "):
            _, name, changes, durations = line.split(" ", 3)
            records[name] = dict(changes=int(changes), ns=json.loads(durations))
    return records


def verify(report):
    if report["trials"] < 2 or len(report["pairs"]) != report["trials"]:
        raise ValueError("Incomplete GTK refresh panel")
    for trial, pair in enumerate(report["pairs"]):
        if pair["order"] != list(BUILDS[::-1] if trial % 2 else BUILDS):
            raise ValueError("Unexpected pair order")
        for build in BUILDS:
            if set(pair[build]) != set(CASES):
                raise ValueError("Unexpected workload set")
            for name, row in pair[build].items():
                if len(row["ns"]) != 100 or min(row["ns"]) <= 0:
                    raise ValueError("Expected 100 complete refresh timings")
                # Text edits are required for the changing-text control.
                # Both builds reuse GTK characters for the dense rows.
                if name == "changing" and row["changes"] != 8000:
                    raise ValueError("Changing text did not reach the GTK buffer")
                if name in ("bands", "distinct") and row["changes"] != 0:
                    raise ValueError("Dense text was replaced")
    for name in CASES:
        values = {}
        for build in BUILDS:
            rows = [pair[build][name] for pair in report["pairs"]]
            values[build] = {
                "p50_us": median(median(row["ns"]) for row in rows) / 1000,
                "p95_us": median(sorted(row["ns"])[94] for row in rows) / 1000,
                "changes": median(row["changes"] for row in rows),
            }
        yield name, values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for build in BUILDS:
        parser.add_argument("--" + build, type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("--library-path")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0) or args.trials < 2 or args.output.exists():
        parser.error("Use an available CPU, at least two pairs and a fresh output path")
    bins = {tag: getattr(args, tag).resolve(strict=True) for tag in BUILDS}
    report = dict(cpu=args.cpu, trials=args.trials, pairs=[], binaries={
        tag: hashlib.sha256(binary.read_bytes()).hexdigest() for tag, binary in bins.items()
    })
    for trial in range(args.trials):
        order = list(BUILDS[::-1] if trial % 2 else BUILDS)
        pair = dict(order=order)
        for build in order:
            pair[build] = measure(bins[build], args.cpu, args.library_path)
        report["pairs"].append(pair)
    for name, values in verify(report):
        print(name, values)
    with args.output.open("x") as stream:
        json.dump(report, stream, separators=(",", ":"))


if __name__ == "__main__":
    main()
