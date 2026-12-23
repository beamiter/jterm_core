#!/usr/bin/env python3
"""Summarize existing JSON rows. Uses the Python standard library only."""

import argparse
import csv
import hashlib
import json
import math
import statistics
from pathlib import Path


def check(condition, message):
    if not condition:
        raise ValueError(message)


def validate(meta, rows):
    """Refuse silently missing samples and inconsistent payload/timer results."""
    samples = {(i, a) for i in range(1, meta["rounds"] + 1) for a in meta["apps"]}
    check(
        len(rows) == len(samples)
        and {(row["round"], row["app"]) for row in rows} == samples,
        "Missing or duplicate trials in raw.jsonl",
    )
    for path, checksum in meta["scripts"].items():
        source = Path(__file__).parent / path
        check(
            hashlib.sha256(source.read_bytes()).hexdigest() == checksum,
            f"Script changed since measurement: {source.name}",
        )
    for app in meta["apps"]:
        hashes = {row["sha256"] for row in rows if row["app"] == app}
        check(len(hashes) == 1, f"{app} binary changed during measurement")
    for row in rows:
        label = f"{row['app']} #{row['round']}"
        if row["status"] != "ok":
            print(f"{label} {row['status']} {row.get('error', '')}")
        else:
            check(
                len(row["bursts"]) == 2
                and len(row["pty_ms"]) == len(row["paint_ms"]) == meta["count"],
                f"{label}: incomplete trial",
            )
            check(
                all(0 <= p <= v for p, v in zip(row["pty_ms"], row["paint_ms"])),
                f"{label}: invalid PTY/paint ordering",
            )
            check(
                row["codex_ms"] > 0 and row["ready_ms"] > 0,
                f"{label}: invalid startup timing",
            )
            check(
                math.isclose(
                    row["terminal_pss_mib"],
                    sum(p["pss"] for p in row["pss_processes"]) / 1048576,
                    abs_tol=0.0051,
                ),
                f"{label}: invalid PSS",
            )
        for i, b in enumerate(row.get("bursts", [])):
            base = "0123456789abcdefghijklmnopqrstuv"
            expected = (base if i == 0 else base[::-1]) * 4
            check(
                b["gap_ms"] == [5, 0][i] and b["text"] == expected and b["sent"] == 128,
                f"{label}: invalid sequence",
            )
            check(
                b["settle_ms"] >= meta["settings"]["wait_before_enter_ms"],
                f"{label}: submitted early",
            )
            received = b.get("received_text")
            check(
                b["match"] == (expected == received), f"{label}: incorrect match flag"
            )
            check(
                row["status"] != "ok" or b["match"],
                f"{label}: mismatched sequence marked as complete",
            )
            if received is not None:
                check(
                    b["received"] == len(received) and b["enter_to_post_ms"] >= 0,
                    f"{label}: invalid POST",
                )
                for text, key in (
                    (expected, "expected_sha256"),
                    (received, "received_sha256"),
                ):
                    check(
                        hashlib.sha256(text.encode()).hexdigest() == b[key],
                        f"{label}: invalid hash",
                    )


def median(data):
    values = list(data)
    return round(statistics.median(values), 3) if values else None


def p95(data):
    return sorted(data)[math.ceil(0.95 * len(data)) - 1] if data else None


def summarize(app, rows):
    trials = [r for r in rows if r["app"] == app]
    pulses = [v for r in trials for v in r.get("pty_ms", [])]
    paint = [v for r in trials for v in r.get("paint_ms", [])]
    bursts = [b for r in trials for b in r.get("bursts", [])]

    def metric(key):
        return median(r[key] for r in trials if key in r)

    return dict(
        app=app,
        trials=len(trials),
        completed=sum(r["status"] == "ok" for r in trials),
        grid="/".join(
            sorted({"x".join(map(str, r["grid"])) for r in trials if "grid" in r})
        ),
        launch_to_probe_ms=metric("ready_ms"),
        codex_exec_to_first_post_ms=metric("codex_ms"),
        pty_n=len(pulses),
        pty_ms=median(pulses),
        pty_p95_ms=p95(pulses),
        paint_n=len(paint),
        paint_ms=median(paint),
        paint_p95_ms=p95(paint),
        enter_to_post_ms=median(b["enter_to_post_ms"] for b in bursts if b["match"]),
        terminal_pss_mib=metric("terminal_pss_mib"),
        exact_5ms=sum(b["match"] and b["gap_ms"] == 5 for b in bursts),
        exact_0ms=sum(b["match"] and b["gap_ms"] == 0 for b in bursts),
        attempted=len(bursts),
        submitted_chars=sum(b["received"] for b in bursts if b["match"]),
    )


