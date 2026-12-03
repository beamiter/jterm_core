#!/usr/bin/env python3
"""Evidence-producing Eva draft gate. No credentials or current desktop are used.

The IPC matrix, compiled adapter tests, and real GUI restart probe are different
evidence scopes. None is silently substituted for another, and zero tests fail.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import time
import tomllib

APPS = ("anvil", "forge", "ember", "frost", "aether")
ROOT = Path(__file__).resolve().parents[3]
SCHEMA = "jterm-family-eva-draft/v1"
CASES = {
    "test_exact_workspace_evidence_survives_gui_loss_until_workspace_crashes",
    "test_wrong_origin_revision_keeps_the_task_unknown",
    "test_draft_recovers_when_gui_and_daemon_exit_before_created_receipt",
    "test_worktree_without_persisted_draft_stays_unknown_after_crash",
    "test_created_draft_recovers_after_host_loss_and_coordinator_restart",
    "test_duplicate_operation_rolls_back_registration_and_replays_read_only",
    "test_draft_queries_reject_other_project_origin_revision_and_operation",
    "test_real_validation_settles_the_same_handoff_after_review",
}
REPOSITORIES = (*APPS, "jcompanion", "jterm_core")
HASH = re.compile(r"[0-9a-f]{64}")
COMMIT = re.compile(r"[0-9a-f]{40}")
FROST_COMPATIBILITY_TEST = (
    "eva_handoff_tests::eva_handoff_opens_an_ordinary_visible_draft_and_closing_abandons_it_once")
RECOVERY_FEATURE = "eva-handoff-recovery"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_json(path):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, f"duplicate JSON key: {key}")
            result[key] = value
        return result
    return json.loads(Path(path).read_text(), object_pairs_hook=unique)


def digest(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def identity(repo, app):
    manifest = repo / ("src-tauri/Cargo.toml" if app == "aether" else "Cargo.toml")
    lock = manifest.with_name("Cargo.lock")
    data = tomllib.loads(lock.read_text())
    core = sorted({item["source"] for item in data["package"]
                   if item["name"] == "jterm_core" and "source" in item})
    return {"commit": git(repo, "rev-parse", "HEAD"),
            "dirty": bool(git(repo, "status", "--porcelain", "--untracked-files=no")),
            "manifest_sha256": digest(manifest), "lock_sha256": digest(lock),
            "locked_core_sources": core}


def validate_identity(value, name):
    require(isinstance(value, dict), f"{name}: absent source identity")
    require(isinstance(value.get("commit"), str) and COMMIT.fullmatch(value["commit"]),
            f"{name}: source commit is not a full SHA")
    require(value.get("dirty") is False, f"{name}: dirty source cannot pass acceptance")
    for key in ("manifest_sha256", "lock_sha256"):
        require(isinstance(value.get(key), str) and HASH.fullmatch(value[key]),
                f"{name}: invalid {key}")
    sources = value.get("locked_core_sources")
    require(isinstance(sources, list) and all(isinstance(source, str) for source in sources),
            f"{name}: invalid locked core sources")
    require(len(sources) == len(set(sources)), f"{name}: duplicate locked core source")
    if name in APPS:
        require(len(sources) == 1 and re.search(r"#[0-9a-f]{40}$", sources[0]),
                f"{name}: expected one exact locked core revision")


def load_inputs(path):
    require(path is not None, "Frozen --inputs are required for acceptance")
    inputs = read_json(path)
    require(isinstance(inputs, dict) and inputs.get("schema") == SCHEMA,
            "invalid frozen input schema")
    repos = inputs.get("repositories")
    require(isinstance(repos, dict) and set(repos) == set(REPOSITORIES),
            "frozen inputs must identify all seven repositories")
    for name, value in repos.items():
        validate_identity(value, name)
    auxiliary = inputs.get("auxiliary", {})
    require(isinstance(auxiliary, dict) and set(auxiliary) <= {"jsh", "jwm"}, "unknown auxiliary source")
    for name, value in auxiliary.items():
        validate_identity(value, name)
    return inputs


def validate_sources(record, expected, inputs):
    require(isinstance(record, dict) and set(record) == set(expected),
            "missing or foreign source identity")
    for name in expected:
        validate_identity(record[name], name)
        require(record[name] == inputs["repositories"][name],
                f"{name}: evidence differs from frozen inputs")


def artifact(report_path, reference, key="path"):
    require(isinstance(reference, dict), "missing artifact reference")
    name, expected = reference.get(key), reference.get("sha256")
    require(isinstance(name, str) and name and not Path(name).is_absolute()
            and ".." not in Path(name).parts, "artifact must use a bounded relative path")
    require(isinstance(expected, str) and HASH.fullmatch(expected), "missing artifact digest")
    parent = Path(report_path).resolve().parent
    path = (parent / name).resolve()
    require(path.is_relative_to(parent) and path.is_file(), "missing or escaped artifact")
    require(digest(path) == expected, f"artifact changed: {name}")
    return path


def execution_log(report_path, execution):
    require(isinstance(execution, dict) and type(execution.get("exit_code")) is int
            and execution["exit_code"] == 0 and execution.get("error") is None,
            "execution did not finish successfully")
    return artifact(report_path, execution, "log")


def run(command, cwd, log, *, env=None, timeout=1800, stderr_log=None):
    """Retain the whole real exit log; never infer success from a source scan."""
    started = time.monotonic()
    log.parent.mkdir(parents=True, exist_ok=True)
    if stderr_log is not None:
        require(stderr_log.resolve() != log.resolve(), "stdout and stderr logs must be separate")
        stderr_log.parent.mkdir(parents=True, exist_ok=True)
    code, error = None, None
    with log.open("w") as output, (stderr_log.open("w") if stderr_log is not None
                                  else contextlib.nullcontext(subprocess.STDOUT)) as errors:
        output.write(json.dumps({"argv": list(map(str, command)), "cwd": str(cwd)}) + "\n")
        output.flush()
        try:
            result = subprocess.run(list(map(str, command)), cwd=cwd, env=env,
                                    stdout=output, stderr=errors, timeout=timeout)
            code = result.returncode
        except (OSError, subprocess.TimeoutExpired) as exc:
            error = str(exc)
            output.write(error + "\n")
    execution = {"exit_code": code, "error": error, "seconds": round(time.monotonic()-started, 3),
                 "log": log.name, "sha256": digest(log)}
    if stderr_log is not None:
        execution["stderr"] = {"path": stderr_log.name, "sha256": digest(stderr_log)}
    return execution


def rust_result(log, minimum, required=()):
    text = log.read_text()
    text = re.sub(r"\x1b\[[0-9;]*m", "", text)
    matches = re.findall(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;", text, re.M)
    passed = sum(int(row[1]) for row in matches)
    if (not matches or passed < minimum
            or len(matches) != len(re.findall(r"^test result:", text, re.M))
            or any(row[0] != "ok" or int(row[2]) or int(row[3]) for row in matches)):
        raise ValueError(f"expected at least {minimum} executed tests with no ignored/failed cases; got {matches}")
    names = re.findall(r"^test ([\w:]+) \.\.\. ok$", text, re.M)
    require(set(required).issubset(names), "required named adapter cases did not execute")
    require(len(names) == len(set(names)), "duplicate named tests in execution log")
    return passed


def adapter_result(log, app, recovery):
    if app == "frost" and not recovery:
        # This exact test re-executes itself with an isolated HOME/XDG profile.
        # Child and parent each print one successful result; count one logical
        # case while retaining both executions. All other cases keep the normal
        # duplicate-name rejection in rust_result.
        text = re.sub(r"\x1b\[[0-9;]*m", "", log.read_text())
        named = f"test {FROST_COMPATIBILITY_TEST} ... ok"
        names = re.findall(r"^test (?!result:).*$", text, re.M)
        require(names == [named, named], "Frost compatibility requires exactly its parent and child named results")
        summaries = re.findall(r"^test result:.*$", text, re.M)
        summary = (r"test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; "
                   r"\d+ filtered out; finished in \d+\.\d+s")
        require(len(summaries) == 2 and all(re.fullmatch(summary, row) for row in summaries),
                "Frost compatibility requires exactly two successful one-test summaries")
        events = re.findall(r"^(?:running \d+ tests?|test (?!result:).+|test result:.*)$", text, re.M)
        require(events == ["running 1 test", "running 1 test", named, summaries[0], named, summaries[1]],
                "Frost compatibility lacks the complete nested parent/child execution")
        return {"tests": 1, "test_executions": 2}
    _, minimum = adapter_commands(app, recovery)
    count = rust_result(log, minimum, adapter_tests(app, recovery))
    return {"tests": count, "test_executions": count}


def check_ipc(record, app):
    if (not isinstance(record, dict) or record.get("app") != app or record.get("passed") is not True
            or type(record.get("tests")) is not int or record["tests"] != len(CASES)):
        raise ValueError(f"{app}: missing, foreign, or unsuccessful IPC execution")
    require(record.get("schema") == 1 and record.get("failures") == [], "failed or unknown IPC report")
    require(record.get("acceptance_layer") == "shared_workspace_coordinator_contract",
            "IPC acceptance scope differs")
    draft_command = "SaveNativeDraft" if app == "aether" else "SaveEvaDraft"
    require(record.get("draft_command") == draft_command, "wrong app draft contract")
    names = record.get("test_cases")
    require(isinstance(names, list) and all(isinstance(name, str) for name in names),
            "IPC test names must be a list")
    if set(names) != CASES or len(names) != len(CASES):
        raise ValueError(f"{app}: incomplete or duplicate named process cases")
    rows = record.get("observations", [])
    require(isinstance(rows, list) and all(isinstance(row, dict) for row in rows),
            "IPC observations must be objects")
    if len(rows) != len(CASES) or {row.get("test") for row in rows} != CASES:
        raise ValueError(f"{app}: missing observed provider counters")
    for row in rows:
        require(row.get("draft_command") == draft_command, "observed wrong app draft contract")
        namespace = row.get("namespace", "")
        require(isinstance(namespace, str) and (
            namespace == "aether:workspace-native" if app == "aether" else
            namespace.startswith(f"{app}:/") and namespace.endswith(f"/{app}/config.toml")),
            "foreign app storage namespace")
        if (row.get("app") != app or type(row.get("provider_requests_before_recovery")) is not int
                or row["provider_requests_before_recovery"] != 1):
            raise ValueError(f"{app}: foreign observation or unmeasured provider baseline")
        if (type(row.get("provider_requests_after_recovery")) is not int
                or row["provider_requests_after_recovery"] != 1):
            raise ValueError(f"{app}: recovery invoked the simulated provider again")
        expected = 1 if row["test"] in {
            "test_exact_workspace_evidence_survives_gui_loss_until_workspace_crashes",
            "test_wrong_origin_revision_keeps_the_task_unknown",
            "test_real_validation_settles_the_same_handoff_after_review",
        } else 0
        if (type(row.get("task_provider_starts")) is not int
                or type(row.get("expected_task_provider_starts")) is not int
                or row["task_provider_starts"] != expected or row["expected_task_provider_starts"] != expected):
            raise ValueError(f"{app}: unexpected task start count")
    if record.get("gui_processes") is not False or record.get("real_provider_requests") is not False:
        raise ValueError("IPC fixtures must identify their actual scope")


def freeze(args):
    repos = {name: identity(args.family_root / name, name)
             for name in REPOSITORIES}
    auxiliary = ({"jsh": identity(args.shell_source, "jsh")}
                 if getattr(args, "shell_source", None) is not None else {})
    if getattr(args, "wm_source", None) is not None:
        auxiliary["jwm"] = identity(args.wm_source, "jwm")
    if any(row["dirty"] for row in (*repos.values(), *auxiliary.values())) and not args.allow_dirty:
        raise ValueError("Commit source changes before freezing acceptance inputs")
    frozen = {"schema": SCHEMA, "repositories": repos}
    if auxiliary:
        frozen["auxiliary"] = auxiliary
    write(args.output, frozen)
    return 0


def check_source(repo, app, inputs):
    current = identity(repo, app)
    if current["dirty"]:
        raise ValueError(f"{app}: tracked source drift before execution")
    if inputs and current != load_inputs(inputs)["repositories"][app]:
        raise ValueError(f"{app}: source differs from frozen inputs")
    return current


def ipc(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    family_root = args.family_root.resolve()
    coordinator = family_root / "jcompanion"
    sources = {name: check_source(family_root / name, name, args.inputs)
               for name in REPOSITORIES}
    report = {"schema": SCHEMA, "kind": "ipc", "sources": sources,
              "scope": "real coordinator/sessiond processes; synthetic host peers; no GUI",
              "driver_sha256": digest(__file__), "hosts": {}, "passed": False,
              "inputs_sha256": digest(args.inputs) if args.inputs else None,
              "binary_sha256": {"jcompaniond": digest(args.daemon), "jterm-sessiond": digest(args.workspace)}}
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("OPENAI_", "ANTHROPIC_", "EVA_COMPANION_"))
           and key not in {"SSH_CONNECTION", "SSH_TTY", "CLAUDE_CODE_OAUTH_TOKEN", "KIMI_API_KEY"}}
    env["XDG_SESSION_ID"] = "eva-fault-test"
    for app in APPS:
        receipt = out / f"{app}-ipc.json"
        command = [sys.executable, coordinator / "tests/handoff_workspace_recovery.py", "--app", app,
                   "--binary", args.daemon.resolve(), "--workspace-binary", args.workspace.resolve(),
                   "--report", receipt]
        execution = run(command, coordinator, out / f"{app}-ipc.log", env=env, timeout=240)
        row = {"execution": execution, "passed": False}
        try:
            if execution["exit_code"] != 0:
                raise ValueError("process suite did not exit successfully")
            raw = read_json(receipt)
            check_ipc(raw, app)
            require(raw.get("daemon_sha256") == report["binary_sha256"]["jcompaniond"]
                    and raw.get("workspace_sha256") == report["binary_sha256"]["jterm-sessiond"],
                    "IPC evidence came from different binaries")
            row.update(passed=True, report=receipt.name, sha256=digest(receipt))
        except (ValueError, OSError, KeyError, TypeError) as exc:
            row["error"] = str(exc)
        report["hosts"][app] = row
        write(out / "ipc.json", report)
    report["sources_after"] = {name: check_source(family_root / name, name, args.inputs)
                               for name in REPOSITORIES}
    report["passed"] = (sources == report["sources_after"]
                        and all(row["passed"] for row in report["hosts"].values()))
    write(out / "ipc.json", report)
    print(json.dumps({"passed": report["passed"], "report": str(out / "ipc.json")}))
    return int(not report["passed"])


def recovery_is_default(features):
    return RECOVERY_FEATURE in features.get("default", [])


def adapter_feature_args(app, recovery, default_recovery_enabled):
    if recovery:
        return [] if default_recovery_enabled else ["--features", RECOVERY_FEATURE]
    if app in {"anvil", "forge"}:
        return ["--no-default-features", "--features", "shared-terminal"]
    return ["--no-default-features"]


def adapter_commands(app, recovery, default_recovery_enabled=False):
    feature = adapter_feature_args(app, recovery, default_recovery_enabled)
    if app in {"anvil", "forge"}:
        case = ("eva_draft_pending_save_requires_its_own_completion" if recovery else
                "agent_management_v3_composer_creates_only_an_explicit_draft")
        selector = ["--bin", "anvil"] if app == "anvil" else ["--lib"]
        return (["env", "GDK_BACKEND=x11", "GSK_RENDERER=cairo", "GTK_A11Y=none",
                 "LIBGL_ALWAYS_SOFTWARE=1", "NO_AT_BRIDGE=1",
                 "dbus-run-session", "--", "xvfb-run", "-a", sys.executable,
                 "tools/vte-oracle/run.py", "test", "--locked", *selector, *feature,
                 "agent_task_ui::task_composer::tests::" + case, "--", "--exact", "--ignored",
                 "--test-threads=1"], 1)
    if app == "ember":
        case = "eva_saved_draft_" if recovery else (
            "app::tasks::management_v2_tests::eva_handoff_is_an_ordinary_unsent_draft_and_is_abandoned_once")
        return (["cargo", "test", "--locked", "-p", "ember", "--bin", "ember", *feature, case,
                 "--", "--nocapture", *([] if recovery else ["--exact"])], 2 if recovery else 1)
    if app == "frost":
        case = "eva_saved_draft_tests" if recovery else FROST_COMPATIBILITY_TEST
        return (["cargo", "test", "--locked", "--bin", "frost", *feature, case,
                 "--", "--nocapture", *([] if recovery else ["--exact"])], 2 if recovery else 1)
    return (["cargo", "test", "--locked", "--manifest-path", "src-tauri/Cargo.toml", *feature,
             "agent_workspace::native_tasks::tests::", "--", "--nocapture"], 4 if recovery else 3)


def adapter_tests(app, recovery):
    if app in {"anvil", "forge"}:
        return {"agent_task_ui::task_composer::tests::" + (
            "eva_draft_pending_save_requires_its_own_completion" if recovery else
            "agent_management_v3_composer_creates_only_an_explicit_draft")}
    if app == "ember":
        prefix = "app::tasks::management_v2_tests::"
        return {prefix + name for name in (
            ("eva_saved_draft_failure_preserves_fields_and_old_reply_cannot_settle_retry",
             "eva_saved_draft_pending_and_success_keep_start_explicit_and_receipt_once") if recovery else
            ("eva_handoff_is_an_ordinary_unsent_draft_and_is_abandoned_once",))}
    if app == "frost":
        return ({"agent_task_ui::eva_saved_draft_tests::" + name for name in (
            "failure_preserves_fields_and_old_reply_cannot_settle_retry",
            "pending_guards_edits_and_success_can_report_created_only_once")} if recovery else
            {FROST_COMPATIBILITY_TEST})
    names = {"ordinary_draft_without_eva_origin_reaches_native_admission",
             "consent_and_exact_view_precede_any_native_host_command",
             "task_acceptance_requires_a_matching_result_receipt_from_this_view"}
    if recovery:
        names.add("eva_draft_rejects_invalid_origin_before_host_or_worktree")
    return {"agent_workspace::native_tasks::tests::" + name for name in names}


def graph_proof(graph, root_id):
    packages = {package["id"]: package for package in graph["packages"]}
    nodes = {node["id"]: node for node in graph["resolve"]["nodes"]}
    require(root_id in packages and root_id in nodes, "root package missing from cargo graph")
    reachable, pending = set(), [root_id]
    while pending:
        node = pending.pop()
        if node in reachable:
            continue
        require(node in nodes, "unresolved dependency in cargo graph")
        reachable.add(node)
        pending.extend(dependency["pkg"] for dependency in nodes[node].get("deps", []))
    core = [{key: packages[node].get(key) for key in ("id", "version", "source")}
            for node in sorted(reachable) if packages[node]["name"] == "jterm_core"]
    require(len(core) == 1, "root must resolve exactly one reachable jterm_core package")
    return sorted(nodes[root_id]["features"]), core


def adapter(args):
    out, repo = args.output.resolve(), args.repo.resolve()
    out.mkdir(parents=True, exist_ok=True)
    source = check_source(repo, args.app, args.inputs)
    manifest = repo / ("src-tauri/Cargo.toml" if args.app == "aether" else "Cargo.toml")
    default_recovery_enabled = recovery_is_default(tomllib.loads(manifest.read_text())["features"])
    record = {"schema": SCHEMA, "kind": "adapter", "app": args.app, "source": source,
              "driver_sha256": digest(__file__), "variants": {}, "passed": False,
              "inputs_sha256": digest(args.inputs) if args.inputs else None,
              "default_recovery_enabled": default_recovery_enabled,
              "scope": "production composer/outcome code; GTK widgets for anvil/forge; no GUI crash"}
    for variant in ("compatibility", "recovery"):
        row = {"passed": False}
        recovery = variant == "recovery"
        feature = adapter_feature_args(args.app, recovery, default_recovery_enabled)
        try:
            metadata = subprocess.check_output([
                "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform",
                "x86_64-unknown-linux-gnu", "--manifest-path", str(manifest), *feature], cwd=repo, text=True)
            graph = json.loads(metadata)
            root = next(package for package in graph["packages"]
                        if Path(package["manifest_path"]).resolve() == manifest.resolve())
            features, core = graph_proof(graph, root["id"])
            validate_adapter_features(args.app, recovery, root, features, default_recovery_enabled)
            require([package["source"] for package in core] == source["locked_core_sources"],
                    "resolved core differs from frozen lock")
            metadata_file = out / f"{args.app}-{variant}-metadata.json"
            write(metadata_file, graph)
            row["metadata"] = {"path": metadata_file.name, "sha256": digest(metadata_file)}
            row["root_package_id"], row["root_manifest_path"] = root["id"], root["manifest_path"]
            row["root_features"], row["resolved_core"] = features, core
            command, _ = adapter_commands(args.app, recovery, default_recovery_enabled)
            # Native libraries write directly to stderr while libtest is midway
            # through a named stdout result. Preserve both streams separately.
            execution = run(command, repo, out / f"{args.app}-{variant}.log", timeout=2700,
                            stderr_log=out / f"{args.app}-{variant}-stderr.log")
            row["execution"] = execution
            if execution["exit_code"] != 0:
                raise ValueError("compiled adapter test failed")
            row.update(adapter_result(out / execution["log"], args.app, recovery))
            row["passed"] = True
        except (ValueError, OSError, KeyError, TypeError, StopIteration, subprocess.SubprocessError) as exc:
            row["error"] = str(exc)
        record["variants"][variant] = row
        write(out / f"{args.app}-adapter.json", record)
    record["source_after"] = check_source(repo, args.app, args.inputs)
    record["passed"] = (source == record["source_after"]
                        and all(row["passed"] for row in record["variants"].values()))
    write(out / f"{args.app}-adapter.json", record)
    print(json.dumps({"app": args.app, "passed": record["passed"], "report": str(out / f"{args.app}-adapter.json")}))
    return int(not record["passed"])


def validate_header(record, kind, inputs_path, app=None):
    require(record.get("schema") == SCHEMA and record.get("kind") == kind, "wrong evidence schema/kind")
    require(record.get("passed") is True, "evidence reports an unsuccessful run")
    require(app is None or record.get("app") == app, "foreign app evidence")
    require(record.get("inputs_sha256") == digest(inputs_path), "evidence uses different frozen inputs")
    driver = Path(__file__).with_name("native.py") if kind == "native" else Path(__file__)
    require(record.get("driver_sha256") == digest(driver), "evidence uses a different acceptance driver")


def validate_ipc_report(path, record, app, inputs, inputs_path):
    validate_header(record, "ipc", inputs_path)
    validate_sources(record.get("sources"), REPOSITORIES, inputs)
    require(record.get("sources_after") == record["sources"], "source changed during IPC execution")
    require(isinstance(record.get("hosts"), dict) and set(record["hosts"]) == set(APPS),
            "IPC matrix must contain exactly five apps")
    binaries = record.get("binary_sha256")
    require(isinstance(binaries, dict) and set(binaries) == {"jcompaniond", "jterm-sessiond"}
            and all(isinstance(value, str) and HASH.fullmatch(value) for value in binaries.values()),
            "IPC binary identities are missing")
    row = record["hosts"][app]
    require(row.get("passed") is True, "host IPC run did not pass")
    log = execution_log(path, row.get("execution"))
    raw_path = artifact(path, row, "report")
    raw = read_json(raw_path)
    check_ipc(raw, app)
    require(raw.get("daemon_sha256") == binaries["jcompaniond"]
            and raw.get("workspace_sha256") == binaries["jterm-sessiond"], "IPC binary identity mismatch")
    text = log.read_text()
    names = re.findall(r"^(test_\w+)\s+\([^)]*\)\s+\.\.\. ok$", text, re.M)
    require(len(names) == len(CASES) and set(names) == CASES, "IPC log lacks the eight successful named cases")
    require(re.findall(r"^Ran (\d+) tests? in ", text, re.M) == [str(len(CASES))]
            and len(re.findall(r"^OK$", text, re.M)) == 1, "IPC log did not complete the full suite")


def validate_adapter_features(app, recovery, root, features, default_recovery_enabled):
    require(recovery_is_default(root["features"]) == default_recovery_enabled,
            "adapter manifest recovery default differs from the report")
    require((RECOVERY_FEATURE in features) == recovery, "wrong root recovery feature")
    if not recovery:
        require("default" not in features, "compatibility adapter resolved default features")
    elif default_recovery_enabled:
        require("default" in features, "production recovery adapter did not resolve default features")
    if app in {"anvil", "forge"}:
        require("shared-terminal" in features, "GTK adapter did not resolve the shared renderer")


def validate_adapter_report(path, record, app, inputs, inputs_path):
    validate_header(record, "adapter", inputs_path, app)
    validate_sources({app: record.get("source")}, (app,), inputs)
    require(record.get("source_after") == record["source"], "source changed during adapter execution")
    default_recovery_enabled = record.get("default_recovery_enabled")
    require(type(default_recovery_enabled) is bool, "adapter report lacks a recovery default")
    variants = record.get("variants")
    require(isinstance(variants, dict) and set(variants) == {"compatibility", "recovery"},
            "missing or additional adapter build variant")
    for variant, row in variants.items():
        require(row.get("passed") is True, f"{variant}: adapter run did not pass")
        log = execution_log(path, row.get("execution"))
        stderr = artifact(path, row["execution"].get("stderr"))
        require(stderr != log, "adapter stderr must be separate from stdout")
        metadata = read_json(artifact(path, row.get("metadata")))
        features, core = graph_proof(metadata, row.get("root_package_id"))
        roots = [package for package in metadata["packages"] if package["id"] == row["root_package_id"]]
        require(len(roots) == 1 and roots[0]["manifest_path"] == row.get("root_manifest_path"),
                "adapter root manifest identity differs")
        require(row.get("root_features") == features and row.get("resolved_core") == core,
                "adapter feature/core claims differ from actual metadata")
        require([package["source"] for package in core] == record["source"]["locked_core_sources"],
                "adapter resolved a different core from the frozen lock")
        recovery = variant == "recovery"
        validate_adapter_features(app, recovery, roots[0], features, default_recovery_enabled)
        for key, count in adapter_result(log, app, recovery).items():
            require(type(row.get(key)) is int and row[key] == count, f"adapter {key} differs from log")
    return default_recovery_enabled


def validate_auxiliary_reports(path, record, inputs):
    """Verify the same downloaded helpers for seeded and actual-creation runs."""
    auxiliary, binaries = inputs.get("auxiliary", {}), record.get("binary_sha256", {})
    require(record.get("auxiliary_sources", {}) == auxiliary
            and record.get("auxiliary_sources_after", {}) == auxiliary,
            "auxiliary sources changed or differ from frozen inputs")
    native = runpy.run_path(str(Path(__file__).with_name("native.py")))
    for name, option in (("jsh", "shell"), ("jwm", "wm")):
        if name not in auxiliary:
            require(name not in binaries and option + "_build_receipt" not in record,
                    f"unfrozen {name} was used by the GUI fixture")
            continue
        build = record.get(option + "_build_receipt", {})
        identity = read_json(artifact(path, build.get("identity_artifact")))
        raw = artifact(path, build)
        require(isinstance(binaries.get(name), str) and HASH.fullmatch(binaries[name])
                and identity.get("schema") == "eva-auxiliary-build/v1"
                and identity.get("source") == build.get("source") == auxiliary[name]
                and identity.get("cargo_sha256") == build["sha256"]
                and identity.get("executable_sha256") == build.get("executable_sha256") == binaries[name],
                f"downloaded {name} is not bound to its original source/build/binary")
        try:
            built = native["auxiliary_build_artifact"](raw, identity.get("executable"), name)
        except RuntimeError as error:
            raise ValueError(str(error)) from error
        require(build.get("target") == name and build.get("features") == built["features"]
                and build.get("package_id") == built["package_id"],
                f"unexpected {name} build feature or package")
    if "jwm" not in auxiliary:
        require("wm_environment" not in record, "unfrozen window-manager environment")
        return
    wm = record.get("wm_environment", {})
    process = wm.get("process", {})
    expected = {"JWM_COMPOSITOR": "1", "JWM_COMPOSITOR_API": "glx", "JWM_X11_FRAME_SYNC": "1",
                "LIBGL_ALWAYS_SOFTWARE": "1"}
    require(wm.get("backend") == "x11rb" and wm.get("compositor") == "glx"
            and wm.get("frame_sync") is True and wm.get("scope") == "private Xvfb"
            and wm.get("environment") == expected and process.get("exe_sha256") == binaries["jwm"]
            and all(type(process.get(key)) is int and process[key] > 0 for key in ("pid", "start_ticks")),
            "native frame feedback lacks a frozen private JWM process")
    config = tomllib.loads(artifact(path, wm.get("configuration")).read_text())
    require(config.get("behavior", {}).get("eva_companion_enabled") is False
            and config.get("behavior", {}).get("compositor") is True
            and config.get("desktop_shell", {}).get("enabled") is False
            and config.get("status_bar", {}).get("show_bar") is False
            and config.get("status_bar", {}).get("name") == "/bin/false",
            "private JWM config enabled an additional Eva client or desktop helper")
    supported = artifact(path, wm.get("supported")).read_text()
    require({"_NET_WM_FRAME_DRAWN", "_NET_WM_FRAME_TIMINGS"} <= set(supported.replace(",", " ").split()),
            "private JWM did not advertise native frame feedback")


def validate_gtk_draft_observations(path, record, saved, original, reopened):
    observations = record.get("ui_observations", {})
    require(set(observations) == {"original", "reopened"}, "missing native GTK draft observations")
    for instance, process in (("original", original), ("reopened", reopened)):
        observation = observations[instance]
        require(observation.get("workspace_id") == saved["id"]
                and observation.get("visible_title") == saved["task"].get("title")
                and observation.get("start_action_visible") is True
                and observation.get("start_action_invoked") is False,
                "GTK did not observe the exact saved draft and its uninvoked Start control")
        index = artifact(path, observation.get("capture_evidence"))
        capture = read_json(index)
        require(capture.get("schema") == "owned-client-root-crop/v1", "unknown GTK draft capture")
        matches = [match for match in capture["matches"] if match.get("label") == saved["task"]["title"]]
        frames = capture["frames"]
        require(len(matches) == 1 and type(matches[0].get("frame")) is int
                and 0 <= matches[0]["frame"] < len(frames), "missing exact GTK draft row capture")
        frame = frames[matches[0]["frame"]]
        require(frame.get("window") == str(process["xid"])
                and frame.get("pid_before") == frame.get("pid_after") == str(process["pid"]),
                "GTK draft row capture has a foreign GUI owner")
        for key in ("xwininfo", "root", "client"):
            artifact(index, frame.get(key))


def validate_native_report(path, record, app, inputs, inputs_path):
    validate_header(record, "native", inputs_path, app)
    validate_sources({app: record.get("source")}, (app,), inputs)
    validate_sources(record.get("sources"), ("jcompanion", "jterm_core"), inputs)
    require(record.get("source_after") == record["source"]
            and record.get("sources_after") == record["sources"], "source changed during GUI execution")
    require(record.get("variant") == "recovery"
            and record.get("acceptance_layer") == "seeded_native_gui_restart", "unknown native acceptance scope")
    log = execution_log(path, record.get("execution"))
    events = [json.loads(line) for line in log.read_text().splitlines()]
    require([event.get("stage") for event in events] == [
        "inputs", "original_open", "crashed", "reopened", "provider_final", "completed"],
        "native execution trace is incomplete")
    require(events[-1].get("passed") is True, "native trace did not finish successfully")
    require(events[0].get("source") == record["source"] and events[0].get("sources") == record["sources"],
            "native trace source identity differs")
    clocks = [event.get("monotonic_ns") for event in events]
    require(all(type(value) is int and value > 0 for value in clocks)
            and all(a < b for a, b in zip(clocks, clocks[1:])), "native trace order is invalid")
    binaries = record.get("binary_sha256", {})
    require(all(isinstance(binaries.get(name), str) and HASH.fullmatch(binaries[name])
                for name in (app, "jcompaniond", "jterm-sessiond")), "native binary identity missing")
    validate_auxiliary_reports(path, record, inputs)
    build = record.get("build_receipt", {})
    messages = [json.loads(line) for line in artifact(path, build).read_text().splitlines() if line.strip()]
    target = "tauri-terminal-lab" if app == "aether" else app
    built = [message for message in messages if message.get("reason") == "compiler-artifact"
             and message.get("package_id") == build.get("package_id")
             and message.get("target", {}).get("name") == target
             and "bin" in message.get("target", {}).get("kind", [])
             and message.get("executable") and message.get("profile", {}).get("test") is False]
    require(len(built) == 1 and build.get("target") == target
            and build.get("features") == built[0].get("features")
            and "eva-handoff-recovery" in built[0]["features"]
            and build.get("executable_sha256") == binaries[app]
            and [message.get("success") for message in messages if message.get("reason") == "build-finished"] == [True],
            "native GUI lacks a successful recovery-enabled binary build receipt")
    original, reopened = record.get("original_gui", {}), record.get("reopened_gui", {})
    for process in (original, reopened):
        require(process.get("exe_sha256") == binaries[app]
                and all(type(process.get(key)) is int and process[key] > 0 for key in ("pid", "start_ticks"))
                and bool(process.get("xid")), "GUI process identity is incomplete")
    require(original["pid"] != reopened["pid"] and original["start_ticks"] != reopened["start_ticks"],
            "GUI process was not replaced")
    crash = record.get("crash", {})
    require(crash.get("signal") == "SIGKILL" and crash.get("pidfd_exit_observed") is True
            and crash.get("pid") == original["pid"] and crash.get("start_ticks") == original["start_ticks"],
            "native crash did not identify the original process")
    require(events[1].get("gui") == original and events[3].get("gui") == reopened
            and all(events[2].get(key) == value for key, value in crash.items()),
            "native trace process evidence differs")
    counts = {"coordinator_requests": 0, "task_provider_starts": 0}
    observed = record.get("provider_counts", {})
    require(set(observed) == {"before", "after"} and all(value == counts for value in observed.values())
            and all(type(number) is int for value in observed.values() for number in value.values()),
            "native recovery invoked a provider or did not measure it")
    require(all(events[index].get("counts") == counts for index in (1, 3, 4)), "native trace provider counters differ")
    config = record.get("provider_configuration", {})
    stored_config = read_json(artifact(path, config))
    require(config.get("real_provider_requests") is False and config.get("fixture_transport_requested") is True
            and stored_config.get("enabled") is False and stored_config.get("max_requests_per_session") == 0,
            "native provider configuration was not disabled and isolated")
    receipts = record.get("workspace_receipts", {})
    require(set(receipts) == {"saved", "original_open", "reopened"}, "missing native workspace observation")
    snapshots = []
    for name in ("saved", "original_open", "reopened"):
        value = receipts[name]
        require(isinstance(value, dict) and value.get("control") is None and "snapshot" in value,
                "workspace observer unexpectedly acquired control")
        snapshots.append(value["snapshot"])
    saved = snapshots[0]
    require(isinstance(saved.get("task", {}).get("eva_handoff"), dict), "native draft lost Eva provenance")
    for snapshot in snapshots:
        require(snapshot.get("id") == saved.get("id") and bool(snapshot.get("id"))
                and snapshot.get("incarnation") == saved.get("incarnation") and bool(snapshot.get("incarnation"))
                and snapshot.get("task") == saved.get("task") and snapshot["task"].get("status") == "created",
                "native restart changed the persisted draft association or status")
        require(all(snapshot.get(key) is False for key in ("live", "preparing", "ownership_locked", "interrupted"))
                and snapshot.get("saved_draft") is (app == "aether"), "native restart launched or interrupted a draft")
    sequences = [snapshot.get("sequence") for snapshot in snapshots]
    require(all(type(value) is int and value > 0 for value in sequences)
            and sequences == sorted(sequences), "native workspace sequence regressed")
    require(type(record.get("catalog_count")) is int and record["catalog_count"] == 1,
            "native restart duplicated or lost the task")
    if app in {"anvil", "forge"}:
        validate_gtk_draft_observations(path, record, saved, original, reopened)
    images = record.get("screenshots", [])
    require(len(images) == 2 and {image.get("role") for image in images} == {"before", "after"},
            "both native window observations are required")
    require(len({artifact(path, image) for image in images}) == 2, "native screenshots must be independent files")
    logs = record.get("logs", [])
    require(isinstance(logs, list) and logs, "native service logs are missing")
    for entry in logs:
        artifact(path, entry)


def summarize(args):
    inputs = load_inputs(args.inputs)
    report = {"schema": SCHEMA, "kind": "matrix", "hosts": {}, "passed": False,
              "inputs_sha256": digest(args.inputs), "repositories": inputs["repositories"], "errors": []}
    records = []
    for path in sorted(args.reports.rglob("*.json")):
        try:
            record = read_json(path)
            if isinstance(record, dict) and record.get("schema") == SCHEMA and record.get("kind") in {"ipc", "adapter", "native"}:
                require(record["kind"] == "ipc" or record.get("app") in APPS, f"foreign app report: {path.name}")
                records.append((path, record))
        except (ValueError, OSError) as exc:
            report["errors"].append(f"{path.name}: {exc}")
    for app in APPS:
        row = {"ipc": False, "adapter_compatibility": False, "adapter_recovery": False,
               "native_crash": False, "errors": [], "evidence": {},
               "default_recovery_enabled": False,
               "native_creation_crash_windows": "not_measured_by_seeded_draft_restart"}
        for kind, validator in (("ipc", validate_ipc_report), ("adapter", validate_adapter_report), ("native", validate_native_report)):
            matches = [(path, value) for path, value in records if value.get("kind") == kind
                       and (kind == "ipc" or value.get("app") == app)]
            if kind == "native" and not matches and not args.require_native:
                continue
            try:
                require(len(matches) == 1, f"expected exactly one {kind} report; found {len(matches)}")
                path, record = matches[0]
                accepted_default = validator(path, record, app, inputs, args.inputs)
                row["evidence"][kind] = {"path": str(path.relative_to(args.reports)), "sha256": digest(path)}
                if kind == "adapter":
                    row["adapter_compatibility"] = row["adapter_recovery"] = True
                    row["default_recovery_enabled"] = accepted_default
                else:
                    row["native_crash" if kind == "native" else "ipc"] = True
            except (ValueError, OSError, KeyError, TypeError, AttributeError) as exc:
                row["errors"].append(f"{kind}: {exc}")
        row["component_gate"] = row["ipc"] and row["adapter_compatibility"] and row["adapter_recovery"]
        row["passed"] = row["component_gate"] and not row["errors"] and (row["native_crash"] or not args.require_native)
        report["hosts"][app] = row
    report["passed"] = not report["errors"] and all(row["passed"] for row in report["hosts"].values())
    report["required_scope"] = "component_and_seeded_native_crash" if args.require_native else "component"
    report["full_native_creation_acceptance"] = "not_claimed"
    if getattr(args, "require_creation", False):
        require(args.require_native, "--require-creation also requires --require-native")
        creation = runpy.run_path(str(Path(__file__).with_name("creation") / "validate_creation.py"))
        result = creation["validate_matrix"]([args.reports], args.inputs)
        report["native_creation"] = result
        report["required_scope"] = "component_seeded_and_actual_native_creation"
        report["full_native_creation_acceptance"] = (
            "passed_for_frozen_recovery_binaries_and_both_restart_mode" if result["passed"] else "failed")
        report["native_creation_limits"] = {
            "compatibility_gui_creation_crashes": "not_claimed; compatibility variants have adapter controls",
            "sqlite_mid_transaction_kill": "not_claimed; cuts bracket the real durable Save",
            "all_restart_mode_combinations": "not_claimed; GUI plus coordinator restart is required",
        }
        for app, row in report["hosts"].items():
            row["native_creation_crash"] = result.get("apps", {}).get(app, {}).get("passed") is True
            row["passed"] = row["passed"] and row["native_creation_crash"]
            if row["native_creation_crash"]:
                row["native_creation_crash_windows"] = list(creation["runner"].CASES)
        report["errors"].extend("creation: " + message for message in result["errors"])
        report["passed"] = report["passed"] and result["passed"]
    write(args.output, report)
    print(json.dumps(report, indent=2))
    return int(not report["passed"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    child = sub.add_parser("freeze")
    child.add_argument("--family-root", type=Path, required=True)
    child.add_argument("--output", type=Path, required=True)
    child.add_argument("--allow-dirty", action="store_true")
    child.add_argument("--shell-source", type=Path,
                       help="Freeze the real, AI-disabled jsh auxiliary used by native GUI fixtures")
    child.add_argument("--wm-source", type=Path,
                       help="Freeze the real JWM used for private X11 frame feedback")
    child.set_defaults(action=freeze)
    child = sub.add_parser("ipc")
    for name in ("family-root", "daemon", "workspace", "output"):
        child.add_argument("--" + name, type=Path, required=True)
    child.add_argument("--inputs", type=Path)
    child.set_defaults(action=ipc)
    child = sub.add_parser("adapter")
    child.add_argument("--app", choices=APPS, required=True)
    for name in ("repo", "output"):
        child.add_argument("--" + name, type=Path, required=True)
    child.add_argument("--inputs", type=Path)
    child.set_defaults(action=adapter)
    child = sub.add_parser("summarize")
    child.add_argument("--reports", type=Path, required=True)
    child.add_argument("--output", type=Path, required=True)
    child.add_argument("--inputs", type=Path, required=True)
    child.add_argument("--require-native", action="store_true")
    child.add_argument("--require-creation", action="store_true")
    child.set_defaults(action=summarize)
    args = parser.parse_args()
    try:
        return args.action(args)
    except (ValueError, OSError, KeyError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"acceptance error: {exc}\n")


if __name__ == "__main__":
    raise SystemExit(main())
