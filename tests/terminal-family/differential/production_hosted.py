"""Build only the exact engine dependency using a pinned GTK host's Cargo graph.

No host manifest or lock is rewritten and no GTK application is launched.
Cargo owns feature resolution and artifact placement; the isolated probe
links the emitted engine rlib and its actual dependency artifact directories.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

from dependency_closure import ClosureError, FRONTEND_LOCK, _identity, _resolve


def require(condition, message):
    if not condition:
        raise ClosureError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args],
                                   text=True, timeout=60).strip()


def checked_host(host, commit, lock_sha, manifest_sha):
    require(re.fullmatch(r"[0-9a-f]{40}", commit), "host commit is not immutable")
    require(git(host, "rev-parse", "HEAD") == commit
            and not git(host, "status", "--porcelain", "--untracked-files=no"),
            "pinned host checkout changed or has dirty tracked sources")
    require(digest((host / "Cargo.lock").read_bytes()) == lock_sha,
            "pinned host lock changed")
    require(digest((host / "Cargo.toml").read_bytes()) == manifest_sha,
            "pinned host manifest changed")


def graph_from_metadata(metadata, closure, revision, snapshot_engine):
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    require(len(packages) == len(metadata["packages"]) and
            len(nodes) == len(metadata["resolve"]["nodes"]), "ambiguous Cargo metadata package IDs")
    engines = [p for p in packages.values() if p["name"] == "jterm_engine"]
    require(len(engines) == 1, "metadata did not resolve exactly one engine")
    engine = engines[0]
    expected_source = closure["source_engine"]["source"]
    require(engine["source"] == expected_source and expected_source.endswith("#" + revision),
            "metadata engine source disagrees with the pinned Git lock")
    engine_id = engine["id"]
    manifest = Path(engine["manifest_path"]).resolve(strict=True)
    require(manifest.name == "Cargo.toml" and manifest.parent.name == "jterm_engine",
            "unexpected compiled engine manifest")
    require(git(manifest.parent, "rev-parse", "HEAD") == revision
            and not git(manifest.parent, "status", "--porcelain", "--untracked-files=no"),
            "Cargo's engine checkout is not the immutable pinned revision")
    require(manifest.read_bytes() == (snapshot_engine / "Cargo.toml").read_bytes(),
            "Cargo's engine manifest differs from the immutable snapshot")
    # The Git checkout is clean at the same immutable commit. Compare all
    # engine Rust sources as a second direct guard against a wrong checkout.
    def sources(directory):
        return {str(p.relative_to(directory)): digest(p.read_bytes())
                for p in (directory / "src").rglob("*.rs")}
    require(sources(manifest.parent) == sources(snapshot_engine),
            "Cargo's engine source differs from the immutable snapshot")

    ids, todo = set(), [engine_id]
    while todo:
        package_id = todo.pop()
        if package_id in ids:
            continue
        require(package_id in packages and package_id in nodes,
                "metadata engine dependency missing")
        ids.add(package_id)
        todo.extend(nodes[package_id]["dependencies"])
    expected = {_identity(p): p for p in closure["packages"]}
    actual = {}
    for package_id in ids:
        p = packages[package_id]
        key = (p["name"], p["version"], "" if package_id == engine_id else p["source"])
        require(key in expected and key not in actual, "unexpected/ambiguous resolved engine package")
        actual[key] = package_id
    require(set(actual) == set(expected), "resolved engine package set differs from original lock")
    for key, package_id in actual.items():
        refs = expected[key].get("dependencies", [])
        edge_ids = {actual[_identity(_resolve(ref, closure["packages"]))] for ref in refs}
        require(set(nodes[package_id]["dependencies"]) == edge_ids,
                "resolved engine dependency edges differ from original lock")
    return engine_id, {i: {"package": packages[i], "features": sorted(nodes[i]["features"])}
                       for i in ids}


def artifacts_from_build(records, engine_id, graph, target):
    require(any(r.get("reason") == "build-finished" and r["success"] for r in records),
            "Cargo did not report a successful engine build")
    artifacts = [r for r in records if r.get("reason") == "compiler-artifact"]
    require({a["package_id"] for a in artifacts} == set(graph),
            "compiled engine artifact package set differs from resolved closure")
    dirs, engine_rlibs, feature_records = set(), [], []
    target = target.resolve()
    for artifact in artifacts:
        package_id = artifact["package_id"]
        expected = graph[package_id]
        require(sorted(artifact["features"]) == expected["features"],
                "compiled features differ from pinned host resolution")
        require(Path(artifact["manifest_path"]).resolve() ==
                Path(expected["package"]["manifest_path"]).resolve(),
                "compiled artifact manifest differs from pinned host resolution")
        for filename in artifact["filenames"]:
            path = Path(filename).resolve(strict=True)
            require(path.is_file() and path.is_relative_to(target),
                    "compiled artifact escaped the private target directory")
            dirs.add(path.parent)
            if package_id == engine_id and artifact["target"]["name"] == "jterm_engine" and path.suffix == ".rlib":
                engine_rlibs.append(path)
        feature_records.append({"package_id": package_id, "features": expected["features"],
                                "target": artifact["target"]["name"]})
    require(len(engine_rlibs) == 1, "Cargo did not identify exactly one engine rlib")
    return engine_rlibs[0], sorted(dirs), sorted(feature_records,
                                               key=lambda item: (item["package_id"], item["target"]))


def build_locked_engine(host, commit, revision, closure, snapshot_engine, target,
                        cargo, rustc, log):
    require(closure["lock_source"] == FRONTEND_LOCK, "production host requires frontend lock")
    host = host.resolve(strict=True)
    lock_sha = closure["frontend_lock_sha256"]
    require(Path(closure["frontend_lock"]).resolve() == host / "Cargo.lock",
            "production host and captured lock path disagree")
    manifest_sha = digest((host / "Cargo.toml").read_bytes())
    checked_host(host, commit, lock_sha, manifest_sha)
    rustc_version = subprocess.check_output([rustc, "-vV"], text=True, timeout=30)
    targets = re.findall(r"(?m)^host: (\S+)$", rustc_version)
    require(len(targets) == 1, "could not identify Rust host target")
    env = dict(os.environ, RUSTC=rustc)
    command = [cargo, "metadata", "--locked", "--filter-platform", targets[0],
               "--format-version", "1", "--manifest-path", str(host / "Cargo.toml")]
    result = subprocess.run(command, cwd=host, env=env, text=True, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, timeout=300)
    Path(log).write_text("METADATA " + json.dumps(command) + "\nSTDERR\n" + result.stderr)
    require(result.returncode == 0, "pinned host cargo metadata --locked failed; see build log")
    engine_id, graph = graph_from_metadata(json.loads(result.stdout), closure, revision, snapshot_engine)
    checked_host(host, commit, lock_sha, manifest_sha)
    command = [cargo, "build", "--locked", "-p", "jterm_engine", "--message-format=json",
               "--manifest-path", str(host / "Cargo.toml"), "--target-dir", str(target)]
    result = subprocess.run(command, cwd=host, env=env, text=True, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, timeout=300)
    with Path(log).open("a") as stream:
        stream.write("\nBUILD " + json.dumps(command) + "\nSTDOUT\n" + result.stdout +
                     "\nSTDERR\n" + result.stderr)
    require(result.returncode == 0, "pinned host locked engine build failed; see build log")
    rlib, directories, actual = artifacts_from_build(
        [json.loads(line) for line in result.stdout.splitlines()], engine_id, graph, target)
    checked_host(host, commit, lock_sha, manifest_sha)
    features = [{"package_id": i, "features": graph[i]["features"]} for i in sorted(graph)]
    receipt = {
        "lock_source": FRONTEND_LOCK, "lock_sha256": lock_sha,
        "frontend_lock_sha256": lock_sha, "frontend_lock_unchanged": True,
        "frontend_manifest_sha256": manifest_sha, "frontend_manifest_unchanged": True,
        "frontend_commit": commit, "closure_sha256": closure["sha256"],
        "source_engine_revision": revision, "engine_manifest_sha256": digest((snapshot_engine / "Cargo.toml").read_bytes()),
        "packages": closure["packages"], "target": targets[0],
        "resolved_features": features, "compiled_features": actual,
        "feature_sha256": digest(json.dumps(features, sort_keys=True, separators=(",", ":")).encode()),
        "cargo_locked_build_required": True,
        "scope": "engine compiled from immutable host manifest/lock with verified resolved and compiled feature vectors; no GTK application launched",
    }
    return rlib, directories, receipt


def link_probe(rustc, source, binary, rlib, directories, suffix, log):
    command = [rustc, "--edition=2021", "--crate-name", "family_copy_probe",
               "--extern", f"jterm_engine={rlib}"]
    for directory in directories:
        command.extend(["-L", f"dependency={directory}"])
    if suffix:
        command.extend(["--cfg", "copy_suffix"])
    command.extend([str(source), "-o", str(binary)])
    result = subprocess.run(command, text=True, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, timeout=120)
    with Path(log).open("a") as stream:
        stream.write("\nPROBE " + json.dumps(command) + "\nSTDOUT\n" + result.stdout +
                     "\nSTDERR\n" + result.stderr)
    require(result.returncode == 0 and binary.is_file(), "exact host engine probe link failed; see build log")
    return binary