def rapid_summary(meta, rows, results):
    table = []
    waits = meta["settings"]["rapid_wait_ms"]
    for row in rows:
        item = row.get("rapid")
        if item is None:
            print(
                "Missing exploration",
                row["app"],
                row["round"],
                row.get("rapid_error", ""),
            )
            continue
        text = "abcdefghijklmnopqrstuv0123456789" * 4
        delay = waits[(row["round"] - 1) % len(waits)]
        check(
            item["text"] == text
            and delay == item["delay_ms"]
            and item["settle_ms"] >= delay,
            "Unexpected rapid burst",
        )
        between = item.get("between_enters_ms")
        check(
            (between is None) == (item["second"]["result"] == "not_sent"),
            "Missing second key timing",
        )
        check(between is None or between >= 1800, "Early second Enter")
        summary = dict(
            app=row["app"],
            trial=row["round"],
            wait_ms=delay,
            actual_wait_ms=item["settle_ms"],
            send_ms=item["send_ms"],
            between_enters_ms=between,
        )
        for key in ("first", "second"):
            obs = item[key]
            if obs["result"] not in ("timeout", "not_sent"):
                check(
                    obs["enter_to_post_ms"] >= 0
                    and (obs["received_text"] == text) == (obs["result"] == "exact"),
                    "Unexpected rapid response",
                )
            summary[key + "_result"] = obs["result"]
            summary[key + "_post_ms"] = obs.get("enter_to_post_ms")
            summary[key + "_length"] = (
                len(obs["received_text"]) if "received_text" in obs else None
            )
        table.append(summary)
    if not table:
        return
    with (results / "rapid.csv").open("w", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=list(table[0]))
        writer.writeheader()
        writer.writerows(table)
    for delay in waits:
        group = [r for r in table if r["wait_ms"] == delay]
        print(
            f"Rapid, {delay} ms, n={len(group)}",
            {
                key: sum(r[key + "_result"] == "exact" for r in group)
                for key in ("first", "second")
            },
        )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("results", type=Path)
    args = p.parse_args()
    meta = json.loads((args.results / "meta.json").read_text())
    rows = [
        json.loads(line)
        for line in (args.results / "raw.jsonl").read_text().splitlines()
    ]
    validate(meta, rows)
    results = [summarize(app, rows) for app in meta["apps"]]
    with (args.results / "summary.csv").open("w", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=list(results[0]))
        writer.writeheader()
        writer.writerows(results)
    print(
        "|终端|PTY 就绪|CLI 首个请求|按键到 PTY|按键到像素|像素 p95|Enter 到请求|PSS MiB|5 ms 完整|无等待完整|"
    )
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for r in results:
        print(
            "|"
            + r["app"]
            + "|"
            + "|".join(
                f"{r[k]:.2f}" if r[k] is not None else "—"
                for k in (
                    "launch_to_probe_ms",
                    "codex_exec_to_first_post_ms",
                    "pty_ms",
                    "paint_ms",
                    "paint_p95_ms",
                    "enter_to_post_ms",
                    "terminal_pss_mib",
                )
            )
            + f"|{r['exact_5ms']}/{r['trials']}|{r['exact_0ms']}/{r['trials']}|"
        )
    procs = {
        tuple(sorted(r[k].items()))
        for r in rows
        for k in ("other_processes_start", "other_processes_end")
    }
    print("Process counts at trial boundaries", [dict(item) for item in sorted(procs)])
    if meta["settings"].get("rapid_wait_ms"):
        rapid_summary(meta, rows, args.results)
    if any(r["status"] != "ok" for r in rows):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
