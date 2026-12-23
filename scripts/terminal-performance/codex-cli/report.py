#!/usr/bin/env python3
"""Verify every timed case offline, then write CSV tables from raw.jsonl."""

import argparse
import csv
import hashlib
import json
import math
import statistics
from pathlib import Path

from protocol import (
    GUARD_MS,
    MODES,
    SCRIPTS,
    SEED,
    TIMEOUT_MS,
    cases,
    cli_args,
    evaluate,
    pause_modes,
    schedule,
)


def check(ok, message):
    if not ok:
        raise ValueError(message)


def verify_inputs(row):
    """Recompute the result from injection timestamps and all observed POSTs."""
    mode = row["mode"]
    tag = f"{row['app']} {mode} #{row['round']}"
    bursts = row.get("bursts", [])
    events = row.get("requests", [])
    plan = cases(mode)
    check(len(bursts) <= len(plan), f"{tag}: unplanned burst")
    check(
        row["enters_ns"] == [b["enter_ns"] for b in bursts],
        f"{tag}: extra or missing Return",
    )
    if row["status"] != "error":
        check(row["cli_args"] == cli_args(mode), f"{tag}: wrong CLI command")
        check(events and events[0]["text"] == "benchmark", f"{tag}: missing startup")
        check(
            row["codex_ms"] == round((events[0]["ns"] - row["exec_ns"]) / 1e6, 3),
            f"{tag}: invalid startup timing",
        )
        check(bool(bursts), f"{tag}: no inputs")
    for post in events:
        check(
            hashlib.sha256(post["text"].encode()).hexdigest() == post["sha256"],
            f"{tag}: changed POST body",
        )
    check(
        all(a["ns"] <= b["ns"] for a, b in zip(events, events[1:])),
        f"{tag}: POST ordering",
    )
    for i, b in enumerate(bursts):
        gap, pause, text = plan[i]
        check(
            (b["gap_ms"], b["pause_ms"], b["text"], b["sent"])
            == (gap, pause, text, len(text)),
            f"{tag}: unexpected payload",
        )
        start, flush, enter, stop = (
            b[k] for k in ("start_ns", "flushed_ns", "enter_ns", "stop_ns")
        )
        check(
            start <= flush <= enter <= stop and enter - flush >= pause * 1_000_000,
            f"{tag}: early submission",
        )
        check(
            b["send_ms"] == round((flush - start) / 1e6, 3)
            and b["settle_ms"] == round((enter - flush) / 1e6, 3),
            f"{tag}: inconsistent delays",
        )
        if i:
            check(
                bursts[i - 1]["match"] and bursts[i - 1]["stop_ns"] <= start,
                f"{tag}: continued after failure",
            )
        first = next((p["ns"] for p in events if enter <= p["ns"] <= stop), None)
        if first is not None:
            check(
                stop >= first + GUARD_MS * 1_000_000,
                f"{tag}: incomplete duplicate watch",
            )
        else:
            check(stop >= enter + TIMEOUT_MS * 1_000_000, f"{tag}: incomplete timeout")
        expected = evaluate(b, events)
        check(
            all(b[k] == value for k, value in expected.items()),
            f"{tag}: inconsistent request result",
        )
    if row["status"] != "error":
        expected = "ok" if bursts[-1]["match"] else bursts[-1]["result"]
        check(
            row["status"] == expected
            and (expected != "ok" or len(bursts) == len(plan)),
            f"{tag}: incorrect status",
        )


def validate(meta, rows):
    check(
        meta["format_version"] == 2 and meta["order_seed"] == SEED,
        "Unexpected format or seed",
    )
    apps, modes = meta["apps"], meta["modes"]
    supported = set(modes) <= set(MODES)
    if not supported and all(m.startswith("pause-") for m in modes):
        supported = pause_modes(",".join(m[6:] for m in modes)) == modes
    check(
        modes and supported and len(modes) == len(set(modes)),
        "Unexpected modes",
    )
    check(len(apps) == len(set(apps)) and apps, "Duplicate or missing app")
    settings = meta["settings"]
    check(
        settings["cli_args"] == {m: cli_args(m) for m in modes},
        "CLI override differs from protocol",
    )
    check(
        settings["request_timeout_ms"] == TIMEOUT_MS
        and settings["duplicate_guard_ms"] == GUARD_MS,
        "Window differs from protocol",
    )
    planned = list(schedule(apps, modes, meta["rounds"]))
    actual = [(row["app"], row["round"], row["mode"]) for row in rows]
    check(actual == planned, "Missing, reordered or duplicate trial")
    for script in SCRIPTS:
        src = Path(__file__).parent / script
        check(
            hashlib.sha256(src.read_bytes()).hexdigest() == meta["scripts"][script],
            f"Driver changed: {script}",
        )
    for app in apps:
        check(
            len({r["sha256"] for r in rows if r["app"] == app}) == 1,
            f"{app} executable changed between runs",
        )
    for row in rows:
        verify_inputs(row)
        if row["status"] == "error":
            continue
        count = meta["count"] if row["mode"] == "standard" else 0
        check(
            len(row["pty_ms"]) == len(row["paint_ms"]) == count,
            "Incomplete pulse samples",
        )
        check(
            all(0 <= p <= v for p, v in zip(row["pty_ms"], row["paint_ms"])),
            "Invalid PTY/paint timing",
        )
        check(row["codex_ms"] > 0 and row["ready_ms"] > 0, "Invalid startup time")
        pss = sum(p["pss"] for p in row["pss_processes"]) / 1048576
        check(
            math.isclose(row["terminal_pss_mib"], pss, abs_tol=0.0051),
            "PSS differs from process samples",
        )


