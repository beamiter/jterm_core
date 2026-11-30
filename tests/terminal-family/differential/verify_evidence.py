#!/usr/bin/env python3
"""Verify committed evidence bytes, nested receipts and matrix aggregation."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import tarfile
import zipfile

from summarize import summarize


def digest(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("evidence", type=Path)
    args = parser.parse_args()
    root = args.evidence.resolve()
    manifest = json.loads((root / "manifest.json").read_bytes())
    require(manifest["schema_version"] == 1, "unsupported evidence manifest")
    for name, spec in manifest["files"].items():
        path = (root / name).resolve()
        require(path.is_relative_to(root), "unsafe evidence path")
        data = path.read_bytes()
        require(len(data) == spec["bytes"] and digest(data) == spec["sha256"], f"changed evidence: {name}")
    here = Path(__file__).resolve().parent
    for name, expected in manifest["tool_files_sha256"].items():
        path = (here / name).resolve()
        require(path.is_relative_to(here), "unsafe tool path")
        require(digest(path.read_bytes()) == expected, f"changed capture/analysis tool: {name}")
    before = (root / "matrix-before.json").read_bytes()
    after = (root / "matrix-after.json").read_bytes()
    summary = summarize(json.loads(before), json.loads(after))
    summary["matrix_sha256"] = {"before": digest(before), "after": digest(after)}
    require(summary == json.loads((root / "acceptance.json").read_bytes()), "summary is not derived from matrices")
    with zipfile.ZipFile(root / "oracle-ci-artifact.zip") as archive:
        files = json.loads(archive.read("artifact-sha256.json"))
        for name, expected in files.items():
            require(digest(archive.read(name)) == expected, f"changed original CI receipt: {name}")
        oracle_files = len(files)
    with tarfile.open(root / "native-host-evidence.tar.gz", "r:gz") as archive:
        manifest_file = archive.extractfile("native-receipts.json")
        require(manifest_file is not None, "missing native manifest")
        files = json.load(manifest_file)["files"]
        for spec in files:
            source = archive.extractfile(spec["file"])
            require(source is not None, f"missing native receipt: {spec['file']}")
            data = source.read()
            require(len(data) == spec["bytes"] and digest(data) == spec["sha256"],
                    f"changed native receipt: {spec['file']}")
        native_files = len(files)
    print(json.dumps({"status": "verified", "evidence_files": len(manifest["files"]),
        "original_ci_files": oracle_files, "native_receipt_files": native_files,
        "semantics_accepted": summary["semantics_accepted"],
        "all_frontends_accepted": summary["all_frontends_accepted"]}))


if __name__ == "__main__":
    main()
