"""Summarize only fully verified interleaved software Wayland cohorts."""
import collections
import json
import math
from pathlib import Path
import statistics
import sys

from cohort import MEASURED, WARMUP
root = Path(sys.argv[1])
orders = ("base current control", "current control base", "control base current",
          "control current base", "current base control", "base control current")
scopes = ("base", "current", "control")
values = {arm: [] for arm in scopes}
identities = {arm: set() for arm in scopes}
blocks = []
positions = {arm: collections.Counter() for arm in scopes}
for ordinal, order in enumerate(orders):
    block = {"order": order.split(), "arms": {}}
    for position, arm in enumerate(block["order"]):
        path = root / f"{ordinal}-{position}-{arm}" / "external-verified.json"
        p = json.loads(path.read_text())
        assert p["status"] == "external_markers_and_wayland_presentation_verified"
        assert p["physical_display"] is False and p["clock"] == "CLOCK_MONOTONIC"
        assert not any(row["hardware_timing"] for row in p["rows"])
        assert len(p["rows"]) == WARMUP + MEASURED
        identities[arm].add((p["source_revision"], p["binary_sha256"]))
        samples = [(row["presented_ns"] - row["pty_read_ns"]) / 1_000_000
                   for row in p["rows"][WARMUP:]]
        assert len(samples) == MEASURED and min(samples) >= 0
        values[arm].extend(samples)
        positions[arm][position] += 1
        block["arms"][arm] = {"p50_ms": statistics.median(samples),
                              "p95_ms": sorted(samples)[math.ceil(.95 * len(samples)) - 1]}
    blocks.append(block)
assert all(len(ids) == 1 for ids in identities.values())
assert all(set(p.values()) == {2} and len(p) == 3 for p in positions.values())
assert identities["base"] == identities["control"] != identities["current"]
assert len({next(iter(identities[arm]))[1] for arm in scopes}) == 2
report = {"scope": "PTY read to software Wayland presentation; not physical input/display",
          "warmup_excluded_per_app": WARMUP, "blocks": blocks,
          "arms": {arm: {"count": len(raw), "p50_ms": statistics.median(raw),
                         "p95_ms": sorted(raw)[math.ceil(.95 * len(raw)) - 1],
                         "source_commit": next(iter(identities[arm]))[0],
                         "binary_sha256": next(iter(identities[arm]))[1]}
                   for arm, raw in values.items()}}
(root / "interleaved-summary.json").write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps(report["arms"]))
