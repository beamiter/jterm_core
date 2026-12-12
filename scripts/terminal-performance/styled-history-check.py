#!/usr/bin/env python3
"""Compare whole retained tails and resized viewports on the styled PTY corpus."""
import argparse
import json
import math
from pathlib import Path
import runpy
import subprocess
import tempfile

SOURCES = runpy.run_path(str(Path(__file__).with_name("styled-captures.py")))
READERS = SOURCES["DATA"] / "retained-row-charge-20261212"
SETUP = """terminal.enable_grapheme_clusters();
    if args.get(4).is_some_and(|flag| flag == "tracked") {
        terminal.enable_primary_reflow();
        terminal.enable_underline_colors();
        terminal.observe_command_blocks();
        terminal.enable_hosted_device_answers();
        terminal.enable_hyperlinks(|_, _| true);
    }"""


def build(reader, rlib, binary):
    # Reuse the frozen public readers, parameterizing the pre-feed profile
    # and chunk size while keeping their projection and digest code intact.
    source = (READERS / (reader + ".rs")).read_text()
    line = "terminal.enable_grapheme_clusters();"
    chunks = "data.chunks(4096)"
    if source.count(line) != 1 or source.count(chunks) != 1:
        raise ValueError(f"{reader}: changed initialization")
    source = source.replace(chunks, "data.chunks(args[5].parse::<usize>()?)")
    subprocess.run(["rustc", "--edition=2021", "-O", "--crate-name", reader.replace("-", "_"),
                    "--extern", f"jterm_engine={rlib}", "-L", f"dependency={rlib.parent / 'deps'}",
                    "-o", binary, "-"], input=source.replace(line, SETUP), text=True, check=True)


def observe(binary, file, repeats, limit, count, profile, chunk=4096):
    output = subprocess.check_output(
        [binary, file, str(repeats), str(limit), str(count), profile, str(chunk)],
        text=True, timeout=90)
    rows, charged, end, observed, checksum = output.strip().split()
    return dict(rows=int(rows), charged=int(charged), end=int(end),
                observed=int(observed), digest=checksum)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True, help="baseline libjterm_engine.rlib")
    parser.add_argument("--candidate", type=Path, required=True, help="candidate libjterm_engine.rlib")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    libraries = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    report = {"rlib_sha256": {key: SOURCES["digest"](path.read_bytes())
                              for key, path in libraries.items()}, "checks": [], "partitions": []}
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        for reader in ("history-suffix", "viewport-suffix"):
            for name, rlib in libraries.items():
                build(reader, rlib, root / f"{reader}-{name}")
        for workload in SOURCES["CAPTURES"]:
            data, repeats = SOURCES["payload"](workload)
            file = root / workload
            file.write_bytes(data)
            for profile in ("default", "tracked"):
                # Enough complete input for 40 live and 360 retained rows.
                # Bytewise feeds must preserve both the digests and the charge.
                copies = math.ceil(400 / data.count(b"\r\n"))
                partitions = {
                    size: observe(root / "history-suffix-candidate", file, copies,
                                  360, 360, profile, size)
                    for size in (4096, 1, 7, 31, 127, 511)
                }
                if any(result != partitions[4096] for result in partitions.values()):
                    raise ValueError((workload, profile, partitions))
                report["partitions"].append(dict(workload=workload, profile=profile,
                                                 copies=copies, observations=partitions))
                for reader, limit in (("history-suffix", 360), ("viewport-suffix", 360),
                                      ("history-suffix", 1_000_000)):
                    def run(name, count):
                        return observe(root / f"{reader}-{name}", file, repeats, limit, count, profile)

                    count = 360 if limit == 360 else min(run(key, 0)["rows"] for key in libraries)
                    results = {key: run(key, count) for key in libraries}
                    before, after = results.values()
                    if (count < 360 or before["digest"] != after["digest"]
                            or before["end"] != after["end"]
                            or any(row["charged"] > 8 * 1024**2 or row["observed"] != count
                                   or row["rows"] < count or row["rows"] > limit
                                   for row in results.values())):
                        raise ValueError((workload, profile, reader, limit, results))
                    report["checks"].append(dict(workload=workload, profile=profile, reader=reader,
                                                 limit=limit, **results))
    with args.output.open("x") as output:
        json.dump(report, output, separators=(",", ":"))
        output.write("\n")


if __name__ == "__main__":
    main()
