#!/usr/bin/env python3
"""Freeze, build and verify an Eva family candidate in a private directory."""
import argparse
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import runpy
import shutil
import stat
import statistics
import struct
import subprocess
import sys
import tempfile
from typing import NamedTuple
import uuid
import zlib


SCRIPTS = Path(__file__).resolve().parent
RELEASE = runpy.run_path(str(SCRIPTS / "terminal-family-release.py"))
RUNNER = runpy.run_path(str(SCRIPTS / "family-cargo.py"))
SCHEMA = "jterm-family-eva-candidate/v1"
BUILD_DEPENDENCY_POLICY = "locked-jagent/v1"
CHECKOUTS = (*RELEASE["EVA_REPOSITORIES"], "jwm")
FRONTENDS = tuple(RELEASE["APP_LOCKS"])
TARGETS = (*FRONTENDS, "aether-session", "aether-bridge")
SUPPORT_BINARIES = {"jcompaniond": "jcompanion", "jterm-sessiond": "jterm_core", "jwm": "jwm"}
PRIMARY_BINARIES = {**{app: app for app in FRONTENDS}, **{name: name for name in SUPPORT_BINARIES},
                    "aether": "tauri-terminal-lab", "aether-bridge": "aether-terminal-host"}
VARIANTS = ("development", "production", "fixture")
SNAPSHOT_GIT_TIMEOUT = 180
AETHER_DEBIAN_CASE = "distribution.aether_linux_deb_install_rollback"
AETHER_X11_LOSS_CASE = "native.aether.permanent_x11_owner_loss"
AETHER_X11_LOSS_TARGETS = ("aether", "jcompaniond", "jwm")
AETHER_X11_LOSS_STAGES = ("original", "owner_lost_offline", "native_clearance", "successor")
DAEMON_MEMORY_CASE = "performance.daemon_memory_bounded_8h"
RESPONSES_ACCEPTANCE_SCHEMA = "eva-responses-acceptance-report/v1"
RESPONSES_ACCEPTANCE_CASES = {"api.text", "api.strict", "api.read_tools", "api.usage"}
RESPONSES_FIXTURES = (("text", 1), ("grounded", 1), ("tools", 4))
RESPONSES_MODEL = "gpt-6-luna"
RESPONSES_INPUT_MARGIN = 2048
RESPONSES_OUTPUT_LIMIT = 384
RESPONSES_USAGE_RATES = {"cache_read_tokens": 10_000, "cache_write_30m_tokens": 125_000,
                         "cache_write_12h_tokens": 250_000}
INPUT_LATENCY = "paired_input_p95_below_1ms"
IDLE_CPU = "paired_idle_cpu_below_half_percent"
NATIVE_LATENCY = {
    "click_local_feedback_p95_at_most_100ms": ("click", "idle", 100),
    "fact_visible_idle_p95_at_most_150ms": ("local_fact", "idle", 150),
    "fact_visible_compile_output_p95_at_most_150ms": ("local_fact", "compile_output", 150),
    "cancel_local_feedback_p95_at_most_100ms": ("cancel", "idle", 100),
}
AETHER_WEBKIT_LATENCY = {
    "cancel_local_feedback_p95_at_most_100ms",
    "fact_visible_idle_p95_at_most_150ms",
    "fact_visible_compile_output_p95_at_most_150ms",
}
AETHER_WEBKIT_WITNESS = "aether_webkit_v1"
AETHER_CANCEL_TARGET = "#eva-replies article[data-turn] > strong:nth-of-type(2)"
WORKSPACE_COMMIT_PREFIX = "JTERM_WORKSPACE_NATIVE_COMMIT "
WORKSPACE_FACT_CLOCK = "workspace_commit_return"
ANIMATION_MODES = {"static_animation_submissions_zero": "static", "hidden_animation_submissions_zero": "hidden"}
EXPECTED_CORE = {
    "aether-session": {"jterm_engine", "jterm_runtime"},
    "aether-bridge": {"jterm_engine", "jterm_runtime", "jterm_protocol"},
    "aether": {"jterm_core", "jterm_engine", "jterm_runtime", "jterm_protocol", "jterm_remote_client"},
    "anvil": {"jterm_core", "jterm_engine", "jterm_runtime", "jterm_gtk_view"},
    "forge": {"jterm_core", "jterm_engine", "jterm_runtime", "jterm_gtk_view"},
    "ember": {"jterm_core", "jterm_engine", "jterm_runtime", "jterm_protocol"},
    "frost": {"jterm_core", "jterm_engine", "jterm_runtime", "jterm_protocol"},
}
SHA256 = RUNNER["sha256"]
GIT = RELEASE["git"]


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def save_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_suffix(".next")
    temp.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
    temp.replace(path)


def scan(repo, copy_to=None):
    """Read Git-listed bytes, including executable mode and symlink targets."""
    files = GIT(repo, "ls-files", "--cached", "--others", "--exclude-standard", "-z")
    records = {}
    for raw in sorted(set(files.split(b"\0")) - {b""}):
        name = os.fsdecode(raw)
        path = repo / name
        try:
            mode = path.lstat().st_mode
        except FileNotFoundError:
            continue
        if stat.S_ISREG(mode):
            records[name] = ["executable" if mode & 0o111 else "file", SHA256(path)]
        elif stat.S_ISLNK(mode):
            target = os.readlink(path)
            if os.path.isabs(target) or not (path.parent / target).resolve().is_relative_to(repo.resolve()):
                raise ValueError(f"{repo.name}/{name}: symlink escapes frozen checkout")
            records[name] = ["link", hashlib.sha256(os.fsencode(target)).hexdigest()]
        else:
            raise ValueError(f"{repo.name}/{name}: expected a regular source file or internal link")
        if copy_to:
            destination = copy_to / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, destination, follow_symlinks=False)
    return {"files": len(records), "sha256": digest(records)}


def freeze(root, out):
    for name in CHECKOUTS:
        if out.is_relative_to(root / name):
            raise ValueError("candidate directory must be outside every source checkout")
        git_root = Path(GIT(root / name, "rev-parse", "--show-toplevel").decode().strip())
        if git_root.resolve() != (root / name).resolve():
            raise ValueError(f"{name}: expected a sibling Git checkout")
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    source = out / "source"
    source.mkdir()
    inputs = {}
    for name in CHECKOUTS:
        original, target = root / name, source / name
        head = GIT(original, "rev-parse", "HEAD").decode().strip()
        target.mkdir()
        GIT(target, "init", "--quiet")
        GIT(target, "-c", "protocol.file.allow=always", "fetch", "--quiet", "--depth=1", str(original), head,
            timeout=SNAPSHOT_GIT_TIMEOUT)
        GIT(target, "update-ref", "HEAD", head)
        fingerprint = scan(original, target)
        GIT(target, "add", "-f", "-A", "--", ".", timeout=SNAPSHOT_GIT_TIMEOUT)
        tree = GIT(target, "write-tree", timeout=SNAPSHOT_GIT_TIMEOUT).decode().strip()
        # A source-identical copy must preserve the exact Git identity used by
        # the frontends' locked Core dependencies.
        commit = head
        if tree != GIT(target, "rev-parse", "HEAD^{tree}").decode().strip():
            GIT(target, "-c", "user.name=Eva Candidate", "-c", "user.email=eva-candidate@example.invalid",
                "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
                "commit", "--quiet", "-m", "Freeze local Eva candidate sources",
                timeout=SNAPSHOT_GIT_TIMEOUT)
            commit = GIT(target, "rev-parse", "HEAD").decode().strip()
            if GIT(target, "rev-parse", "HEAD^{tree}").decode().strip() != tree:
                raise ValueError(f"{name}: committed tree differs from captured bytes")
        if scan(target) != fingerprint or scan(original) != fingerprint:
            raise ValueError(f"{name}: source changed during capture")
        inputs[name] = {"production_head": head, "snapshot_commit": commit, "git_tree": tree, **fingerprint}
    for name, row in inputs.items():
        if live_source(root / name) != (row["production_head"], {key: row[key] for key in ("files", "sha256")}):
            raise ValueError(f"{name}: source changed while freezing another repository")
    production_inputs = RELEASE["eva_snapshot"](source, {
        name: inputs[name]["snapshot_commit"] for name in RELEASE["EVA_REPOSITORIES"]
    })
    manifest = {
        "schema": SCHEMA,
        "candidate_sha256": candidate_id(inputs, BUILD_DEPENDENCY_POLICY),
        "build_dependency_policy": BUILD_DEPENDENCY_POLICY,
        "cargo_cache_scope": "candidate_sha256",
        "sources": inputs,
        "recorded_pins_and_capabilities": production_inputs,
    }
    save_json(out / "candidate.json", manifest)
    return manifest


def live_source(repo):
    return GIT(repo, "rev-parse", "HEAD").decode().strip(), scan(repo)


def candidate_id(sources, build_dependency_policy=None):
    inputs = {name: {key: row[key] for key in ("production_head", "git_tree", "files", "sha256")}
              for name, row in sources.items()}
    if build_dependency_policy is None:
        return digest(inputs)
    return digest({"sources": inputs, "build_dependency_policy": build_dependency_policy})


def load_candidate(directory):
    record = json.loads((directory / "candidate.json").read_text())
    if record["schema"] != SCHEMA or set(record["sources"]) != set(CHECKOUTS):
        raise ValueError("unexpected candidate schema or repositories")
    policy = record.get("build_dependency_policy")
    if policy not in (None, BUILD_DEPENDENCY_POLICY):
        raise ValueError("unexpected candidate dependency policy")
    if record["candidate_sha256"] != candidate_id(record["sources"], policy):
        raise ValueError("candidate source identity changed")
    for name, row in record["sources"].items():
        captured = directory / "source" / name
        head, fingerprint = live_source(captured)
        expected = {key: row[key] for key in ("files", "sha256")}
        if head != row["snapshot_commit"] or fingerprint != expected or GIT(captured, "rev-parse", "HEAD^{tree}").decode().strip() != row["git_tree"]:
            raise ValueError(f"{name}: frozen checkout has drifted")
    commits = {name: record["sources"][name]["snapshot_commit"] for name in RELEASE["EVA_REPOSITORIES"]}
    if RELEASE["eva_snapshot"](directory / "source", commits) != record["recorded_pins_and_capabilities"]:
        raise ValueError("candidate dependency declaration or vendor digest changed")
    return record


def build_directory(directory, project, variant):
    output = directory / "builds" / project
    return output if variant == "development" else output / variant