def stats(xs):
    ordered = sorted(xs)
    if not ordered:
        return None, None
    return round(statistics.median(ordered), 3), ordered[
        math.ceil(0.95 * len(ordered)) - 1
    ]


def summarize(app, mode, rows):
    trials = [r for r in rows if r["app"] == app and r["mode"] == mode]
    bursts = [b for r in trials for b in r.get("bursts", [])]
    planned = len(cases(mode)) * len(trials)

    def metric(key):
        return stats(r[key] for r in trials if key in r)

    ready, ready95 = metric("ready_ms")
    cli, cli95 = metric("codex_ms")
    pss, pss95 = metric("terminal_pss_mib")
    ptys = [v for r in trials for v in r.get("pty_ms", [])]
    paints = [v for r in trials for v in r.get("paint_ms", [])]
    pty, pty95 = stats(ptys)
    paint, paint95 = stats(paints)
    enter, enter95 = stats(b["enter_to_post_ms"] for b in bursts if b["match"])
    pause, pause95 = stats(b["settle_ms"] for b in bursts)
    categories = {
        k: sum(b["result"] == k for b in bursts)
        for k in ("exact", "timeout", "duplicate", "mismatch", "premature", "late")
    }
    return {
        "app": app,
        "mode": mode,
        "trials": len(trials),
        "completed": sum(row["status"] == "ok" for row in trials),
        "errors": sum(row["status"] == "error" for row in trials),
        "grid": "/".join(
            sorted({"x".join(map(str, r["grid"])) for r in trials if "grid" in r})
        ),
        "planned": planned,
        "attempted": len(bursts),
        "missing": planned - len(bursts),
        **categories,
        "extra_requests": sum(b["extra_requests"] for b in bursts),
        "exact_5ms": sum(b["match"] and b["gap_ms"] == 5 for b in bursts),
        "exact_0ms": sum(b["match"] and b["gap_ms"] == 0 for b in bursts),
        "submitted_chars": sum(b["sent"] for b in bursts if b["match"]),
        "launch_to_probe_ms": ready,
        "launch_to_probe_p95_ms": ready95,
        "codex_exec_to_first_post_ms": cli,
        "codex_exec_p95_ms": cli95,
        "pty_n": len(ptys),
        "pty_ms": pty,
        "pty_p95_ms": pty95,
        "paint_n": len(paints),
        "paint_ms": paint,
        "paint_p95_ms": paint95,
        "enter_to_post_ms": enter,
        "enter_p95_ms": enter95,
        "terminal_pss_mib": pss,
        "terminal_pss_p95_mib": pss95,
        "settle_ms": pause,
        "settle_p95_ms": pause95,
    }


def attempts(rows):
    for row in rows:
        bursts = row.get("bursts", [])
        for i, (gap, pause, text) in enumerate(cases(row["mode"])):
            b = bursts[i] if i < len(bursts) else {}
            yield {
                "app": row["app"],
                "round": row["round"],
                "mode": row["mode"],
                "gap_ms": gap,
                "pause_ms": pause,
                "length": len(text),
                "sent": b.get("sent"),
                "send_ms": b.get("send_ms"),
                "settle_ms": b.get("settle_ms"),
                "result": b.get("result", "not_attempted"),
                "requests": b.get("requests"),
                "enter_to_post_ms": b.get("enter_to_post_ms"),
                "window_status": row["status"],
            }


def write_csv(path, items):
    if not items:
        return
    with path.open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=list(items[0]))
        writer.writeheader()
        writer.writerows(items)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("results", type=Path)
    root = p.parse_args().results
    meta = json.loads((root / "meta.json").read_text())
    rows = [json.loads(line) for line in (root / "raw.jsonl").read_text().splitlines()]
    validate(meta, rows)
    totals = [
        summarize(app, mode, rows) for app in meta["apps"] for mode in meta["modes"]
    ]
    write_csv(root / "summary.csv", [t for t in totals if t["mode"] == "standard"])
    write_csv(
        root / "immediate.csv",
        [t for t in totals if t["mode"] in ("immediate", "fast")],
    )
    write_csv(
        root / "pauses.csv",
        [
            {"pause_ms": int(t["mode"][6:]), **t}
            for t in totals
            if t["mode"].startswith("pause-")
        ],
    )
    write_csv(root / "attempts.csv", list(attempts(rows)))
    print(
        "app             mode        exact/attempts/planned   timeout  duplicates  POST p50/p95 ms  PSS MiB"
    )
    for r in totals:
        count = f"{r['exact']}/{r['attempted']}/{r['planned']}"
        enter = f"{r['enter_to_post_ms']}/{r['enter_p95_ms']}" if r["exact"] else "-"
        print(
            f"{r['app']:<16}{r['mode']:<12}{count:<25}{r['timeout']:<9}{r['duplicate']:<12}{enter:<22}{r['terminal_pss_mib']}"
        )
    if any(r["status"] != "ok" for r in rows):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
