#!/usr/bin/env python3
"""Preserve a frontend's locked registry dependency closure for an engine probe.

Only the root jterm_engine package changes from a Git package to a local package.
Registry versions, checksums and dependency qualifiers remain verbatim. This
does not reproduce application-wide Cargo feature unification or a GUI build;
the generated private lock must still pass a real cargo build --locked.
"""
from __future__ import annotations

import copy
import hashlib
import json
from pathlib import Path
import re
import tomllib


class ClosureError(ValueError):
    pass


def _digest(value):
    return hashlib.sha256(value).hexdigest()


def _canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()


def _identity(package):
    return package["name"], package["version"], package.get("source", "")


def _dependency(reference):
    if not isinstance(reference, str):
        raise ClosureError("lock dependency must be a string")
    source = None
    if " (" in reference:
        reference, source = reference.rsplit(" (", 1)
        if not source.endswith(")"):
            raise ClosureError("malformed dependency source qualifier")
        source = source[:-1]
    fields = reference.split()
    if len(fields) not in (1, 2) or not re.fullmatch(r"[A-Za-z0-9_-]+", fields[0]):
        raise ClosureError("unrecognized dependency reference: " + reference)
    return fields[0], fields[1] if len(fields) == 2 else None, source


def _resolve(reference, packages):
    name, version, source = _dependency(reference)
    matches = [package for package in packages
               if package["name"] == name
               and (version is None or package["version"] == version)
               and (source is None or package.get("source") == source)]
    if len(matches) != 1:
        raise ClosureError(f"dependency {reference!r} resolved to {len(matches)} packages; refusing ambiguity or missing crate")
    return matches[0]


def _blocks(raw, packages):
    matches = list(re.finditer(r"(?m)^\[\[package\]\]\s*$", raw))
    if len(matches) != len(packages):
        raise ClosureError("Cargo.lock package block count differs from parsed packages")
    result = {}
    for index, match in enumerate(matches):
        end = matches[index + 1].start() if index + 1 < len(matches) else len(raw)
        block = raw[match.start():end].rstrip() + "\n"
        parsed = tomllib.loads(block)
        if set(parsed) != {"package"} or parsed["package"] != [packages[index]]:
            raise ClosureError("unrecognized data appended to a Cargo.lock package block")
        identity = _identity(packages[index])
        if identity in result:
            raise ClosureError("duplicate Cargo.lock package identity")
        result[identity] = block
    return result


def engine_closure(frontend_lock: Path) -> dict:
    """Read the exact reachable graph rooted at the one locked jterm_engine."""
    path = Path(frontend_lock).resolve(strict=True)
    raw_bytes = path.read_bytes()
    raw = raw_bytes.decode("utf-8")
    lock = tomllib.loads(raw)
    if set(lock) != {"version", "package"} or lock["version"] not in (3, 4):
        raise ClosureError("only ordinary Cargo lock format 3/4 is supported")
    packages = lock["package"]
    if not isinstance(packages, list) or not packages:
        raise ClosureError("Cargo.lock has no packages")
    for package in packages:
        if not isinstance(package, dict) or not isinstance(package.get("name"), str) or not isinstance(package.get("version"), str):
            raise ClosureError("malformed lock package")
    blocks = _blocks(raw, packages)
    roots = [package for package in packages if package["name"] == "jterm_engine"]
    if len(roots) != 1:
        raise ClosureError("expected exactly one jterm_engine package in the frontend lock")
    root = roots[0]
    source = root.get("source", "")
    match = re.fullmatch(
        r"git\+https://github\.com/beamiter/jterm_core(?:\.git)?\?rev=([0-9a-f]{40})#([0-9a-f]{40})", source)
    if not match or match[1] != match[2]:
        raise ClosureError("jterm_engine must have an immutable beamiter/jterm_core Git source")
    todo = [root]
    selected = {}
    while todo:
        package = todo.pop()
        identity = _identity(package)
        if identity in selected:
            continue
        if set(package) - {"name", "version", "source", "checksum", "dependencies"}:
            raise ClosureError("unsupported lock package fields: " + package["name"])
        if package is not root:
            if not package.get("source", "").startswith("registry+"):
                raise ClosureError("non-registry transitive dependency: " + package["name"])
            if not re.fullmatch(r"[0-9a-f]{64}", package.get("checksum", "")):
                raise ClosureError("missing or malformed registry checksum: " + package["name"])
        dependencies = package.get("dependencies", [])
        if not isinstance(dependencies, list):
            raise ClosureError("dependencies must be an array: " + package["name"])
        selected[identity] = package
        for reference in dependencies:
            dependency = _resolve(reference, packages)
            if dependency is root:
                raise ClosureError("registry graph unexpectedly depends on the Git engine root")
            todo.append(dependency)
    normalized, retained_blocks = [], []
    for identity in sorted(selected):
        package = copy.deepcopy(selected[identity])
        block = blocks[identity]
        if selected[identity] is root:
            package.pop("source", None)
            package.pop("checksum", None)
            block = re.sub(r'(?m)^(?:source|checksum) = "[^"\n]*"\n', "", block)
            if tomllib.loads(block)["package"] != [package]:
                raise ClosureError("could not normalize only the root engine source")
        normalized.append(package)
        retained_blocks.append(block)
    # This hash names the reusable dependency graph, excluding the engine Git
    # revision. The caller separately keys builds by engine revision + this hash.
    return {
        "packages": normalized, "sha256": _digest(_canonical(normalized)),
        "lock_format": lock["version"], "package_blocks": retained_blocks,
        "frontend_lock": str(path), "frontend_lock_sha256": _digest(raw_bytes),
        "source_engine": copy.deepcopy(root), "source_engine_revision": match[1],
        "scope": "locked registry versions/checksums/dependency edges; application feature unification is not reproduced",
    }


