#!/usr/bin/env python3
"""Render the terminal plan's source inventory and validate independent acceptance receipts."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import runpy
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "docs/terminal-plan"
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"[0-9a-f]{64}")
FRONTENDS = {"anvil", "forge", "ember", "frost", "aether"}
LEVELS = {"L0", "L1", "L2", "L3"}
EXECUTION = {"not_run", "passed", "failed", "blocked", "skipped"}
CASE_COUNTS = {"VT": 7, "UNI": 4, "HIST": 4, "IN": 5, "RES": 7, "E2E": 3}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def nonempty(value):
    return isinstance(value, str) and bool(value.strip())


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def validate(caps, case_catalog):
    require(caps["schema"] == "jterm-terminal-capabilities/1", "unknown capabilities schema")
    require(case_catalog["schema"] == "jterm-terminal-cases/1", "unknown case schema")
    cases = {row["id"]: row for row in case_catalog["cases"]}
    expected_ids = {f"JTC-{group}-{index:03d}" for group, count in CASE_COUNTS.items()
                    for index in range(1, count + 1)}
    require(len(cases) == len(case_catalog["cases"]) and set(cases) == expected_ids,
            "case IDs do not match the 30 Appendix A cases")
    for case_id, case in cases.items():
        require(case["catalog_status"] == "planned" and case["priority"] in {"P0", "P1", "P2"}
                and bool(case["levels"]) and set(case["levels"]) <= LEVELS
                and len(case["levels"]) == len(set(case["levels"]))
                and all(nonempty(case[key]) for key in ("title", "preconditions", "steps", "expected")),
                f"{case_id}: invalid case definition")
    require(set(caps["frontends"]) == FRONTENDS, "all five frontend definitions are required")
    plan = caps["plan"]
    require(DIGEST.fullmatch(plan["sha256"]) and SHA.fullmatch(plan["native_core_pin"])
            and set(plan["baseline_revisions"]) == FRONTENDS | {"jterm_core"}
            and all(SHA.fullmatch(sha) for sha in plan["baseline_revisions"].values()),
            "plan baseline identities are incomplete")
    require(SHA.fullmatch(caps["source_inventory"]["core_revision"]), "core needs an immutable commit")
    for name, app in caps["frontends"].items():
        require(app["profile"] in {"Hosted", "Ember", "FrostLegacy"}
                and SHA.fullmatch(app["revision"]) and SHA.fullmatch(app["profile_core_pin"])
                and app["locks"] and all(row["core_pin"] == app["profile_core_pin"]
                                         and DIGEST.fullmatch(row["sha256"])
                                         for row in app["locks"].values())
                and all(nonempty(app[key]) for key in
                        ("platform", "production_path", "native_entry", "packaging_entry")),
                f"{name}: invalid production identity")
    coverage = Counter()
    ids = set()
    for row in caps["features"]:
        feature = row["id"]
        require(feature not in ids and row["engine_state"] in {"implemented", "host_owned", "unknown"}
                and nonempty(row["title"]) and nonempty(row["limits"]),
                f"{feature}: invalid feature definition")
        ids.add(feature)
        require(row["engine_state"] != "implemented" or row["source"],
                f"{feature}: implemented claim needs an immutable source witness")
        require(row["cases"] and set(row["cases"]) <= cases.keys(), f"{feature}: missing or unknown case")
        coverage.update(row["cases"])
        require(set(row["frontends"]) == FRONTENDS, f"{feature}: missing product cell")
        for name, cell in row["frontends"].items():
            require(cell["enablement"] in {"enabled", "unsupported", "unknown"}
                    and cell["native_evidence"] is None and cell["release_package"] is None,
                    f"{feature}/{name}: source inventory cannot establish native or package acceptance")
    require(coverage.keys() == cases.keys(), "cases missing from feature inventory")
    return cases


def verify_sources(root, caps):
    release = runpy.run_path(str(ROOT / "scripts/terminal-family-release.py"))
    blob = release["blob"]
    apps = caps["frontends"]
    core = caps["source_inventory"]["core_revision"]
    revisions = {"jterm_core": core, **{name: row["revision"] for name, row in apps.items()}}
    snapshot = release["snapshot"](root, revisions)
    require(release["git"](root / "jterm_core", "cat-file", "-t",
                           caps["plan"]["native_core_pin"]) == b"commit\n", "missing plan-era native core pin")
    for name, sha in caps["plan"]["baseline_revisions"].items():
        require(release["git"](root / name, "cat-file", "-t", sha) == b"commit\n",
                f"{name}: missing plan-era commit {sha}")

    def witness(name, item, revision):
        data = blob(root / name, revision, item["path"]).decode()
        require(item["anchor"] in data, f"{name}/{item['path']}: missing source witness")

    for name, app in apps.items():
        repo = snapshot["repositories"][name]
        require(app["locks"].keys() == repo["app_core_pins"].keys(), f"{name}: production graph set differs")
        for lock, row in app["locks"].items():
            require(set(repo["app_core_pins"][lock].values()) == {row["core_pin"]}
                    and repo["lock_sha256"][lock] == row["sha256"], f"{name}/{lock}: graph identity differs")
        witness(name, app["source"], app["revision"])
        for entry in ("native_entry", "packaging_entry"):
            blob(root / name, app["revision"], app[entry])
    for row in caps["features"]:
        if row["source"]:
            witness("jterm_core", row["source"], core)
    for path, version in caps["source_inventory"]["msrv"].items():
        manifest = tomllib.loads(blob(root / "jterm_core", core, path).decode())
        require(version == manifest["package"]["rust-version"], f"{path}: MSRV mismatch")
    blob(root / "jterm_core", core, caps["historical_release"])


def verify_receipt(receipt, cases):
    require(receipt["schema"] == "jterm-terminal-receipt/1", "invalid receipt schema")
    case = cases[receipt["case_id"]]
    status = receipt["execution_status"]
    require(nonempty(receipt["execution_id"]) and receipt["catalog_status"] == case["catalog_status"]
            and receipt["level"] in case["levels"] and status in EXECUTION
            and isinstance(receipt["required_for_release"], bool), "invalid execution identity")
    if status in {"not_run", "blocked", "skipped"}:
        require(nonempty(receipt["reason"]), f"{status} needs a reason")
        return
    require(receipt["profile"] in {"Hosted", "Ember", "FrostLegacy"}, "record the executed profile")
    source = receipt["source"]
    require(SHA.fullmatch(source["core_commit"]) and all(DIGEST.fullmatch(source[key]) for key in
            ("lock_sha256", "harness_sha256", "binary_sha256")), "incomplete executed source identity")
    if receipt["level"] in {"L2", "L3"}:
        require(source["frontend"] in FRONTENDS and SHA.fullmatch(source["frontend_commit"]),
                "native and application evidence requires a frontend source commit")
        require(all(nonempty(receipt["environment"][key]) for key in
                    ("display_backend", "font", "scale", "renderer")), "incomplete native environment")
    require(all(nonempty(receipt[key]) for key in ("command", "expected", "actual"))
            and isinstance(receipt["artifacts"], list) and bool(receipt["artifacts"])
            and all(nonempty(row["path"]) and DIGEST.fullmatch(row["sha256"]) for row in receipt["artifacts"])
            and all(receipt[key] for key in ("environment", "configuration", "inputs")),
            "an executed result needs reproduction and raw evidence")
    if status == "failed":
        require(nonempty(receipt["reason"]), "a failed execution needs a reason")


def verify_artifacts(receipt, root):
    root = root.resolve(strict=True)
    count = 0
    for row in receipt.get("artifacts", []):
        relative = Path(row["path"])
        require(not relative.is_absolute(), f"artifact path must be relative: {relative}")
        artifact = (root / relative).resolve(strict=True)
        require(artifact.is_relative_to(root) and artifact.is_file(),
                f"artifact is outside the evidence root or not a file: {relative}")
        with artifact.open("rb") as contents:
            actual = hashlib.file_digest(contents, "sha256").hexdigest()
        require(actual == row["sha256"], f"artifact digest mismatch: {relative}")
        count += 1
    return count


def render(caps):
    names = sorted(caps["frontends"])
    print("# Terminal capability inventory\n")
    print(f"Core source inventory at `{caps['source_inventory']['core_revision']}`.\n")
    print("| Product | Source commit | Production core pin | Profile | Production path | Native entry | Packaging entry |")
    print("| --- | --- | --- | --- | --- | --- | --- |")
    for name in names:
        app = caps["frontends"][name]
        url = f"https://github.com/beamiter/{name}/blob/{app['revision']}"
        print(f"| {name} | `{app['revision']}` | `{app['profile_core_pin']}` | {app['profile']} | "
              f"{app['production_path']} | [Workflow]({url}/{app['native_entry']}) | "
              f"[Script]({url}/{app['packaging_entry']}) |")
    print("\n| Capability | Engine | " + " | ".join(names) + " | Cases and limits |")
    print("| --- | --- | " + " | ".join("---" for _ in names) + " | --- |")
    for row in caps["features"]:
        cells = [row["frontends"][name]["enablement"] for name in names]
        detail = ", ".join(row["cases"]) + ". " + row["limits"]
        print(f"| {row['title']} | {row['engine_state']} | " + " | ".join(cells) + f" | {detail} |")
    print("\nNative and package evidence fields are empty for this source inventory.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--format", choices=("markdown", "summary"), default="summary")
    parser.add_argument("--verify-sources", type=Path, metavar="SIBLING_CHECKOUTS")
    parser.add_argument("--receipt", action="append", type=Path, default=[])
    parser.add_argument("--verify-artifacts", type=Path, metavar="EVIDENCE_ROOT",
                        help="verify receipt artifacts relative to this directory")
    args = parser.parse_args()
    caps = load(CATALOG / "capabilities.json")
    cases = validate(caps, load(CATALOG / "acceptance-cases.json"))
    if args.verify_sources:
        verify_sources(args.verify_sources, caps)
    seen = set()
    artifact_count = 0
    for path in args.receipt:
        receipt = load(path)
        verify_receipt(receipt, cases)
        require(receipt["execution_id"] not in seen, "duplicate execution ID")
        seen.add(receipt["execution_id"])
        if args.verify_artifacts:
            artifact_count += verify_artifacts(receipt, args.verify_artifacts)
    if args.format == "markdown":
        render(caps)
    else:
        print(json.dumps({"cases": len(cases), "features": len(caps["features"]),
                          "frontends": len(caps["frontends"]), "source_anchors_verified": bool(args.verify_sources),
                          "receipts_validated": len(seen), "artifacts_verified": artifact_count}))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, TypeError) as error:
        sys.exit(str(error))
