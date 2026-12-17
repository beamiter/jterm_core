#!/usr/bin/env python3
"""Compare Hosted feeds with a consumer observing the terminal at fixed intervals."""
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

HERE = Path(__file__).resolve().parent
PANEL = runpy.run_path(str(HERE / "hosted-control-panel.py"))
DEFAULTS = (
    "ascii-scroll", "random-var", "full-column", "wrap-plain", "unicode-redraw",
    "mixed-emoji-history", "changing-emoji-redraw", "cluster-entropy-history",
    "accents-3-redraw", "mixed-5-4", "variable-lines", "retained-styled-spans",
)
PROFILES = (("feed", 1), ("visible", 1), ("visible", 16), ("export", 8), ("delta", 8))


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def run(binary, path, repeats, mode, stride):
    return subprocess.check_output([binary, path, str(repeats), mode, str(stride)], timeout=180)


def read_record(data):
    line, body = data.split(b"\n", 1)
    fields = line.split()
    require(len(fields) == 8 and fields[0] == b"M" and body, "invalid adapter output")
    wall, cpu, packets, observations, p50, p95, total = map(int, fields[1:])
    return dict(wall_ns=wall, cpu_ns=cpu, packets=packets, observations=observations,
                p50_ns=p50, p95_ns=p95, total=total, state_sha256=sha(body))


def compare(name, data, path, binaries, mib, trials):
    path.write_bytes(data)
    witnesses = [run(binary, path, 1, "witness", 1) for binary in binaries]
    require(witnesses[0] and witnesses[0] == witnesses[1], f"{name} packet witness mismatch")
    repeats = math.ceil(mib * 2**20 / len(data))
    item = dict(name=name, sha256=sha(data), bytes=len(data), repeats=repeats,
                witness_sha256=sha(witnesses[0]), witness_bytes=len(witnesses[0]), results=[])
    for mode, stride in PROFILES:
        samples = []
        for trial in range(trials):
            order = ["baseline", "candidate"]
            if trial % 2:
                order.reverse()
            pair = {"order": order}
            for key in order:
                binary = binaries[int(key == "candidate")]
                pair[key] = read_record(run(binary, path, repeats, mode, stride))
            samples.append(pair)
        item["results"].append(dict(mode=mode, stride=stride, samples=samples))
    return item


def check_item(case, payload, mib, trials):
    require(case["sha256"] == sha(payload) and case["bytes"] == len(payload), "payload changed")
    repeats = math.ceil(mib * 2**20 / len(payload))
    require(case["repeats"] == repeats, "wrong volume")
    packets = repeats * math.ceil(len(payload) / 4096)
    require(case["witness_bytes"] > 0 and len(bytes.fromhex(case["witness_sha256"])) == 32,
            "missing packet witness")
    require([(item["mode"], item["stride"]) for item in case["results"]] == list(PROFILES),
            "incomplete profiles")
    for item in case["results"]:
        samples = item["samples"]
        require(len(samples) == trials, "missing paired trial")
        count = 0 if item["mode"] == "feed" else packets // item["stride"]
        initial = samples[0]["baseline"]
        for i, pair in enumerate(samples):
            keys = ["baseline", "candidate"]
            require(pair["order"] == (keys[::-1] if i % 2 else keys), "incorrect order")
            for key in keys:
                sample = pair[key]
                require(sample["cpu_ns"] > 0 and sample["wall_ns"] > 0, "clock failed")
                require((sample["packets"], sample["observations"]) == (packets, count),
                        "wrong read count")
                require(0 <= sample["p50_ns"] <= sample["p95_ns"], "invalid percentiles")
                require((sample["p95_ns"] > 0) == (count > 0), "unexpected timing")
                require(sample["total"] == initial["total"] and
                        sample["state_sha256"] == initial["state_sha256"], "changed output")
        medians = {
            key: [statistics.median(pair[key][metric] for pair in samples)
                  for metric in ("cpu_ns", "p50_ns", "p95_ns")]
            for key in ("baseline", "candidate")
        }
        yield item["mode"], item["stride"], medians


def workloads(suite):
    if suite == "captures":
        source = runpy.run_path(str(HERE / "styled-captures.py"))
        streams = {}
        for name in source["CAPTURES"]:
            data, _ = source["payload"](name)
            # Keep complete captures. Even short outputs must exercise
            # several packet boundaries in the untimed witness.
            streams[name] = data * math.ceil(128 * 1024 / len(data))
        return streams
    require(suite == "standard", "unknown observation suite")
    return {name: data for name, data, _ in PANEL["cases"]("all")}


def verify(report):
    require(report["schema"] == "hosted-observation/v1" and report["complete"], "incomplete report")
    require(report["trials"] > 0 and report["mib"] > 0, "invalid parameters")
    inputs = workloads(report.get("suite", "standard"))
    names = [case["name"] for case in report["cases"]]
    require(names and len(set(names)) == len(names), "empty or duplicate inputs")
    for case in report["cases"]:
        name = case["name"]
        for result in check_item(case, inputs[name], report["mib"], report["trials"]):
            yield (name, *result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--suite", choices=("standard", "captures"), default="standard")
    parser.add_argument("--case", action="append")
    parser.add_argument("--mib", type=int, default=4)
    parser.add_argument("--trials", type=int, default=8)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    inputs = workloads(args.suite)
    names = args.case or (list(inputs) if args.suite == "captures" else DEFAULTS)
    if not set(names) <= set(inputs) or len(set(names)) != len(names):
        parser.error("unknown or duplicate input")
    if args.cpu not in os.sched_getaffinity(0) or args.trials <= 0 or args.mib <= 0:
        parser.error("an available CPU, positive trials and positive MiB are required")
    if args.output.exists():
        parser.error("output path exists")
    binaries = (args.baseline.resolve(), args.candidate.resolve())
    scripts = [Path(__file__), HERE / "observe-native.rs", HERE / "hosted-control-panel.py",
               HERE / "native-peer-ingest.py"]
    if args.suite == "captures":
        scripts.append(HERE / "styled-captures.py")
    report = dict(schema="hosted-observation/v1", suite=args.suite, cpu=args.cpu, trials=args.trials, mib=args.mib,
                  binaries=dict(zip(("baseline", "candidate"), [sha(b.read_bytes()) for b in binaries])),
                  scripts={script.name: sha(script.read_bytes()) for script in scripts},
                  complete=False, cases=[])
    os.sched_setaffinity(0, {args.cpu})
    with tempfile.TemporaryDirectory() as work:
        path = Path(work) / "input.bin"
        for name in names:
            case = compare(name, inputs[name], path, binaries, args.mib, args.trials)
            for mode, stride, times in check_item(case, inputs[name], args.mib, args.trials):
                ratio = times["baseline"][0] / times["candidate"][0]
                print(name, mode, stride, f"{ratio:.3f}", flush=True)
            report["cases"].append(case)
    report["complete"] = True
    list(verify(report))
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