def build(directory, project, action, jobs, variant, target_cache):
    candidate = load_candidate(directory)
    output = build_directory(directory, project, variant)
    output.mkdir(parents=True, exist_ok=True)
    # Cargo may consider an older local dependency fresh after the target is
    # reused from a different checkout, even when the source bytes changed.
    project_cache = target_cache / project / candidate["candidate_sha256"]
    project_cache.mkdir(parents=True, exist_ok=True)
    with (output / "build.lock").open("a") as output_lock, (project_cache / "eva-build.lock").open("a") as cache_lock:
        fcntl.flock(output_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        fcntl.flock(cache_lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return build_target(directory, project, action, jobs, variant, output, project_cache, candidate)


def package_aether_frontend(directory, source, output, env, log):
    """Use the frozen checkout's official Aether release asset pipeline."""
    env.pop("TAURI_CONFIG", None)
    with tempfile.TemporaryDirectory(prefix="frontend-inputs-", dir=output) as scratch:
        stage = Path(scratch)
        (stage / "scripts").mkdir()
        for relative in ("package.json", "package-lock.json", "scripts/bundle-frontend.mjs"):
            shutil.copy2(source / relative, stage / relative)
        shutil.copytree(source / "web", stage / "web")
        npm = ["npm", "ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund"]
        subprocess.run(npm, cwd=stage, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
        command = ["node", str(stage / "scripts/bundle-frontend.mjs"), str(output / "frontend")]
        bundled = subprocess.check_output(command, cwd=stage, env=env, stderr=log, text=True)
    config = json.loads(bundled)
    assets = Path(config["build"]["frontendDist"]).resolve()
    if (not assets.is_relative_to(output / "frontend") or not (assets / "aether.js").is_file()
            or '<script type="module" src="aether.js"></script>' not in (assets / "index.html").read_text()):
        raise ValueError("official Aether release frontend did not contain the bundled entry point")
    env["TAURI_CONFIG"] = bundled.strip()
    return {"config": config, "npm_lock_sha256": SHA256(source / "package-lock.json"),
            "files": [artifact(directory, path) for path in sorted(assets.rglob("*")) if path.is_file()]}


def recovery_build_flags(source, project):
    lock = Path(RELEASE["desktop_lock_path"](project))
    manifest = RELEASE["tomllib"].loads((source / project / lock.with_name("Cargo.toml")).read_text())
    feature = RELEASE["EVA_RECOVERY_FEATURE"]
    if feature in manifest.get("features", {}).get("default", []):
        return []
    return ["--features", feature]


def build_target(directory, project, action, jobs, variant, output, target_cache, candidate):
    source = directory / "source"
    # Each job keeps its own Cargo build products, away from the frozen source.
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_cache), CARGO_BUILD_JOBS=str(jobs))
    profile_flags = []
    if variant == "production":
        env["CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS"] = "false"
        profile_flags = ["--release"]
    elif variant == "fixture":
        # Keep the debug transport while making independent checkout paths
        # and target caches yield the same fixture bytes.
        env.update(CARGO_PROFILE_DEV_DEBUG_ASSERTIONS="true",
                   CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_DEV_INCREMENTAL="false")
        profile_flags = ["--profile", "dev"]
    raw = output / "cargo-receipt.json"
    raw.unlink(missing_ok=True)
    cwd = source / (SUPPORT_BINARIES.get(project, project.split("-")[0]))
    if project in TARGETS:
        command = [sys.executable, str(source / "jterm_core/scripts/family-cargo.py"),
                   "--root", str(source), "--candidate-receipt", str(raw), project, action, *profile_flags]
        if project in FRONTENDS:
            command += recovery_build_flags(source, project)
        if project == "aether" and variant == "production":
            command += ["--bin", "tauri-terminal-lab"]
        if project == "aether-bridge" and variant == "production":
            command += ["--bin", "aether-terminal-host"]
        if project in {"anvil", "forge"}:
            command = ["nix", "develop", "--offline", "--no-write-lock-file", "--command", *command]
    else:
        command = ["cargo", action, "--locked", "--offline", "--bin", project, *profile_flags]
    log = output / "cargo.log"
    frontend = None
    stage_error = None
    with log.open("w") as handle:
        if project == "aether" and variant == "production":
            try:
                frontend = package_aether_frontend(directory, source / "aether", output, env, handle)
            except (OSError, KeyError, TypeError, ValueError, subprocess.SubprocessError) as error:
                stage_error = f"Aether release asset staging failed: {error}"
                print(stage_error, file=handle)
        result = (subprocess.CompletedProcess(command, 1) if stage_error else
                  subprocess.run(command, cwd=cwd, env=env, stdout=handle, stderr=subprocess.STDOUT, check=False))
    body = json.loads(raw.read_text()) if raw.is_file() else {}
    if project in SUPPORT_BINARIES and action == "build" and result.returncode == 0:
        binary = Path(env["CARGO_TARGET_DIR"]) / ("release" if variant == "production" else "debug") / project
        body["binaries"] = {project: {"path": str(binary), "sha256": SHA256(binary)}}
    preserved_binaries = {}
    if result.returncode == 0:
        for name, entry in body.get("binaries", {}).items():
            binary = Path(entry["path"])
            if Path(name).name != name or not binary.is_relative_to(target_cache):
                raise ValueError("Cargo reported an unexpected executable path")
            preserved = output / "bin" / name
            preserved.parent.mkdir(parents=True, exist_ok=True)
            temp = preserved.with_suffix(".next")
            shutil.copy2(binary, temp)
            if SHA256(temp) != entry["sha256"]:
                raise ValueError(f"{name} changed before it could be preserved")
            temp.replace(preserved)
            preserved_binaries[name] = artifact(directory, preserved)
    load_candidate(directory)
    receipt = {
        "schema": "eva-candidate-build/v1", "candidate_sha256": candidate["candidate_sha256"],
        "project": project, "action": action, "variant": variant, "command": command,
        "cargo_cache_sha256": target_cache.name,
        "debug_assertions": None if variant == "development" else variant == "fixture",
        "exit_code": result.returncode, "cargo": body, "log": artifact(directory, log),
        "binaries": preserved_binaries,
    }
    if frontend:
        receipt["aether_frontend"] = frontend
    if stage_error:
        receipt["stage_error"] = stage_error
    save_json(output / "receipt.json", receipt)
    return receipt


def artifact(directory, path):
    return {"path": str(path.resolve().relative_to(directory)), "sha256": SHA256(path)}


def artifact_matches(directory, entry):
    path = (directory / entry["path"]).resolve()
    return path.is_relative_to(directory) and path.is_file() and SHA256(path) == entry["sha256"]


def locked_jagent_proof(directory, project, receipt_path, cargo):
    if cargo.get("effective_lock_file") != "effective.Cargo.lock":
        raise ValueError("locked JAgent proof requires the retained effective Cargo lock")
    relative = (Path("aether") / RUNNER["AETHER_CRATES"][project]
                if project in RUNNER["AETHER_CRATES"] else Path(project))
    read_lock = RUNNER["locked_jagent_packages"]
    declared = read_lock(directory / "source" / relative / "Cargo.lock")
    effective = read_lock(receipt_path.with_name("effective.Cargo.lock"))
    expected = {"source_policy": "locked_git", "packages": declared}
    if effective != declared or cargo.get("jagent") != expected:
        raise ValueError("effective JAgent differs from the frozen Cargo lock")
    return expected


def verify_build(directory, project, candidate, variant):
    receipt_path = build_directory(directory, project, variant) / "receipt.json"
    if not receipt_path.exists():
        return {"result": "unaccepted", "reason": "no build receipt from the frozen candidate"}
    receipt = json.loads(receipt_path.read_text())
    row = {"receipt": artifact(directory, receipt_path), "result": "failed"}
    if receipt["schema"] != "eva-candidate-build/v1" or receipt["project"] != project or receipt["candidate_sha256"] != candidate["candidate_sha256"]:
        return {**row, "reason": "build receipt is for a different source or target"}
    if (candidate.get("cargo_cache_scope") == "candidate_sha256"
            and receipt.get("cargo_cache_sha256") != candidate["candidate_sha256"]):
        return {**row, "reason": "Cargo did not use the isolated candidate cache"}
    if (receipt.get("variant", "development") != variant
            or (variant == "production" and "--release" not in receipt["command"])
            or (variant == "fixture" and ("--profile" not in receipt["command"] or "dev" not in receipt["command"]))):
        return {**row, "reason": "build receipt is for a different artifact profile"}
    if variant != "development" and receipt["debug_assertions"] is not (variant == "fixture"):
        return {**row, "reason": "build receipt has unexpected fixture compilation settings"}
    if not artifact_matches(directory, receipt["log"]):
        return {**row, "reason": "build log is missing or changed"}
    row["log"] = receipt["log"]
    if receipt["exit_code"] != 0:
        return {**row, "reason": receipt.get("stage_error", f"Cargo returned {receipt['exit_code']}")}
    cargo = receipt["cargo"]
    if project == "aether" and variant == "production":
        frontend = receipt.get("aether_frontend", {})
        files = frontend.get("files", [])
        paths = {Path(item["path"]).name for item in files}
        source_lock = directory / "source/aether/package-lock.json"
        if not {"aether.js", "index.html"} <= paths or not all(artifact_matches(directory, item) for item in files) or frontend.get("npm_lock_sha256") != SHA256(source_lock):
            return {**row, "reason": "Aether production web assets are missing or changed"}
        row["aether_frontend"] = frontend
    if project in TARGETS:
        raw_cargo = receipt_path.with_name("cargo-receipt.json")
        if not raw_cargo.is_file() or json.loads(raw_cargo.read_text()) != cargo:
            return {**row, "reason": "the stored Cargo receipt is missing or changed"}
        row["cargo_receipt"] = artifact(directory, raw_cargo)
        core = cargo.get("effective_core_packages", {})
        expected_paths = RUNNER["CORE_MANIFESTS"]
        if (cargo.get("result") != "passed" or not isinstance(core, dict)
                or not EXPECTED_CORE[project] <= core.keys() <= expected_paths.keys()
                or ("jterm_pcre_subject" in core and "jterm_gtk_view" not in core)
                or any(not isinstance(pkg, dict) or pkg.get("manifest") != expected_paths[name]
                       for name, pkg in core.items())
                or (project in FRONTENDS and "eva-handoff-recovery" not in cargo["resolved_features"])):
            return {**row, "reason": "effective graph is incomplete or does not match the candidate core"}
        row["core_sha256"] = candidate["sources"]["jterm_core"]["sha256"]
        row["effective_core_packages"] = core
        row["effective_lock_sha256"] = cargo["effective_lock_sha256"]
        if cargo.get("effective_lock_file"):
            lock = receipt_path.with_name(cargo["effective_lock_file"])
            if not lock.is_file() or SHA256(lock) != cargo["effective_lock_sha256"]:
                return {**row, "reason": "the retained effective Cargo lock is missing or changed"}
            row["effective_lock"] = artifact(directory, lock)
        if candidate.get("build_dependency_policy") == BUILD_DEPENDENCY_POLICY:
            try:
                row["jagent"] = locked_jagent_proof(directory, project, receipt_path, cargo)
            except (OSError, KeyError, TypeError, ValueError) as error:
                return {**row, "reason": str(error)}
    cargo_binaries = cargo.get("binaries", {})
    binaries = receipt.get("binaries", cargo_binaries)
    if set(cargo_binaries) != set(binaries):
        return {**row, "reason": "the retained executables do not match the Cargo output"}
    for name, entry in list(binaries.items()):
        if not artifact_matches(directory, entry) or entry["sha256"] != cargo_binaries[name]["sha256"]:
            return {**row, "reason": f"{name} binary is missing or changed"}
        binaries[name] = artifact(directory, directory / entry["path"])
    if receipt["action"] == "build" and project in PRIMARY_BINARIES and PRIMARY_BINARIES[project] not in binaries:
        return {**row, "reason": f"build did not report {PRIMARY_BINARIES[project]}"}
    if variant == "production" and receipt["action"] != "build":
        return {**row, "result": "unaccepted", "reason": "a check does not produce release artifacts"}
    return {**row, "result": "passed", "action": receipt["action"], "binaries": binaries}


def required_cases():
    # Production acceptance needs native interaction and live service evidence
    # in addition to compilation and protocol fixtures.
    common = {
        "api.text", "api.strict", "api.read_tools", "api.cancel", "api.usage",
        "api.graphical_startup", "api.three_turns_and_project_isolation",
        "ipc.one_use_selection_closure", "ipc.revoke_inflight", "ipc.late_cancelled_attempt",
        "ipc.deduplicate_task_facts", "ipc.reject_forged_evidence", "ipc.error_and_budget",
        "ipc.reconnect_and_conversation_transfer", "ipc.memory_review_and_correction",
        "ipc.credentials_and_scope_boundary", "ipc.no_cross_project_execution",
    }
    cases = {case: ("jcompaniond",) for case in common}
    cases["api.graphical_startup"] += ("jwm", "forge")
    for role in ("fast", "work", "deep"):
        cases[f"api.{role}_latency_p50_p95"] = ("jcompaniond",)
    cases["ipc.handoff_restart_unknown_or_bound"] = ("jcompaniond", "jterm-sessiond")
    cases["native.five_hosts_unique_body_and_frozen_owner"] = (*FRONTENDS, "jcompaniond", "jwm")
    cases["native.desktop_restart_connection_and_body"] = ("forge", "jcompaniond", "jwm")
    for app in FRONTENDS:
        for scenario in (
            "width_360", "width_720", "width_1280", "scale_100", "scale_150", "scale_200",
            "ime_and_focus", "history_read_position", "validated_presentation", "multiple_displays",
        ):
            cases[f"native.{app}.{scenario}"] = (app, "jcompaniond", "jwm")
        for scenario in (INPUT_LATENCY, IDLE_CPU, *NATIVE_LATENCY, *ANIMATION_MODES):
            cases[f"performance.{app}.{scenario}"] = (app, "jcompaniond", "jwm")
            if scenario.startswith("fact_visible_"):
                cases[f"performance.{app}.{scenario}"] += ("jterm-sessiond",)
    cases[DAEMON_MEMORY_CASE] = ("jcompaniond",)
    cases["native.aether.webview_rejects_invalid_actions"] = ("aether", "jcompaniond")
    cases[AETHER_X11_LOSS_CASE] = AETHER_X11_LOSS_TARGETS
    cases[AETHER_DEBIAN_CASE] = ("aether", "aether-bridge")
    return cases


def p95_ns(samples):
    return sorted(samples)[(95 * len(samples) + 99) // 100 - 1]


def valid_native_input(row, binary_sha):
    samples = row.get("elapsed_ns", [])
    if (not samples or not all(type(sample) is int and sample > 0 for sample in samples)
            or row.get("scope") != "XTEST key through app PTY to visible XGetImage pixel"
            or row.get("status") != "ok" or row.get("actual_grid") != [120, 40]
            or row.get("expected_executable_sha256") != binary_sha
            or row.get("host", {}).get("executable_sha256") != binary_sha):
        return False
    return row.get("p95_ms") == p95_ns(samples) / 1e6


def paired_native_input_result(app, report):
    expected = report.get("binary_sha256", {}).get(app)
    runs = report.get("input_runs")
    if runs is None:
        runs = [{"eva_enabled": False, "probe": report.get("eva_off", {})},
                {"eva_enabled": True, "probe": report.get("eva_on", {})}]
    sequence = tuple(run.get("eva_enabled") for run in runs)
    probes = [run.get("probe", {}) for run in runs]
    abba, baab = (False, True, True, False), (True, False, False, True)
    valid_orders = ((False, True), (True, False), abba, baab, abba + baab, baab + abba)
    if (not expected or not all(type(enabled) is bool for enabled in sequence)
            or sequence not in valid_orders
            or not all(valid_native_input(probe, expected) for probe in probes)
            or len({len(probe["elapsed_ns"]) for probe in probes}) != 1):
        return None
    for key in ("kernel", "script_sha256"):
        if not probes[0].get(key) or any(probe.get(key) != probes[0][key] for probe in probes[1:]):
            return None
    samples = {False: [], True: []}
    for enabled, probe in zip(sequence, probes):
        samples[enabled].extend(probe["elapsed_ns"])
    return "passed" if p95_ns(samples[True]) - p95_ns(samples[False]) < 1_000_000 else "failed"


def finite(value):
    return type(value) in (int, float) and math.isfinite(value)


def idle_cpu_percent(arm, executable):
    duration = arm.get("elapsed_seconds")
    clock = arm.get("clock_ticks_per_second")
    before = arm.get("cpu_ticks_before")
    after = arm.get("cpu_ticks_after")
    pid, birth = arm.get("measured_process_pid"), arm.get("measured_process_start_ticks")
    if (not executable or arm.get("measured_executable_sha256") != executable
            or not finite(duration) or duration < 600
            or not all(type(item) is int for item in (clock, before, after, pid))
            or clock <= 0 or before < 0 or after < before or pid <= 1
            or not str(birth).isdecimal() or int(birth) <= 0):
        return None
    return 100 * (after - before) / clock / duration


def idle_cpu_pair(arms, executable):
    if len(arms) != 2 or any(type(arm.get("eva_enabled")) is not bool for arm in arms):
        return None
    measured = {arm["eva_enabled"]: idle_cpu_percent(arm, executable) for arm in arms}
    if (set(measured) != {False, True} or None in measured.values()
            or arms[0]["clock_ticks_per_second"] != arms[1]["clock_ticks_per_second"]
            or arms[0]["measured_process_pid"] == arms[1]["measured_process_pid"]):
        return None
    return "passed" if measured[True] - measured[False] < 0.5 else "failed"


def rust_idle_cpu_proof(app, report):
    if (report.get("scope") != "paired independent Xvfb sessions with the same JWM/GLX and host binary"
            or report.get("desktop_bar") != "disabled in private measurement sessions" or report.get("app") != app):
        return None, {}
    arms = report.get("idle_runs", [])
    hashes = report.get("binary_sha256", {})
    if not all(arm.get("binary_sha256") == hashes for arm in arms):
        return None, {}
    result = idle_cpu_pair(arms, hashes.get(app))
    return (result, hashes) if result else (None, {})


def aether_idle_cpu_result(report):
    arms = report.get("idle_runs", [])
    hashes = report.get("binary_sha256", {})
    if len(arms) != 2 or not all(
        arm.get("result") == "passed" and arm.get("backend") == "x11" and arm.get("compositor") == "jwm"
        and arm.get("compositor_api") == "glx" and arm.get("private_desktop_bar") is False
        and all(arm.get(field) == hashes.get(label) for field, label in (
            ("binary_sha256", "aether"), ("daemon_sha256", "jcompaniond"),
            ("jwm_sha256", "jwm"), ("jsh_sha256", "jsh"))) for arm in arms
    ):
        return None
    if any(not arms[0].get(field) or arms[0][field] != arms[1].get(field)
           for field in ("gdk_scale", "software_renderer")):
        return None
    return idle_cpu_pair(arms, hashes.get("aether"))


def daemon_memory_proof(report):
    if (report.get("schema") != 1 or report.get("status") != "finished"
            or report.get("scope") != "Real private daemon with simulated OpenAI transport and a synthetic conversation"):
        return None, {}
    memory_field = report.get("memory_field")
    baseline = report.get("baseline_mem_kib", {}).get(memory_field)
    interval = report.get("turn_interval_seconds")
    duration = report.get("duration_seconds")
    samples = report.get("samples", [])
    if (memory_field not in {"Pss_Anon", "Pss"} or type(baseline) is not int or baseline < 0
            or type(duration) is not int or duration < 28_800
            or type(interval) is not int or interval <= 0 or len(samples) < 8):
        return None, {}
    offsets = [sample.get("elapsed_s") for sample in samples]
    values = [sample.get("memory_kib", {}).get(memory_field) for sample in samples]
    turns = [sample.get("turns") for sample in samples]
    if (not all(finite(at) for at in offsets) or not 0 <= offsets[0] <= interval or offsets[-1] < duration
            or len(set(offsets)) < 8
            or not all(0 <= next_at - at <= 2 * interval for at, next_at in zip(offsets, offsets[1:]))
            or not all(type(value) is int and value >= 0 for value in values)
            or not all(type(turn) is int and turn >= 1 for turn in turns)
            or turns != sorted(turns) or turns[-1] < 3):
        return None, {}
    quartile = len(values) // 4
    peak = max(values) - baseline
    growth = statistics.median(values[-quartile:]) - statistics.median(values[-2 * quartile:-quartile])
    if peak != report.get("peak_increment_kib") or growth != report.get("last_quartile_growth_kib"):
        return None, {}
    result = "passed" if peak < 100 * 1024 and growth <= 1024 else "failed"
    return result, {"jcompaniond": report.get("candidate_sha256")}


def native_fact_bounds(sample, started, marked, completed):
    fact = sample.get("workspace_fact", {})
    acknowledged = fact.get("acknowledged_ns")
    workspace_id = fact.get("workspace_id")
    task_id = fact.get("task_id")
    if (fact.get("kind") != "workspace_saved_native_draft" or fact.get("status") != "created"
            or fact.get("saved_draft") is not True or fact.get("live") is not False
            or "control" not in fact or fact["control"] is not None
            or type(fact.get("sequence")) is not int or fact["sequence"] < 1
            or type(acknowledged) is not int or acknowledged < started
            or type(marked) is not int or not started <= marked <= completed
            or not isinstance(workspace_id, str) or not workspace_id.startswith("jterm:task:v1:")):
        return None
    try:
        identity = json.loads(workspace_id.removeprefix("jterm:task:v1:"))
        if (not isinstance(identity, list) or len(identity) != 3 or identity[2] != task_id
                or not all(isinstance(value, str) and value for value in identity)
                or str(uuid.UUID(task_id)) != task_id
                or str(uuid.UUID(fact["incarnation"])) != fact["incarnation"]):
            return None
    except (KeyError, TypeError, ValueError, AttributeError):
        return None
    commit = fact.get("host_commit")
    before, after = started, acknowledged
    if commit is not None:
        before, after = commit.get("before_ns"), commit.get("after_ns")
        if (commit.get("clock") != "CLOCK_MONOTONIC"
                or any(commit.get(key) != fact[key] for key in ("task_id", "incarnation", "sequence"))
                or type(before) is not int or type(after) is not int
                or not started <= before <= after <= acknowledged or before > marked):
            return None
    lower, upper = max(0, completed - after), completed - before
    if (sample.get("durable_to_presented_lower_bound_ns") != lower
            or sample.get("durable_to_presented_upper_bound_ns") != upper):
        return None
    return task_id, lower, upper


def native_latency_result(scenario, report):
    event, workload, maximum_ms = NATIVE_LATENCY[scenario]
    load = report.get("workload", {})
    samples = report.get("native_samples", [])
    if (report.get("clock") != "CLOCK_MONOTONIC" or report.get("event_kind") != event
            or load.get("kind") != workload or len(samples) < 2):
        return None
    available_clock = "fact_clock" in report
    has_commit_trace = is_sha256(report.get("workspace_commit_trace_sha256"))
    if available_clock and (event != "local_fact" or report["fact_clock"] != WORKSPACE_FACT_CLOCK
                            or not has_commit_trace):
        return None
    if workload == "compile_output" and (type(load.get("output_lines")) is not int or load["output_lines"] <= 0
            or type(load.get("started_ns")) is not int or type(load.get("ended_ns")) is not int):
        return None
    events, frames, fact_ids = set(), set(), set()
    latencies, fact_lower_bounds = [], []
    for sample in samples:
        key = sample.get("event_id")
        presented = sample.get("frame", {})
        started, completed = sample.get("event_ns"), presented.get("presented_ns")
        if (not isinstance(key, str) or not key or key in events or presented.get("event_id") != key
                or presented.get("protocol") not in {"_NET_WM_FRAME_TIMINGS", "wp_presentation"}
                or not isinstance(presented.get("surface_id"), str) or not presented["surface_id"]
                or type(presented.get("serial")) is not int or presented["serial"] <= 0
                or type(started) is not int or type(completed) is not int or not 0 < started <= completed):
            return None
        frame = (presented["protocol"], presented["surface_id"], presented["serial"])
        if frame in frames:
            return None
        if workload == "compile_output" and not load["started_ns"] <= started <= completed <= load["ended_ns"]:
            return None
        latency = completed - started
        if event == "local_fact":
            bounds = native_fact_bounds(sample, started, sample.get("marked_ns"), completed)
            if bounds is None:
                return None
            task_id, lower, upper = bounds
            fact = sample["workspace_fact"]
            if ("host_commit" in fact) != has_commit_trace:
                return None
            if task_id in fact_ids or (workload == "compile_output"
                                       and fact["acknowledged_ns"] > load["ended_ns"]):
                return None
            fact_ids.add(task_id)
            if available_clock:
                published = fact["host_commit"]["after_ns"]
                latency = completed - published
                if (published > sample["marked_ns"]
                        or type(sample.get("fact_available_to_presented_ns")) is not int
                        or sample["fact_available_to_presented_ns"] != latency):
                    return None
            else:
                latency = upper
                fact_lower_bounds.append(lower)
        events.add(key)
        frames.add(frame)
        latencies.append(latency)
    if fact_lower_bounds and p95_ns(latencies) > maximum_ms * 1_000_000 >= p95_ns(fact_lower_bounds):
        return "unaccepted"
    return "passed" if p95_ns(latencies) <= maximum_ms * 1_000_000 else "failed"


def native_pixel_latency_result(app, scenario, report):
    event, load, maximum_ms = NATIVE_LATENCY[scenario]
    controls = {"aether": ("#eva-open", "#eva-close", "Close"),
                "forge": ("Eva", "Close Eva", "Close Eva"),
                "anvil": ("Eva", "Close Eva", "Close Eva")}
    selected_controls = tuple(report.get(field) for field in ("input_control", "target_control", "target_visible_text"))
    app_control = controls.get(app)
    per_sample_baseline = report.get("baseline_mode") == "per_sample"
    if (app_control is None or selected_controls != app_control or (event, load) != ("click", "idle")
            or per_sample_baseline != (app != "aether")
            or report.get("observation_semantics") != "visible_pixel_upper_bound"
            or report.get("pointer_source") != "XTEST" or report.get("clock") != "CLOCK_MONOTONIC"
            or report.get("backend") != "x11" or report.get("compositor") != "jwm"
            or report.get("event_kind") != event or report.get("workload") != {"kind": load}
            or report.get("environment", {}).get("visible_target") != "private X11 composite root"
            or "_NET_WM_FRAME_TIMINGS" not in report.get("background_native_protocols", [])
            or not all(type(report.get(field)) is int and report[field] > 0
                       for field in ("x11_window", "x11_window_pid", "x11_window_process_start_ticks", "x11_root"))):
        return None
    body = report.get("native_body_receipt", {})
    region = report.get("region", {})
    samples = report.get("native_samples", [])
    if (not all(isinstance(body.get(field), str) and body[field]
                for field in ("boot_id", "companion_id", "host_id", "surface_id"))
            or not body["host_id"].startswith(app + "-")
            or type(body.get("epoch")) is not int or body["epoch"] <= 0
            or not all(type(region.get(key)) is int and region[key] > 0 for key in ("width", "height"))
            or not all(type(region.get(key)) is int and region[key] >= 0 for key in ("x", "y"))
            or len(samples) < 20):
        return None
    events, latencies, last_observed = set(), [], 0
    for sample in samples:
        key, began, observed, elapsed = (sample.get(field) for field in (
            "event_id", "event_ns", "pixel_observed_ns", "elapsed_upper_bound_ns"))
        if (not isinstance(key, str) or not key or key in events
                or (per_sample_baseline and sample.get("target_ref") not in {"target", "target_hover"})
                or not all(type(value) is int for value in (began, observed, elapsed))
                or not last_observed < began < observed or elapsed != observed - began
                or type(sample.get("changed_reference_pixels")) is not int
                or sample["changed_reference_pixels"] <= 0
                or sample.get("matched_target_pixels") != sample["changed_reference_pixels"]):
            return None
        events.add(key)
        latencies.append(elapsed)
        last_observed = observed
    measured = p95_ns(latencies)
    if report.get("p95_upper_bound_ns") != measured:
        return None
    return "passed" if measured <= maximum_ms * 1_000_000 else "failed"


def aether_webkit_profiles(scenario):
    event = NATIVE_LATENCY[scenario][0]
    profiles = {"aether": "production", "jwm": "production",
                "jcompaniond": "fixture" if event == "cancel" else "production"}
    if event == "local_fact":
        profiles["jterm-sessiond"] = "production"
    return profiles


def aether_webkit_processes(report, scenario):
    observed = report.get("live_instances")
    hashes = report.get("binary_sha256")
    profiles = aether_webkit_profiles(scenario)
    if not isinstance(observed, dict) or set(observed) != set(profiles) or not isinstance(hashes, dict):
        return False
    pids = set()
    for name in profiles:
        instance = observed[name]
        if not isinstance(instance, dict):
            return False
        start, end = instance.get("before"), instance.get("after")
        if (not exact_process(start) or not exact_process(end) or start != end
                or not is_sha256(start.get("executable_sha256")) or start["executable_sha256"] != hashes.get(name)
                or start["pid"] in pids):
            return False
        pids.add(start["pid"])
    aether = observed["aether"]["before"]
    if (report.get("x11_window_pid"), report.get("x11_window_process_start_ticks")) != (
            aether["pid"], aether["start_ticks"]):
        return False
    if "jterm-sessiond" in profiles:
        peer = report.get("workspace_peer", {})
        return (isinstance(peer, dict) and peer.get("proof") == "SO_PEERCRED"
                and peer.get("pid") == observed["jterm-sessiond"]["before"]["pid"]
                and type(peer.get("uid")) is int and peer["uid"] >= 0
                and type(peer.get("socket_owner_uid")) is int
                and peer["uid"] == peer.get("socket_owner_uid"))
    return True


def aether_webkit_window(report):
    window, root = report.get("x11_window"), report.get("x11_root")
    region, extents = report.get("region", {}), report.get("window_geometry", {})
    if not positive_counter(window, (1 << 32) - 1) or not positive_counter(root, (1 << 32) - 1) or window == root:
        return False
    for box in (region, extents):
        if (not isinstance(box, dict)
                or not all(positive_counter(box.get(key), 8192) for key in ("width", "height"))
                or not all(type(box.get(key)) is int and 0 <= box[key] <= 8192 for key in ("x", "y"))):
            return False
    return all(extents[axis] <= region[axis]
               and region[axis] + region[dimension] <= extents[axis] + extents[dimension]
               for axis, dimension in (("x", "width"), ("y", "height")))


def aether_cancel_sample(sample, fixture, index, before, began, seen):
    evidence = sample.get("cancel", {})
    if not isinstance(evidence, dict):
        return False
    turn = evidence.get("turn_id")
    try:
        exact_turn = isinstance(turn, str) and str(uuid.UUID(turn)) == turn
    except ValueError:
        exact_turn = False
    if (not exact_turn or turn in seen or evidence.get("pending_turn_id") != turn
            or evidence.get("displayed_turn_id") != turn
            or type(evidence.get("request_index")) is not int
            or evidence["request_index"] != fixture["calibration_requests"] + index
            or not is_sha256(evidence.get("request_sha256"))
            or not is_sha256(evidence.get("prompt_sha256"))
            or type(evidence.get("pending_observed_ns")) is not int
            or type(evidence.get("receipt_read_ns")) is not int
            or not before < evidence["pending_observed_ns"] <= began <= evidence["receipt_read_ns"]):
        return False
    seen.add(turn)
    return True


def aether_fact_sample(sample, before, began, ended, seen):
    started = sample.get("workspace_request_started_ns")
    if not positive_counter(started) or not before < started <= began:
        return False
    fact = sample.get("workspace_fact", {})
    inspected = sample.get("workspace_inspected", {})
    if not isinstance(fact, dict) or not isinstance(inspected, dict):
        return False
    commit = fact.get("host_commit")
    task = fact.get("task_id")
    if (not isinstance(commit, dict) or not positive_counter(commit.get("after_ns")) or commit["after_ns"] != began
            or not positive_counter(commit.get("before_ns")) or not isinstance(task, str) or task in seen
            or any(key not in inspected or inspected[key] != fact.get(key) for key in
                   ("task_id", "incarnation", "sequence", "status", "saved_draft", "live", "control"))
            or type(inspected.get("sequence")) is not int
            or inspected["saved_draft"] is not True or inspected["live"] is not False):
        return False
    # The root pixel timestamp is the observed upper bound. The storage
    # operation must precede it, even if its caller receives the reply later.
    if native_fact_bounds(sample, started, began, ended) is None:
        return False
    if (sample.get("fact_available_to_presented_ns") != ended - began
            or type(sample.get("fact_available_to_presented_ns")) is not int):
        return False
    seen.add(task)
    return True


def aether_webkit_latency_result(scenario, report):
    event, workload, maximum_ms = NATIVE_LATENCY[scenario]
    cancel = event == "cancel"
    targets = ("#eva-cancel", AETHER_CANCEL_TARGET, "Reply stopped") if cancel else (
        "Workspace::SaveNativeDraft", "#eva-open", "Ask Eva (1)")
    load = report.get("workload", {})
    environment = report.get("environment", {})
    samples = report.get("native_samples")
    if (report.get("witness") != AETHER_WEBKIT_WITNESS or report.get("baseline_mode") != "per_sample"
            or not isinstance(load, dict) or not isinstance(environment, dict)
            or report.get("observation_semantics") != "visible_pixel_upper_bound"
            or report.get("clock") != "CLOCK_MONOTONIC" or report.get("backend") != "x11"
            or report.get("compositor") != "jwm" or report.get("event_kind") != event or load.get("kind") != workload
            or report.get("pointer_source") != ("XTEST" if cancel else "workspace_socket")
            or tuple(report.get(key) for key in ("input_control", "target_control", "target_visible_text")) != targets
            or environment.get("visible_target") != "private X11 composite root"
            or type(environment.get("device_pixel_ratio")) is not int or environment["device_pixel_ratio"] != 1
            or not isinstance(samples, list) or len(samples) != 20
            or not aether_webkit_window(report) or not aether_webkit_processes(report, scenario)):
        return None
    fixture = report.get("cancel_fixture", {})
    if cancel:
        if not isinstance(fixture, dict):
            return None
        host = fixture.get("host_id")
        if (not isinstance(host, str) or not host.startswith("aether-")
                or not positive_counter(fixture.get("host_incarnation"))
                or type(fixture.get("calibration_requests")) is not int or fixture["calibration_requests"] not in (0, 1)
                or not all(is_sha256(fixture.get(key)) for key in
                           ("requests_sha256", "dialogue_index_sha256", "pending_turns_sha256"))):
            return None
    elif (report.get("fact_clock") != WORKSPACE_FACT_CLOCK
            or not is_sha256(report.get("workspace_commit_trace_sha256"))):
        return None
    if workload == "compile_output" and (
            not all(positive_counter(load.get(key)) for key in ("started_ns", "ended_ns", "output_lines"))
            or not is_sha256(report.get("compile_trace_sha256"))):
        return None

    last, events, identities, latencies = 0, set(), set(), []
    for index, sample in enumerate(samples):
        if not isinstance(sample, dict):
            return None
        key, began, ended, elapsed = (sample.get(name) for name in (
            "event_id", "event_ns", "pixel_observed_ns", "elapsed_upper_bound_ns"))
        if (not isinstance(key, str) or not key or key in events or sample.get("target_ref") != "target"
                or any(type(sample.get(name)) is not int or sample[name] != report["x11_window"]
                       for name in ("focus_before", "focus_after"))
                or not all(type(value) is int for value in (began, ended, elapsed))
                or not last < began < ended or elapsed != ended - began
                or type(sample.get("changed_reference_pixels")) is not int
                or sample["changed_reference_pixels"] < 24
                or type(sample.get("matched_target_pixels")) is not int
                or sample["matched_target_pixels"] != sample["changed_reference_pixels"]
                or "frame" in sample):
            return None
        if cancel:
            if not aether_cancel_sample(sample, fixture, index, last, began, identities):
                return None
        elif not aether_fact_sample(sample, last, began, ended, identities):
            return None
        if workload == "compile_output" and not (
                load["started_ns"] <= sample["workspace_request_started_ns"] <= ended <= load["ended_ns"]):
            return None
        completed = (sample["cancel"]["receipt_read_ns"] if cancel else sample["workspace_fact"]["acknowledged_ns"])
        last = max(ended, completed)
        events.add(key)
        latencies.append(elapsed)
    observed = p95_ns(latencies)
    if type(report.get("p95_upper_bound_ns")) is not int or report["p95_upper_bound_ns"] != observed:
        return None
    return "passed" if observed <= maximum_ms * 1_000_000 else "failed"


def animation_result(scenario, report):
    sample = report.get("animation_sample", {})
    before, after = sample.get("submissions_before"), sample.get("submissions_after")
    start, end = sample.get("started_ns"), sample.get("ended_ns")
    if (sample.get("mode") != ANIMATION_MODES[scenario] or report.get("clock") != "CLOCK_MONOTONIC"
            or sample.get("counter") != "eva_animation_submissions"
            or not all(type(value) is int for value in (before, after, start, end))
            or not 0 < start < end or not 0 <= before <= after):
        return None
    return "passed" if after == before else "failed"


def performance_proof(case, report):
    if report.get("diagnostic") is True:
        return None, {}
    _, app, scenario = case.split(".")
    if scenario == IDLE_CPU and app != "aether":
        return rust_idle_cpu_proof(app, report)
    if report.get("schema") != "eva-candidate-probe/v1":
        return None, {}
    scope = report.get("scope")
    result = None
    if app == "aether" and scenario in AETHER_WEBKIT_LATENCY:
        result = aether_webkit_latency_result(scenario, report) if scope == "native_pixel_timing" else None
    elif scope == "paired_native_performance" and scenario == INPUT_LATENCY:
        result = paired_native_input_result(app, report)
    elif scope == "paired_native_performance" and scenario == IDLE_CPU:
        result = aether_idle_cpu_result(report)
    elif scope == "native_timing" and scenario in NATIVE_LATENCY:
        result = native_latency_result(scenario, report)
    elif scope == "native_pixel_timing" and scenario in NATIVE_LATENCY:
        result = native_pixel_latency_result(app, scenario, report)
    elif scope == "native_animation" and scenario in ANIMATION_MODES:
        result = animation_result(scenario, report)
    if result is None or report.get("cases", {}).get(case) != result:
        return None, {}
    return result, report.get("binary_sha256", {})


def live_timing_proof(role, report):
    row = report.get("roles", {}).get(role)
    if not row:
        return None, {}
    hashes = {"jcompaniond": report.get("daemon_sha256")}
    samples = row.get("samples", [])
    if any(sample.get("passed") is False for sample in samples):
        return "failed", hashes
    requested = report.get("requested_samples_per_role")
    models = {sample.get("model") for sample in samples}
    if (type(requested) is not int or not 3 <= requested <= 5 or len(samples) != requested
            or len(models) != 1 or not all(models)
            or not all(sample.get("passed") is True and sample.get("stream") is True
                       and sample.get("fixture") == "connection" and sample.get("http") == 200
                       and type(sample.get("first_output_text_ms")) is int
                       and type(sample.get("elapsed_ms")) is int
                       and 0 <= sample["first_output_text_ms"] <= sample["elapsed_ms"] for sample in samples)):
        return None, {}
    for field, percentile in (("first_output_text_ms", "first_output_text_ms"),
                              ("elapsed_ms", "transport_complete_ms")):
        values = sorted(sample[field] for sample in samples)
        if row.get(percentile) != {"p50": statistics.median(values), "p95": values[-1]}:
            return None, {}
    return "passed", hashes


def handoff_restart_tests(report):
    count = report.get("tests")
    if "test_cases" not in report:
        return type(count) is int and count == 2
    names = report["test_cases"]
    required = {
        "test_exact_workspace_evidence_survives_gui_loss_until_workspace_crashes",
        "test_wrong_origin_revision_keeps_the_task_unknown",
    }
    return (type(count) is int and isinstance(names, list) and all(isinstance(name, str) for name in names)
            and len(names) == len(set(names)) == count and required.issubset(names))


class Screenshot(NamedTuple):
    source_directory: Path | None
    sha256: str | None
    dimensions: tuple[int, int] | None = None


def is_sha256(value):
    return isinstance(value, str) and len(value) == 64 and all(char in "0123456789abcdef" for char in value)


def gtk_wayland_width(report, width):
    widths = report.get("widths", {})
    row = widths.get(str(width), {}) if isinstance(widths, dict) else None
    if (not isinstance(row, dict) or row.get("result") != "passed" or row.get("output") != "HEADLESS-1"
            or row.get("observed_width") != width
            or row.get("observed_client_width", width) != width
            or row.get("observed_compositor_width", width) != width):
        return None
    # The original probe wrote observed_width only after the exact client and
    # compositor checks, and wrote passed only after the grid was restored.
    before, after = row.get("before", {}), row.get("after", {})
    if (not all(isinstance(grid, dict) and type(grid.get(axis)) is int and grid[axis] > 0
                for grid in (before, after) for axis in ("rows", "columns"))
            or before["rows"] != after["rows"] or row.get("restored", before) != before):
        return None
    x, extent = row.get("editor_x"), row.get("editor_width")
    if type(x) is not int or type(extent) is not int or not (0 <= x and 0 < extent <= width - x):
        return None
    if row.get("layout") == "full" and x < width // 6 and before == after:
        return row
    if (row.get("layout") == "side" and x >= max(width // 2, width - 430) and extent < width // 2
            and 80 <= after["columns"] < before["columns"]):
        return row
    return None


def gtk_wayland_images(case, report):
    _, app, scenario = case.split(".")
    if (app not in {"forge", "anvil"} or report.get("app") != app or report.get("result") != "passed"
            or report.get("native_backend") != "Wayland" or not isinstance(report.get("root"), str)):
        return None
    root = Path(report["root"])
    scales = report.get("output_scales", {})
    if (not root.is_absolute() or not root.name.startswith("eva-native-")
            or not isinstance(scales, dict) or set(scales) != {"HEADLESS-1", "HEADLESS-2"}
            or not all(finite(scale) for scale in scales.values())
            or scales["HEADLESS-1"] not in {1, 1.5, 2} or scales["HEADLESS-2"] != 1):
        return None

    def image(row, filename):
        if not row or row.get("screenshot") != str(root / filename):
            return None
        digest = row.get("screenshot_sha256")
        if "screenshot_sha256" in row and not is_sha256(digest):
            return None
        scale = scales[row["output"]]
        return Screenshot(root, digest, (int(1840 * scale), int(1100 * scale)))

    widths = (360, 720, 1280)
    cases = {f"width_{width}": (width,) for width in widths}
    cases[f"scale_{int(scales['HEADLESS-1'] * 100)}"] = widths
    if scenario in cases:
        images = {f"logical-width-{width}.png": image(gtk_wayland_width(report, width), f"logical-width-{width}.png")
                  for width in cases[scenario]}
        return images if all(images.values()) else None
    if scenario != "multiple_displays":
        return None
    moves = report.get("moves", [])
    if (not isinstance(moves, list) or not all(isinstance(row, dict) for row in moves)
            or [row.get("output") for row in moves] != ["HEADLESS-2", "HEADLESS-1"]):
        return None
    container = report.get("original_container_id")
    if container is not None and (type(container) is not int or container <= 0):
        return None
    images = {}
    for row in moves:
        output = row["output"]
        if (row.get("scale") != scales[output] or row.get("same_host_and_pty") is not True
                or row.get("container_id") != container):
            return None
        filename = f"moved-to-{output}.png"
        images[filename] = image(row, filename)
    return images if all(images.values()) else None


def wayland_geometry(case, report):
    parts = case.split(".")
    return (len(parts) == 3 and parts[0] == "native" and parts[1] in FRONTENDS
            and (parts[2] == "multiple_displays" or parts[2].startswith(("scale_", "width_")))
            and (report.get("native_backend") == "Wayland" or report.get("backend") == "wayland"))


def wayland_outputs(report):
    if isinstance(report.get("outputs"), dict):
        rows = report["outputs"]
    else:
        rows = {row["name"]: row for row in report.get("output_details", [])}
    outputs = {}
    for name, row in rows.items():
        scale = row.get("scale")
        rect, mode = row.get("rect", {}), row.get("current_mode", row.get("mode", {}))
        if not finite(scale) or scale <= 0:
            return {}
        for key in ("width", "height"):
            logical, pixels = rect.get(key), mode.get(key)
            if (type(logical) is not int or type(pixels) is not int or min(logical, pixels) <= 0
                    or abs(logical * scale - pixels) >= scale):
                return {}
        outputs[name] = (scale, (mode["width"], mode["height"]))
    return outputs


def wayland_shots(rows, outputs):
    images = {}
    for row in rows:
        name, digest, output = row.get("screenshot"), row.get("sha256"), row.get("output")
        if (not isinstance(name, str) or Path(name).name != name or not name.endswith(".png")
                or not is_sha256(digest) or name in images or output not in outputs
                or row.get("scale") != outputs[output][0]):
            return {}
        images[name] = Screenshot(None, digest, outputs[output][1])
    return images


def wayland_frontend_images(app, scenario, case, report, outputs):
    if app in {"forge", "anvil"}:
        if report.get("output_scales") != {name: row[0] for name, row in outputs.items()}:
            return {}
        return gtk_wayland_images(case, report) or {}
    if app == "aether":
        shots = report.get("samples", [])
        if (report.get("cases", {}).get(case) != "passed" or report.get("presentation_protocol") != "wp_presentation"
                or report.get("result") != "passed" or report.get("presented_surface_commits", 0) < 3
                or report.get("draft_retained_across_outputs") is not True
                or report.get("final_output_exact_retirement") is not True or len(shots) != 3):
            return {}
        first, moved, returned = shots
        if (first.get("output") != returned.get("output") or first.get("output") == moved.get("output")
                or not isinstance(first.get("native_body_token"), dict)
                or not all(row.get("native_body_token") == first["native_body_token"] for row in shots)
                or [row.get("backing_ratio") for row in shots] != report.get("backing_ratios")):
            return {}
        if (scenario == "multiple_displays" and report.get("two_native_wayland_outputs") is True
                or scenario.startswith("scale_") and any(row.get("scale") == int(scenario[6:]) / 100 for row in shots)):
            return wayland_shots(shots, outputs)
        return {}
    if app not in {"ember", "frost"} or scenario != "multiple_displays" or report.get("host") != app:
        return {}
    moves, window = report.get("moves", []), report.get("window_id")
    grid, draft = report.get("with_card"), report.get("expected_draft")
    if (report.get("passed") is not True or report.get("draft_sent_after_moves") is not True
            or report.get("diagnostic_allow_column_change") is True
            or not isinstance(draft, str) or not draft or report.get("provider_inputs") != [draft]
            or type(window) is not int or window <= 0 or len(moves) != 2
            or not isinstance(grid, list) or len(grid) != 2
            or not all(type(size) is int and size > 0 for size in grid)
            or {row.get("output") for row in moves} != set(outputs) or moves[-1].get("grid") != grid):
        return {}
    for move in moves:
        pty = move.get("kernel_pty_size", {})
        measured = [pty.get("columns"), pty.get("rows")]
        # Native font metrics can change the row count across outputs. The
        # original output restores the grid and every move retains the PTY.
        if (move.get("same_pty") is not True or move.get("window_id") != window
                or move.get("requests_before_send") != 0 or move.get("grid") != measured
                or not all(type(size) is int and size > 0 for size in measured) or measured[0] != grid[0]):
            return {}
    return wayland_shots(moves, outputs)


def wayland_geometry_proof(case, report):
    if not wayland_geometry(case, report) or report.get("diagnostic") is True or report.get("compositor") != "sway":
        return {}, {}
    app = case.split(".")[1]
    hashes, compositor, display = (report.get(key, {}) for key in ("binary_sha256", "compositor_identity", "display"))
    pid, start = compositor.get("pid"), compositor.get("start_ticks")
    ipc = display.get("ipc_socket", "")
    if (not all(is_sha256(hashes.get(name)) for name in (app, "jcompaniond", "sway"))
            or type(pid) is not int or pid <= 1 or type(start) is not int or start <= 0
            or compositor.get("executable_sha256") != hashes["sway"]
            or display.get("client_shell") != "xdg_shell" or not str(display.get("name", "")).startswith("wayland-")
            or not Path(ipc).name.startswith("sway-ipc.") or not ipc.endswith(f".{pid}.sock")):
        return {}, {}
    outputs = wayland_outputs(report)
    scenario = case.split(".")[-1]
    if not outputs or scenario == "multiple_displays" and len(outputs) < 2:
        return {}, {}
    images = wayland_frontend_images(app, scenario, case, report, outputs)
    return ({name: hashes[name] for name in (app, "jcompaniond")}, images) if images else ({}, {})


def graphical_relogin_proved(report):
    if report.get("restart_scope") != "graphical_session" or report.get("old_desktop_stopped") is not True:
        return False
    before, after = report.get("before", {}), report.get("after", {})
    if (not all(stage.get("observer_connected") is True for stage in (before, after))
            or not all(type(before.get(field)) is int and type(after.get(field)) is int
                       and min(before[field], after[field]) > 1 and before[field] != after[field]
                       for field in ("display_pid", "jwm_pid", "coordinator_pid"))
            or not all(isinstance(before.get(field), str) and isinstance(after.get(field), str)
                       and before[field] and after[field] and before[field] != after[field]
                       for field in ("xdg_session", "dbus_address", "wm_instance_id"))):
        return False
    retirement, new = report.get("retirement", {}), report.get("new_body", {})
    old = retirement.get("token", {})
    settled_epoch = retirement.get("journal_epoch")
    receipt = retirement.get("native_receipt", {})
    if (retirement.get("native_window_closed") is not True or retirement.get("durably_retired") is not True
            or retirement.get("phase") not in {"unplaced", "suppressed"}
            or not all(type(receipt.get(field)) is int and receipt[field] > 0 for field in ("serial", "presented_us"))
            or not all(isinstance(token.get(key), str) and token[key]
                       for token in (old, new) for key in ("host_id", "boot_id", "companion_id"))
            or not all(type(epoch) is int for epoch in (old.get("epoch"), settled_epoch, new.get("epoch")))
            or not 0 < old["epoch"] <= settled_epoch < new["epoch"] or old["companion_id"] != new["companion_id"]
            or old["boot_id"] == new["boot_id"] or old["host_id"] == new["host_id"]):
        return False
    if (not is_sha256(report.get("provider_preferences_sha256"))
            or not all(report.get(field, {}).get("cloud_mode") == "local"
                       and report[field].get("local_credential_checked") is True
                       and report[field].get("displayed_summary", "").startswith("Local companion ·")
                       for field in ("provider_before", "provider_after"))):
        return False
    images = {sample.get("label"): sample for sample in report.get("samples", [])}
    required = ("old-body-present", "old-session-retired", "new-body-present", "provider-paused", "provider-persisted")
    if not all(images.get(label, {}).get("screenshot") and is_sha256(images[label].get("sha256")) for label in required):
        return False
    for label, token in (("old-body-present", old), ("new-body-present", new)):
        row = images[label]
        journal = row.get("journal", {})
        if (row.get("visible_body_windows") != ["forge"] or journal.get("phase") != "active"
                or journal.get("possible_body") != token):
            return False
    cleared = images["old-session-retired"]
    return (cleared.get("visible_body_windows") == [] and cleared["journal"].get("possible_body") is None
            and old in cleared["journal"].get("retired_tokens", []))


def graphical_api_proved(report):
    budget, reserved, spent = (report.get(key) for key in (
        "budget_micro_usd", "peak_reserved_micro_usd", "estimated_micro_usd"))
    desktop = report.get("graphical_connection", {})
    samples = report.get("samples", [])
    return (report.get("fixture") == "native_graphical_dialogue_once" and report.get("status") == "passed"
            and desktop.get("observer_connected") is True and desktop.get("wm_instance_id")
            and all(type(desktop.get(key)) is int and desktop[key] > 1 for key in ("jwm_pid", "coordinator_pid"))
            and report.get("credential_source") == "owner_only_file" and report.get("typed_request_count") == 1
            and report.get("typed_reply_status") == "generated" and report.get("graphical_reply_visible") is True
            and report.get("dialogue_turn_id") and is_sha256(report.get("reply_sha256"))
            and all(type(value) is int for value in (budget, reserved, spent))
            and 0 < spent <= budget <= 2000 and 0 < reserved <= budget and report.get("unknown_billing") == 0
            and len(samples) == 1 and samples[0].get("screenshot") and is_sha256(samples[0].get("sha256")))


def responses_cost(tokens, rate):
    return (tokens * rate + 999_999) // 1_000_000


def responses_usage_cost(usage, input_limit):
    if not isinstance(usage, dict) or usage.get("service_tier") != "default":
        return None
    input_tokens, output_tokens, total_tokens = (usage.get(field) for field in (
        "input_tokens", "output_tokens", "total_tokens"))
    cache = {field: usage.get(field) for field in RESPONSES_USAGE_RATES}
    counts = (input_tokens, output_tokens, total_tokens, *cache.values())
    if not all(type(value) is int and value >= 0 for value in counts):
        return None
    ordinary = input_tokens - sum(cache.values())
    reasoning = usage.get("reasoning_tokens")
    if (ordinary < 0 or not 0 < total_tokens == input_tokens + output_tokens
            or input_tokens > input_limit or output_tokens > RESPONSES_OUTPUT_LIMIT
            or (reasoning is not None and not (type(reasoning) is int and 0 <= reasoning <= output_tokens))):
        return None
    return (responses_cost(ordinary, 100_000) + responses_cost(output_tokens, 500_000)
            + sum(responses_cost(cache[field], rate) for field, rate in RESPONSES_USAGE_RATES.items()))


def responses_acceptance_attempt(row, observation, fixture, attempt, cumulative):
    if not isinstance(row, dict) or not isinstance(observation, dict):
        return None
    stream = fixture == "grounded"
    size, elapsed, first_text, http = (row.get(field) for field in (
        "request_bytes", "elapsed_ms", "first_output_text_ms", "http"))
    required = {"fixture": fixture, "attempt": attempt, "model": RESPONSES_MODEL,
                "response_model": RESPONSES_MODEL, "stream": stream, "accounting": "provider_usage"}
    if (any(type(row.get(field)) is not type(value) or row[field] != value for field, value in required.items())
            or not positive_counter(size, 16_384) or not is_sha256(row.get("request_sha256"))
            or type(http) is not int or not 200 <= http < 300 or type(elapsed) is not int or elapsed < 0
            or (stream and not (type(first_text) is int and 0 <= first_text <= elapsed))
            or (not stream and first_text is not None)):
        return None
    response_id = row.get("response_id")
    if (not isinstance(response_id, str) or not response_id.startswith("resp_") or not 5 < len(response_id) <= 128
            or not response_id.isascii() or not all(char.isalnum() or char in "_.-" for char in response_id)):
        return None
    input_limit = size + RESPONSES_INPUT_MARGIN
    # The reservation uses the most expensive input class and a rounding
    # margin for the four possible input classes.
    reserve = responses_cost(input_limit, 250_000) + 3 + responses_cost(RESPONSES_OUTPUT_LIMIT, 500_000)
    amount = responses_usage_cost(row.get("usage"), input_limit)
    if amount is None or not 0 < amount <= reserve:
        return None
    accounting = {"input_upper_tokens": input_limit, "reserved_micro_usd": reserve,
                  "cumulative_reserved_micro_usd": cumulative + reserve, "estimated_micro_usd": amount}
    if any(type(row.get(field)) is not int or row[field] != value for field, value in accounting.items()):
        return None
    observed = {field: row[field] for field in (
        "attempt", "request_bytes", "request_sha256", "response_id", "response_model", "elapsed_ms", "http", "accounting")}
    observed.update(accounting, reported_usage=row["usage"], recomputed_reported_micro_usd=amount)
    if (observation != observed or any(type(observation[field]) is not type(value) for field, value in observed.items())
            or responses_usage_cost(observation["reported_usage"], input_limit) != amount):
        return None
    return reserve, amount


def responses_acceptance_proof(case, report):
    if case not in RESPONSES_ACCEPTANCE_CASES:
        return None, {}
    binary, approval_policy, runtime_policy = (report.get(field) for field in (
        "binary_sha256", "approved_network_policy_sha256", "runtime_network_exact_sha256"))
    budget, started, finished = (report.get(field) for field in (
        "budget_micro_usd", "started_at_unix", "finished_at_unix"))
    policy, fixtures = report.get("proxy_policy"), report.get("cases")
    if (report.get("scope") != "openai_live" or report.get("model") != RESPONSES_MODEL
            or report.get("passed") is not True or report.get("requests_dispatched_unknown") is not False
            or report.get("invoice_verified") is not False or report.get("diagnostic") is True
            or report.get("active_fixture") != "tools" or "stopped" in report or "last_ledger_unreadable" in report
            or not all(is_sha256(value) for value in (binary, report.get("manifest_sha256"), approval_policy, runtime_policy))
            or policy not in ("exact", "managed-loopback") or (policy == "exact" and approval_policy != runtime_policy)
            or not positive_counter(budget, 30_000) or not positive_counter(started)
            or not positive_counter(finished) or finished < started
            or not isinstance(fixtures, list) or len(fixtures) != len(RESPONSES_FIXTURES)):
        return None, {}
    reserves = spend = 0
    requests, response_ids = set(), set()
    for fixture, (name, count) in zip(fixtures, RESPONSES_FIXTURES, strict=True):
        if (not isinstance(fixture, dict) or fixture.get("fixture") != name
                or fixture.get("passed") is not True or fixture.get("accounting_verified") is not True
                or type(fixture.get("exit_code")) is not int or fixture["exit_code"] != 0 or fixture.get("error") is not None):
            return None, {}
        attempts, observations = fixture.get("attempts"), fixture.get("receipt_observations")
        if not all(isinstance(rows, list) and len(rows) == count for rows in (attempts, observations)):
            return None, {}
        fixture_reserve = fixture_spend = 0
        for number, (row, observation) in enumerate(zip(attempts, observations, strict=True), 1):
            accounted = responses_acceptance_attempt(row, observation, name, number, fixture_reserve)
            if accounted is None or row["request_sha256"] in requests or row["response_id"] in response_ids:
                return None, {}
            reserve, amount = accounted
            fixture_reserve += reserve
            fixture_spend += amount
            requests.add(row["request_sha256"])
            response_ids.add(row["response_id"])
        ledger = {"active_reserve_micro_usd": 0, "open_reservations": 0, "unknown_billing": 0,
                  "monthly_spent_micro_usd": fixture_spend, "spent_micro_usd": fixture_spend}
        if fixture.get("ledger") != ledger or any(type(value) is not int for value in fixture["ledger"].values()):
            return None, {}
        reserves += fixture_reserve
        spend += fixture_spend
    totals = {"actual_requests": 6, "accounted_request_count": 6, "unknown_billing": 0,
              "unobserved_reservation_allowance_micro_usd": 0,
              "cumulative_reserved_micro_usd": reserves, "estimated_micro_usd": spend}
    last_ledger = report.get("last_ledger")
    if (last_ledger != fixtures[-1]["ledger"] or any(type(value) is not int for value in last_ledger.values())
            or not 0 < spend <= reserves <= budget
            or any(type(report.get(field)) is not int or report[field] != value for field, value in totals.items())):
        return None, {}
    return "passed", {"jcompaniond": binary}


def positive_counter(value, limit=(1 << 64) - 1):
    return type(value) is int and 0 < value <= limit


def exact_process(identity):
    return (isinstance(identity, dict) and positive_counter(identity.get("pid"), (1 << 31) - 1)
            and identity["pid"] > 1 and positive_counter(identity.get("start_ticks")))


def x11_owner_loss_images(report):
    samples = report.get("native_samples")
    dimensions = report.get("screenshot_dimensions")
    if (not isinstance(samples, list) or not all(isinstance(row, dict) for row in samples)
            or tuple(row.get("stage") for row in samples) != AETHER_X11_LOSS_STAGES
            or not isinstance(dimensions, list) or len(dimensions) != 2
            or not all(positive_counter(value, 8192) for value in dimensions)):
        return {}
    images = {}
    for sample in samples:
        name, checksum = sample.get("screenshot"), sample.get("sha256")
        if (not isinstance(name, str) or Path(name).name != name or not name.endswith(".png")
                or name in images or not is_sha256(checksum)):
            return {}
        images[name] = Screenshot(None, checksum, tuple(dimensions))
    initial, absent, cleared, successor = (sample["sha256"] for sample in samples)
    if {initial, successor} & {absent, cleared}:
        return {}
    return images


def x11_owner_loss_proof(report):
    cases, binaries = report.get("cases"), report.get("binary_sha256")
    if (report.get("schema") != "eva-candidate-probe/v1" or report.get("scope") != "native_desktop"
            or not isinstance(cases, dict) or cases.get(AETHER_X11_LOSS_CASE) != "passed"
            or not isinstance(binaries, dict)
            or report.get("backend") != "x11" or report.get("compositor") != "jwm"
            or not x11_owner_loss_images(report)):
        return None, {}
    hashes = {target: binaries.get(target) for target in AETHER_X11_LOSS_TARGETS}
    if not all(is_sha256(checksum) for checksum in hashes.values()):
        return None, {}

    x11 = report.get("private_x11")
    if not isinstance(x11, dict):
        return None, {}
    xserver, sway = x11.get("xwayland"), x11.get("sway")
    glx = x11.get("extensions_and_swap", {})
    display = x11.get("display")
    observer, owner, successor = (report.get(key) for key in ("live_observer", "original_owner", "successor_owner"))
    if (not isinstance(glx, dict) or not isinstance(display, str)
            or not display.startswith(":") or not display[1:].isascii()
            or not display[1:].isdecimal()
            or not all(exact_process(identity) for identity in (xserver, sway, observer, owner, successor))
            or not all(positive_counter(identity.get("x11_window"), (1 << 32) - 1)
                       for identity in (owner, successor))
            or not all(is_sha256(identity.get("executable_sha256")) for identity in (xserver, sway))
            or observer.get("executable_sha256") != hashes["jwm"]
            or not all(glx.get(extension) is True for extension in ("xres", "tfp", "oml", "direct"))
            or not isinstance(glx.get("gl_renderer"), str) or not glx["gl_renderer"].strip()
            or not all(positive_counter(glx.get(key), (1 << 63) - 1) for key in ("submitted_sbc", "completed_sbc"))
            or glx["completed_sbc"] < glx["submitted_sbc"]):
        return None, {}
    old_daemon, new_daemon = (report.get(key) for key in ("old_daemon_pid", "restarted_daemon_pid"))
    if (not all(positive_counter(pid, (1 << 31) - 1) and pid > 1 for pid in (old_daemon, new_daemon))
            or len({old_daemon, new_daemon, *(row["pid"] for row in (xserver, sway, observer, owner, successor))}) != 7):
        return None, {}

    old, new = report.get("original_token", {}), report.get("successor_token", {})
    if (not isinstance(old, dict) or not isinstance(new, dict)
            or not all(isinstance(token.get(key), str) and token[key]
                for token in (old, new) for key in ("companion_id", "host_id", "boot_id"))
            or not all(token["host_id"].startswith("aether-") and token.get("surface_id") == "eva-overlay"
                       and positive_counter(token.get("epoch")) and positive_counter(token.get("incarnation"))
                       for token in (old, new))
            or old["companion_id"] != new["companion_id"] or old["boot_id"] == new["boot_id"]
            or old["host_id"] == new["host_id"]):
        return None, {}

    journals = [sample.get("journal") for sample in report["native_samples"]]
    if (not all(isinstance(journal, dict) and isinstance(journal.get("retired_tokens"), list)
                and journal.get("companion_id") == old["companion_id"] for journal in journals)):
        return None, {}
    before, offline, cleared, after = journals
    receipt = report.get("native_loss_receipt")
    if not isinstance(receipt, dict):
        return None, {}
    binding, successor_binding = receipt.get("binding"), after.get("x11_loss_binding")
    if not isinstance(binding, dict) or not isinstance(successor_binding, dict):
        return None, {}
    session = binding.get("session_id")
    if (not isinstance(session, str) or not session or any(row.get("session_id") != session for row in journals)
            or tuple(row.get("phase") for row in journals) != ("active", "active", "unplaced", "active")
            or any("possible_body" not in row for row in journals)
            or tuple(row["possible_body"] for row in journals) != (old, old, None, new)
            or tuple(row.get("boot_id") for row in journals) != (old["boot_id"], old["boot_id"], new["boot_id"], new["boot_id"])
            or not positive_counter(cleared.get("epoch")) or not old["epoch"] <= cleared["epoch"] < new["epoch"]
            or tuple(row.get("epoch") for row in (before, offline, after)) != (old["epoch"], old["epoch"], new["epoch"])
            or any(old in row["retired_tokens"] for row in (before, offline))
            or any(row["retired_tokens"].count(old) != 1 or new in row["retired_tokens"] for row in (cleared, after))
            or before.get("x11_loss_binding") != binding or offline.get("x11_loss_binding") != binding
            or cleared.get("x11_loss_binding") is not None
            or any(row.get("last_x11_loss_receipt") != receipt for row in (cleared, after))
            or any(row.get("last_x11_loss_receipt") == receipt for row in (before, offline))):
        return None, {}

    for native, token, process in ((binding, old, owner), (successor_binding, new, successor)):
        if (native.get("version") != "v1" or native.get("token") != token or native.get("session_id") != session
                or not isinstance(native.get("binding_id"), str) or not native["binding_id"]
                or not all(positive_counter(native.get(key)) for key in (
                    "window_generation", "route_generation", "enrollment_serial", "owner_start_ticks"))
                or not all(positive_counter(native.get(key), (1 << 32) - 1) for key in ("root_xid", "window_xid"))
                or native["root_xid"] == native["window_xid"]
                or (native.get("owner_pid"), native.get("owner_start_ticks"), native["window_xid"])
                != (process["pid"], process["start_ticks"], process.get("x11_window"))):
            return None, {}
    native_observer, server_generation = binding.get("observer_generation"), binding.get("server_generation")
    observer_prefix = f'{observer["pid"]}:{observer["start_ticks"]}:'
    server_suffix = f':{xserver["pid"]}:{xserver["start_ticks"]}'
    nonce = native_observer.removeprefix(observer_prefix) if isinstance(native_observer, str) else ""
    if (native_observer != observer_prefix + nonce or len(nonce) != 32
            or any(char not in "0123456789abcdef" for char in nonce)
            or not isinstance(server_generation, str) or not server_generation.endswith(server_suffix)
            or any(binding.get(key) != successor_binding.get(key) for key in (
                "observer_generation", "server_generation", "root_xid"))
            or binding["binding_id"] == successor_binding["binding_id"]
            or binding["window_generation"] >= successor_binding["window_generation"]
            or binding["route_generation"] >= successor_binding["route_generation"]):
        return None, {}
    server_boot = server_generation.removesuffix(server_suffix)
    try:
        if str(uuid.UUID(server_boot)) != server_boot:
            return None, {}
    except ValueError:
        return None, {}
    serials = [binding["enrollment_serial"], *(receipt.get(key) for key in (
        "destroy_serial", "purge_serial", "frame_serial")), successor_binding["enrollment_serial"]]
    swap = [receipt.get(key) for key in ("submitted_sbc", "completed_sbc")]
    if (not all(positive_counter(value) for value in serials) or serials != sorted(set(serials))
            or not all(positive_counter(value, (1 << 63) - 1) for value in swap) or swap[0] > swap[1]):
        return None, {}
    return "passed", hashes


def proof_for(case, report):
    if report.get("schema") == RESPONSES_ACCEPTANCE_SCHEMA:
        return responses_acceptance_proof(case, report)
    if case == AETHER_X11_LOSS_CASE:
        return x11_owner_loss_proof(report)
    if case == AETHER_DEBIAN_CASE:
        if (report.get("case") != "INSTALL.LINUX.DEB.001"
                or not all(report.get(check) is True for check in (
                    "clean_install", "upgraded", "rolled_back", "terminfo_restored"))):
            return None, {}
        binaries = report.get("candidate_binaries_sha256", {})
        return "passed", {app: binaries.get(PRIMARY_BINARIES[app]) for app in ("aether", "aether-bridge")}
    if case == DAEMON_MEMORY_CASE:
        return daemon_memory_proof(report)
    if case.startswith("performance."):
        return performance_proof(case, report)
    if case.startswith("api.") and case.endswith("_latency_p50_p95"):
        if report.get("schema") != 1 or report.get("scope") != "Real Responses fixed strict connection fixture":
            return None, {}
        return live_timing_proof(case.split(".")[1].removesuffix("_latency_p50_p95"), report)
    if wayland_geometry(case, report):
        hashes, images = wayland_geometry_proof(case, report)
        return ("passed", hashes) if images else (None, {})
    if report.get("schema") == "eva-candidate-probe/v1":
        required_scope = {"api": "openai_live", "native": "native_desktop", "ipc": "local_ipc"}[case.split(".")[0]]
        if report.get("scope") != required_scope:
            return None, {}
        result = report.get("cases", {}).get(case)
        if case == "api.graphical_startup" and result == "passed" and not graphical_api_proved(report):
            return None, {}
        if (result == "passed" and case == "native.desktop_restart_connection_and_body"
                and not graphical_relogin_proved(report)):
            return None, {}
        if case == "native.five_hosts_unique_body_and_frozen_owner" and result == "passed":
            order = report.get("visiting_order", [])
            if (len(order) != len(FRONTENDS) + 1 or set(order[:-1]) != set(FRONTENDS) or order[0] != order[-1]
                    or report.get("freeze_blocked") is not True or report.get("window_manager") != "jwm"
                    or report.get("presentation_protocol") != "_NET_WM_FRAME_TIMINGS" or not report.get("samples")):
                return None, {}
        return result, report.get("binary_sha256", {})
    if (case == "ipc.handoff_restart_unknown_or_bound" and report.get("schema") == 1
            and report.get("scope", "").startswith("Run the coordinator and real session host together")
            and handoff_restart_tests(report) and isinstance(report.get("passed"), bool)):
        return "passed" if report["passed"] else "failed", {
            "jcompaniond": report.get("daemon_sha256"), "jterm-sessiond": report.get("workspace_sha256"),
        }
    # The existing Aether X11 harness reports direct observations instead of
    # a case map. Its named fields grant only the exact tested dimensions.
    if case.startswith("native.aether.") and report.get("backend") == "x11":
        scenario = case.rsplit(".", 1)[1]
        passed = report.get("result") == "passed"
        observations = {
            "ime_and_focus": report.get("native_ime_preedit_enter_preserved") is True
            and report.get("escape_and_draft_restore") is True,
            "validated_presentation": report.get("presentation_protocol") == "_NET_WM_FRAME_TIMINGS",
        }
        if scenario.startswith("width_"):
            observations[scenario] = int(scenario.removeprefix("width_")) in report.get("logical_widths", [])
        if scenario.startswith("scale_"):
            observations[scenario] = report.get("device_pixel_ratio") == int(scenario.removeprefix("scale_")) / 100
        if observations.get(scenario) and passed:
            return "passed", {"aether": report.get("binary_sha256"),
                              "jcompaniond": report.get("daemon_sha256"), "jwm": report.get("jwm_sha256")}
    return None, {}


def screenshot_specs(case, report):
    if case == AETHER_X11_LOSS_CASE:
        return x11_owner_loss_images(report)
    if wayland_geometry(case, report):
        return wayland_geometry_proof(case, report)[1]
    pixel = report.get("scope") == "native_pixel_timing"
    region = report.get("region", {})
    dimensions = (region["width"], region["height"]) if pixel else None
    if pixel:
        references = report.get("references", {})
        names = {"baseline", "target"}
        if report.get("baseline_mode") == "per_sample" and not aether_webkit_scenario(case):
            names.add("target_hover")
        if set(references) != names:
            raise ValueError("pixel timing evidence lacks the required visible states")
        native_samples = report.get("native_samples", [])
        samples = [*references.values(), *native_samples]
        if report.get("baseline_mode") == "per_sample":
            samples.extend({"screenshot": row["closed_screenshot"], "sha256": row["closed_sha256"]}
                           for row in native_samples)
    else:
        samples = report.get("samples", [])
    images = {}
    for sample in samples:
        filename = sample.get("screenshot")
        if filename is None and not pixel:
            continue
        if (not isinstance(filename, str) or Path(filename).name != filename
                or not filename.endswith(".png") or filename in images):
            raise ValueError("screenshot evidence requires distinct local PNG names")
        if not is_sha256(sample.get("sha256")):
            raise ValueError("screenshot evidence requires a valid SHA-256")
        images[filename] = Screenshot(None, sample["sha256"], dimensions)
    return images


def image_matches(path, expected):
    if expected.sha256 is not None and SHA256(path) != expected.sha256:
        return False
    if expected.dimensions is None:
        return True
    with path.open("rb") as image:
        header = image.read(24)
    return (len(header) == 24 and header[:16] == b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
            and struct.unpack(">II", header[16:]) == expected.dimensions)


def x11_owner_loss_png(path):
    # The common image check already matched IHDR, dimensions and file hash.
    # Check every retained chunk so a matching truncated header is insufficient.
    with path.open("rb") as picture:
        picture.seek(8)
        has_pixels = False
        while len(header := picture.read(8)) == 8:
            length, kind = struct.unpack(">I4s", header)
            remaining, checksum = length, zlib.crc32(kind)
            while remaining:
                chunk = picture.read(min(remaining, 1 << 20))
                if not chunk:
                    return False
                checksum = zlib.crc32(chunk, checksum)
                remaining -= len(chunk)
            if picture.read(4) != struct.pack(">I", checksum):
                return False
            has_pixels |= kind == b"IDAT" and length > 0
            if kind == b"IEND":
                return has_pixels and length == 0 and not picture.read(1)
        return False


def pixel_witness_matches(directory, report):
    try:
        from PIL import Image
    except ImportError as error:
        raise ValueError("Pillow is required to verify physical pixel evidence") from error

    def pixels(row):
        path = (directory / row["screenshot"]).resolve()
        if path.parent != directory.resolve():
            raise ValueError("pixel evidence escapes the report directory")
        with Image.open(path) as picture:
            return list(picture.convert("RGB").getdata())

    baseline = pixels(report["references"]["baseline"])
    targets = {name: pixels(row) for name, row in report["references"].items() if name != "baseline"}
    if any(len(baseline) != len(target) or baseline == target for target in targets.values()):
        return False
    for sample in report["native_samples"]:
        target = targets.get(sample.get("target_ref", "target"))
        if target is None:
            return False
        if report.get("baseline_mode") == "per_sample":
            baseline = pixels({"screenshot": sample["closed_screenshot"]})
        changed = [index for index, (before, after) in enumerate(zip(baseline, target)) if before != after]
        observed = pixels(sample)
        if (len(observed) != len(target) or len(baseline) != len(target) or len(changed) < 24
                or sample["changed_reference_pixels"] != len(changed)
                or sum(observed[index] == target[index] for index in changed) != sample["matched_target_pixels"]):
            return False
    return True


def workspace_trace_matches(path, report):
    if (path.is_symlink() or not path.is_file() or path.stat().st_size > 128 * 1024
            or SHA256(path) != report["workspace_commit_trace_sha256"]):
        return False
    events = []
    for line in path.read_text().splitlines(keepends=True):
        if line.startswith(WORKSPACE_COMMIT_PREFIX) and line.endswith("\n"):
            events.append(json.loads(line.removeprefix(WORKSPACE_COMMIT_PREFIX)))
    return all(events.count(sample["workspace_fact"]["host_commit"]) == 1
               for sample in report["native_samples"])


def aether_webkit_scenario(case):
    prefix = "performance.aether."
    scenario = case.removeprefix(prefix)
    return scenario if case.startswith(prefix) and scenario in AETHER_WEBKIT_LATENCY else None


def aether_webkit_sidecars(report):
    if report["event_kind"] == "cancel":
        fixture = report["cancel_fixture"]
        return {
            "fixture_requests": ("provider-fixture-requests.jsonl", fixture["requests_sha256"]),
            "dialogue_index": ("dialogue-index.json", fixture["dialogue_index_sha256"]),
            "pending_turns": ("pending-turns.jsonl", fixture["pending_turns_sha256"]),
        }
    if report["workload"]["kind"] == "compile_output":
        return {"compile_load": ("compile-load.json", report["compile_trace_sha256"])}
    return {}


def aether_cancel_sidecars_match(directory, report):
    fixture = report["cancel_fixture"]
    lines = (directory / "provider-fixture-requests.jsonl").read_bytes().splitlines()
    index = json.loads((directory / "dialogue-index.json").read_text())
    rows = index.get("turns", [])
    pending = (directory / "pending-turns.jsonl").read_text().splitlines()
    expected = 20 + fixture["calibration_requests"]
    if (type(index.get("schema")) is not int or index["schema"] != 1
            or len(lines) != expected or len(rows) != expected or len(pending) != 20):
        return False

    def has_identity(entry):
        publisher, origin = entry.get("publisher", {}), entry.get("origin", {})
        return (entry.get("route") == "text_responses" and publisher.get("source_id") == fixture["host_id"]
                and publisher.get("host_incarnation") == fixture["host_incarnation"]
                and origin.get("kind") == "text" and origin.get("value", {}).get("host_id") == fixture["host_id"])

    seen = set()
    boot = rows[0].get("boot_id")
    for row in rows:
        entry = row.get("entry", {})
        turn = row.get("turn_id")
        if (not isinstance(turn, str) or turn in seen or not has_identity(entry)
                or not isinstance(boot, str) or not boot or row.get("boot_id") != boot
                or row.get("recovered_after_restart") is not False or not positive_counter(row.get("created_at_ms"))
                or entry.get("end") != "interrupted" or entry.get("generated") is not False
                or entry.get("displayed") is not False or entry.get("interrupted") is not True
                or entry.get("finished") is not True):
            return False
        seen.add(turn)
    prompts = set()
    for sample, item in zip(report["native_samples"], pending, strict=True):
        event = sample["cancel"]
        snapshot = json.loads(item)
        pending_row = snapshot["row"]
        entry = pending_row["entry"]
        index = event["request_index"]
        final_row, line = rows[index], lines[index]
        request = json.loads(line)
        prompt = event["prompt_sha256"]
        user_texts = (content["text"]
                      for message in request["input"] if message.get("role") == "user"
                      for content in message["content"]
                      if content.get("type") == "input_text")
        if (final_row["turn_id"] != event["turn_id"]
                or hashlib.sha256(line).hexdigest() != event["request_sha256"]
                or prompt in prompts
                or sum(hashlib.sha256(text.encode("utf-8")).hexdigest() == prompt for text in user_texts) != 1
                or snapshot.get("observed_ns") != event["pending_observed_ns"]
                or any(pending_row.get(key) != final_row[key] for key in ("turn_id", "created_at_ms", "boot_id"))
                or pending_row.get("recovered_after_restart") is not False or not has_identity(entry)
                or entry["origin"] != final_row["entry"]["origin"] or entry.get("end") is not None
                or any(entry.get(flag) is not False for flag in ("generated", "displayed", "interrupted", "finished"))):
            return False
        prompts.add(prompt)
    return True


def aether_webkit_sidecars_match(directory, report):
    for filename, checksum in aether_webkit_sidecars(report).values():
        path = directory / filename
        if (path.is_symlink() or not path.is_file() or path.stat().st_size > 1024 * 1024
                or SHA256(path) != checksum):
            return False
    try:
        if report["event_kind"] == "cancel":
            return aether_cancel_sidecars_match(directory, report)
        if report["workload"]["kind"] == "compile_output":
            return json.loads((directory / "compile-load.json").read_text()) == report["workload"]
    except (KeyError, IndexError, TypeError, AttributeError, ValueError):
        return False
    return True


def aether_webkit_builds_match(builds, hashes, profiles):
    return all(builds.get(target, {}).get("result") == "passed"
               and builds[target].get("action") == "build"
               and builds[target].get("receipt", {}).get("path") == f"builds/{target}/{variant}/receipt.json"
               and builds[target].get("binaries", {}).get(PRIMARY_BINARIES[target], {}).get("sha256") == hashes.get(target)
               for target, variant in profiles.items())


def responses_production_build_matches(build, digest):
    return (build.get("result") == "passed" and build.get("action") == "build"
            and build.get("receipt", {}).get("path") == "builds/jcompaniond/production/receipt.json"
            and build.get("binaries", {}).get("jcompaniond", {}).get("sha256") == digest)


def x11_owner_loss_builds_match(builds, hashes):
    for target in AETHER_X11_LOSS_TARGETS:
        build = builds[target]
        binary = build.get("binaries", {}).get(PRIMARY_BINARIES[target], {})
        if (build.get("result") != "passed" or build.get("action") != "build"
                or build.get("receipt", {}).get("path") != f"builds/{target}/production/receipt.json"
                or binary.get("sha256") != hashes.get(target)):
            return False
    return True


def register_case(directory, case, report_file):
    candidate = load_candidate(directory)
    report_bytes = report_file.read_bytes()
    report = json.loads(report_bytes)
    outcome, hashes = proof_for(case, report)
    if outcome not in {"passed", "failed"}:
        raise ValueError(f"the report does not contain the exact observation for {case}")
    if report.get("schema") == RESPONSES_ACCEPTANCE_SCHEMA:
        build = verify_build(directory, "jcompaniond", candidate, "production")
        if not responses_production_build_matches(build, hashes["jcompaniond"]):
            raise ValueError("approval-bound Responses must use the exact production coordinator")
    if case == AETHER_X11_LOSS_CASE:
        builds = {target: verify_build(directory, target, candidate, "production")
                  for target in AETHER_X11_LOSS_TARGETS}
        if not x11_owner_loss_builds_match(builds, hashes):
            raise ValueError("permanent X11 owner loss requires all three exact production build receipts")
    aether_webkit = aether_webkit_scenario(case)
    original_folder = report_file.resolve().parent
    if aether_webkit:
        profiles = aether_webkit_profiles(aether_webkit)
        builds = {target: verify_build(directory, target, candidate, profile) for target, profile in profiles.items()}
        if not aether_webkit_builds_match(builds, hashes, profiles):
            raise ValueError("Aether WebKit timing requires the exact build receipts and daemon variant")
        if not aether_webkit_sidecars_match(original_folder, report):
            raise ValueError("Aether WebKit native timing sidecars are absent or do not prove their events")
    preserved = directory / "evidence" / "raw" / case / "report.json"
    preserved.parent.mkdir(parents=True, exist_ok=True)
    screenshots = []
    workspace_trace = None
    if (report.get("scope") == "native_timing" or aether_webkit) and "workspace_commit_trace_sha256" in report:
        original = (original_folder if aether_webkit else Path(report["archive"])) / "workspace.log"
        if not workspace_trace_matches(original, report):
            raise ValueError("the archived Workspace commit trace did not match the typed samples")
        retained = preserved.with_name("workspace.log")
        temp = retained.with_suffix(".next")
        shutil.copyfile(original, temp)
        if not workspace_trace_matches(temp, report):
            raise ValueError("the private Workspace commit trace changed while it was being preserved")
        temp.replace(retained)
        workspace_trace = artifact(directory, retained)
    sidecars = {}
    if aether_webkit:
        for key, (name, checksum) in aether_webkit_sidecars(report).items():
            path = preserved.with_name(name)
            temp = path.with_suffix(".next")
            shutil.copyfile(original_folder / name, temp)
            if SHA256(temp) != checksum:
                raise ValueError("Aether WebKit timing sidecar changed while preserving it")
            temp.replace(path)
            sidecars[key] = artifact(directory, path)
        if not aether_webkit_sidecars_match(preserved.parent, report):
            raise ValueError("The retained Aether WebKit sidecars do not match the measured event")
    images = screenshot_specs(case, report)
    if report.get("scope") == "native_pixel_timing" and not pixel_witness_matches(report_file.resolve().parent, report):
        raise ValueError("physical pixels did not confirm the target state")
    for filename, expected in images.items():
        originals = (expected.source_directory or report_file.resolve().parent).resolve()
        original = (originals / filename).resolve()
        if original.parent != originals:
            raise ValueError("screenshot escapes the original report directory")
        path = preserved.with_name(filename)
        copy = path.with_suffix(".next")
        shutil.copyfile(original, copy)
        if not image_matches(copy, expected):
            raise ValueError(f"screenshot hash or physical dimensions did not match: {filename}")
        if (case == AETHER_X11_LOSS_CASE or aether_webkit) and not x11_owner_loss_png(copy):
            raise ValueError(f"native X11 screenshot is incomplete or invalid: {filename}")
        copy.replace(path)
        screenshots.append(artifact(directory, path))
    temp = preserved.with_suffix(".next")
    temp.write_bytes(report_bytes)
    temp.replace(preserved)
    saved = directory / "evidence" / f"{case}.json"
    observation = {"schema": "eva-candidate-observation/v1", "case": case,
                   "result": outcome, "report": artifact(directory, preserved),
                   "screenshots": screenshots, "binary_sha256": hashes}
    if workspace_trace:
        observation["workspace_commit_trace"] = workspace_trace
    if sidecars:
        observation["aether_webkit_sidecars"] = sidecars
    save_json(saved, observation)
    return saved


def verify_case(directory, case, required, builds):
    path = directory / "evidence" / f"{case}.json"
    if not path.is_file():
        return {"result": "unaccepted", "reason": "no exact case evidence"}
    observation = json.loads(path.read_text())
    files = {target: {item["sha256"] for item in builds[target].get("binaries", {}).values()}
             for target in required}
    row = {"evidence": artifact(directory, path), "result": "failed"}
    if (observation.get("schema") != "eva-candidate-observation/v1" or observation.get("case") != case
            or observation.get("result") not in {"passed", "failed"}
            or not artifact_matches(directory, observation["report"])):
        return {**row, "reason": "case or preserved report is invalid"}
    row["report"] = observation["report"]
    hashes = observation.get("binary_sha256", {})
    raw_path = directory / observation["report"]["path"]
    raw = json.loads(raw_path.read_text())
    if proof_for(case, raw) != (observation["result"], hashes):
        return {**row, "reason": "the preserved report does not contain this exact observation"}
    if (raw.get("schema") == RESPONSES_ACCEPTANCE_SCHEMA
            and not responses_production_build_matches(builds["jcompaniond"], hashes["jcompaniond"])):
        return {**row, "result": "unaccepted", "reason": "approval-bound Responses requires the exact production coordinator"}
    if aether_webkit := aether_webkit_scenario(case):
        if not aether_webkit_builds_match(builds, hashes, aether_webkit_profiles(aether_webkit)):
            return {**row, "result": "unaccepted", "reason": "Aether WebKit timing used the wrong build or daemon variant"}
        sides = observation.get("aether_webkit_sidecars", {})
        expected_sidecars = aether_webkit_sidecars(raw)
        if (set(sides) != set(expected_sidecars)
                or any(sides[key]["path"] != str(raw_path.with_name(name).relative_to(directory))
                       or not artifact_matches(directory, sides[key])
                       for key, (name, _) in expected_sidecars.items())
                or not aether_webkit_sidecars_match(raw_path.parent, raw)):
            return {**row, "reason": "the preserved Aether WebKit sidecars are invalid"}
        if sides:
            row["aether_webkit_sidecars"] = sides
    if "workspace_commit_trace_sha256" in raw:
        trace = observation.get("workspace_commit_trace")
        if (not trace or not artifact_matches(directory, trace)
                or not workspace_trace_matches(directory / trace["path"], raw)):
            return {**row, "reason": "the preserved Workspace commit trace is invalid"}
        row["workspace_commit_trace"] = trace
    if wayland_geometry(case, raw):
        files.pop("jwm", None)
        row["wayland_compositor"] = raw["compositor_identity"]
    screenshots = observation.get("screenshots", [])
    expected = {str(raw_path.with_name(name).relative_to(directory)): spec
                for name, spec in screenshot_specs(case, raw).items()}
    if ({item["path"] for item in screenshots} != set(expected) or len(screenshots) != len(expected)
            or not all(artifact_matches(directory, item)
                       and image_matches(directory / item["path"], expected[item["path"]]) for item in screenshots)):
        return {**row, "reason": "sampled screenshots are missing or changed"}
    if raw.get("scope") == "native_pixel_timing" and not pixel_witness_matches(raw_path.parent, raw):
        return {**row, "reason": "physical pixels did not confirm the target state"}
    if case == AETHER_X11_LOSS_CASE or aether_webkit:
        if not all(x11_owner_loss_png(directory / item["path"]) for item in screenshots):
            return {**row, "reason": "native X11 screenshots are incomplete or invalid"}
    if case == AETHER_X11_LOSS_CASE:
        if not x11_owner_loss_builds_match(builds, hashes):
            return {**row, "result": "unaccepted", "reason": "case did not use all three exact production build receipts"}
    if screenshots:
        row["screenshots"] = screenshots
    if any(hashes.get(target) not in choices for target, choices in files.items()):
        return {**row, "result": "unaccepted", "reason": "case did not use the exact candidate executables"}
    if observation["result"] != "passed":
        return {**row, "reason": "the acceptance test failed"}
    if case == AETHER_DEBIAN_CASE:
        packages = {}
        for version, key in (("historical", "previous_package_sha256"), ("production", "candidate_package_sha256")):
            archives = (directory / "packages" / "aether" / version).glob("*.deb")
            match = next((entry for path in archives if (entry := artifact(directory, path))["sha256"] == raw.get(key)), None)
            if match is None:
                return {**row, "reason": f"the {version} Debian archive is missing or changed"}
            packages[version] = match
        row["packages"] = packages
    return {**row, "result": "passed"}


def verify(directory, live_root=None):
    candidate = load_candidate(directory)
    drift = []
    if live_root:
        for name, row in candidate["sources"].items():
            if live_source(live_root / name) != (row["production_head"], {key: row[key] for key in ("files", "sha256")}):
                drift.append(name)
    def verify_row(check, *args):
        try:
            return check(directory, *args)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            return {"result": "failed", "reason": f"Malformed row evidence: {error}"}
    builds = {variant: {target: verify_row(verify_build, target, candidate, variant)
                         for target in (*TARGETS, *SUPPORT_BINARIES)} for variant in VARIANTS}
    cases = {}
    for case, required in sorted(required_cases().items()):
        fixture_daemon = ((case.startswith("native.") and case not in {
                              "native.desktop_restart_connection_and_body", AETHER_X11_LOSS_CASE})
                          or case == DAEMON_MEMORY_CASE or case.endswith(".cancel_local_feedback_p95_at_most_100ms"))
        profiles = {target: "fixture" if target == "jcompaniond" and (case.startswith("ipc.") or fixture_daemon)
                    else "production"
                    for target in required}
        selected_builds = {target: builds[variant][target] for target, variant in profiles.items()}
        row = verify_row(verify_case, case, required, selected_builds)
        if "wayland_compositor" in row:
            profiles.pop("jwm", None)
        cases[case] = {**row, "artifact_profiles": profiles}
    result = {**candidate, "live_sources_checked": live_root is not None, "live_source_drift": drift,
              "builds": builds, "acceptance_matrix": cases,
              "accepted": not drift and all(row["result"] == "passed" for row in [*builds["production"].values(), *cases.values()])}
    save_json(directory / "joint-release.json", result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="operation", required=True)
    capture = sub.add_parser("freeze", help="copy and hash the current working trees")
    capture.add_argument("directory", type=Path)
    capture.add_argument("--root", type=Path, default=SCRIPTS.parents[1])
    compile_parser = sub.add_parser("build", help="record one compile from the frozen sources")
    compile_parser.add_argument("directory", type=Path)
    compile_parser.add_argument("project", choices=(*TARGETS, *SUPPORT_BINARIES))
    compile_parser.add_argument("--action", choices=("check", "build"), default="check")
    compile_parser.add_argument("--variant", choices=VARIANTS, default="development")
    cache_parser = compile_parser.add_mutually_exclusive_group()
    cache_parser.add_argument("--target-cache", type=Path, help="scratch root for isolated per-candidate Cargo targets")
    cache_parser.add_argument("--disposable-target", action="store_true",
                              help="preserve checked executables and receipts, then remove this build's scratch cache")
    compile_parser.add_argument("--jobs", type=int, default=2)
    verify_parser = sub.add_parser("verify", help="write the joint release result and apply the evidence gate")
    verify_parser.add_argument("directory", type=Path)
    verify_parser.add_argument("--live-root", type=Path, help="also fail if the original working trees have drifted")
    evidence_parser = sub.add_parser("record-case", help="preserve one exact structured scenario observation")
    evidence_parser.add_argument("directory", type=Path)
    evidence_parser.add_argument("case", choices=sorted(required_cases()))
    evidence_parser.add_argument("report", type=Path)
    args = parser.parse_args()
    directory = args.directory.resolve()
    if args.operation == "freeze":
        manifest = freeze(args.root.resolve(), directory)
        print(manifest["candidate_sha256"])
        return 0
    if args.operation == "build":
        if args.disposable_target:
            with tempfile.TemporaryDirectory(prefix="cargo-target-", dir=directory) as scratch:
                return build(directory, args.project, args.action, args.jobs, args.variant, Path(scratch))["exit_code"]
        target_cache = args.target_cache.resolve() if args.target_cache else directory / "targets"
        if target_cache.is_relative_to(directory / "source"):
            parser.error("the target cache must be outside the frozen source directory")
        return build(directory, args.project, args.action, args.jobs, args.variant, target_cache)["exit_code"]
    if args.operation == "record-case":
        print(register_case(directory, args.case, args.report))
        return 0
    result = verify(directory, args.live_root.resolve() if args.live_root else None)
    print(directory / "joint-release.json")
    return int(not result["accepted"])


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
