#!/usr/bin/env python3
"""Freeze or verify the nine-repository Organism dependency baseline."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys


CORE = Path(__file__).resolve().parents[1]
BASELINE = CORE / "docs/architecture/organism-baseline.json"
RELEASE = runpy.run_path(str(CORE / "scripts/terminal-family-release.py"))
tomllib = RELEASE["tomllib"]
APP_LOCKS = RELEASE["APP_LOCKS"]
LOCKS = {name: tuple(paths) for name, paths in APP_LOCKS.items()}
LOCKS.update({name: ("Cargo.lock",) for name in ("jagent", "jcompanion", "jsh", "jterm_core")})
SHA = RELEASE["SHA"]
SOURCE = re.compile(r"git\+https://github\.com/beamiter/([\w-]+)(?:\.git)?[?#].*")
PIN = re.compile(rf"rev=({SHA.pattern})#\1")


def read_utf8(root, revision, path):
    return RELEASE["blob"](root, revision, path).decode("utf-8")


def inventory(root, revisions):
    if revisions.keys() != LOCKS.keys():
        raise ValueError("the baseline must identify all nine repositories")
    projects = {}
    for name, paths in LOCKS.items():
        revision, repo = revisions[name], root / name
        if not SHA.fullmatch(revision) or RELEASE["git"](repo, "cat-file", "-t", revision) != b"commit\n":
            raise ValueError(f"{name}: expected an immutable Git commit")
        locks = {}
        for path in paths:
            raw = RELEASE["blob"](repo, revision, path)
            lock = tomllib.loads(raw.decode("utf-8"))
            label = f"{name}/{path}"
            if name in APP_LOCKS:
                manifest = str(Path(path).with_name("Cargo.toml"))
                RELEASE["app_core_pins"](tomllib.loads(read_utf8(repo, revision, manifest)),
                                          lock, APP_LOCKS[name][path], label)
            dependencies = {}
            for crate in lock["package"]:
                source = crate.get("source", "")
                match = SOURCE.fullmatch(source)
                if not match or match[1] not in LOCKS:
                    continue
                pin = PIN.fullmatch(source.partition("?")[2])
                if not pin:
                    raise ValueError(f"{label}: non-immutable {match[1]} dependency")
                dependencies.setdefault(match[1], {}).setdefault(pin[1], []).append(crate["name"])
            locks[path] = {"sha256": hashlib.sha256(raw).hexdigest(), "dependencies": dependencies}
        projects[name] = {"commit": revision, "locks": locks}

    grouped = {}
    for name, project in projects.items():
        for path, lock in project["locks"].items():
            for dependency, pins in lock["dependencies"].items():
                for pin in pins:
                    grouped.setdefault(dependency, {}).setdefault(pin, []).append(f"{name}/{path}")
    for name, pins in grouped.items():
        for pin in pins:
            if RELEASE["git"](root / name, "cat-file", "-t", pin) != b"commit\n":
                raise ValueError(f"{name}: dependency pin {pin} is not a Git commit")
    return {"schema": "jterm-organism-baseline/1", "repositories": projects, "shared_pins": grouped}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=CORE.parent, help="parent of the nine checkouts")
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--capture", action="store_true", help="emit an inventory of committed HEADs")
    modes.add_argument("--verify", nargs="?", const=BASELINE, type=Path, metavar="MANIFEST",
                       help="verify a frozen inventory from the referenced commits")
    args = parser.parse_args()
    if args.capture:
        revisions = {name: RELEASE["git"](args.root / name, "rev-parse", "HEAD").decode().strip()
                     for name in LOCKS}
        print(json.dumps(inventory(args.root, revisions), indent=2, sort_keys=True))
        return
    expected = json.loads(args.verify.read_text(encoding="utf-8"))
    revisions = {name: repo["commit"] for name, repo in expected["repositories"].items()}
    actual = inventory(args.root, revisions)
    if actual != expected:
        raise ValueError("frozen baseline differs from the committed production lock graphs")
    count = sum(len(repo["locks"]) for repo in actual["repositories"].values())
    print(f"Verified {len(revisions)} repositories and {count} production lockfiles")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, TypeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
