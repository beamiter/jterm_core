"""Interleave two native Rust executables on one runner; report feed totals."""
import csv
import os
import subprocess
import sys

corpus, baseline, candidate = sys.argv[1:]
cpu = min(os.sched_getaffinity(0))
os.sched_setaffinity(0, {cpu})
count = 8


def run(exe, mode, layout):
    output = subprocess.check_output(
        [exe, corpus, mode, str(count), layout], text=True, timeout=10
    ).splitlines()
    size = 161792 if layout == "styled" else 129024
    assert output[0] == f"verified mode={mode} samples={count} bytes={size} history=0"
    assert len(output) == 2 and output[1].startswith("feed_ns=")
    total = int(output[1].split("=", 1)[1])
    assert total > 0
    return total


modes = tuple(
    (mode, layout)
    for mode in ("hot", "scroll")
    for layout in ("mixed", "no-space", "styled")
)
for mode, layout in modes:
    for exe in (baseline, candidate, candidate, baseline):
        run(exe, mode, layout)
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("pair", "slot", "mode", "layout", "first", "cpu", "samples", "base_ns", "candidate_ns"))
for i in range(128):
    for slot in range(len(modes)):
        mode, layout = modes[(slot + i) % len(modes)]
        first = "candidate" if (i + modes.index((mode, layout))) % 2 else "base"
        if first == "base":
            a, b = run(baseline, mode, layout), run(candidate, mode, layout)
        else:
            b, a = run(candidate, mode, layout), run(baseline, mode, layout)
        out.writerow((i, slot, mode, layout, first, cpu, count, a, b))
