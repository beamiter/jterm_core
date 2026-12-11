#!/usr/bin/env python3
"""Paired monotonic feed-time receipts; terminal construction/verification outside clock."""
import argparse
import json
import math
import os
from pathlib import Path
import random
import statistics
import subprocess

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("base")
ap.add_argument("candidate")
ap.add_argument("corpus")
ap.add_argument("output", type=Path)
focus = ap.add_mutually_exclusive_group()
focus.add_argument("--tail-focus", action="store_true")
focus.add_argument("--hot-focus", action="store_true")
focus.add_argument("--plain-focus", action="store_true")
a = ap.parse_args()
cpu = min(os.sched_getaffinity(0))
os.sched_setaffinity(0, {cpu})
roles = {"base": a.base, "candidate": a.candidate, "control": a.base}
layouts = {"ascii-plain": 139264, "ascii-bold": 155648, "unicode-plain": 145408, "unicode-bold": 161792}
cases = [(mode, layout, False) for mode in ("hot", "scroll") for layout in layouts]
cases += [(mode, "ascii-plain", True) for mode in ("hot", "scroll")]
if a.tail_focus:
    cases = [("scroll", "unicode-bold", False), ("hot", "ascii-plain", True),
             ("scroll", "ascii-plain", True), ("scroll", "ascii-bold", False)]
if a.hot_focus:
    cases = [("hot", "unicode-bold", False), ("hot", "ascii-bold", False),
             ("hot", "unicode-plain", False), ("scroll", "unicode-plain", False)]
if a.plain_focus:
    cases = [(mode, "ascii-plain", False) for mode in ("hot", "scroll")]
pairs, control_pairs = ((128, 128) if a.plain_focus else
                        ((64, 64) if a.hot_focus else ((96, 96) if a.tail_focus else (32, 16))))
rng = random.Random(30857 if a.hot_focus else (60617 if a.tail_focus else 56813))
samples = 9


def measure(case, role):
    mode, layout, single = case
    cmd = [roles[role], a.corpus, mode, str(samples), layout]
    if single:
        cmd.append("single-byte")
    output = subprocess.check_output(cmd, text=True, timeout=30).splitlines()
    receipt = f"verified layout={layout} mode={mode} samples={samples} bytes={layouts[layout]} history=0"
    assert output[0] == receipt, output
    assert len(output) == samples + 1 and all(line.startswith("feed_ns ") for line in output[1:])
    rows = [int(line.split()[1]) for line in output[1:]]
    assert min(rows) > 0, rows
    return {"receipt": receipt, "ns": rows, "median_ns": statistics.median(rows[2:])}


def p95(values):
    return sorted(values)[math.ceil(len(values) * 0.95) - 1]


a.output.mkdir(parents=True, exist_ok=True)
rows = []
with (a.output / "paired.jsonl").open("w") as f:
    for i in range(pairs):
        order = cases[:]
        rng.shuffle(order)
        for mode_case in order:
            for compared in (["base", "control"] if i < control_pairs else [], ["base", "candidate"]):
                if not compared:
                    continue
                if (i + cases.index(mode_case)) % 2:
                    compared.reverse()
                values = {role: measure(mode_case, role) for role in compared}
                row = dict(case=mode_case, i=i, order=compared, values=values)
                rows.append(row)
                f.write(json.dumps(row) + "\n")
                f.flush()
summary = []
for case in cases:
    for candidate in ("candidate", "control"):
        selected = [r for r in rows if r["case"] == case and candidate in r["values"]]
        assert len(selected) == (pairs if candidate == "candidate" else control_pairs)
        base = [r["values"]["base"]["median_ns"] for r in selected]
        other = [r["values"][candidate]["median_ns"] for r in selected]
        row = dict(
            case=case, compared=candidate, pairs=len(base), paired_faster=sum(c < b for b, c in zip(base, other)),
            base_p50_ns=statistics.median(base), other_p50_ns=statistics.median(other),
            base_p95_ns=p95(base), other_p95_ns=p95(other),
            paired_median_delta_pct=100 * statistics.median(c / b - 1 for b, c in zip(base, other)),
        )
        if a.tail_focus or a.hot_focus or a.plain_focus:
            # Paired resampling of process medians; exploratory interval,
            # not a correction for post-selection or runner-to-runner drift.
            bootstrap = random.Random(5783)
            deltas = []
            for _ in range(4000):
                ids = bootstrap.choices(range(len(base)), k=len(base))
                deltas.append(100 * (p95([other[i] for i in ids]) / p95([base[i] for i in ids]) - 1))
            deltas.sort()
            row["p95_delta_pct"] = 100 * (row["other_p95_ns"] / row["base_p95_ns"] - 1)
            row["p95_paired_bootstrap_pct"] = [deltas[99], deltas[3899]]
        summary.append(row)
        print(json.dumps(row))
(a.output / "summary.json").write_text(json.dumps(dict(cpu=cpu, warmup=2, per_process=samples, cases=summary), indent=2) + "\n")
