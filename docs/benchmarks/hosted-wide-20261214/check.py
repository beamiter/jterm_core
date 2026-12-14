#!/usr/bin/env python3
"""Recompute projection gates, matched sample sets and throughput from raw clocks."""

import hashlib
import json
from pathlib import Path
import runpy
from statistics import geometric_mean, median
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parents[2] / "scripts/terminal-performance"
PANEL = runpy.run_path(str(SCRIPTS / "check-hosted-panel.py"))
OBSERVE = runpy.run_path(str(SCRIPTS / "observe-panel.py"))
CAPTURES = runpy.run_path(str(SCRIPTS / "styled-captures.py"))
require = PANEL["require"]
# suite, columns, rows, requested history, command tracking, row identities
PROFILES = {
    "peers": ("all", 120, 40, 360, False, False),
    "wide": ("scroll", 182, 50, 360, False, False),
    "nohistory": ("scroll", 182, 50, 0, False, False),
    "commands": ("commands", 182, 50, 360, True, False),
    "transcript": ("scroll", 182, 50, 360, True, True),
}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def verify_panel(data, cpu, profile, trials, binaries, names):
    PANEL["verify"](data)
    fields = ("suite", "columns", "rows", "saved_rows", "tracked", "transcript")
    require(tuple(data[k] for k in fields) == PROFILES[profile], "wrong profile")
    require(data["match_history"] == (profile in ("peers", "wide")), "calibration mode")
    require((data["cpu"], data["trials"], data["mib"]) == (cpu, trials, 8), "sampling")
    require(data["binaries"] == binaries, "adapter changed")
    cases = {c["name"]: c for c in data["cases"]}
    require(list(cases) == names, "missing or reordered cases")
    return cases


def aggregate(cases, peer):
    eligible = [case for case in cases.values() if peer in case["candidate_cpu_ratios"]]
    values = [c["candidate_cpu_ratios"][peer] for c in eligible]
    return len(values), sum(x > 1 for x in values), geometric_mean(values)


def verify_repeats(original, repeated):
    for name, new in repeated.items():
        for peer, info in new["engines"].items():
            old = original[name]["engines"][peer]
            for key in ("argument", "observed", "selected", "state_sha256",
                        "field_hashes", "comparable", "adapter_error"):
                require(info.get(key) == old.get(key), f"drift in {name} {peer} {key}")


def verify_captures(report, cpu, binaries):
    require(report["status"] == "matched" and report["cpu"] == cpu, "capture status")
    require(report["trials"] == 12 and report["binary_sha256"] == binaries, "capture setup")
    require(list(report["workloads"]) == list(CAPTURES["CAPTURES"]), "capture selection")
    names = list(binaries)
    for name, item in report["workloads"].items():
        payload, repeats = CAPTURES["payload"](name)
        require((item["payload_sha256"], item["bytes"], item["repeats"]) ==
                (sha(payload), len(payload), repeats), "wrong capture")
        for history in (0, 360):
            run = item[str(history)]
            hashes = run["projection_sha256"]
            require(set(hashes) == set(names) and len({hashes[k] for k in names[:4]}) == 1,
                    "tracked and untracked Jterm states differ")
            require(len(run["samples"]) == 12 * len(names), "missing capture trials")
            for i, (engine, wall, elapsed) in enumerate(run["samples"]):
                trial, slot = divmod(i, len(names))
                require(engine == names[(trial + slot) % len(names)] and min(wall, elapsed) > 0,
                        "capture trial order or time")
            for key in names:
                limit = {"ghostty": 550, "libvte": 400}.get(key, history) if history else 0
                require(run["limits"][key] == limit, "capture depth argument")
                saved = run["saved"][key]
                require(saved == history or (key == "ghostty" and 0 < history < saved), "depth")
                cpu_ns = median(t for k, _, t in run["samples"] if k == key)
                rate = round(len(payload) * repeats / 2**20 * 1e9 / cpu_ns, 2)
                require(run["cpu_mib_s"][key] == rate, "capture rate")


def main():
    meta = json.loads((HERE / "provenance.json").read_text())
    archive = HERE / "measurements.zip"
    require(sha(archive.read_bytes()) == meta["archive_sha256"], "measurement digest")
    require(sha((HERE / "engine.sha256").read_bytes()) == meta["engine_manifest_sha256"], "engine digest")
    engines = meta["adapters"]
    with ZipFile(archive) as files:
        pending = set(files.namelist())
        require(len(pending) == len(files.namelist()), "duplicate members")

        def read(label, cpu):
            name = f"{label}-{cpu}.json"
            pending.remove(name)
            return json.loads(files.read(name))

        for cpu in (6, 28):
            for profile, (suite, *_) in PROFILES.items():
                binaries = engines[profile] if profile in ("wide", "peers") else engines["native"]
                names = [name for name, _, _ in PANEL["PANEL"]["cases"](suite)]
                primary = verify_panel(read(profile, cpu), cpu, profile, 8, binaries, names)
                selected = []
                if profile == "peers":
                    selected = [k for k, c in primary.items()
                                if any(e["comparable"] and e["cpu_mad_fraction"] > 0.05
                                       for e in c["engines"].values())]
                elif profile == "wide":
                    selected = names
                runs = {"initial": primary}
                if selected:
                    repeat = verify_panel(read("repeat-" + profile, cpu), cpu, profile, 16,
                                          binaries, selected)
                    verify_repeats(primary, repeat)
                    runs["sensitivity"] = primary | repeat
                for label, cases in runs.items():
                    for key in binaries:
                        if key != "candidate":
                            n, wins, ratio = aggregate(cases, key)
                            print(cpu, profile, label, key, f"{wins}/{n}", f"{ratio:.4f}x")
            reads = read("reads", cpu)
            require(reads["binaries"] == engines["observer"] and reads["cpu"] == cpu, "observer")
            require((reads["trials"], reads["mib"]) == (8, 4), "observer sampling")
            require([c["name"] for c in reads["cases"]] == list(OBSERVE["DEFAULTS"]), "observer inputs")
            rows = list(OBSERVE["verify"](reads))
            for mode, stride in OBSERVE["PROFILES"]:
                values = [t["baseline"][0] / t["candidate"][0]
                          for _, m, s, t in rows if (m, s) == (mode, stride)]
                print(cpu, mode, stride, len(values), f"{geometric_mean(values):.4f}x")
        for cpu in (14, 24):
            report = read("captures", cpu)
            verify_captures(report, cpu, engines["captures"])
            for saved in ("0", "360"):
                rates = [item[saved]["cpu_mib_s"] for item in report["workloads"].values()]
                for suffix in ("", "-tracked"):
                    values = [r["jterm" + suffix] / r["baseline" + suffix] for r in rates]
                    print(cpu, "captures" + suffix, saved, f"{geometric_mean(values):.4f}x")
        require(not pending, f"unverified files {pending}")


if __name__ == "__main__":
    main()
