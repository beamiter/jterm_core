"""Repeat four close retained comparisons with at least 32 MiB per feed."""
import argparse
import json
import os
from pathlib import Path
import runpy
import tempfile

# First whole-capture count at or above 32 MiB that leaves at least 360
# saved rows at the endpoint of the pinned page-pruned Ghostty adapter.
COUNTS = {"jq": 117, "git": 58, "ripgrep": 468, "cargo-tree": 3474}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=12)
    for name in ("baseline", "jterm", "ghostty", "libvte", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    if args.trials <= 0 or args.cpu not in os.sched_getaffinity(0):
        parser.error("choose an available CPU and positive trial count")
    os.sched_setaffinity(0, {args.cpu})
    root = Path(__file__).resolve().parents[3]
    runner = runpy.run_path(str(root / "scripts/terminal-performance/styled-captures.py"))
    programs = {
        "baseline": (args.baseline.resolve(), []),
        "jterm": (args.jterm.resolve(), []),
        "baseline-tracked": (args.baseline.resolve(), ["--tracked"]),
        "jterm-tracked": (args.jterm.resolve(), ["--tracked"]),
        "ghostty": (args.ghostty.resolve(), ["--grapheme-mode=on"]),
        "libvte": (args.libvte.resolve(), []),
    }
    report = dict(status="failed", cpu=args.cpu, trials=args.trials,
                  sample_fields=["engine", "wall_ns", "process_cpu_ns"],
                  binary_sha256={k: runner["digest"](p.read_bytes())
                                 for k, (p, _) in programs.items()}, workloads={})
    with args.output.open("x") as output, tempfile.TemporaryDirectory() as temp:
        try:
            for name, repeats in COUNTS.items():
                data, _ = runner["payload"](name)
                if len(data) * repeats < 32 * 1024**2:
                    raise ValueError(f"{name}: payload too small")
                path = Path(temp) / name
                path.write_bytes(data)
                item = {"bytes": len(data), "repeats": repeats,
                        "payload_sha256": runner["digest"](data), "360": {}}
                report["workloads"][name] = item
                runner["measure"](path, repeats, programs, args.trials, 360, item["360"])
                print(name, item["360"]["cpu_mib_s"], flush=True)
            report["status"] = "matched"
        finally:
            json.dump(report, output, separators=(",", ":"))
            output.write("\n")


if __name__ == "__main__":
    main()
