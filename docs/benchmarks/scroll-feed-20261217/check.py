"""Check the scroll trials and recompute comparison tables from the recorded process summaries."""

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
SCRIPTS = HERE.parents[2] / "scripts/terminal-performance"
DRIVER = runpy.run_path(str(HERE / "pairs.py"))
GRIDS = [(55, 155), (128, 256)]
FRAMES = (
    "status",
    "right_end",
    "tail_color",
    "moving_color",
    "recolor",
    "identical",
    "suffix",
    "scroll",
)
HOSTED = ("cup_line", "line", "crlf_only", "alternate", "no_history", "position_only")
NATIVE = ("region", "vertical", "legacy", "grid")
PROFILES = ("Ember", "FrostLegacy", "Hosted", "EmberV1", "FrostLegacyV1")


def timing(read, recorded=False):
    meta = json.loads(read("series.json"))
    assert len(set(meta["cpus"])) == len(meta["cpus"]) > 0
    builds = meta["binaries"]
    assert len({b["frame-status"] for b in builds.values()}) == 3
    for key in builds["base"]:
        assert builds["base"][key] != builds["final"][key]
    assert read("base.txt") == read("final.txt")
    proof = read("base.txt").decode().splitlines()
    assert (
        len(proof) == 2
        and proof[0].startswith("codec cases=46560 ")
        and proof[1].startswith("hosted captures=1059 ")
    )
    if recorded:
        with ZipFile(HERE.parent / "status-redraw-20261217/measurements.zip") as old:
            previous = json.loads(old.read("series.json"))["binaries"]
            for a, b in [("base", "prior"), ("final", "base")]:
                assert previous[a]["frame-status"] == builds[b]["frame-status"]
    print(*proof, sep="\n")
    times = defaultdict(dict)
    identity = {}
    previous_end = 0
    for spec, run in zip(DRIVER["schedule"](meta["cpus"]), meta["runs"], strict=True):
        _cpu, index, probe, _build = spec
        name, start, end, load, digest = run
        assert name == "-".join(map(str, spec)) + ".csv"
        assert previous_end <= start < end and len(load) == 3
        previous_end = end
        raw = read(name)
        assert hashlib.sha256(raw).hexdigest() == digest
        lines = raw.decode().splitlines()

        def add(case, rows, stage, value, spec=spec):
            cpu, index, probe, build = spec
            key = (cpu, probe, case, rows, stage)
            assert value > 0 and (build, index) not in times[key]
            times[key][build, index] = value

        if probe == "frame-status":
            order = [(case, r, c) for r, c in GRIDS for case in FRAMES]
            for row, expected in zip(csv.DictReader(lines), order, strict=True):
                case, r, c = expected
                assert (row["case"], int(row["rows"]), int(row["cols"])) == (case, r, c)
                assert row["samples"] == "2000"
                signature = (int(row["delivery_bytes"]), int(row["changed_rows"]))
                assert signature[0] > 0 and signature[1] == {
                    "scroll": {55: 109405, 128: 250222}[r],
                    "identical": 0,
                }.get(case, 2000)
                assert identity.setdefault((probe, case, r), signature) == signature
                for stage in ("feed", "capture", "delta"):
                    lo = int(row[f"{stage}_p50_ns"])
                    hi = int(row[f"{stage}_p95_ns"])
                    assert 0 < lo <= hi
                    add(case, r, stage + "_p50", lo)
                    add(case, r, stage + "_p95", hi)
        elif probe == "scroll-feed":
            order = [
                (case, r, c, str(capture).lower())
                for r, c in GRIDS
                for case in HOSTED + NATIVE
                for capture in ([False, True] if case in HOSTED else [False])
            ]
            for row, expected in zip(csv.DictReader(lines), order, strict=True):
                case, r, c, capture = expected
                assert (
                    row["case"],
                    int(row["rows"]),
                    int(row["cols"]),
                    row["capture"],
                ) == expected
                assert row["iterations"] == "4000" and int(row["trial"]) == index
                signature = (
                    row["cursor_row"],
                    row["cursor_col"],
                    row["history_rows"],
                    row["text_digest"],
                )
                assert identity.setdefault((probe, case, r), signature) == signature
                assert int(signature[2]) == (
                    1024 if case in ("cup_line", "line", "crlf_only") else 0
                )
                feed, frame, total = [
                    int(row[key + "_ns"]) for key in ("feed", "capture", "total")
                ]
                assert 0 < feed <= feed + frame <= total <= end - start
                assert (frame > 0) == (capture == "true")
                if case in NATIVE:
                    add(case, r, "call", total / 4000)
                else:
                    add(case, r, "framed_feed" if frame else "feed", feed / 4000)
                    if frame:
                        add(case, r, "capture", frame / 4000)
                        add(case, r, "loop", total / 4000)
        else:
            order = [
                (profile, mode)
                for mode in ("save_restore", "position_control")
                for profile in PROFILES
            ]
            for row, expected in zip(csv.reader(lines), order, strict=True):
                i, lane, profile, mode, size, ns = row
                assert (profile, mode) == expected and int(i) == index
                assert lane == (
                    "scanner"
                    if profile.endswith("V1")
                    else "hosted"
                    if profile == "Hosted"
                    else "native"
                )
                assert int(size) == (13312000 if mode == "save_restore" else 14336000)
                add(mode, profile, "elapsed", int(ns))
    print(
        "cpu,probe,case,rows_or_profile,stage,prior_ns,base_ns,final_ns,change_pct,wins,pairs"
    )
    for spec, t in times.items():
        count = 6 if spec[1] == "status-redraw" else 12

        def samples(build, t=t, count=count):
            return [t[build, i] for i in range(count)]

        base, final = samples("base"), samples("final")
        ratios = [b / a for a, b in zip(base, final, strict=True)]
        earlier = (
            round(median(samples("prior")), 2) if spec[1] == "frame-status" else ""
        )
        print(
            *spec,
            earlier,
            round(median(base), 2),
            round(median(final), 2),
            round(100 * (median(ratios) - 1), 2),
            sum(x < 1 for x in ratios),
            count,
            sep=",",
        )


