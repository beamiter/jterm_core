#!/usr/bin/env python3
"""Compare warm 16k-row export, physical-page and viewport reads on real captures.

Each trial uses a fresh process, one untimed warmup and a process-CPU sample.
Export performs four complete exports into reused scratch. Page and project
each traverse every historical row in 40-row pages. File writing, SHA-256,
text witnesses, process startup and capture ingestion stay outside timing.
Export includes the live screen. Physical pages start at the newest history
page; projected pages start at the oldest row of the warmed layout.
Witnesses compare actual exported and paginated UTF-8 text and page boundaries;
cell rendition and allocation accounting have separate conformance probes.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import runpy
import statistics
import struct
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
SOURCES = runpy.run_path(str(HERE / "styled-captures.py"))
OPERATIONS = ("export", "page", "project")


def build(rlib, binary):
    subprocess.run(
        ["rustc", "--edition=2021", "-O", "--crate-name", "styled_history_read",
         "--extern", f"jterm_engine={rlib}", "-L", f"dependency={rlib.parent / 'deps'}",
         str(HERE / "styled-history-read.rs"), "-o", str(binary)],
        check=True, timeout=120,
    )


def file_digest(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for data in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(data)
    return dict(bytes=path.stat().st_size, sha256=digest.hexdigest())


def verify_pages(path, rows):
    """Require one complete length-delimited record per requested page."""
    with path.open("rb") as stream:
        size = path.stat().st_size
        for first in range(0, rows, 40):
            header = stream.read(16)
            if len(header) != 16:
                raise ValueError(f"{path.name}: incomplete page header")
            count, length = struct.unpack("<QQ", header)
            if count != min(40, rows - first) or length > size - stream.tell():
                raise ValueError(f"{path.name}: invalid page dimensions")
            stream.read(length).decode("utf-8")
        if stream.read(1):
            raise ValueError(f"{path.name}: excess page data")


def observe(binary, payload, profile, directory):
    for operation in OPERATIONS:
        (directory / f"{operation}.bin").unlink(missing_ok=True)
    result = subprocess.run([binary, payload, profile, directory], capture_output=True,
                            text=True, timeout=120)
    if result.returncode:
        raise RuntimeError(f"{binary.name}: {result.stderr.strip()}")
    row = json.loads(result.stdout)
    if (row["rows"] != 16_000 or row["history_end"] - row["history_start"] != row["rows"]
            or not 0 < row["projected_rows"] <= row["rows"] * 120
            or any(row["cpu_ns"][op] <= 0 for op in OPERATIONS)):
        raise ValueError(f"invalid reader observation: {row}")
    row["content"] = {op: file_digest(directory / f"{op}.bin") for op in OPERATIONS}
    if row["export_bytes"] <= 0 or row["content"]["export"]["bytes"] != row["export_bytes"]:
        raise ValueError("export byte count differs from actual file")
    verify_pages(directory / "page.bin", row["rows"])
    verify_pages(directory / "project.bin", row["projected_rows"])
    return row


def identity(row):
    return {key: row[key] for key in ("rows", "history_start", "history_end", "copies",
                                     "projected_rows", "export_bytes", "content")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--trials", type=int, default=7)
    parser.add_argument("--workload", action="append", choices=SOURCES["CAPTURES"])
    args = parser.parse_args()
    if args.trials < 1 or args.cpu not in os.sched_getaffinity(0):
        parser.error("choose an available CPU and positive trial count")
    libraries = {key: getattr(args, key).resolve() for key in ("baseline", "candidate")}
    report = dict(
        status="failed", cpu=args.cpu, trials=args.trials, system=platform.platform(),
        processor=next(line.split(":", 1)[1].strip()
                       for line in Path("/proc/cpuinfo").read_text().splitlines()
                       if line.startswith("model name")),
        rustc=subprocess.check_output(["rustc", "--version"], text=True).strip(),
        scope="warm synchronous history reads; process CPU; ingestion and content verification excluded",
        rows=16_000, page_rows=40, export_repetitions=4, warmup_sweeps=1,
        rlibs={key: file_digest(path) for key, path in libraries.items()},
        source_sha256={name: file_digest(HERE / name)["sha256"] for name in
                       ("styled-history-read.rs", "styled-history-read.py", "styled-captures.py")},
        workloads={},
    )
    with args.output.open("x") as output, tempfile.TemporaryDirectory(prefix="styled-history-read-") as temp:
        try:
            root = Path(temp)
            binaries = {key: root / key for key in libraries}
            for key, rlib in libraries.items():
                build(rlib, binaries[key])
            report["binaries"] = {key: file_digest(path) for key, path in binaries.items()}
            os.sched_setaffinity(0, {args.cpu})
            witness = root / "witness"
            witness.mkdir()
            for name in args.workload or SOURCES["CAPTURES"]:
                data, _ = SOURCES["payload"](name)
                payload = root / "capture.bin"
                payload.write_bytes(data)
                capture = dict(payload_bytes=len(data), payload_sha256=SOURCES["digest"](data), profiles={})
                report["workloads"][name] = capture
                for profile in ("default", "tracked"):
                    item = dict(samples=[])
                    capture["profiles"][profile] = item
                    expected = None
                    for trial in range(args.trials):
                        order = list(binaries) if trial % 2 == 0 else list(reversed(binaries))
                        for key in order:
                            row = observe(binaries[key], payload, profile, witness)
                            current = identity(row)
                            if expected is None:
                                expected = current
                                item["verified"] = current
                            elif current != expected:
                                raise ValueError(f"{name}/{profile}/{key}/trial {trial}: actual content or geometry differs")
                            sample = {k: v for k, v in row.items() if k not in current}
                            item["samples"].append(dict(engine=key, trial=trial, **sample))
                    item["median_cpu_ns"] = {
                        key: {op: statistics.median(row["cpu_ns"][op] for row in item["samples"]
                                                    if row["engine"] == key) for op in OPERATIONS}
                        for key in binaries
                    }
                    print(name, profile, item["median_cpu_ns"], flush=True)
            report["status"] = "matched"
        except Exception as error:
            report["error"] = str(error)
            raise
        finally:
            json.dump(report, output, separators=(",", ":"))
            output.write("\n")


if __name__ == "__main__":
    main()
