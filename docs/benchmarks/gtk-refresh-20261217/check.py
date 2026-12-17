"""Validate the GTK refresh and X11 stage observations and recompute summaries."""
import json
from pathlib import Path
import runpy
from statistics import median
import zipfile

HERE = Path(__file__).resolve().parent
DRIVER = HERE.parents[2] / "scripts/terminal-performance/gtk-refresh-panel.py"
BUILDS = ("baseline", "candidate")
BINARIES = {name: sha for sha, name in (line.split() for line in
            (HERE / "binaries.sha256").read_text().splitlines())}


def check(condition, reason):
    if not condition:
        raise ValueError(reason)


def keys(raw, build):
    check(raw["status"] == "ok" and raw["display_kind"] == "xvfb", "not an Xvfb measurement")
    check(raw["actual_grid"] == [120, 40] and raw["excluded_warmup"] == 5, "grid or warmup")
    check(raw["host"]["executable_sha256"] == raw["expected_executable_sha256"]
          == BINARIES[build + "/host"], "host digest")
    times = raw["elapsed_ns"]
    stages = raw["stage_timing"]
    check(len(times) == len(stages) == 50, "wrong stage count")
    groups = [[], [], [], []]
    for total, stage in zip(times, stages):
        a, b, c, d = (stage[key] for key in
                      ("key_injected_ns", "pty_key_read_ns", "pty_output_write_ns", "pixel_seen_ns"))
        check(a <= b <= c <= d and c <= stage["pty_output_flushed_ns"] and d - a == total,
              "invalid stage timestamps")
        for group, ns in zip(groups, (b - a, c - b, d - c, total)):
            group.append(ns)
    check(raw["median_ms"] == median(times) / 1e6 and
          raw["p95_ms"] == sorted(times)[47] / 1e6, "bad latency statistics")
    return [median(g) / 1e6 for g in groups] + [raw["p95_ms"]]


with zipfile.ZipFile(HERE / "measurements.zip") as archive:
    for cpu in (6, 28):
        data = json.loads(archive.read(f"refresh-{cpu}.json"))
        check(data["cpu"] == cpu and data["trials"] == 6, "wrong refresh profile")
        check(all(data["binaries"][b] == BINARIES[b + "/gtk-tests"] for b in BUILDS),
              "refresh binary mismatch")
        for name, values in runpy.run_path(str(DRIVER))["verify"](data):
            old, new = [values[b] for b in BUILDS]
            print(cpu, name, round(old["p50_us"], 2), round(new["p50_us"], 2),
                  round(new["p50_us"] / old["p50_us"], 4), old["changes"], new["changes"])
    for build in BUILDS:
        runs = [keys(json.loads(archive.read(f"keys-{i}-{build}.json")), build)
                for i in range(1, 9)]
        print(build, "input, response, readback, total, P95 (ms)",
              *(round(median(metric), 4) for metric in zip(*runs)))
        print("individual run medians (ms)", *(round(run[3], 3) for run in runs))
