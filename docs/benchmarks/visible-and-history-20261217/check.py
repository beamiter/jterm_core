"""Check input hashes, history parity, paired measurements and X11 readback."""
from collections import defaultdict
import json
from pathlib import Path
import runpy
from statistics import geometric_mean, median
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parents[2] / "scripts/terminal-performance"
PANEL = runpy.run_path(str(SCRIPTS / "observe-panel.py"))
SOURCES = runpy.run_path(str(SCRIPTS / "styled-captures.py"))
BUILDS = ("baseline", "candidate")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def summary(label, values):
    print(label, f"{geometric_mean(values):.4f}", f"{sum(v < 1 for v in values)}/{len(values)}",
          f"[{min(values):.4f}, {max(values):.4f}]")


def check_observers(data, lane, cpu):
    capture = lane != "controls"
    trials, mib = (10, 4) if lane == "repeat" else (6, 2)
    require((data["cpu"], data["trials"], data["mib"]) == (cpu, trials, mib), "schedule")
    require(data["suite"] == ("captures" if capture else "standard"), "suite")
    if capture:
        require({c["name"] for c in data["cases"]} == set(SOURCES["CAPTURES"]), "missing PTY input")
    else:
        require(len(data["cases"]) == 13, "missing control")
    totals = defaultdict(list)
    for _, mode, stride, times in PANEL["verify"](data):
        for i, metric in enumerate(("cpu", "p50", "p95")):
            if mode == "feed" and i:
                continue
            totals[mode, stride, metric].append(times["candidate"][i] / times["baseline"][i])
    for key, values in totals.items():
        summary((cpu, lane, *key), values)


def check_history(data, cpu):
    require(data["status"] == "matched" and data["cpu"] == cpu and data["trials"] == 6, "history run")
    require(set(data["workloads"]) == set(SOURCES["CAPTURES"]), "history inputs")
    ratios = defaultdict(list)
    for name, item in data["workloads"].items():
        payload, _ = SOURCES["payload"](name)
        require(SOURCES["digest"](payload) == item["payload_sha256"], "capture digest")
        for profile in ("default", "tracked"):
            record = item["profiles"][profile]
            require(record["verified"]["rows"] == 16000, "history depth")
            expected = [(trial, build) for trial in range(6)
                        for build in (BUILDS[::-1] if trial % 2 else BUILDS)]
            samples = record["samples"]
            require([(s["trial"], s["engine"]) for s in samples] == expected, "pair order")
            for operation in ("export", "page", "project"):
                times = []
                for build in BUILDS:
                    value = median(s["cpu_ns"][operation] for s in samples if s["engine"] == build)
                    require(value > 0 and value == record["median_cpu_ns"][build][operation], "median")
                    times.append(value)
                ratios[operation].append(times[1] / times[0])
    for operation, values in ratios.items():
        summary((cpu, "history", operation), values)


def check_pixels(archive):
    for build in BUILDS:
        samples = []
        binaries = set()
        for n in range(1, 11):
            row = json.loads(archive.read(f"pixel/{n}-{build}.json"))
            require(row["status"] == "ok" and row["actual_grid"] == [120, 40], "pixel run")
            require(row["expected_executable_sha256"] == row["host"]["executable_sha256"], "host")
            binaries.add(row["host"]["executable_sha256"])
            ns = sorted(row["elapsed_ns"])
            require(len(ns) == 30 and ns[0] > 0 and row["excluded_warmup"] == 5, "pixel samples")
            require(median(ns) / 1e6 == row["median_ms"] and ns[28] / 1e6 == row["p95_ms"], "readback")
            samples.append((row["median_ms"], row["p95_ms"]))
        require(len(binaries) == 1, "host changed")
        print(build, "median of run medians and run p95 (ms)", *map(median, zip(*samples)))


if __name__ == "__main__":
    with ZipFile(HERE / "measurements.zip") as archive:
        parity = json.loads(archive.read("parity.json"))
        require(len(parity["checks"]) == 48 and len(parity["partitions"]) == 16, "history checks")
        for row in parity["checks"]:
            require(row["baseline"] == row["candidate"], "history witness")
        for row in parity["partitions"]:
            sizes = row["observations"]
            require(set(sizes) == {"1", "7", "31", "127", "511", "4096"}, "chunk sizes")
            require(all(value == sizes["4096"] for value in sizes.values()), "partition mismatch")
        for cpu in (6, 28):
            for lane in ("pty", "repeat", "controls"):
                check_observers(json.loads(archive.read(f"{lane}-{cpu}.json")), lane, cpu)
            check_history(json.loads(archive.read(f"reads-{cpu}.json")), cpu)
        check_pixels(archive)
