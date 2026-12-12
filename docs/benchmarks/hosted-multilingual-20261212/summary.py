"""Check replay identities and print pooled rates and paired throughput changes."""
import json
from pathlib import Path
import runpy
from statistics import median

HERE = Path(__file__).resolve().parent
PREVIOUS = HERE.with_name("hosted-archive-20261212")
COMBINE = runpy.run_path(str(PREVIOUS / "summary.py"))["combine"]


def read(filename):
    return json.loads((HERE / filename).read_bytes())


def paired(rows, reference):
    """Pair only the measurements from the same six-program trial."""
    candidate = "jterm-tracked" if reference == "baseline-tracked" else "jterm"
    ratios = []
    for row in rows:
        for start in range(0, len(row["samples"]), 6):
            times = {key: cpu for key, _, cpu in row["samples"][start:start + 6]}
            if len(times) != 6 or min(times.values()) <= 0:
                raise ValueError("incomplete trial")
            ratios.append(times[reference] / times[candidate])
    return median(ratios)


def read_panel(group, cpu):
    first, second = (read(f"{group}-{tag}-{cpu}.json") for tag in ("panel", "replicate"))
    for panel in (first, second):
        if panel["cpu"] != cpu or panel["trials"] != 12:
            raise ValueError("unexpected samples")
    merged = COMBINE(first, second)
    return merged, first["workloads"], second["workloads"]


def main():
    hashes = read("provenance.json")["panel_binaries"]
    for group in ("main", "extra"):
        history = read(f"{group}-history.json")
        reads = read(f"{group}-reads.json")
        if reads["status"] != "matched" or history["rlib_sha256"] != {
                key: lib["sha256"] for key, lib in reads["rlibs"].items()}:
            raise ValueError("reader identity mismatch")
        for item in history["checks"]:
            if item["baseline"]["digest"] != item["candidate"]["digest"]:
                raise ValueError("retained state mismatch")
        for item in history["partitions"]:
            obs = item["observations"]
            if len(obs) != 6 or any(r != obs["4096"] for r in obs.values()):
                raise ValueError("fragmentation mismatch")
        for cpu in (10, 26):
            if read(f"{group}-panel-{cpu}.json")["binary_sha256"] != hashes:
                raise ValueError("adapter identity mismatch")
            merged, first, second = read_panel(group, cpu)
            if merged.keys() != reads["workloads"].keys():
                raise ValueError("missing capture")
            for name, records in merged.items():
                if reads["workloads"][name]["payload_sha256"] != first[name]["payload_sha256"]:
                    raise ValueError("input identity mismatch")
                for saved, rates in records.items():
                    rows = [run[name][saved] for run in (first, second)]
                    changes = {k: round(100 * (paired(rows, k) - 1), 2)
                               for k in ("baseline", "baseline-tracked", "ghostty", "libvte")}
                    print(group, cpu, saved, name, rates, changes)
    for cpu in (10, 26):
        run = read(f"long-{cpu}.json")
        if run["status"] != "matched" or run["binary_sha256"] != hashes:
            raise ValueError("invalid long replay")
        ordinary = read(f"main-panel-{cpu}.json")["workloads"]
        for name, item in run["workloads"].items():
            if (item["bytes"] * item["repeats"] < 32 * 2**20
                    or item["payload_sha256"] != ordinary[name]["payload_sha256"]):
                raise ValueError("unexpected long replay input")
            row = item["360"]
            for key, rate in row["cpu_mib_s"].items():
                sample = [t for k, _, t in row["samples"] if k == key]
                expected = item["bytes"] * item["repeats"] * 1e9 / (2**20 * median(sample))
                if len(sample) != run["trials"] or round(expected, 2) != rate:
                    raise ValueError(f"{name}: long replay sample mismatch")
            print("long", cpu, 360, name, row["cpu_mib_s"])


if __name__ == "__main__":
    main()
