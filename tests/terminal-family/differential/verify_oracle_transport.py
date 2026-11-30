#!/usr/bin/env python3
"""Require exact agreement between a fresh oracle and a retained capture."""
from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import zipfile


def require(condition, message):
    if not condition:
        raise ValueError(message)


def compare_reports(before, after, fragmentation):
    for report in (before, after):
        require(report["schema_version"] == 1, "unsupported oracle schema")
        require(report["fragmentation"] == fragmentation, "delivery mode differs")
        require(report["oracle"]["version"] == "XTerm(398)", "reference version differs")
    require(before["corpus_sha256"] == after["corpus_sha256"], "different corpus; fresh reference review is required")
    ids = [row["id"] for row in before["records"]]
    require(ids and len(ids) == len(set(ids)), "invalid retained case set")
    require(ids == [row["id"] for row in after["records"]], "fresh case coverage differs")
    results = []
    for old, new in zip(before["records"], after["records"], strict=True):
        require(old["status"] == new["status"] == "observed", f"{old['id']}: incomplete oracle observation")
        require(old["fragmentation"] == new["fragmentation"] == fragmentation, "row delivery differs")
        for row in (old, new):
            require({"copy_hex", "cpr", "geometry", "selection"} <= row.keys(), "required observation field missing")
            bytes.fromhex(row["copy_hex"]).decode("utf-8", errors="strict")
        differences = {field: {"retained": old.get(field), "fresh": new.get(field)}
                       for field in ("copy_hex", "cpr", "geometry", "selection")
                       if old.get(field) != new.get(field)}
        results.append({"case": old["id"], "fragmentation": fragmentation,
            "status": "mismatch" if differences else "pass", "differences": differences})
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-archive", type=Path, required=True)
    parser.add_argument("--candidate-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    report = {"schema_version": 1, "status": "blocked", "results": [],
        "scope": "reference-transport equivalence only; not product compatibility",
        "checked_fields": ["copy_hex", "cpr", "geometry", "selection"],
        "normalization": "none"}
    try:
        report["baseline_archive_sha256"] = hashlib.sha256(args.baseline_archive.read_bytes()).hexdigest()
        report["transports"] = {}
        with zipfile.ZipFile(args.baseline_archive) as archive:
            for fragmentation in ("whole", "byte"):
                before = json.loads(archive.read(f"suite/oracle-{fragmentation}/oracle.json"))
                path = args.candidate_dir / f"oracle-{fragmentation}/oracle.json"
                raw = path.read_bytes()
                after = json.loads(raw)
                report["transports"][fragmentation] = {"retained": before["oracle"]["selection_transport"],
                    "fresh": after["oracle"]["selection_transport"], "fresh_report_sha256": hashlib.sha256(raw).hexdigest()}
                report["results"].extend(compare_reports(before, after, fragmentation))
        report["summary"] = dict(Counter(row["status"] for row in report["results"]))
        report["status"] = "pass" if all(row["status"] == "pass" for row in report["results"]) else "mismatch"
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        report["error"] = str(error)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({key: report[key] for key in ("status", "summary", "error") if key in report}))
    return {"pass": 0, "mismatch": 1, "blocked": 2}[report["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
