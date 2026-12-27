#!/usr/bin/env python3
"""Record immutable family build inputs and check a common-core candidate."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
try:
    import tomllib
except ModuleNotFoundError:
    import tomli as tomllib


FAMILY_ROOT = Path(__file__).resolve().parents[2]
RELEASE_SCHEMA = "jterm-family-release/v1"
EVA_SCHEMA = "jterm-family-eva/v1"
EVA_INPUT_REVISION = 2
EVA_RECOVERY_FEATURE = "eva-handoff-recovery"
EVA_RECOVERY_GRAPH = "eva_handoff_recovery_resolved_features"
CORE_URL = "https://github.com/beamiter/jterm_core"
SHA = re.compile(r"[0-9a-f]{40}")
CORE_PACKAGES = {"jterm_core", "jterm_engine", "jterm_media", "jterm_runtime", "jterm_protocol",
                 "jterm_gtk_view", "jterm_pcre_subject", "jterm_remote_client", "organism_contracts"}
APP_LOCKS = {
    "aether": {
        "session/Cargo.lock": {"jterm_engine"},
        "bridge/Cargo.lock": {"jterm_engine"},
        "src-tauri/Cargo.lock": {"jterm_engine"},
    },
    "anvil": {"Cargo.lock": {"jterm_core"}},
    "ember": {"Cargo.lock": {"jterm_core", "jterm_engine"}},
    "forge": {"Cargo.lock": {"jterm_core"}},
    "frost": {"Cargo.lock": {"jterm_core", "jterm_engine"}},
}
REPOSITORIES = (*APP_LOCKS, "jterm_core")
EVA_REPOSITORIES = (*REPOSITORIES, "jcompanion", "jagent")
COMPANION_URL = "https://github.com/beamiter/jcompanion"
AGENT_URL = "https://github.com/beamiter/jagent"


def git(repository, *arguments, timeout=20):
    return subprocess.run(
        ["git", "-C", str(repository), *arguments],
        check=True,
        capture_output=True,
        env=dict(os.environ, GIT_NO_LAZY_FETCH="1", GIT_NO_REPLACE_OBJECTS="1", GIT_TERMINAL_PROMPT="0"),
        timeout=timeout,
    ).stdout


def dependency_tables(manifest):
    for tables in [manifest, *manifest.get("target", {}).values()]:
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            yield from tables.get(section, {}).items()


def app_core_pins(manifest, lock, required, label):
    pins = {}
    for package in lock["package"]:
        name = package["name"]
        if name not in CORE_PACKAGES:
            continue
        source = package.get("source", "")
        match = re.fullmatch(
            rf"git\+{re.escape(CORE_URL)}(?:\.git)?\?rev=({SHA.pattern})#\1", source
        )
        if not match or name in pins:
            raise ValueError(f"{label}: {name} must resolve to one full Git pin at {CORE_URL}")
        pins[name] = match[1]

    missing = required - pins.keys()
    if missing:
        raise ValueError(f"{label}: missing core packages {', '.join(sorted(missing))}")
    if len(set(pins.values())) != 1:
        raise ValueError(f"{label}: the core packages resolve to different commits")

    for name, dependency in dependency_tables(manifest):
        if isinstance(dependency, dict):
            name = dependency.get("package", name)
        if name in CORE_PACKAGES and (
            not isinstance(dependency, dict)
            or dependency.get("git", "").removesuffix(".git") != CORE_URL
            or dependency.get("rev") != pins.get(name)
            or name not in pins
            or "path" in dependency
        ):
            raise ValueError(f"{label}: {name} manifest dependency disagrees with its Git pin")

    for patch in manifest.get("patch", {}).values():
        for name, dependency in patch.items():
            package = dependency.get("package", name) if isinstance(dependency, dict) else name
            if name in CORE_PACKAGES or package in CORE_PACKAGES:
                raise ValueError(f"{label}: manifest patch overrides {name}")

    return pins


def snapshot(root, commits=None):
    repositories = {}
    if commits is not None and set(commits) != set(REPOSITORIES):
        raise ValueError("record must identify all six repositories")
    for name in REPOSITORIES:
        repository = root / name
        commit = git(repository, "rev-parse", "HEAD").decode().strip() if commits is None else commits[name]
        if not SHA.fullmatch(commit) or git(repository, "cat-file", "-t", commit) != b"commit\n":
            raise ValueError(f"{name}: expected a local immutable commit")
        paths = git(repository, "ls-tree", "-rz", "--name-only", commit).split(b"\0")
        locks = {
            path.decode(): git(repository, "cat-file", "blob", f"{commit}:{path.decode()}")
            for path in paths if path == b"Cargo.lock" or path.endswith(b"/Cargo.lock")
        }
        required_locks = APP_LOCKS.get(name, {
            "Cargo.lock": set(),
            "crates/jterm_engine/Cargo.lock": set(),
        })
        missing = required_locks.keys() - locks.keys()
        if missing:
            raise ValueError(f"{name}: missing lockfiles {', '.join(sorted(missing))}")
        pins = {}
        for path, required in APP_LOCKS.get(name, {}).items():
            manifest = str(Path(path).with_name("Cargo.toml"))
            manifest_data = git(repository, "cat-file", "blob", f"{commit}:{manifest}")
            pins[path] = app_core_pins(
                tomllib.loads(manifest_data.decode()), tomllib.loads(locks[path].decode()),
                required, f"{name}/{path}",
            )
        repositories[name] = {
            "commit": commit,
            "lock_sha256": {path: hashlib.sha256(data).hexdigest() for path, data in locks.items()},
            "app_core_pins": pins,
        }

    core = repositories["jterm_core"]["commit"]
    mismatches = {
        f"{name}/{path}": next(iter(pins.values()))
        for name, repo in repositories.items()
        for path, pins in repo["app_core_pins"].items()
        if set(pins.values()) != {core}
    }
    return {
        "schema": 1,
        "repositories": repositories,
        "common_core_mismatches": mismatches,
    }


def blob(repository, revision, path):
    return git(repository, "cat-file", "blob", f"{revision}:{path}")


def inspect_packages(lock, label):
    """Keep every locked source for each Eva package, even matching versions."""
    identities = []
    for entry in lock.get("package", []):
        name = entry["name"]
        if not (name.startswith("companion-") or name in {"eva-character-atlas", "jagent"}):
            continue
        origin = entry.get("source")
        row = {"name": name, "version": entry["version"]}
        if origin:
            url = AGENT_URL if name == "jagent" else COMPANION_URL
            pin = re.fullmatch(rf"git\+{re.escape(url)}(?:\.git)?\?rev=({SHA.pattern})#\1", origin)
            if not pin:
                raise ValueError(f"{label}: {name} does not resolve to a full upstream revision")
            row.update(source=origin, revision=pin[1])
        else:
            row["source"] = "path"
        identities.append(row)
    keys = {(row["name"], row["version"], row["source"]) for row in identities}
    if len(keys) != len(identities):
        raise ValueError(f"{label}: duplicate Eva package identity")
    return sorted(identities, key=lambda row: (row["name"], row["version"], row["source"]))


def rust_const(source, name, pattern):
    found = re.search(rf"\bconst {name}\s*:\s*[^=]+?=\s*({pattern})\s*;", source)
    if not found:
        raise ValueError(f"could not read Rust constant {name}")
    token = found[1]
    return json.loads(token)


def vendor_sources(repository, revision, host_areas, read):
    result = {}
    for area in host_areas:
        entries = git(repository, "ls-tree", "-rz", revision, area).split(b"\0")
        items = {}
        for entry in filter(None, entries):
            info, path_bytes = entry.split(b"\t", 1)
            path = path_bytes.decode()
            if info.split(b" ", 1)[0] not in {b"100644", b"100755"}:
                raise ValueError(f"{repository.name}: expected a regular vendor file at {path}")
            items[path] = hashlib.sha256(read(path)).hexdigest()
        if not items:
            raise ValueError(f"{repository.name}: missing committed vendor files in {area}")
        # The tree digest includes file names and is stable across checkouts.
        digest = hashlib.sha256(json.dumps(items, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        result[area] = {"sha256": digest, "files": len(items)}
    return result


def eva_adapter_support(adapter, host, protocol, provider_card, cargo_features, versions, *, legacy=False):
    protocol_features = re.search(r"const FEATURES: \[HostFeature; \d+\] = \[(.*?)\];", host, re.S)
    if not protocol_features:
        raise ValueError("companion-host feature list was not found")
    advertised = re.findall(r"HostFeature::(\w+)", protocol_features[1])
    native_constructor = not legacy and bool(re.search(
        r"\bSharedHost::from_env_delegating_(?:with_x11|pending_x11)\s*\(", adapter))
    delegating = ("SharedHost::from_env_delegating(" in adapter if legacy else
                  native_constructor or bool(re.search(r"\bSharedHost::from_env_delegating\s*\(", adapter)))
    if not delegating:
        advertised = [feature for feature in advertised if feature != "CognitionDelegationV1"]

    # The native feature is added to the requested ceiling only for an opt-in
    # window. A rejected handshake can still negotiate a shorter feature list.
    native_x11 = (native_constructor and "HostFeature::X11LossV1" in host
                  and "X11LossV1" in protocol and "Request::X11LossClaim" in host)
    if native_x11 and "X11LossV1" not in advertised:
        advertised.append("X11LossV1")

    dialogue_request = r"\bRequest::DialogueStart(?:Routed)?\b"
    dialogue = ("Request::DialogueStart" in adapter if legacy else
                bool(re.search(dialogue_request, adapter))
                or (bool(re.search(r"\bprovider_card\s*\.\s*dialogue\s*\(", adapter))
                    and bool(re.search(dialogue_request, provider_card))))
    handoff = "CognitionDelegationV1" in advertised and "take_handoff" in adapter
    handoff_binding = ("handoff_binding(" in adapter
                       or ("reserve_handoff(" in adapter and (legacy or "execute_with_eva_binding(" in adapter)))
    wired = {
        "dialogue": dialogue,
        "selection": "Request::ContextAccessGranted" in adapter,
        "memory_sources": "Request::MemoryList" in adapter and (
            "Request::MemoryScopes" in adapter or (not legacy and "Request::MemoryUse" in adapter)),
        "task_observation": "Request::TaskObservation" in adapter,
        "watch": "Request::TaskObservation" in adapter and ".watch_task(" in adapter,
        "handoff": (delegating and "take_handoff" in adapter) if legacy else handoff,
        "presentation_receipts": "RetirementCapability::NativePresented" in adapter,
        "continuous_context": (dialogue and versions["continuous_context"]
                               and "ConversationContextV1" in advertised),
        "stream": dialogue and versions["stream"],
        "host_restart_recovery": ((legacy or handoff) and versions["host_restart_recovery"]
                                  and EVA_RECOVERY_FEATURE in cargo_features and handoff_binding),
    }
    if not legacy:
        wired["native_x11_owner_loss"] = native_x11 and versions["native_x11_owner_loss"]
    return advertised, wired


def desktop_lock_path(name):
    return "src-tauri/Cargo.lock" if name == "aether" else "Cargo.lock"


def app_eva_inputs(root, name, revision, versions, resolve_for, offline, *, legacy=False):
    repository = root / name

    def read(path):
        return blob(repository, revision, path)

    desktop_dir = Path("src-tauri") if name == "aether" else Path(".")
    adapter_path = str(desktop_dir / "src" / ("companion.rs" if name == "aether" else "eva_companion.rs"))
    adapter = read(adapter_path).decode()
    adapter_modules = [adapter_path.removesuffix(".rs")]
    if name == "aether" and not legacy:
        adapter_modules.append(str(desktop_dir / "src/agent_workspace.rs"))
    module_paths = git(repository, "ls-tree", "-rz", "--name-only", revision, *adapter_modules).split(b"\0")
    adapter += "\n".join(read(path.decode()).decode() for path in module_paths if path.endswith(b".rs"))
    manifest = tomllib.loads(read(str(desktop_dir / "Cargo.toml")).decode())
    host_deps = [definition for dependency, definition in dependency_tables(manifest)
                 if dependency == "companion-host"]
    if len(host_deps) != 1:
        raise ValueError(f"{name}: expected exactly one desktop companion-host declaration")
    host_dep = host_deps[0]
    vendor_areas = set()
    for dependency, definition in dependency_tables(manifest):
        if dependency.startswith("companion-") and isinstance(definition, dict) and "path" in definition:
            vendor_areas.add(os.path.normpath(desktop_dir / definition["path"]))
    for patch in manifest.get("patch", {}).values():
        for dependency, definition in patch.items():
            if dependency.startswith("companion-") and isinstance(definition, dict) and "path" in definition:
                vendor_areas.add(os.path.normpath(desktop_dir / definition["path"]))
    if any(Path(area).is_absolute() or area.startswith("../") for area in vendor_areas):
        raise ValueError(f"{name}: expected vendored companion sources inside the app repository")
    if "path" in host_dep:
        host_dir = Path(os.path.normpath(desktop_dir / host_dep["path"]))

        def read_host(path):
            return read(str(host_dir / path)).decode()

        protocol_dir = host_dir.with_name("companion-protocol")
        protocol = read(str(protocol_dir / "src/lib.rs")).decode()
        client_dir = host_dir.with_name("companion-client")
        client = read(str(client_dir / "src/lib.rs")).decode()
        vendor_areas.add(str(protocol_dir))
        vendor_areas.add(str(client_dir))
    else:
        source_revision = object_id(host_dep.get("rev"), f"{name}/companion-host")

        def read_host(path):
            return blob(root / "jcompanion", source_revision, f"crates/companion-host/{path}").decode()

        protocol = blob(root / "jcompanion", source_revision, "crates/companion-protocol/src/lib.rs").decode()
        client = blob(root / "jcompanion", source_revision, "crates/companion-client/src/lib.rs").decode()
    host = read_host("src/lib.rs")
    provider_card = (read_host("src/provider_card.rs")
                     if not legacy and re.search(r"\bmod provider_card\s*;", host) else "")
    cargo_features = manifest.get("features", {})
    advertised, wired = eva_adapter_support(adapter, host, protocol, provider_card,
                                            cargo_features, versions, legacy=legacy)
    graphs = {}
    for path in APP_LOCKS[name]:
        lock = tomllib.loads(read(path).decode())
        graphs[path] = {"packages": inspect_packages(lock, f"{name}/{path}")}
        if resolve_for:
            graphs[path]["resolved_features"] = resolved_features(repository, revision, path, resolve_for, offline)
            if path == desktop_lock_path(name) and not legacy and EVA_RECOVERY_FEATURE in cargo_features:
                graphs[path][EVA_RECOVERY_GRAPH] = resolved_features(
                    repository, revision, path, resolve_for, offline, feature=EVA_RECOVERY_FEATURE)
    desktop_lock = graphs[desktop_lock_path(name)]["packages"]
    expected_host = "path" if "path" in host_dep else f'git+{host_dep["git"]}?rev={source_revision}#{source_revision}'
    if not any(row["name"] == "companion-host" and row["source"] == expected_host for row in desktop_lock):
        raise ValueError(f"{name}: desktop companion-host manifest disagrees with its lock")
    for required in ("companion-client", "companion-protocol", "jagent"):
        if not any(row["name"] == required for row in desktop_lock):
            raise ValueError(f"{name}: desktop lock missing {required}")
    return {
        "cargo_graphs": graphs,
        "vendor_sources": vendor_sources(repository, revision, sorted(vendor_areas), read),
        "host_entrypoint_sha256": {crate: hashlib.sha256(source.encode()).hexdigest()
                                   for crate, source in (("host", host), ("client", client), ("protocol", protocol))},
        "protocol_version": rust_const(protocol, "VERSION", r"\d+"),
        "requested_protocol_feature_ceiling": advertised,
        "capabilities": {key: {"source_support": "supported" if value else "unsupported",
                               "acceptance": "unverified",
                               **({"cargo_feature": EVA_RECOVERY_FEATURE}
                                  if key == "host_restart_recovery" and value else {})}
                         for key, value in wired.items()},
    }


def resolved_features(repository, revision, lock_path, target, offline, *, feature=None):
    # Cargo should see precisely the immutable inputs captured above. Do not run
    # the resolver against uncommitted experiments or unrelated task changes.
    head = git(repository, "rev-parse", "HEAD").decode().strip()
    if head != revision or git(repository, "status", "--porcelain=v1", "--untracked-files=all"):
        raise ValueError(f"{repository.name}: resolving features requires a clean checkout at {revision}")
    args = ["cargo", "metadata", "--locked", "--format-version=1", "--filter-platform", target,
            "--manifest-path", str(Path(lock_path).with_name("Cargo.toml"))]
    if feature:
        args += ["--features", feature]
    if offline:
        args.append("--offline")
    result = subprocess.run(args, cwd=repository, check=True, capture_output=True, timeout=240)
    metadata = json.loads(result.stdout)
    root_id = metadata["resolve"]["root"]
    if feature and not any(node["id"] == root_id and feature in node["features"]
                           for node in metadata["resolve"]["nodes"]):
        raise ValueError(f"{repository.name}/{lock_path}: resolved root does not enable {feature}")
    packages = {row["id"]: row for row in metadata["packages"]}
    rows = []
    for node in metadata["resolve"]["nodes"]:
        pkg = packages[node["id"]]
        name = pkg["name"]
        if (node["id"] != root_id and name not in CORE_PACKAGES and name not in {"jagent", "eva-character-atlas"}
                and not name.startswith("companion-")):
            continue
        rows.append({"name": name, "version": pkg["version"], "source": pkg["source"] or "path",
                     "features": sorted(node["features"])})
    return sorted(rows, key=lambda row: (row["name"], row["version"], row["source"]))


def eva_snapshot(root, commits, resolve_for=None, offline=False, *, legacy=False):
    if set(commits) != set(EVA_REPOSITORIES):
        raise ValueError("Eva record must identify all eight repositories")
    record = snapshot(root, {name: commits[name] for name in REPOSITORIES})
    for name in ("jcompanion", "jagent"):
        revision = object_id(commits[name], f"{name}/commit")
        lock = blob(root / name, revision, "Cargo.lock")
        record["repositories"][name] = {
            "commit": revision, "lock_sha256": {"Cargo.lock": hashlib.sha256(lock).hexdigest()},
        }

    def daemon_source(path):
        return blob(root / "jcompanion", commits["jcompanion"], path).decode()

    decision = daemon_source("crates/companion-cognition/src/decision.rs")
    budget = daemon_source("crates/companion-cognition/src/budget.rs")
    protocol = daemon_source("crates/companion-protocol/src/lib.rs")
    memory = daemon_source("crates/companion-memory/src/lib.rs")
    provider = daemon_source("crates/companion-openai/src/lib.rs")
    daemon = daemon_source("daemon/src/main.rs")
    provider_transport = daemon_source("daemon/src/providers.rs")
    versions = {
        "protocol": rust_const(protocol, "VERSION", r"\d+"),
        "memory": rust_const(memory, "SCHEMA", r"\d+"),
        "decision": rust_const(decision, "SCHEMA_NAME", r'"[^"]+"'),
        "prices": rust_const(budget, "PRICE_VERSION", r'"[^"]+"'),
        "provider_config_source_sha256": hashlib.sha256(provider.encode()).hexdigest(),
        "continuous_context": "ConversationContextV1" in protocol and "p.conversations" in daemon,
        "stream": "ResponseStream" in provider_transport and "config.stream" in provider,
        "host_restart_recovery": "handoff_recovery::apply" in daemon,
    }
    if not legacy:
        record["eva_input_revision"] = EVA_INPUT_REVISION
        versions["native_x11_owner_loss"] = ("X11LossV1" in protocol and "EVA_COMPANION_X11_LOSS" in daemon
                                             and "state.retire_x11_loss(" in daemon)
    return {
        **record,
        "schema": EVA_SCHEMA,
        "scope": "Immutable source and locks. Capability entries report source wiring only; native and live API acceptance are unverified.",
        "cargo_feature_target": resolve_for,
        "coordinator_versions": versions,
        "applications": {
            name: app_eva_inputs(root, name, commits[name], versions, resolve_for, offline, legacy=legacy)
            for name in APP_LOCKS
        },
    }


def object_id(value, label):
    if not isinstance(value, str) or not SHA.fullmatch(value):
        raise ValueError(f"{label}: expected a full lowercase Git object ID")
    return value


def source_entry(row, name, commit_key):
    if not isinstance(row, dict) or row.get("repository") != f"beamiter/{name}":
        raise ValueError(f"{name}: expected repository beamiter/{name}")
    return (
        object_id(row.get(commit_key), f"{name}/{commit_key}"),
        object_id(row.get("tree"), f"{name}/tree"),
        object_id(row.get("validated_source_commit"), f"{name}/validated_source_commit"),
    )


def candidate_relation(repository, candidate, published_tree):
    """Local availability is not a proof of native execution or publication."""
    try:
        kind = git(repository, "cat-file", "-t", candidate)
    except subprocess.CalledProcessError:
        return {"availability": "not_available_locally"}
    if kind != b"commit\n":
        raise ValueError("validated_source_commit must name a commit when present locally")
    tree = git(repository, "rev-parse", "--verify", f"{candidate}^{{tree}}").decode().strip()
    return {
        "availability": "present_locally",
        "tree": tree,
        "equals_published_tree": tree == published_tree,
    }


def verify_published_release(root, record):
    """Verify public build inputs without treating attested test results as replayed."""
    shared = record.get("shared_core")
    apps = record.get("applications")
    if not isinstance(apps, dict) or set(apps) != set(APP_LOCKS):
        raise ValueError("published release must name all five applications")
    sources = {"jterm_core": source_entry(shared, "jterm_core", "release_source_commit")}
    core = sources["jterm_core"][0]
    for name, data in apps.items():
        sources[name] = source_entry(data, name, "release_commit")
        if object_id(data.get("core_pin"), f"{name}/core_pin") != core:
            raise ValueError(f"{name}: recorded app pin differs from the published core")

    acceptance = record.get("acceptance")
    if not isinstance(acceptance, dict) or not isinstance(acceptance.get("scope"), str):
        raise ValueError("published release must describe the scope of its recorded acceptance")
    observed = snapshot(root, {name: row[0] for name, row in sources.items()})
    if observed["common_core_mismatches"]:
        labels = ", ".join(sorted(observed["common_core_mismatches"]))
        raise ValueError(f"published locks disagree with the shared core: {labels}")

    for name, (commit, expected_tree, candidate) in sources.items():
        repository = root / name
        tree = git(repository, "rev-parse", "--verify", f"{commit}^{{tree}}").decode().strip()
        if tree != expected_tree:
            raise ValueError(f"{name}: published tree differs from the release record")
        info = observed["repositories"][name]
        info["tree"] = tree
        info["validated_source_commit"] = candidate
        info["validated_source_relation"] = candidate_relation(repository, candidate, tree)

    return {
        "schema": RELEASE_SCHEMA,
        "verification_scope": "git_source_and_production_locks_only",
        "recorded_acceptance_verified": False,
        "external_evidence_note": "This check does not replay native scenarios or verify binaries, NAR hashes, or receipt contents.",
        "production_lockfiles_verified": sum(len(locks) for locks in APP_LOCKS.values()),
        "repositories": observed["repositories"],
        "common_core_mismatches": observed["common_core_mismatches"],
    }


def capture_commits(root, arguments, repositories=REPOSITORIES):
    overrides = {}
    for argument in arguments:
        name, _, commit = argument.partition("=")
        if name not in repositories or not SHA.fullmatch(commit):
            raise ValueError(f"--rev expects a known REPOSITORY=FULL_SHA: {argument}")
        if name in overrides:
            raise ValueError(f"--rev specified twice for {name}")
        overrides[name] = commit
    return {
        name: overrides.get(name) or git(root / name, "rev-parse", "HEAD").decode().strip()
        for name in repositories
    }


def require_eva_recovery_graphs(record):
    if record.get("eva_input_revision") != EVA_INPUT_REVISION or not record.get("cargo_feature_target"):
        raise ValueError("expected an Eva input record with locked recovery feature graphs")
    for name in APP_LOCKS:
        lock = desktop_lock_path(name)
        graph = record["applications"][name]["cargo_graphs"][lock].get(EVA_RECOVERY_GRAPH)
        if not isinstance(graph, list) or not graph:
            raise ValueError(f"missing locked recovery feature graph: {name}/{lock}")
        package = "tauri-terminal-lab" if name == "aether" else name
        roots = [row for row in graph if isinstance(row, dict)
                 and row.get("name") == package and row.get("source") == "path"]
        if (len(roots) != 1 or not isinstance(roots[0].get("features"), list)
                or EVA_RECOVERY_FEATURE not in roots[0]["features"]):
            raise ValueError(f"{name}/{lock}: expected one local {package} root enabling {EVA_RECOVERY_FEATURE}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=FAMILY_ROOT, help="parent of the six Git checkouts")
    revisions = parser.add_mutually_exclusive_group()
    revisions.add_argument("--verify", type=Path, help="verify a saved record against its exact Git commits")
    revisions.add_argument("--rev", action="append", metavar="REPOSITORY=FULL_SHA",
                           help="capture a specific local commit instead of HEAD (repeatable)")
    parser.add_argument("--require-common-core", action="store_true",
                        help="fail if an app lock resolves to a different commit than the recorded core")
    parser.add_argument("--require-eva-recovery-graph", action="store_true",
                        help="require a locked graph with Eva recovery enabled for every desktop app")
    parser.add_argument("--eva", action="store_true", help="also capture the Eva dependency and capability baseline")
    parser.add_argument("--resolve-for", metavar="TARGET", help="resolve exact locked Cargo features for TARGET")
    parser.add_argument("--offline", action="store_true", help="use only cached inputs when resolving Cargo features")
    args = parser.parse_args()
    if args.resolve_for and (not args.eva or args.verify):
        parser.error("--resolve-for requires a new --eva capture; verification reads the recorded target")
    record = commits = None
    if args.verify:
        record = json.loads(args.verify.read_text())
        if args.require_eva_recovery_graph:
            if not isinstance(record, dict) or record.get("schema") != EVA_SCHEMA:
                raise ValueError("expected an Eva input record with locked recovery feature graphs")
            require_eva_recovery_graphs(record)
        if isinstance(record, dict) and record.get("schema") == RELEASE_SCHEMA:
            report = verify_published_release(args.root, record)
            print(json.dumps(report, indent=2, sort_keys=True))
            return 0
        if isinstance(record, dict) and record.get("schema") == EVA_SCHEMA:
            legacy = "eva_input_revision" not in record
            if not legacy and record["eva_input_revision"] != EVA_INPUT_REVISION:
                raise ValueError("unsupported Eva input revision")
            observed = eva_snapshot(args.root, {name: row["commit"] for name, row in record["repositories"].items()},
                                    record["cargo_feature_target"], args.offline, legacy=legacy)
            if observed != record:
                raise ValueError("saved Eva record differs from the immutable inputs")
            print(json.dumps(observed, indent=2, sort_keys=True))
            return int(args.require_common_core and bool(observed["common_core_mismatches"]))
        if not isinstance(record, dict) or type(record.get("schema")) is not int or record["schema"] != 1:
            raise ValueError("expected a schema 1 family release record")
        commits = {name: repo["commit"] for name, repo in record["repositories"].items()}
    elif args.eva:
        observed = eva_snapshot(args.root, capture_commits(args.root, args.rev or (), EVA_REPOSITORIES),
                                args.resolve_for, args.offline)
        if args.require_eva_recovery_graph:
            require_eva_recovery_graphs(observed)
        print(json.dumps(observed, indent=2, sort_keys=True))
        return int(args.require_common_core and bool(observed["common_core_mismatches"]))
    elif args.rev:
        commits = capture_commits(args.root, args.rev)
    if args.require_eva_recovery_graph:
        parser.error("--require-eva-recovery-graph requires an Eva record")
    observed = snapshot(args.root, commits)
    if record is not None and record != observed:
        raise ValueError("saved record differs from the immutable Git inputs")
    print(json.dumps(observed, indent=2, sort_keys=True))
    return int(args.require_common_core and bool(observed["common_core_mismatches"]))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.CalledProcessError as error:
        sys.exit(error.stderr.decode(errors="replace").strip() or str(error))
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
