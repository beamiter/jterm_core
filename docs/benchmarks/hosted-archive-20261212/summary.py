"""Validate both CPU panels before combining raw feed intervals."""
import json
from pathlib import Path
import statistics


def combine(first, second):
    fields = ("cpu", "processor", "binary_sha256", "sample_fields", "trials")
    if any(first[k] != second[k] for k in fields) or first["workloads"].keys() != second["workloads"].keys():
        raise ValueError("incompatible runs")
    engines = first["binary_sha256"].keys()
    result = {}
    for name, item in first["workloads"].items():
        other = second["workloads"][name]
        if any(item[k] != other[k] for k in ("bytes", "payload_sha256", "repeats")):
            raise ValueError(f"{name}: different input")
        mib = item["bytes"] * item["repeats"] / 2**20
        result[name] = {}
        for history in ("0", "360"):
            if item[history]["projection_sha256"] != other[history]["projection_sha256"]:
                raise ValueError(f"{name}/{history}: projection changed between runs")
            combined = {k: [] for k in engines}
            for panel in (first, second):
                row = panel["workloads"][name][history]
                if panel["status"] != "matched" or len(row["samples"]) != panel["trials"] * len(engines):
                    raise ValueError("incomplete panel")
                for key in engines:
                    times = [cpu for k, _, cpu in row["samples"] if k == key]
                    if len(times) != panel["trials"] or min(times) <= 0:
                        raise ValueError(f"{name}/{history}/{key}: invalid samples")
                    if round(mib * 1e9 / statistics.median(times), 2) != row["cpu_mib_s"][key]:
                        raise ValueError(f"{name}/{history}/{key}: invalid throughput")
                    combined[key].extend(times)
            result[name][history] = {
                key: round(mib * 1e9 / statistics.median(times), 2)
                for key, times in combined.items()
            }
    return result


def main():
    directory = Path(__file__).resolve().parent
    for cpu in (10, 26):
        runs = [json.loads((directory / f"{tag}-{cpu}.json").read_text())
                for tag in ("panel", "replicate")]
        merged = combine(*runs)
        for saved in ("0", "360"):
            for name, rows in merged.items():
                print(cpu, saved, name, rows[saved])


if __name__ == "__main__":
    main()