def apply_engine_closure(engine_dir: Path, closure: dict) -> dict:
    """Write only the private engine Cargo.lock; retain the source frontend lock."""
    directory = Path(engine_dir).resolve(strict=True)
    lock_path = directory / "Cargo.lock"
    source_path = Path(closure["frontend_lock"]).resolve(strict=True)
    if lock_path.resolve() == source_path:
        raise ClosureError("refusing to overwrite the original frontend lock")
    if _digest(source_path.read_bytes()) != closure["frontend_lock_sha256"]:
        raise ClosureError("source frontend lock changed after closure capture")
    packages = closure["packages"]
    if _digest(_canonical(packages)) != closure["sha256"]:
        raise ClosureError("closure package graph hash mismatch")
    if len(closure["package_blocks"]) != len(packages):
        raise ClosureError("closure package blocks are incomplete")
    for block, package in zip(closure["package_blocks"], packages, strict=True):
        if tomllib.loads(block) != {"package": [package]}:
            raise ClosureError("verbatim package block does not match the captured graph")
    roots = [package for package in packages if package["name"] == "jterm_engine"]
    if len(roots) != 1 or roots[0].get("source") is not None:
        raise ClosureError("closure requires one local engine root")
    manifest_bytes = (directory / "Cargo.toml").read_bytes()
    manifest = tomllib.loads(manifest_bytes.decode())
    if any(manifest.get("package", {}).get(key) != roots[0][key] for key in ("name", "version")):
        raise ClosureError("private engine name/version differs from the captured root")
    content = (
        "# This file is automatically @generated by Cargo.\n"
        "# Private differential probe: exact registry closure from the frontend lock.\n"
        f"version = {closure['lock_format']}\n\n"
        + "\n".join(closure["package_blocks"])
    )
    if tomllib.loads(content)["package"] != packages:
        raise ClosureError("generated private lock changed package semantics")
    before = _digest(lock_path.read_bytes()) if lock_path.exists() else None
    temporary = directory / ".Cargo.lock.differential.tmp"
    temporary.write_text(content)
    temporary.replace(lock_path)
    if _digest(source_path.read_bytes()) != closure["frontend_lock_sha256"]:
        raise ClosureError("source frontend lock changed while applying the private closure")
    if (directory / "Cargo.toml").read_bytes() != manifest_bytes:
        raise ClosureError("private engine manifest changed while applying the closure")
    return {
        "lock_sha256": _digest(lock_path.read_bytes()),
        "previous_engine_lock_sha256": before,
        "closure_sha256": closure["sha256"],
        "frontend_lock_sha256": closure["frontend_lock_sha256"],
        "frontend_lock_unchanged": True,
        "engine_manifest_sha256": _digest(manifest_bytes),
        "engine_manifest_unchanged": True,
        "packages": copy.deepcopy(packages),
        "cargo_locked_build_required": True,
        "scope": closure["scope"],
    }
