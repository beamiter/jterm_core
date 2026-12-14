#!/usr/bin/env python3
"""Regenerate control inputs and check recorded projections, pairings and rates."""
import argparse
from collections import defaultdict
import hashlib
import json
import math
from pathlib import Path
import runpy
import statistics
import zipfile

PANEL = runpy.run_path(str(Path(__file__).with_name("hosted-control-panel.py")))
BASIC = {"cursor", "rows", "columns", "history_rows", "row_text", "nonblank_column_heads"}
STYLED = BASIC.union(PANEL["STYLES"])


def require(value, reason):
    if not value:
        raise ValueError(reason)


def check_timing(info, fed, trials):
    require(len(info["samples"]) == trials, "incomplete sample set")
    for clock in ("cpu", "wall"):
        values = [sample[clock + "_ns"] for sample in info["samples"]]
        require(all(isinstance(n, int) and n > 0 for n in values), "invalid clock sample")
        center = statistics.median(values)
        mad = statistics.median(abs(n - center) for n in values)
        speed = fed * 1e9 / (2**20 * center)
        require(math.isclose(info[clock + "_mib_per_second"], speed), "incorrect rate")
        require(math.isclose(info[clock + "_mad_fraction"], mad / center), "incorrect dispersion")


def check_case(case, report, payload, history):
    engines = case["engines"]
    require(set(engines) == set(report["binaries"]), "different binaries")
    require(case["sha256"] == hashlib.sha256(payload).hexdigest() and len(payload) == case["bytes"],
            "input mismatch")
    repeats = math.ceil(report["mib"] * 2**20 / len(payload))
    require(case["repeats"] == repeats and case["fed"] == repeats * len(payload), "input volume")
    requested = report["saved_rows"] if history else 0
    require(requested == case.get("requested_saved", case["saved"]), "requested depth")
    matched = report.get("match_history", False)
    saved = case["saved"]
    calibration = case.get("calibration")
    if matched and requested:
        ghostty = engines["ghostty"]
        require(saved >= requested and saved == calibration["observed"] == ghostty["observed"] and
                calibration["argument"] == ghostty["argument"] and
                calibration["state_sha256"] == ghostty["state_sha256"], "unstable calibration")
    else:
        require(saved == requested and calibration is None, "unexpected calibration")

    candidate = engines["candidate"]
    baseline = engines["baseline"]
    require(candidate["state_sha256"] == baseline["state_sha256"], "jterm state mismatch")
    require(candidate.get("pending_wrap") == baseline.get("pending_wrap"), "pending wrap mismatch")
    if report["transcript"]:
        require(candidate["transcript"] == baseline["transcript"] and
                candidate["transcript"]["rows"] == saved + report["rows"], "transcript mismatch")

    trials = report["trials"]
    require(len(case["schedule"]) == trials, "trial count mismatch")
    names = [key for key in report["binaries"] if "adapter_error" not in engines[key]]
    for trial, actual in enumerate(case["schedule"]):
        start = trial % len(names)
        expected = names[start:] + names[:start]
        if trial // len(names) % 2:
            expected.reverse()
        require(actual == expected, "measurement order mismatch")

    ratios = {}
    for name, info in engines.items():
        if name != "ghostty":
            limit = saved + (report["rows"] if name == "libvte" and saved else 0)
            require(info["argument"] == limit, "history argument mismatch")
        if "adapter_error" in info:
            require(name == "libvte" and not info["samples"] and not info["comparable"] and
                    info["exit_code"] != 0 and info["adapter_error"].endswith(
                        "cursor API and independent report disagree"), "unexpected adapter rejection")
            continue
        grid = PANEL["fingerprints"]({key: report[key] for key in ("columns", "rows")})
        require(all(info["field_hashes"].get(key) == value for key, value in grid.items()),
                "adapter dimensions do not match the requested grid")
        check_timing(info, case["fed"], trials)
        require(info["selected"] == min(saved, info["observed"]), "suffix depth")
        fields = BASIC if name == "libvte" else STYLED
        require(set(info["field_hashes"]) == fields, "incomplete projection")
        different = {key for key in fields if info["field_hashes"][key] != candidate["field_hashes"][key]}
        if matched and info["observed"] != saved:
            different.add("actual_depth")
        require(set(info["differences"]) == different, "differences disagree with field hashes")
        admitted = not different and info["selected"] == saved
        require(admitted == info["comparable"], "incorrect comparison gate")
        if name in ("candidate", "baseline"):
            require(admitted and info["observed"] == saved, "jterm failed projection")
        if admitted and name != "candidate":
            ratios[name] = candidate["cpu_mib_per_second"] / info["cpu_mib_per_second"]
    recorded = case["candidate_cpu_ratios"]
    require(set(recorded) == set(ratios), "missing ratio or excluded peer in ranking")
    for key, expected in ratios.items():
        require(math.isclose(recorded[key], expected), "incorrect ratio")
    return ratios


def verify(report):
    require(report["complete"] and report["schema"] == "hosted-control-panel/v1", "incomplete run")
    require(all(type(report[key]) is int and 1 <= report[key] <= bound
                for key, bound in (("columns", 400), ("rows", 128))), "grid dimensions")
    require(report["mib"] > 0 and report["trials"] > 0 and 0 <= report["saved_rows"] <= 360,
            "invalid sampling parameters")
    require(not report["transcript"] or report["tracked"], "transcript profile")
    names = set(report["binaries"])
    require({"baseline", "candidate"} <= names <= {"baseline", "candidate", "ghostty", "libvte"},
            "unexpected adapters")
    require(not report.get("match_history") or "ghostty" in names, "missing calibration peer")
    inputs = {name: (payload, saved) for name, payload, saved in PANEL["cases"](report["suite"])}
    labels = [case["name"] for case in report["cases"]]
    require(labels and len(set(labels)) == len(labels) and set(labels) <= set(inputs), "case selection")
    stats = defaultdict(list)
    for case in report["cases"]:
        ratios = check_case(case, report, *inputs[case["name"]])
        for key, value in ratios.items():
            stats[key].append(value)
    return {key: dict(matched=len(values), faster=sum(x > 1 for x in values),
                      geomean=statistics.geometric_mean(values), minimum=min(values), maximum=max(values))
            for key, values in stats.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", type=Path, nargs="+")
    args = parser.parse_args()
    for path in args.paths:
        if path.suffix == ".zip":
            with zipfile.ZipFile(path) as archive:
                names = archive.namelist()
                require(names and len(set(names)) == len(names), "empty archive or duplicate members")
                for name in names:
                    print(name, json.dumps(verify(json.loads(archive.read(name))), sort_keys=True))
        else:
            print(path.name, json.dumps(verify(json.loads(path.read_bytes())), sort_keys=True))


if __name__ == "__main__":
    main()
