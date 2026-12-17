"""Recompute paired status timings and validate the original presentation receipts."""

import csv
import hashlib
import json
import runpy
import sys
from collections import defaultdict
from pathlib import Path
from statistics import geometric_mean, median
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
CASES = (
    "status",
    "right_end",
    "tail_color",
    "moving_color",
    "recolor",
    "identical",
    "suffix",
    "scroll",
)
PROFILES = [
    ("native", "Ember"),
    ("native", "FrostLegacy"),
    ("hosted", "Hosted"),
    ("scanner", "EmberV1"),
    ("scanner", "FrostLegacyV1"),
]


def schedule(cpus):
    probes = ("status-redraw", "frame-status")
    for cpu in cpus:
        for trial in range(10):
            for probe in probes if trial % 4 < 2 else probes[::-1]:
                for label in ("base", "final") if trial % 2 == 0 else ("final", "base"):
                    yield cpu, trial, probe, label


def timing(read):
    metadata = json.loads(read("series.json"))
    cpus = metadata["cpus"]
    assert cpus and len(set(cpus)) == len(cpus)
    builds = metadata["binaries"]
    for name in ("frame-status", "status-redraw", "esc-diff", "libjterm_engine.rlib"):
        assert builds["base"][name] != builds["final"][name]
    assert read("base.txt") == read("final.txt")
    assert read("base.txt").startswith(b"cases=246744 steps=2446364 digest=")
    print(read("base.txt").decode().strip())
    elapsed = defaultdict(dict)
    identity = {}
    previous = 0
    for spec, entry in zip(schedule(cpus), metadata["runs"], strict=True):
        cpu, trial, probe, label = spec
        name, start, end, _, digest = entry
        assert name == "-".join(map(str, spec)) + ".csv"
        assert previous <= start < end
        previous = end
        raw = read(name)
        assert hashlib.sha256(raw).hexdigest() == digest
        lines = raw.decode().splitlines()
        if probe == "status-redraw":
            order = [
                (lane, profile, mode)
                for mode in ("save_restore", "position_control")
                for lane, profile in PROFILES
            ]
            for line, expected in zip(csv.reader(lines), order, strict=True):
                index, lane, profile, mode, size, ns = line
                assert int(index) == trial and (lane, profile, mode) == expected
                assert int(size) == (13312000 if mode == "save_restore" else 14336000)
                assert 0 < int(ns) < end - start
                elapsed[(cpu, mode, profile, "elapsed_ns")][label, trial] = int(ns)
        else:
            order = [
                (case, rows, cols)
                for rows, cols in ((55, 155), (128, 256))
                for case in CASES
            ]
            for row, expected in zip(csv.DictReader(lines), order, strict=True):
                case, height, _width = expected
                assert (row["case"], int(row["rows"]), int(row["cols"])) == expected
                assert int(row["samples"]) == 2000
                charge = int(row["delivery_bytes"])
                changes = int(row["changed_rows"])
                assert charge > 0 and changes == {
                    "identical": 0,
                    "scroll": {55: 109405, 128: 250222}[height],
                }.get(case, 2000)
                assert identity.setdefault(expected, charge) == charge
                for stage in ("feed", "capture", "delta"):
                    assert (
                        0 < int(row[stage + "_p50_ns"]) <= int(row[stage + "_p95_ns"])
                    )
                    for q in ("p50", "p95"):
                        key = f"{stage}_{q}_ns"
                        elapsed[(cpu, case, height, key)][label, trial] = int(row[key])
    print("cpu,case,profile_or_rows,metric,base,final,paired_change_pct,faster_pairs")
    for spec, values in elapsed.items():
        before, after = [
            [values[label, i] for i in range(10)] for label in ("base", "final")
        ]
        ratios = [y / x for x, y in zip(before, after, strict=True)]
        print(
            *spec,
            median(before),
            median(after),
            round(100 * (median(ratios) - 1), 2),
            sum(x < 1 for x in ratios),
            sep=",",
        )


def replays(read):
    panel = runpy.run_path(
        str(HERE.parents[2] / "scripts/terminal-performance/observe-panel.py")
    )
    report = json.loads(read("captures.json"))
    assert (
        report["suite"] == "captures" and report["trials"] == 6 and report["mib"] == 2
    )
    assert len(report["cases"]) == 8
    ratios = defaultdict(list)
    for _, mode, stride, times in panel["verify"](report):
        ratios[mode, stride].append(times["candidate"][0] / times["baseline"][0])
    for key, values in ratios.items():
        print(
            "process CPU: candidate/base",
            *key,
            *(
                f"{value:.4f}"
                for value in (geometric_mean(values), min(values), max(values))
            ),
        )


def graphics(read):
    verify = runpy.run_path(
        str(HERE.parents[2] / "scripts/terminal-performance/gtk-wayland-panel.py")
    )["verify"]
    binary = read("gtk.sha256").decode().strip()
    stamps = set()
    for mode in ("burst", "stream"):
        for hz in (60000, 120000, 240000):
            for backend in ("gl", "vulkan"):
                report = json.loads(read(f"final-{backend}-{mode}-{hz}.json"))
                assert report["binary"] == binary and report["trials"] == 1
                assert report["mode"] == mode and report["refresh_mhz"] == hz
                assert (
                    report["renderer"] == backend
                    and verify(report) == report["summary"]
                )
                (record,) = report["runs"]
                assert record["grid"] == [55, 155] and record["clock"] == "MonotonicRaw"
                assert record["sha256"] not in stamps
                stamps.add(record["sha256"])
    print("Verified 12 private Wayland processes and 720 receipts.")


if __name__ == "__main__":
    if len(sys.argv) == 2:
        timing(lambda name: (Path(sys.argv[1]) / name).read_bytes())
    else:
        with ZipFile(HERE / "measurements.zip") as archive:
            print("Initial comparison")
            timing(lambda name: archive.read("initial/" + name))
            print("Final comparison")
            timing(archive.read)
            replays(archive.read)
            graphics(archive.read)
