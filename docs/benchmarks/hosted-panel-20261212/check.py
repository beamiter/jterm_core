"""Check both 73-case runs and the complete high-dispersion subset."""
import hashlib
import json
from pathlib import Path
import runpy
import statistics
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
ARCHIVE = HERE / "measurements.zip"
DIGEST = "44bb20d81f04802da0b20ade2f02916dcb3b587fb1fc0d98de43e9ce6786e6f2"
SCRIPTS = HERE.parents[2] / "scripts" / "terminal-performance"
CHECKS = runpy.run_path(str(SCRIPTS / "check-hosted-panel.py"))


def require(value, reason):
    if not value:
        raise ValueError(reason)


def summarize(cpu, source, cases):
    for peer in ("baseline", "ghostty", "libvte"):
        matched = [case for case in cases if peer in case["candidate_cpu_ratios"]]
        rates = [case["candidate_cpu_ratios"][peer] for case in matched]
        pairs = [
            trial["cpu_ns"] < reference["cpu_ns"]
            for case in matched
            for trial, reference in zip(
                case["engines"]["candidate"]["samples"],
                case["engines"][peer]["samples"],
                strict=True,
            )
        ]
        print(cpu, source, peer, f"{sum(rate > 1 for rate in rates)}/{len(rates)}",
              f"{sum(pairs)}/{len(pairs)}", f"{statistics.geometric_mean(rates):.4f}")


def main():
    require(hashlib.sha256(ARCHIVE.read_bytes()).hexdigest() == DIGEST, "archive digest")
    expected = [name for name, _, _ in CHECKS["PANEL"]["cases"]("all")]
    require(len(expected) == 73, "changed suite")
    binaries = None
    with ZipFile(ARCHIVE) as archive:
        for cpu in (6, 26):
            first, repeat = [
                json.loads(archive.read(f"{label}-{cpu}.json"))
                for label in ("all", "repeat")
            ]
            for data, trials in ((first, 8), (repeat, 16)):
                CHECKS["verify"](data)
                require(data["suite"] == "all" and data["match_history"], "profile")
                require(not data["tracked"] and data["cpu"] == cpu, "flags or CPU")
                require(data["trials"] == trials and data["mib"] == 8, "sample dimensions")
                binaries = binaries or data["binaries"]
                require(data["binaries"] == binaries, "binary mismatch")
            runs = {case["name"]: case for case in first["cases"]}
            require(list(runs) == expected, "incomplete primary series")
            selected = [
                name for name, case in runs.items()
                if any(info["cpu_mad_fraction"] > 0.05
                       for info in case["engines"].values() if info["comparable"])
            ]
            repeated = {case["name"]: case for case in repeat["cases"]}
            require(list(repeated) == selected, "wrong repeat subset")
            for name, case in repeated.items():
                for peer, new in case["engines"].items():
                    old = runs[name]["engines"][peer]
                    for key in ("argument", "observed", "selected", "state_sha256",
                                "field_hashes", "comparable"):
                        require(old.get(key) == new.get(key), f"changed {name} {peer} {key}")
            summarize(cpu, "original", runs.values())
            summarize(cpu, "sensitivity", (runs | repeated).values())


if __name__ == "__main__":
    main()