def verify_captures(read, filename, pairs, size):
    replay = runpy.run_path(str(SCRIPTS / "observe-panel.py"))
    captures = json.loads(read(filename))
    assert captures["suite"] == "captures" and len(captures["cases"]) == 8
    assert captures["trials"] == pairs and captures["mib"] == size
    ids = json.loads(read("series.json"))["binaries"]
    for name, label in [("baseline", "base"), ("candidate", "final")]:
        assert captures["binaries"][name] == ids[label]["observe-native"]
    ratios = defaultdict(list)
    for _, mode, stride, values in replay["verify"](captures):
        ratios[mode, stride].append(values["candidate"][0] / values["baseline"][0])
    for key, series in ratios.items():
        print(
            filename,
            "CPU ratios, geometric mean and range",
            *key,
            *(round(x, 4) for x in (geometric_mean(series), min(series), max(series))),
        )


def verify_graphics(read):
    gpu = runpy.run_path(str(SCRIPTS / "gtk-wayland-panel.py"))
    binary = read("gtk.sha256").decode().strip()
    stamps = set()
    for mode in ("burst", "stream"):
        for hz in (60000, 120000, 240000):
            for backend in ("gl", "vulkan"):
                result = json.loads(read(f"final-{backend}-{mode}-{hz}.json"))
                assert result["binary"] == binary and result["trials"] == 1
                assert (
                    result["mode"] == mode
                    and result["refresh_mhz"] == hz
                    and result["renderer"] == backend
                )
                assert result["summary"] == gpu["verify"](result)
                (record,) = result["runs"]
                assert record["grid"] == [55, 155] and record["clock"] == "MonotonicRaw"
                stamps.add(record["sha256"])
    assert len(stamps) == 12
    print("Verified 720 receipts from 12 private Wayland processes.")


if __name__ == "__main__":
    if len(sys.argv) == 2:
        timing(lambda name: (Path(sys.argv[1]) / name).read_bytes())
    else:
        with ZipFile(HERE / "measurements.zip") as archive:
            print("Primary run")
            timing(archive.read, True)
            print("Repeat")
            initial = json.loads(archive.read("series.json"))
            repeat = json.loads(archive.read("repeat/series.json"))
            assert initial["binaries"] == repeat["binaries"] and initial[
                "cpus"
            ] == repeat["cpus"] == [6, 28]
            assert initial["runs"][-1][2] < repeat["runs"][0][1]
            timing(lambda name: archive.read("repeat/" + name), True)
            verify_captures(archive.read, "captures.json", 6, 2)
            verify_captures(archive.read, "replay.json", 8, 4)
            verify_graphics(archive.read)
