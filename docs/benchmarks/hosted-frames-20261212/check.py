"""Validate the trial matrix and summarize medians from the raw CSV files."""
from collections import defaultdict
import csv
from hashlib import sha256
from io import StringIO
import itertools
import json
from pathlib import Path
from statistics import geometric_mean, median
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
ARCHIVE = HERE / "measurements.zip"
DIGEST = "b64b332fdbf243ab0bf9b81632f4760b40e04f4c2de0104f575a9bde3c79e7d3"
GRIDS = [(40, 120), (128, 256)]
MODES = ["fresh", "updated", "live"]
TASKS = ["blank", "short", "identical", "tail", "head", "middle", "clusters",
         "groups", "scatter", "status", "colors", "burst"]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def process(archive, key, values, expected):
    reader = csv.DictReader(StringIO(archive.read(key).decode("utf-8")))
    sequence = itertools.product(GRIDS, MODES, TASKS, range(24))
    samples = defaultdict(list)
    for record, (dimensions, mode, task, index) in zip(reader, sequence, strict=True):
        fields = dict(record)
        actual = (fields.pop("mode"), fields.pop("task"))
        require(actual == (mode, task), f"{key} case order")
        data = {name: int(raw) for name, raw in fields.items()}
        require((data["rows"], data["cols"]) == dimensions and data["sample"] == index,
                f"{key} grid or sample order")
        require(0 < data["distinct_cell_buffers"] <= data["rows"], f"{key} storage")
        require(0 <= data["delta_rows"] <= data["rows"], f"{key} delta")
        require(data["retained_bytes"] > 0, f"{key} delivery")
        case = dimensions[0], mode, task
        state = data["delta_rows"], data["retained_bytes"]
        require(expected.setdefault((*case, index), state) == state, f"{key} changed state")
        times = [data[name] for name in ("capture_ns", "scroll_ns", "delta_ns")]
        require(min(times) > 0, f"{key} invalid time")
        samples[case].append([*times, sum(times), data["distinct_cell_buffers"]])
    for case, group in samples.items():
        values[case].append([median(column) for column in zip(*group, strict=True)])


def compare(archive, cpu, expected):
    data = {label: defaultdict(list) for label in ("baseline", "candidate")}
    for pair in range(1, 13):
        for label, values in data.items():
            process(archive, f"{cpu}/{pair}-{label}.csv", values, expected)
    for (rows, _), mode in itertools.product(GRIDS, MODES):
        ratios = []
        for task in TASKS:
            case = rows, mode, task
            old, new = ([median(column) for column in zip(*storage[case], strict=True)]
                        for storage in data.values())
            ratios.append(new[3] / old[3])
            print(cpu, rows, mode, task, *old, *new, f"{ratios[-1]:.4f}")
        print("summary", cpu, rows, mode, sum(x < 1 for x in ratios),
              f"{geometric_mean(ratios):.4f}", f"{max(ratios):.4f}")


def main():
    require(sha256(ARCHIVE.read_bytes()).hexdigest() == DIGEST, "archive changed")
    with ZipFile(ARCHIVE) as archive:
        manifest = json.loads(archive.read("manifest.json"))
        example = HERE.parents[2] / "crates/jterm_engine/examples/frame_scroll_baseline.rs"
        require(sha256(example.read_bytes()).hexdigest() == manifest["source_sha256"],
                "replay source differs from revision 4e474e08")
        expected = {}
        for cpu in (6, 26):
            compare(archive, cpu, expected)


if __name__ == "__main__":
    main()
