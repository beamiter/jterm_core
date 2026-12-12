#!/usr/bin/env python3
"""Check the archived observations, regenerate inputs and report paired rates."""
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import runpy
from statistics import geometric_mean, median
import zipfile

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parents[2] / "scripts" / "terminal-performance"
BINARIES = {
    "baseline": "53d1944179676963bf53aa916f9dca5f092f22c2f4d8d1f2cfa50a641b6e83c5",
    "candidate": "59dfadbd062d7c1efebcc6163fa9824db3e8b948a475885791243dfcc77073fd",
}
SUBSETS = {
    "scroll": None,
    "commands": None,
    "tracked": {"random-fixed", "short-ascii", "wide-ascii", "wrap-plain", "full-column"},
    "width": {"random-fixed", "wide-ascii", "wrap-plain", "full-column"},
}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def verify(report, label, cpu, inputs):
    suite = "commands" if label == "commands" else "scroll"
    require(report["complete"] and report["schema"] == "hosted-control-panel/v1", "incomplete run")
    require(report["cpu"] == cpu and report["suite"] == suite and report["binaries"] == BINARIES,
            "unexpected run identity")
    require(report["tracked"] and report["transcript"] == (label != "tracked"), "wrong profile")
    require(report["trials"] == report["mib"] == 8 and report["saved_rows"] == 360,
            "different sampling configuration")
    require(report["columns"] == (400 if label == "width" else 120) and report["rows"] == 40,
            "wrong dimensions")
    expected = SUBSETS[label] or set(inputs[suite])
    cases = report["cases"]
    require(Counter(case["name"] for case in cases) == Counter(expected), "case coverage")
    ratios = []
    wins = 0
    for case in cases:
        data = inputs[suite][case["name"]]
        require(case["sha256"] == hashlib.sha256(data).hexdigest() and case["bytes"] == len(data),
                "input digest or size mismatch")
        repeats = math.ceil(8 * 2**20 / len(data))
        require(case["repeats"] == repeats and case["fed"] == repeats * len(data), "byte count")
        require(case["saved"] == 360 and len(case["schedule"]) == 8, "wrong sample count")
        for trial, turn in enumerate(case["schedule"]):
            order = list(BINARIES)
            if trial % 4 in (1, 2):
                order.reverse()
            require(turn == order, "unbalanced order")
        baseline, candidate = (case["engines"][k] for k in BINARIES)
        for key in ("state_sha256", "field_hashes", "cursor", "pending_wrap"):
            require(candidate[key] == baseline[key], f"different {key}")
        if report["transcript"]:
            require(candidate["transcript"] == baseline["transcript"] and
                    candidate["transcript"]["rows"] == 400, "transcript mismatch")
        for info in (baseline, candidate):
            require(info["comparable"] and not info["differences"], "projection gate")
            require(info["argument"] == info["selected"] == info["observed"] == 360, "retention")
            require(len(info["samples"]) == 8, "sample count")
            for clock in ("cpu", "wall"):
                samples = [s[clock + "_ns"] for s in info["samples"]]
                require(min(samples) > 0, "invalid clock sample")
                center = median(samples)
                speed = len(data) * repeats * 1e9 / (2**20 * center)
                mad = median(abs(value - center) for value in samples) / center
                require(math.isclose(speed, info[clock + "_mib_per_second"]), "rate mismatch")
                require(math.isclose(mad, info[clock + "_mad_fraction"]), "dispersion mismatch")
        ratio = candidate["cpu_mib_per_second"] / baseline["cpu_mib_per_second"]
        require(math.isclose(ratio, case["candidate_cpu_ratios"]["baseline"]), "ratio mismatch")
        ratios.append(ratio)
        wins += sum(a["cpu_ns"] > b["cpu_ns"] for a, b in zip(baseline["samples"], candidate["samples"]))
    print(f"{label:10} CPU {cpu}   {len(cases):2} cases   {geometric_mean(ratios):.3f}x   "
          f"range {min(ratios):.3f}..{max(ratios):.3f}   {wins}/{8 * len(cases)} pairs")


def main():
    panel = runpy.run_path(str(SCRIPTS / "hosted-control-panel.py"))
    inputs = {suite: {name: data for name, data, _ in panel["cases"](suite)}
              for suite in ("scroll", "commands")}
    with zipfile.ZipFile(HERE / "measurements.zip") as archive:
        expected = [f"{profile}-{cpu}.json" for cpu in (10, 26) for profile in SUBSETS]
        require(sorted(archive.namelist()) == sorted(expected), "unexpected archive members")
        for cpu in (10, 26):
            for label in SUBSETS:
                verify(json.loads(archive.read(f"{label}-{cpu}.json")), label, cpu, inputs)


if __name__ == "__main__":
    main()
