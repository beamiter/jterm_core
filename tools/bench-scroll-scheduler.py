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
        [exe, corpus, mode, str(count), layout], text=True, timeout=10,
        env=dict(os.environ, JTERM_BENCH_SCHEDSTAT="1"),
    ).splitlines()
    size = 161792 if layout == "styled" else 129024
    assert output[0] == f"verified mode={mode} samples={count} bytes={size} history=0"
    assert len(output) == 3 and output[1].startswith("feed_ns=")
    total = int(output[1].split("=", 1)[1])
    assert total > 0
    cpu_ns, wait_ns = (int(field.split("=", 1)[1]) for field in output[2].split(","))
    assert cpu_ns > 0 and wait_ns >= 0
    return total, cpu_ns, wait_ns


modes = tuple(
    (mode, layout)
    for mode in ("hot", "scroll")
    for layout in ("mixed", "no-space", "styled")
)
for mode, layout in modes:
    for exe in (baseline, candidate, candidate, baseline):
        run(exe, mode, layout)
out = csv.writer(sys.stdout, lineterminator="\n")
out.writerow(("pair", "slot", "mode", "layout", "comparison", "first", "cpu", "samples",
              "base_ns", "candidate_ns", "base_cpu_ns", "candidate_cpu_ns",
              "base_wait_ns", "candidate_wait_ns"))
for i in range(128):
    for slot in range(len(modes)):
        mode, layout = modes[(slot + i) % len(modes)]
        first = "candidate" if (i + modes.index((mode, layout))) % 2 else "base"
        comparisons = ("AA", "AB") if (i // 2 + slot) % 2 else ("AB", "AA")
        for comparison in comparisons:
            other = baseline if comparison == "AA" else candidate
            if first == "base":
                a, b = run(baseline, mode, layout), run(other, mode, layout)
            else:
                b, a = run(other, mode, layout), run(baseline, mode, layout)
            out.writerow((i, slot, mode, layout, comparison, first, cpu, count,
                          a[0], b[0], a[1], b[1], a[2], b[2]))
