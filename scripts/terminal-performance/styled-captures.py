#!/usr/bin/env python3
"""Replay real PTY captures against two engine builds and the pinned VT peers."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import platform
import runpy
import statistics
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
DATA = HERE.parents[1] / "docs/benchmarks"
COMPARE = runpy.run_path(str(HERE / "styled-app-compare.py"))
# Whole captures, >= 8 MiB per trial and at least 360 rows in the pinned
# Ghostty peer at the final checkpoint. Both grep modes use the same count.
GREP = "gnu-grep-el-20261212/application-captures.zip"
CAPTURES = {
    "grep": (GREP, "default/grep-output.bin", 2153),
    "grep-ne": (GREP, "ne/grep-output.bin", 2153),
    "ripgrep": ("grid-shift-specialization-20261212/ripgrep-output.bin.gz", None, 119),
    "rg-context": ("ripgrep-palette-parity-20261212/context-capture.zip", "rg-output.bin", 2286),
    "jq": ("jq-pty-comparator-20261212/application-capture.zip", "jq-output.bin", 29),
    "cargo-tree": ("cargo-tree-pty-20261212/cargo-tree.bin", None, 869),
    "git": ("git-styled-history-20261211/application-capture.zip", "git-output.bin", 15),
    "word-diff": ("git-worddiff-20261212/git-output.bin", None, 158),
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def payload(name):
    path, member, repeats = CAPTURES[name]
    if member:
        with zipfile.ZipFile(DATA / path) as archive:
            data = archive.read(member)
    elif path.endswith(".gz"):
        data = gzip.decompress((DATA / path).read_bytes())
    else:
        data = (DATA / path).read_bytes()
    return data, repeats


def check_projection(states, extra, history):
    for name, state in states.items():
        depth = state["history_rows"]
        if depth != history and not (name == "ghostty" and history and depth > history):
            raise ValueError(f"{name}: expected {history} saved rows, got {depth}")
        if name != "libvte":
            # An omitted style stream must not pass just because two adapters
            # make the same omission.
            backgrounds = extra[name].get("background_columns", [])
            if len(backgrounds) != (depth + 40) * 120:
                raise ValueError(f"{name}: incomplete background projection")
            if len(extra[name].get("nonblank_styles", [])) != len(state["nonblank_column_heads"]):
                raise ValueError(f"{name}: incomplete foreground projection")
        if name not in ("ghostty", "libvte"):
            if (state, extra[name]) != (states["baseline"], extra["baseline"]):
                raise ValueError(f"{name}: full projection differs from baseline")
    comparison = COMPARE["compare"](states, extra, history)
    for name, value in comparison.items():
        common = value["common_suffix"]
        field = "fully_equal" if name == "libvte" else "styled_projection_equal"
        if value["selected_saved_rows"] != history or not common[field]:
            raise ValueError(f"{name}: projection differs: {common}")
    return {name: state["history_rows"] for name, state in states.items()}


def measure(path, repeats, programs, trials, history, result):
    states, extra, hashes = {}, {}, {}
    limits = {key: ({"libvte": 400, "ghostty": 550}.get(key, history) if history else 0)
              for key in programs}
    samples = []
    result.update(samples=samples, limits=limits, projection_sha256=hashes)
    names = list(programs)
    for trial in range(trials):
        pivot = trial % len(names)
        for key in names[pivot:] + names[:pivot]:
            executable, flags = programs[key]
            command = [executable, path, str(repeats), str(limits[key]), *flags]
            out = subprocess.check_output(command, timeout=60)
            # The first record includes two variable timings. All other
            # fields and records must be byte-identical across trials.
            fields = out.split(b" ", 3)
            if len(fields) != 4 or fields[0] != b"M":
                raise ValueError(f"{key}: malformed timing record")
            current = digest(fields[3])
            if key not in hashes:
                hashes[key] = current
                _, states[key], extra[key] = COMPARE["PROJECTION"]["parse"](out.decode())
            elif current != hashes[key]:
                raise ValueError(f"{key}: projection changed in trial {trial}")
            wall, cpu = map(int, fields[1:3])
            if min(wall, cpu) <= 0:
                raise ValueError(f"{key}: invalid clock interval")
            samples.append([key, wall, cpu])
    result["saved"] = check_projection(states, extra, history)
    mib = path.stat().st_size * repeats / 2**20
    result["cpu_mib_s"] = {
        name: round(mib * 1e9 / statistics.median(cpu for key, _, cpu in samples if key == name), 2)
        for name in names
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("baseline", "jterm", "ghostty", "libvte", "output"):
        parser.add_argument("--" + flag, type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=12)
    parser.add_argument("--workload", action="append", choices=CAPTURES)
    args = parser.parse_args()
    if args.trials < 1 or args.cpu not in os.sched_getaffinity(0):
        parser.error("choose an available CPU and positive trial count")
    os.sched_setaffinity(0, {args.cpu})
    programs = {
        "baseline": (args.baseline.resolve(), []),
        "jterm": (args.jterm.resolve(), []),
        "baseline-tracked": (args.baseline.resolve(), ["--tracked"]),
        "jterm-tracked": (args.jterm.resolve(), ["--tracked"]),
        "ghostty": (args.ghostty.resolve(), ["--grapheme-mode=on"]),
        "libvte": (args.libvte.resolve(), []),
    }
    report = {
        "status": "failed", "trials": args.trials, "cpu": args.cpu,
        "system": platform.platform(),
        "processor": next(line.split(":", 1)[1].strip()
                          for line in Path("/proc/cpuinfo").read_text().splitlines()
                          if line.startswith("model name")),
        "sample_fields": ["engine", "wall_ns", "process_cpu_ns"],
        "binary_sha256": {key: digest(path.read_bytes()) for key, (path, _) in programs.items()},
        "workloads": {},
    }
    with args.output.open("x") as output, tempfile.TemporaryDirectory() as directory:
        try:
            for name in args.workload or CAPTURES:
                data, repeats = payload(name)
                path = Path(directory) / name
                path.write_bytes(data)
                item = {"payload_sha256": digest(data), "bytes": len(data), "repeats": repeats}
                report["workloads"][name] = item
                for history in (0, 360):
                    row = item[str(history)] = {}
                    measure(path, repeats, programs, args.trials, history, row)
                    print(name, history, row["cpu_mib_s"], flush=True)
            report["status"] = "matched"
        except Exception as error:
            report["error"] = str(error)
            raise
        finally:
            json.dump(report, output, separators=(",", ":"))
            output.write("\n")


if __name__ == "__main__":
    main()
