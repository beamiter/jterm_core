"""Verify captured inputs, summary statistics and paired GTK stage observations."""
import hashlib
import json
from pathlib import Path
import runpy
from statistics import median
import zipfile

HERE = Path(__file__).resolve().parent
COMBINE = runpy.run_path(str(HERE.with_name("hosted-archive-20261212") / "summary.py"))["combine"]


def require(condition, label):
    if not condition:
        raise ValueError(label)


def check_pixels(data, digest):
    require(data["host"]["executable_sha256"] == data["expected_executable_sha256"] == digest,
            "mismatched GTK executable")
    require(data["actual_grid"] == [120, 40] and data["status"] == "ok"
            and data["display_kind"] == "xvfb", "incomplete GTK observations")
    elapsed = data["elapsed_ns"]
    require(len(elapsed) == len(data["stage_timing"]) == 100 and data["excluded_warmup"] == 5,
            "incorrect GTK sample count")
    for duration, event in zip(elapsed, data["stage_timing"]):
        start = event["key_injected_ns"]
        end = event["pixel_seen_ns"]
        require(start <= event["pty_key_read_ns"] <= event["pty_output_write_ns"] <= end,
                "stage order")
        require(duration == end - start, "mismatched elapsed time")
    require(data["median_ms"] == median(elapsed) / 1e6 and data["p95_ms"] == sorted(elapsed)[94] / 1e6,
            "incorrect GTK summary")
    return elapsed


def check_histories(history, reads, count):
    require(len(history["checks"]) == count * 6 and len(history["partitions"]) == count * 2,
            "incomplete history checks")
    for item in history["checks"]:
        a, b = item["baseline"], item["candidate"]
        require(a["digest"] == b["digest"] and a["end"] == b["end"], "retained history differs")
    for item in history["partitions"]:
        series = item["observations"]
        require(len(series) == 6 and all(v == series["4096"] for v in series.values()),
                "partition-dependent state")
    require(reads["status"] == "matched" and history["rlib_sha256"] ==
            {k: v["sha256"] for k, v in reads["rlibs"].items()}, "different embedded libraries")
    for capture in reads["workloads"].values():
        for profile in capture["profiles"].values():
            require(profile["verified"]["rows"] == 16000 and
                    profile["verified"]["export_bytes"] > 0, "empty read")
            for engine, metrics in profile["median_cpu_ns"].items():
                samples = [r["cpu_ns"] for r in profile["samples"] if r["engine"] == engine]
                require(len(samples) == 12, "incomplete reads")
                for metric, value in metrics.items():
                    require(value == median(row[metric] for row in samples), "read median")


def main():
    manifest = json.loads((HERE / "provenance.json").read_text())
    archive = HERE / "measurements.zip"
    require(hashlib.sha256(archive.read_bytes()).hexdigest() == manifest["measurements_sha256"],
            "archive checksum")
    binaries = manifest["panel_binaries"]
    with zipfile.ZipFile(archive) as bundle:
        def read(name):
            return json.loads(bundle.read(name + ".json"))

        for group, size in (("main", 8), ("extra", 2)):
            reads = read(group + "-reads")
            check_histories(read(group + "-history"), reads, size)
            for cpu in (10, 26):
                a, b = (read(f"{group}-{tag}-{cpu}") for tag in ("panel", "replicate"))
                require(a["binary_sha256"] == binaries and a["cpu"] == cpu and a["trials"] == 12,
                        "wrong comparison panel")
                combined = COMBINE(a, b)
                require(len(combined) == size and combined.keys() == reads["workloads"].keys(),
                        "missing capture")
                for name, modes in combined.items():
                    require(a["workloads"][name]["payload_sha256"] ==
                            reads["workloads"][name]["payload_sha256"], "input identity")
                    for history, rates in modes.items():
                        print(group, cpu, history, name, rates)

        for cpu in (10, 26):
            long = read(f"long-{cpu}")
            require(long["status"] == "matched" and long["binary_sha256"] == binaries
                    and len(long["workloads"]) == 4, "incomplete longer replay")
            for name, item in long["workloads"].items():
                require(item["payload_sha256"] == read(f"main-panel-{cpu}")["workloads"][name]["payload_sha256"],
                        "long replay input")
                row = item["360"]
                total = item["bytes"] * item["repeats"]
                require(total >= 32 * 1024**2, "short replay")
                for key in binaries:
                    times = [t for k, _, t in row["samples"] if k == key]
                    require(len(times) == 12 and
                            round(total * 1e9 / (2**20 * median(times)), 2) == row["cpu_mib_s"][key],
                            "long replay timing")
                print("long", cpu, 360, name, row["cpu_mib_s"])

        stream = runpy.run_path(str(HERE / "han-sweep.py"))["stream"]
        pair = [binaries["baseline"], binaries["jterm"]]
        for cpu in (12, 28):
            data = read(f"han-{cpu}")
            require(data["status"] == "matched" and data["binaries"] == pair and len(data["cases"]) == 23,
                    "incomplete Han sweep")
            for n, case in enumerate(data["cases"]):
                require(case["random_glyphs"] == n and case["input_sha256"] ==
                        hashlib.sha256(stream(n)).hexdigest(), "Han input")
                before, after = case["cpu_ns"]
                require(len(before) == len(after) == data["trials"] and
                        median(x / y for x, y in zip(before, after)) == case["paired_ratio"], "Han ratio")
        for name, count in (("controls", 31), ("controls-12", 14), ("controls-28", 14)):
            controls = read(name)
            require(len(controls["cases"]) == count and controls["sha256"] == pair, "controls")
            for case in controls["cases"].values():
                before, after = case["cpu_ns"]
                ratio = median(x / y for x, y in zip(before, after))
                require(len(before) == len(after) == controls["trials"] and
                        round(ratio, 5) == case["median_paired_ratio"], "control time ratio")
        for build, digest in manifest["gtk_binaries"].items():
            times = []
            for trial in range(1, 5):
                times.extend(check_pixels(read(f"pixel-{build}-{trial}"), digest))
            print(build, "median/p95/p99 ms", median(times) / 1e6,
                  sorted(times)[379] / 1e6, sorted(times)[395] / 1e6)


if __name__ == "__main__":
    main()
