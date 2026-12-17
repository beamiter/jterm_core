"""Verify both archived redraw panels without running a terminal."""
import csv
import json
from pathlib import Path
import runpy
from statistics import geometric_mean, median
import zipfile

HERE = Path(__file__).resolve().parent
VERIFY = runpy.run_path(str(HERE.parents[2] / "scripts/terminal-performance/check-hosted-panel.py"))["verify"]


def native_samples(path):
    with path.open(newline="") as handle:
        samples = list(csv.DictReader(handle))
    values = {}
    for row in samples:
        key = (row["profile"], row["graphemes"], row["corpus"], row["build"], int(row["trial"]))
        if key in values or int(row["elapsed_ns"]) <= 0 or int(row["bytes"]) < 2**20:
            raise ValueError(f"Invalid native sample {key}")
        values[key] = (int(row["bytes"]), int(row["elapsed_ns"]))
    ordinary = path.name.startswith("ordinary-")
    for profile in ("Ember", "FrostLegacy"):
        for enabled in (("false",) if ordinary else ("false", "true")):
            ratios = []
            for corpus in ("ascii", "mixed", "han"):
                sizes = set()
                times = []
                for build in ("baseline", "candidate"):
                    group = [values.pop((profile, enabled, corpus, build, trial)) for trial in range(8)]
                    sizes.update(size for size, _ in group)
                    times.append(median(ns for _, ns in group))
                if len(sizes) != 1 or (ordinary and min(sizes) < 8 * 2**20):
                    raise ValueError("Mismatched input sizes")
                ratios.append(times[0] / times[1])
            print(path.name, profile, "graphemes", enabled, "ASCII/mixed/Han/mean",
                  *(round(v, 4) for v in [*ratios, geometric_mean(ratios)]))
    if values:
        raise ValueError(f"Unexpected native samples {list(values)}")


if __name__ == "__main__":
    with zipfile.ZipFile(HERE / "measurements.zip") as archive:
        for cpu in (6, 28):
            for suite, count in [("cursor", 4), ("edits", 5), ("control", 16)]:
                name = f"{suite}-{cpu}.json"
                data = json.loads(archive.read(name))
                if (data["cpu"] != cpu or len(data["cases"]) != count or not data["tracked"]
                        or data["suite"] != ("all" if suite == "control" else suite)):
                    raise ValueError(f"Unexpected panel {name}")
                print(name, VERIFY(data))
            for name in ("initial", "native", "ordinary"):
                native_samples(HERE / f"{name}-{cpu}.csv")
