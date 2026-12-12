#!/usr/bin/env python3
"""Compare two recorded acceptance matrices without reclassifying differences."""
from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def production(matrix, app, fragmentation):
    rows = [row for row in matrix["results"]
            if row["frontend"] == app and row["phase"] == "production"
            and row["fragmentation"] == fragmentation]
    require(len(rows) == matrix["case_count"], f"{app}: incomplete production matrix")
    indexed = {row["case"]: row for row in rows}
    require(len(indexed) == len(rows), f"{app}: duplicate case")
    return indexed


def counts(rows):
    return {status: sum(row["status"] == status for row in rows)
            for status in ("pass", "mismatch", "policy_difference", "blocked")}


def summarize(before, after):
    require(before["schema_version"] == after["schema_version"] == 1, "unsupported matrix schema")
    require(before["corpus_sha256"] == after["corpus_sha256"], "different corpora cannot be compared")
    require(before["case_count"] == after["case_count"], "case counts differ")
    require(set(before["frontends"]) == set(after["frontends"]), "frontend sets differ")
    frontends, coverage = {}, Counter()
    all_before, all_after = [], []
    for app in sorted(after["frontends"]):
        old = production(before, app, "whole")
        new = production(after, app, "whole")
        require(old.keys() == new.keys(), f"{app}: case sets differ")
        for label, matrix, expected in (("before", before, old), ("after", after, new)):
            other = production(matrix, app, "byte")
            require(expected.keys() == other.keys(), f"{app}: fragmentation case sets differ")
            for name, row in expected.items():
                require(all(row.get(field) == other[name].get(field)
                            for field in ("status", "oracle_copy_hex", "actual_copy_hex", "actual_cpr")),
                        f"{app}/{name}: {label} whole/byte results differ; cannot collapse observations")
        changes, remaining = [], []
        for name, row in new.items():
            if old[name]["status"] != row["status"]:
                changes.append({"case": name, "before": old[name]["status"], "after": row["status"]})
            if row["status"] == "mismatch":
                remaining.append({"case": name, "categories": row["categories"],
                    "oracle_copy_hex": row["oracle_copy_hex"], "actual_copy_hex": row["actual_copy_hex"],
                    "oracle_copy_utf8": bytes.fromhex(row["oracle_copy_hex"]).decode("utf-8"),
                    "actual_copy_utf8": bytes.fromhex(row["actual_copy_hex"]).decode("utf-8"),
                    "checked_fields": row.get("checked_fields"), "cpr_equal": row.get("cpr_equal"),
                    "geometry_equal": row.get("geometry_equal"),
                    **({"byte_difference_kind": row["byte_difference_kind"]} if "byte_difference_kind" in row else {}),
                    "scope": row["scope"]})
        all_before.extend(old.values())
        all_after.extend(new.values())
        frontends[app] = {
            "before_commit": before["frontends"][app]["commit"],
            "after_commit": after["frontends"][app]["commit"],
            "before_core_revision": before["frontends"][app]["core_revision"],
            "after_core_revision": after["frontends"][app]["core_revision"],
            "backend": after["frontends"][app]["backend"],
            "related_versions": after["frontends"][app]["related_versions"],
            "before_unique_cases": counts(old.values()), "after_unique_cases": counts(new.values()),
            "observations_per_phase": len(new) * 2,
            "improved_cases": sum(change["before"] in ("mismatch", "blocked") and change["after"] == "pass" for change in changes),
            "regressed_cases": sum(change["before"] in ("pass", "policy_difference") and change["after"] not in ("pass", "policy_difference") for change in changes),
            "case_transitions": changes, "remaining_mismatches": remaining,
            "native_ui": after["native_ui_layers"][app],
        }
    first_app = sorted(after["frontends"])[0]
    for row in production(after, first_app, "whole").values():
        coverage.update(row["categories"])
    return {"schema_version": 1, "corpus_sha256": after["corpus_sha256"],
        "independent_case_count": after["case_count"], "fragmentations": ["whole", "byte"],
        "counting_scope": "per frontend unique cases; whole/byte observations are repeated executions, Anvil/Forge share one verified backend execution",
        "category_case_counts": dict(coverage), "categories_overlap": True,
        "before_production_unique_frontend_cases": counts(all_before),
        "after_production_unique_frontend_cases": counts(all_after),
        "after_all_matrix_observations": after["summary"],
        "frontends": frontends,
        "oracle_complete": after["oracle_complete"], "adapters_complete": after["adapters_complete"],
        "fragmentation_invariants": after["fragmentation_invariants"],
        "semantics_accepted": after["semantics_accepted"],
        "all_frontends_accepted": after["all_frontends_accepted"],
        "comparison_policy": "strict bytes, no trim and no NFC equivalence; only explicit independently checked reflow contracts may be policy_difference"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    raw_before, raw_after = args.before.read_bytes(), args.after.read_bytes()
    report = summarize(json.loads(raw_before), json.loads(raw_after))
    report["matrix_sha256"] = {"before": hashlib.sha256(raw_before).hexdigest(),
                               "after": hashlib.sha256(raw_after).hexdigest()}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({"frontends": {app: {key: result[key] for key in
        ("after_unique_cases", "improved_cases", "regressed_cases")} for app, result in report["frontends"].items()},
        "semantics_accepted": report["semantics_accepted"]}, ensure_ascii=False))


if __name__ == "__main__":
    main()
