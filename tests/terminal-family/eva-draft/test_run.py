#!/usr/bin/env python3
"""Gate regressions using synthetic receipts, never product acceptance evidence."""
import contextlib
import copy
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("eva_draft_gate", Path(__file__).with_name("run.py"))
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)


def frost_compatibility_output():
    # Libtest tail observed in CI run 46598414926, artifact 15466072466:
    # the existing isolated-profile child inherits the parent's stdout.
    name = "eva_handoff_tests::eva_handoff_opens_an_ordinary_visible_draft_and_closing_abandons_it_once"
    summary = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2359 filtered out; finished in 0.46s\n"
    return ("\nrunning 1 test\n\nrunning 1 test\n"
            "[Config] Using default font (no scan): JetBrainsMono Nerd Font Mono\n"
            f"test {name} ... ok\n\n{summary}\n"
            f"test {name} ... ok\n\n{summary}\n")


def ipc_fixture(app):
    command = "SaveNativeDraft" if app == "aether" else "SaveEvaDraft"
    active = {
        "test_exact_workspace_evidence_survives_gui_loss_until_workspace_crashes",
        "test_wrong_origin_revision_keeps_the_task_unknown",
        "test_real_validation_settles_the_same_handoff_after_review",
    }
    return {
        "schema": 1, "app": app, "passed": True, "tests": 8,
        "test_cases": sorted(gate.CASES), "failures": [],
        "acceptance_layer": "shared_workspace_coordinator_contract", "draft_command": command,
        "gui_processes": False, "real_provider_requests": False,
        "daemon_sha256": "a" * 64, "workspace_sha256": "b" * 64,
        "observations": [{
            "test": name, "app": app, "draft_command": command,
            "namespace": "aether:workspace-native" if app == "aether" else f"{app}:/fixture/config/{app}/config.toml",
            "provider_requests_before_recovery": 1, "provider_requests_after_recovery": 1,
            "task_provider_starts": int(name in active), "expected_task_provider_starts": int(name in active),
        } for name in sorted(gate.CASES)],
    }


class Gate(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="eva-draft-gate-unit-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.reports = self.root / "reports"
        self.reports.mkdir()
        self.core_source = "git+https://github.com/beamiter/jterm_core.git?rev=" + "c" * 40 + "#" + "c" * 40
        self.inputs = {"schema": gate.SCHEMA, "repositories": {
            name: {"commit": hashlib.sha1(name.encode()).hexdigest(), "dirty": False,
                   "manifest_sha256": "d" * 64, "lock_sha256": "e" * 64,
                   "locked_core_sources": [self.core_source] if name in gate.APPS else []}
            for name in gate.REPOSITORIES}}
        self.inputs_path = self.root / "inputs.json"
        gate.write(self.inputs_path, self.inputs)

    def store(self, path, content):
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, str):
            path.write_text(content)
        else:
            gate.write(path, content)
        return {"path": path.name, "sha256": gate.digest(path)}

    def header(self, kind, app=None):
        result = {"schema": gate.SCHEMA, "kind": kind, "passed": True,
                  "driver_sha256": gate.digest(Path(gate.__file__).with_name("native.py") if kind == "native" else gate.__file__),
                  "inputs_sha256": gate.digest(self.inputs_path)}
        if app:
            result["app"] = app
        return result

    def execution(self, path, text):
        ref = self.store(path, text)
        return {"log": ref["path"], "sha256": ref["sha256"], "exit_code": 0, "error": None}

    def make_ipc(self):
        folder = self.reports / "ipc"
        record = self.header("ipc")
        record.update(sources=copy.deepcopy(self.inputs["repositories"]),
                      sources_after=copy.deepcopy(self.inputs["repositories"]), hosts={},
                      binary_sha256={"jcompaniond": "a" * 64, "jterm-sessiond": "b" * 64})
        for app in gate.APPS:
            raw = self.store(folder / f"{app}-ipc.json", ipc_fixture(app))
            text = "\n".join(f"{name} (__main__.Recovery.{name}) ... ok" for name in sorted(gate.CASES))
            execution = self.execution(folder / f"{app}-ipc.log", text + "\nRan 8 tests in 0.1s\n\nOK\n")
            record["hosts"][app] = {"passed": True, "report": raw["path"], "sha256": raw["sha256"], "execution": execution}
        gate.write(folder / "ipc.json", record)
        return folder / "ipc.json"

    def make_adapter(self, app, default_recovery_enabled=False):
        folder = self.reports / app
        record = self.header("adapter", app)
        source = copy.deepcopy(self.inputs["repositories"][app])
        record.update(source=source, source_after=copy.deepcopy(source), variants={},
                      default_recovery_enabled=default_recovery_enabled)
        renderer = ["shared-terminal"] if app in {"anvil", "forge"} else []
        defaults = renderer + ([gate.RECOVERY_FEATURE] if default_recovery_enabled else [])
        defined = {"default": defaults} if defaults else {}
        for variant in ("compatibility", "recovery"):
            enabled = variant == "recovery"
            root = f"path+file:///fixture/{app}#{app}@1.0.0"
            core_id = self.core_source + "#jterm_core@1.0.0"
            manifest = f"/fixture/{app}/" + ("src-tauri/Cargo.toml" if app == "aether" else "Cargo.toml")
            features = sorted(renderer + ([gate.RECOVERY_FEATURE] if enabled else [])
                              + (["default"] if enabled and defaults else []))
            graph = {"packages": [
                {"id": root, "name": app, "manifest_path": manifest, "features": defined},
                {"id": core_id, "name": "jterm_core", "version": "1.0.0", "source": self.core_source}],
                "resolve": {"nodes": [
                    {"id": root, "features": features, "deps": [{"pkg": core_id}]},
                    {"id": core_id, "features": [], "deps": []}]}}
            metadata = self.store(folder / f"{app}-{variant}-metadata.json", graph)
            names = sorted(gate.adapter_tests(app, enabled))
            text = "\n".join(f"test {name} ... ok" for name in names)
            text += f"\ntest result: ok. {len(names)} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
            executions = len(names)
            if app == "frost" and not enabled:
                text, executions = frost_compatibility_output(), 2
            execution = self.execution(folder / f"{app}-{variant}.log", text)
            execution["stderr"] = self.store(folder / f"{app}-{variant}-stderr.log", "")
            record["variants"][variant] = {
                "passed": True, "tests": len(names), "test_executions": executions, "metadata": metadata,
                "root_package_id": root, "root_manifest_path": manifest, "root_features": features,
                "resolved_core": [{"id": core_id, "version": "1.0.0", "source": self.core_source}],
                "execution": execution,
            }
        gate.write(folder / f"{app}-adapter.json", record)
        return folder / f"{app}-adapter.json"

    def make_component(self):
        self.make_ipc()
        for app in gate.APPS:
            self.make_adapter(app)

    def make_native(self, app):
        folder = self.reports / f"{app}-native"
        record = self.header("native", app)
        source = copy.deepcopy(self.inputs["repositories"][app])
        sources = {name: copy.deepcopy(self.inputs["repositories"][name]) for name in ("jcompanion", "jterm_core")}
        record.update(source=source, source_after=copy.deepcopy(source), sources=sources,
                      sources_after=copy.deepcopy(sources), variant="recovery",
                      acceptance_layer="seeded_native_gui_restart", catalog_count=1,
                      binary_sha256={app: "c" * 64, "jcompaniond": "a" * 64, "jterm-sessiond": "b" * 64})
        counts = {"coordinator_requests": 0, "task_provider_starts": 0}
        original = {"pid": 123, "start_ticks": 10, "xid": "100", "exe_sha256": "c" * 64}
        reopened = {"pid": 456, "start_ticks": 20, "xid": "200", "exe_sha256": "c" * 64}
        crash = {"pid": 123, "start_ticks": 10, "signal": "SIGKILL", "pidfd_exit_observed": True}
        record.update(original_gui=original, reopened_gui=reopened, crash=crash,
                      provider_counts={"before": counts.copy(), "after": counts.copy()})
        config = self.store(folder / "provider-config.json", {"enabled": False, "max_requests_per_session": 0})
        record["provider_configuration"] = {**config, "real_provider_requests": False, "fixture_transport_requested": True}
        snapshot = {"id": "task-identity", "incarnation": "workspace-incarnation", "sequence": 1,
                    "task": {"id": "task-uuid", "title": "Fixture Native Draft", "status": "created",
                             "eva_handoff": {"operation_id": "op-fixture"}},
                    "live": False, "preparing": False, "ownership_locked": False,
                    "interrupted": False, "saved_draft": app == "aether"}
        record["workspace_receipts"] = {name: {"snapshot": copy.deepcopy(snapshot), "control": None}
                                        for name in ("saved", "original_open", "reopened")}
        if app in {"anvil", "forge"}:
            record["ui_observations"] = {}
            for instance, gui in (("original", original), ("reopened", reopened)):
                captures = folder / "saved-task-captures" / instance
                frame = {"window": gui["xid"], "pid_before": str(gui["pid"]), "pid_after": str(gui["pid"])}
                for key in ("xwininfo", "root", "client"):
                    frame[key] = self.store(captures / (key + ".fixture"), f"synthetic {instance} {key}")
                index = captures / "index.json"
                evidence = self.store(index, {"schema": "owned-client-root-crop/v1", "frames": [frame],
                                               "matches": [{"label": snapshot["task"]["title"], "frame": 0}]})
                record["ui_observations"][instance] = {
                    "workspace_id": snapshot["id"], "visible_title": snapshot["task"]["title"],
                    "start_action_visible": True, "start_action_invoked": False,
                    "capture_evidence": {**evidence, "path": str(index.relative_to(folder))},
                }
        record["screenshots"] = [{"role": role, **self.store(folder / f"{role}.png", f"synthetic {role} image")}
                                  for role in ("before", "after")]
        record["logs"] = [self.store(folder / "workspace.log", "synthetic service log\n")]
        target = "tauri-terminal-lab" if app == "aether" else app
        build = [{"reason": "compiler-artifact", "package_id": app, "target": {"name": target, "kind": ["bin"]},
                  "executable": f"/fixture/{app}", "profile": {"test": False}, "features": ["eva-handoff-recovery"]},
                 {"reason": "build-finished", "success": True}]
        ref = self.store(folder / "desktop-build.jsonl", "\n".join(map(json.dumps, build)) + "\n")
        record["build_receipt"] = {**ref, "package_id": app, "target": target,
                                   "features": ["eva-handoff-recovery"], "executable_sha256": "c" * 64}
        events = [
            {"stage": "inputs", "source": source, "sources": sources},
            {"stage": "original_open", "gui": original, "counts": counts},
            {"stage": "crashed", **crash},
            {"stage": "reopened", "gui": reopened, "counts": counts},
            {"stage": "provider_final", "counts": counts},
            {"stage": "completed", "passed": True},
        ]
        for clock, event in enumerate(events, 1):
            event["monotonic_ns"] = clock
        record["execution"] = self.execution(folder / "native-driver.log", "\n".join(map(json.dumps, events)) + "\n")
        if self.inputs.get("auxiliary"):
            auxiliary = self.inputs["auxiliary"]
            record.update(auxiliary_sources=copy.deepcopy(auxiliary), auxiliary_sources_after=copy.deepcopy(auxiliary))
            for name, option, features in (("jsh", "shell", []), ("jwm", "wm", ["backend-x11rb", "x11-backends"])):
                if name not in auxiliary:
                    continue
                binary_hash = hashlib.sha256(name.encode()).hexdigest()
                executable = f"/original-builder/{name}/target/debug/{name}"
                record["binary_sha256"][name] = binary_hash
                cargo = [{"reason": "compiler-artifact", "package_id": name,
                          "target": {"name": name, "kind": ["bin"]}, "features": features,
                          "profile": {"test": False}, "executable": executable},
                         {"reason": "build-finished", "success": True}]
                raw = self.store(folder / f"{option}-build.jsonl", "\n".join(map(json.dumps, cargo)) + "\n")
                identity = self.store(folder / f"{option}-identity.json", {
                    "schema": "eva-auxiliary-build/v1", "source": auxiliary[name],
                    "executable": executable, "executable_sha256": binary_hash, "cargo_sha256": raw["sha256"]})
                record[option + "_build_receipt"] = {**raw, "source": auxiliary[name], "target": name,
                    "features": features, "package_id": name, "executable_sha256": binary_hash,
                    "identity_artifact": identity}
            if "jwm" in auxiliary:
                record["wm_environment"] = {"backend": "x11rb", "compositor": "glx", "frame_sync": True,
                    "scope": "private Xvfb", "process": {"pid": 120, "start_ticks": 5,
                                                         "exe_sha256": record["binary_sha256"]["jwm"]},
                    "environment": {"JWM_COMPOSITOR": "1", "JWM_COMPOSITOR_API": "glx",
                                    "JWM_X11_FRAME_SYNC": "1", "LIBGL_ALWAYS_SOFTWARE": "1"},
                    "configuration": self.store(folder / "wm-config.toml", '[behavior]\ncompositor = true\n'
                        'eva_companion_enabled = false\n[desktop_shell]\nenabled = false\n'
                        '[status_bar]\nshow_bar = false\nname = "/bin/false"\n'),
                    "supported": self.store(folder / "wm-supported.txt",
                        '_NET_SUPPORTED(ATOM) = _NET_WM_FRAME_DRAWN, _NET_WM_FRAME_TIMINGS\n')}
        path = folder / f"{app}-native.json"
        gate.write(path, record)
        return path

    def summarize(self, native=False, creation=False):
        output = self.root / "summary.json"
        args = SimpleNamespace(reports=self.reports, output=output, inputs=self.inputs_path,
                               require_native=native, require_creation=creation)
        with contextlib.redirect_stdout(io.StringIO()):
            code = gate.summarize(args)
        return code, gate.read_json(output)

    def test_complete_ipc_contract_for_all_five_apps(self):
        for app in gate.APPS:
            with self.subTest(app=app):
                gate.check_ipc(ipc_fixture(app), app)

    def test_ipc_relative_family_root_runs_all_five_scripts_from_coordinator(self):
        family = self.root / "family with spaces"
        coordinator = family / "jcompanion"
        script = coordinator / "tests/handoff_workspace_recovery.py"
        self.store(script, """import argparse
import hashlib
import json
from pathlib import Path

parser = argparse.ArgumentParser()
for name in ('app', 'binary', 'workspace-binary', 'report'):
    parser.add_argument('--' + name, required=True)
args = parser.parse_args()
# Read from the working directory, so an incorrect cwd cannot pass merely
# because the script itself was addressed by an absolute path.
receipt = json.loads(Path('ipc-fixtures.json').read_text())[args.app]
receipt['daemon_sha256'] = hashlib.sha256(Path(args.binary).read_bytes()).hexdigest()
receipt['workspace_sha256'] = hashlib.sha256(Path(args.workspace_binary).read_bytes()).hexdigest()
with Path('invocations.jsonl').open('a') as stream:
    stream.write(json.dumps({'app': args.app, 'cwd': str(Path.cwd()),
                             'script': str(Path(__file__).resolve())}) + '\\n')
Path(args.report).write_text(json.dumps(receipt))
""")
        self.store(coordinator / "ipc-fixtures.json", {app: ipc_fixture(app) for app in gate.APPS})
        self.store(self.root / "bin/jcompaniond", "synthetic coordinator bytes\n")
        self.store(self.root / "bin/jterm-sessiond", "synthetic workspace bytes\n")
        output = self.reports / "relative-ipc"
        args = SimpleNamespace(
            family_root=Path("family with spaces"), daemon=Path("bin/jcompaniond"),
            workspace=Path("bin/jterm-sessiond"), inputs=Path("inputs.json"),
            output=Path("reports/relative-ipc"),
        )
        # Only Git provenance is synthetic. The real driver launches five
        # Python subprocesses and validates their generated IPC receipts.
        with mock.patch.object(gate, "check_source", side_effect=lambda _repo, name, _inputs:
                               copy.deepcopy(self.inputs["repositories"][name])) as provenance:
            with contextlib.chdir(self.root), contextlib.redirect_stdout(io.StringIO()):
                code = gate.ipc(args)
        report = gate.read_json(output / "ipc.json")
        logs = "\n".join((output / f"{app}-ipc.log").read_text() for app in gate.APPS)
        self.assertEqual(code, 0, logs)
        self.assertTrue(report["passed"])
        self.assertEqual(list(report["hosts"]), list(gate.APPS))
        self.assertTrue(all(row["execution"]["exit_code"] == 0 for row in report["hosts"].values()))
        invocations = [json.loads(line) for line in (coordinator / "invocations.jsonl").read_text().splitlines()]
        self.assertEqual(invocations, [{"app": app, "cwd": str(coordinator), "script": str(script)}
                                       for app in gate.APPS])
        self.assertEqual([call.args[0] for call in provenance.call_args_list],
                         [family / name for name in gate.REPOSITORIES] * 2)

    def test_missing_duplicate_or_foreign_ipc_cases_fail(self):
        for mutate in (
            lambda row: row["test_cases"].pop(),
            lambda row: row["test_cases"].__setitem__(0, row["test_cases"][1]),
            lambda row: row.update(app="forge"),
            lambda row: row["observations"].pop(),
            lambda row: row["observations"][0].update(app="forge"),
            lambda row: row.update(passed="true"),
            lambda row: row.update(failures=["fixture error"]),
            lambda row: row.update(draft_command="SaveNativeDraft"),
        ):
            record = ipc_fixture("anvil")
            mutate(record)
            with self.assertRaises(ValueError):
                gate.check_ipc(record, "anvil")

    def test_additional_provider_calls_or_task_starts_fail(self):
        for key, value in (("provider_requests_before_recovery", 0),
                           ("provider_requests_after_recovery", 2),
                           ("provider_requests_before_recovery", True),
                           ("task_provider_starts", 3),
                           ("expected_task_provider_starts", 3)):
            record = ipc_fixture("ember")
            record["observations"][0][key] = value
            with self.assertRaises(ValueError):
                gate.check_ipc(record, "ember")

    def test_zero_ignored_and_failed_rust_tests_do_not_pass(self):
        path = self.root / "test.log"
        for text in (
            "test result: ok. 0 passed; 0 failed; 0 ignored;\n",
            "test result: ok. 2 passed; 0 failed; 1 ignored;\n",
            "test result: ok. 2 passed; 0 failed; 0 ignored;\ntest result: FAILED. 0 passed; 1 failed; 0 ignored;\n",
            "test result: ok. 2 passed; 0 failed; 0 ignored;\ntest result: malformed\n",
        ):
            path.write_text(text)
            with self.assertRaises(ValueError):
                gate.rust_result(path, 1)

    def test_named_cases_cannot_be_replaced_by_unrelated_passes(self):
        path = self.root / "test.log"
        path.write_text("test unrelated ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n")
        with self.assertRaises(ValueError):
            gate.rust_result(path, 1, {"required_case"})

    def test_frost_compatibility_records_one_logical_case_and_two_isolated_executions(self):
        path = self.make_adapter("frost")
        record = gate.read_json(path)
        log = path.parent / record["variants"]["compatibility"]["execution"]["log"]
        self.assertEqual(gate.adapter_result(log, "frost", False), {"tests": 1, "test_executions": 2})
        gate.validate_adapter_report(path, record, "frost", self.inputs, self.inputs_path)
        with self.assertRaisesRegex(ValueError, "duplicate named tests"):
            gate.rust_result(log, 1, gate.adapter_tests("frost", False))
        command, _ = gate.adapter_commands("frost", False)
        self.assertNotIn("FROST_EVA_HANDOFF_TEST_CHILD", " ".join(command))

    def test_frost_compatibility_requires_both_results_and_exactly_two_one_test_summaries(self):
        path = self.root / "frost.log"
        text = frost_compatibility_output()
        named = f"test {gate.FROST_COMPATIBILITY_TEST} ... ok\n"
        summary = next(line + "\n" for line in text.splitlines() if line.startswith("test result:"))
        cases = {
            "only child": "running 1 test\n" + named + summary,
            "missing child name": text.replace(named, "", 1),
            "missing summary": text.replace(summary, "", 1),
            "extra duplicate": text + named + summary,
            "extra unrelated name": text.replace(named, "test unrelated ... ok\n" + named, 1),
            "wrong name": text.replace(gate.FROST_COMPATIBILITY_TEST, "unrelated", 1),
            "failed named result": text.replace(named, named.replace("ok\n", "FAILED\n"), 1),
            "failed summary": text.replace("ok. 1 passed; 0 failed", "FAILED. 0 passed; 1 failed", 1),
            "extra failure summary": text + "test result: FAILED. 0 passed; 1 failed; 0 ignored;\n",
            "ignored summary": text.replace("0 ignored;", "1 ignored;", 1),
            "two passed in one summary": text.replace("1 passed;", "2 passed;", 1),
            "extra zero summary": text + summary.replace("1 passed;", "0 passed;"),
            "malformed summary": text.replace(summary, "test result: malformed\n", 1),
            "no nested start": text.replace("running 1 test\n", "", 1),
            "summaries before results": "running 1 test\nrunning 1 test\n" + summary * 2 + named * 2,
        }
        for label, output in cases.items():
            with self.subTest(case=label):
                path.write_text(output)
                with self.assertRaises(ValueError):
                    gate.adapter_result(path, "frost", False)

    def test_duplicate_results_remain_rejected_for_every_other_adapter_variant(self):
        for app in gate.APPS:
            path = self.make_adapter(app)
            record = gate.read_json(path)
            for recovery in (False, True):
                if app == "frost" and not recovery:
                    continue
                variant = "recovery" if recovery else "compatibility"
                log = path.parent / record["variants"][variant]["execution"]["log"]
                log.write_text(log.read_text() * 2)
                with self.subTest(app=app, variant=variant):
                    with self.assertRaisesRegex(ValueError, "duplicate named tests"):
                        gate.adapter_result(log, app, recovery)

    def test_frost_compatibility_report_cannot_change_logical_or_execution_counts(self):
        path = self.make_adapter("frost")
        original = gate.read_json(path)
        for key, value in (("tests", 2), ("test_executions", 1), ("test_executions", True),
                           ("test_executions", None)):
            with self.subTest(key=key, value=value):
                record = copy.deepcopy(original)
                record["variants"]["compatibility"][key] = value
                with self.assertRaisesRegex(ValueError, "differs from log"):
                    gate.validate_adapter_report(path, record, "frost", self.inputs, self.inputs_path)

    def test_frost_compatibility_complete_output_cannot_mask_nonzero_exit(self):
        path = self.make_adapter("frost")
        record = gate.read_json(path)
        stdout, stderr = path.parent / "frost-compatibility.log", path.parent / "frost-compatibility-stderr.log"
        command = [sys.executable, "-c", f"import sys; print({frost_compatibility_output()!r}); sys.exit(101)"]
        execution = gate.run(command, self.root, stdout, stderr_log=stderr)
        self.assertEqual(execution["exit_code"], 101)
        self.assertEqual(gate.adapter_result(stdout, "frost", False), {"tests": 1, "test_executions": 2})
        record["variants"]["compatibility"]["execution"] = execution
        with self.assertRaisesRegex(ValueError, "execution did not finish successfully"):
            gate.validate_adapter_report(path, record, "frost", self.inputs, self.inputs_path)

    def test_gtk_adapter_commands_export_software_display_environment(self):
        expected = {"GDK_BACKEND": "x11", "GSK_RENDERER": "cairo", "GTK_A11Y": "none",
                    "LIBGL_ALWAYS_SOFTWARE": "1", "NO_AT_BRIDGE": "1"}
        probe = "import json, os; print(json.dumps({key: os.environ[key] for key in " + repr(list(expected)) + "}))"
        for app in ("anvil", "forge"):
            for recovery in (False, True):
                with self.subTest(app=app, recovery=recovery):
                    command, _ = gate.adapter_commands(app, recovery)
                    # Execute the production environment prefix with a probe in
                    # place of the GUI; inherited renderer settings must lose.
                    prefix = command[:command.index("dbus-run-session")]
                    result = subprocess.run([*prefix, sys.executable, "-c", probe], check=True,
                                            capture_output=True, text=True,
                                            env=os.environ | {key: "wrong" for key in expected})
                    self.assertEqual(json.loads(result.stdout), expected)

    def test_recovery_default_is_exercised_by_ordinary_cargo_for_all_five_apps(self):
        self.make_ipc()
        for app in gate.APPS:
            with self.subTest(app=app):
                compatibility, _ = gate.adapter_commands(app, False, True)
                self.assertIn("--no-default-features", compatibility)
                self.assertEqual("shared-terminal" in compatibility, app in {"anvil", "forge"})
                normal, _ = gate.adapter_commands(app, True, True)
                self.assertNotIn("--features", normal)
                self.assertNotIn("--no-default-features", normal)
                historical, _ = gate.adapter_commands(app, True, False)
                self.assertIn(gate.RECOVERY_FEATURE, historical)
                self.make_adapter(app, default_recovery_enabled=True)
        code, report = self.summarize()
        self.assertEqual(code, 0, report)
        self.assertTrue(all(row["default_recovery_enabled"] for row in report["hosts"].values()))

    def test_default_recovery_claim_requires_declared_and_resolved_default(self):
        path = self.make_adapter("aether", default_recovery_enabled=True)
        record = gate.read_json(path)
        row = record["variants"]["recovery"]
        graph_path = path.parent / row["metadata"]["path"]
        graph = gate.read_json(graph_path)
        graph["resolve"]["nodes"][0]["features"].remove("default")
        gate.write(graph_path, graph)
        row["root_features"].remove("default")
        row["metadata"]["sha256"] = gate.digest(graph_path)
        with self.assertRaisesRegex(ValueError, "did not resolve default features"):
            gate.validate_adapter_report(path, record, "aether", self.inputs, self.inputs_path)

    def test_ember_targets_the_binary_and_zero_library_tests_cannot_pass(self):
        for recovery in (False, True):
            with self.subTest(recovery=recovery):
                command, minimum = gate.adapter_commands("ember", recovery)
                self.assertEqual(command[command.index("--bin") + 1], "ember")
                self.assertNotIn("--lib", command)
                self.assertEqual(minimum, 2 if recovery else 1)
                path = self.root / "empty-library.log"
                path.write_text("running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; "
                                "0 measured; 0 filtered out; finished in 0.00s\n")
                with self.assertRaises(ValueError):
                    gate.adapter_result(path, "ember", recovery)

    def test_frozen_private_jwm_and_shell_require_original_artifacts(self):
        self.inputs["auxiliary"] = {name: copy.deepcopy(self.inputs["repositories"]["jcompanion"])
                                    for name in ("jsh", "jwm")}
        gate.write(self.inputs_path, self.inputs)
        self.assertEqual(set(gate.load_inputs(self.inputs_path)["auxiliary"]), {"jsh", "jwm"})
        path = self.make_native("aether")
        record = gate.read_json(path)
        gate.validate_native_report(path, record, "aether", self.inputs, self.inputs_path)
        for case in ("missing-receipt", "foreign-source", "foreign-binary", "no-frame-sync", "wm-eva", "missing-hint"):
            with self.subTest(case=case):
                changed = copy.deepcopy(record)
                if case == "missing-receipt":
                    changed.pop("wm_build_receipt")
                elif case == "foreign-source":
                    changed["auxiliary_sources_after"]["jwm"]["commit"] = "f" * 40
                elif case == "foreign-binary":
                    changed["binary_sha256"]["jwm"] = "f" * 64
                elif case == "no-frame-sync":
                    changed["wm_environment"]["environment"]["JWM_X11_FRAME_SYNC"] = "0"
                elif case == "wm-eva":
                    original = path.parent / record["wm_environment"]["configuration"]["path"]
                    changed["wm_environment"]["configuration"] = self.store(path.parent / "bad-wm-config.toml",
                        original.read_text().replace("eva_companion_enabled = false", "eva_companion_enabled = true"))
                else:
                    changed["wm_environment"]["supported"] = self.store(path.parent / "bad-wm-supported.txt",
                        "_NET_SUPPORTED(ATOM) = _NET_WM_FRAME_DRAWN\n")
                with self.assertRaises(ValueError):
                    gate.validate_native_report(path, changed, "aether", self.inputs, self.inputs_path)

    def test_separate_native_stderr_preserves_named_result_and_is_required_evidence(self):
        path = self.make_adapter("forge")
        record = gate.read_json(path)
        name, = gate.adapter_tests("forge", True)
        child = f"""import os
os.write(1, {f'test {name} ... '.encode()!r})
os.write(2, b'libEGL warning: synthetic native diagnostic\\n')
os.write(2, b'dbus-daemon: synthetic service startup\\n')
os.write(1, b'ok\\n\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\\n')
"""
        command = [sys.executable, "-c", child]
        combined = path.parent / "combined.log"
        execution = gate.run(command, self.root, combined)
        self.assertEqual(execution["exit_code"], 0)
        self.assertNotIn("stderr", execution, "IPC keeps its existing combined capture")
        self.assertIn("libEGL warning", combined.read_text())
        with self.assertRaisesRegex(ValueError, "required named adapter cases"):
            gate.rust_result(combined, 1, {name})

        stdout, stderr = path.parent / "forge-recovery.log", path.parent / "forge-recovery-stderr.log"
        execution = gate.run(command, self.root, stdout, stderr_log=stderr)
        self.assertEqual(execution["exit_code"], 0)
        self.assertEqual(gate.rust_result(stdout, 1, {name}), 1)
        self.assertNotIn("libEGL warning", "\n".join(stdout.read_text().splitlines()[1:]))
        self.assertEqual(stderr.read_text(), "libEGL warning: synthetic native diagnostic\ndbus-daemon: synthetic service startup\n")
        record["variants"]["recovery"]["execution"] = execution
        gate.validate_adapter_report(path, record, "forge", self.inputs, self.inputs_path)

        missing = copy.deepcopy(record)
        del missing["variants"]["recovery"]["execution"]["stderr"]
        with self.assertRaisesRegex(ValueError, "missing artifact reference"):
            gate.validate_adapter_report(path, missing, "forge", self.inputs, self.inputs_path)
        reused = copy.deepcopy(record)
        reused["variants"]["recovery"]["execution"]["stderr"] = {
            "path": execution["log"], "sha256": execution["sha256"],
        }
        with self.assertRaisesRegex(ValueError, "stderr must be separate"):
            gate.validate_adapter_report(path, reused, "forge", self.inputs, self.inputs_path)
        stderr.write_text(stderr.read_text() + "changed after capture\n")
        with self.assertRaisesRegex(ValueError, "artifact changed"):
            gate.validate_adapter_report(path, record, "forge", self.inputs, self.inputs_path)

    def test_separate_stderr_does_not_mask_nonzero_adapter_exit(self):
        stdout, stderr = self.root / "failed.log", self.root / "failed-stderr.log"
        printed = "test required ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;"
        command = [sys.executable, "-c", f"import sys; print({printed!r}); sys.exit(101)"]
        execution = gate.run(command, self.root, stdout, stderr_log=stderr)
        self.assertEqual(execution["exit_code"], 101)
        self.assertEqual(gate.rust_result(stdout, 1, {"required"}), 1)
        with self.assertRaisesRegex(ValueError, "execution did not finish successfully"):
            gate.execution_log(self.root / "report.json", execution)

    def test_complete_component_matrix_passes_but_native_is_not_implied(self):
        self.make_component()
        code, report = self.summarize()
        self.assertEqual(code, 0, report)
        self.assertEqual(report["full_native_creation_acceptance"], "not_claimed")
        self.assertTrue(all(row["component_gate"] and not row["native_crash"] for row in report["hosts"].values()))
        self.assertEqual(self.summarize(native=True)[0], 1)

    def test_missing_or_duplicate_component_report_fails(self):
        self.make_component()
        path = self.reports / "forge/forge-adapter.json"
        saved = path.read_text()
        path.unlink()
        self.assertEqual(self.summarize()[0], 1)
        path.write_text(saved)
        (path.parent / "duplicate.json").write_text(saved)
        self.assertEqual(self.summarize()[0], 1)

    def test_strict_matrix_needs_unique_native_evidence_and_keeps_scope(self):
        self.make_component()
        for app in gate.APPS:
            self.make_native(app)
        code, report = self.summarize(native=True)
        self.assertEqual(code, 0, report)
        self.assertEqual(report["required_scope"], "component_and_seeded_native_crash")
        self.assertEqual(report["full_native_creation_acceptance"], "not_claimed")
        path = self.reports / "frost-native/frost-native.json"
        (path.parent / "duplicate.json").write_text(path.read_text())
        self.assertEqual(self.summarize(native=True)[0], 1)

    def test_gtk_seeded_restart_requires_owned_draft_capture_and_its_pixels(self):
        path = self.make_native("forge")
        record = gate.read_json(path)
        gate.validate_native_report(path, record, "forge", self.inputs, self.inputs_path)
        evidence = record["ui_observations"]["reopened"]["capture_evidence"]
        index = path.parent / evidence["path"]
        capture = gate.read_json(index)
        capture["frames"][0]["pid_after"] = "999"
        gate.write(index, capture)
        evidence["sha256"] = gate.digest(index)
        with self.assertRaisesRegex(ValueError, "foreign GUI owner"):
            gate.validate_native_report(path, record, "forge", self.inputs, self.inputs_path)
        capture["frames"][0]["pid_after"] = str(record["reopened_gui"]["pid"])
        gate.write(index, capture)
        evidence["sha256"] = gate.digest(index)
        (index.parent / capture["frames"][0]["root"]["path"]).unlink()
        with self.assertRaisesRegex(ValueError, "missing or escaped artifact"):
            gate.validate_native_report(path, record, "forge", self.inputs, self.inputs_path)

    def test_seeded_native_restarts_cannot_substitute_for_actual_creation(self):
        self.make_component()
        for app in gate.APPS:
            self.make_native(app)
        code, report = self.summarize(native=True, creation=True)
        self.assertEqual(code, 1)
        self.assertEqual(report["full_native_creation_acceptance"], "failed")
        self.assertFalse(report["native_creation"]["passed"])
        self.assertTrue(all(row["component_gate"] and row["native_crash"] and not row["native_creation_crash"]
                            for row in report["hosts"].values()))

    def test_native_provider_identity_and_snapshot_claims_are_checked(self):
        path = self.make_native("aether")
        original = gate.read_json(path)
        gate.validate_native_report(path, original, "aether", self.inputs, self.inputs_path)
        for mutate in (
            lambda row: row["provider_counts"]["after"].update(coordinator_requests=1),
            lambda row: row["crash"].update(pid=999),
            lambda row: row["reopened_gui"].update(exe_sha256="f" * 64),
            lambda row: row["workspace_receipts"]["reopened"]["snapshot"]["task"].update(status="completed"),
            lambda row: row["workspace_receipts"]["reopened"]["snapshot"].update(live=True),
            lambda row: row["build_receipt"].update(features=[]),
            lambda row: row["screenshots"].pop(),
        ):
            record = copy.deepcopy(original)
            mutate(record)
            with self.assertRaises(ValueError):
                gate.validate_native_report(path, record, "aether", self.inputs, self.inputs_path)
    def test_bare_success_booleans_do_not_pass_summary(self):
        self.make_component()
        path = self.reports / "anvil/anvil-adapter.json"
        record = gate.read_json(path)
        record["variants"] = {"compatibility": {"passed": True}, "recovery": {"passed": True}}
        gate.write(path, record)
        self.assertEqual(self.summarize()[0], 1)

    def test_modified_logs_and_raw_reports_fail_digest_verification(self):
        self.make_component()
        for path in (self.reports / "ipc/anvil-ipc.log", self.reports / "ipc/anvil-ipc.json",
                     self.reports / "frost/frost-recovery.log"):
            original = path.read_text()
            path.write_text(original + "\n")
            self.assertEqual(self.summarize()[0], 1, path)
            path.write_text(original)
        self.assertEqual(self.summarize()[0], 0)

    def test_rehashed_incomplete_process_execution_still_fails(self):
        self.make_component()
        path = self.reports / "ipc/ipc.json"
        record = gate.read_json(path)
        log = path.parent / record["hosts"]["anvil"]["execution"]["log"]
        log.write_text("Ran 0 tests in 0.0s\nOK\n")
        record["hosts"]["anvil"]["execution"]["sha256"] = gate.digest(log)
        gate.write(path, record)
        self.assertEqual(self.summarize()[0], 1)

    def test_foreign_binary_identity_fails_even_with_valid_report_hash(self):
        self.make_component()
        path = self.reports / "ipc/ipc.json"
        record = gate.read_json(path)
        raw_path = path.parent / record["hosts"]["anvil"]["report"]
        raw = gate.read_json(raw_path)
        raw["daemon_sha256"] = "f" * 64
        gate.write(raw_path, raw)
        record["hosts"]["anvil"]["sha256"] = gate.digest(raw_path)
        gate.write(path, record)
        self.assertEqual(self.summarize()[0], 1)

    def test_source_input_and_driver_drift_fail(self):
        self.make_component()
        path = self.reports / "ember/ember-adapter.json"
        original = gate.read_json(path)
        for mutate in (
            lambda row: row["source"].update(commit="f" * 40),
            lambda row: row["source_after"].update(dirty=True),
            lambda row: row.update(inputs_sha256="f" * 64),
            lambda row: row.update(driver_sha256="f" * 64),
        ):
            record = copy.deepcopy(original)
            mutate(record)
            gate.write(path, record)
            self.assertEqual(self.summarize()[0], 1)

    def test_metadata_dependency_feature_is_not_root_feature(self):
        path = self.make_adapter("anvil")
        record = gate.read_json(path)
        row = record["variants"]["recovery"]
        metadata_path = path.parent / row["metadata"]["path"]
        metadata = gate.read_json(metadata_path)
        metadata["resolve"]["nodes"][0]["features"] = []
        metadata["resolve"]["nodes"][1]["features"] = ["eva-handoff-recovery"]
        gate.write(metadata_path, metadata)
        row["metadata"]["sha256"] = gate.digest(metadata_path)
        row["root_features"] = []
        with self.assertRaisesRegex(ValueError, "root recovery feature"):
            gate.validate_adapter_report(path, record, "anvil", self.inputs, self.inputs_path)

    def test_foreign_app_report_is_not_silently_ignored(self):
        self.make_component()
        record = self.header("adapter", "unrelated-app")
        gate.write(self.reports / "foreign.json", record)
        code, report = self.summarize()
        self.assertEqual(code, 1)
        self.assertTrue(report["errors"])

    def test_paths_cannot_escape_the_evidence_directory(self):
        outside = self.root / "outside.log"
        outside.write_text("real file outside report\n")
        path = self.reports / "fake.json"
        for name in (str(outside), "../outside.log"):
            with self.assertRaises(ValueError):
                gate.artifact(path, {"path": name, "sha256": gate.digest(outside)})
        (self.reports / "alias.log").symlink_to(outside)
        with self.assertRaises(ValueError):
            gate.artifact(path, {"path": "alias.log", "sha256": gate.digest(outside)})

    def test_frozen_inputs_require_all_sources_clean_and_full_shas(self):
        for mutate in (
            lambda data: data["repositories"].pop("aether"),
            lambda data: data["repositories"]["jcompanion"].update(dirty=True),
            lambda data: data["repositories"]["anvil"].update(commit="abcd123"),
        ):
            invalid = copy.deepcopy(self.inputs)
            mutate(invalid)
            gate.write(self.inputs_path, invalid)
            with self.assertRaises(ValueError):
                gate.load_inputs(self.inputs_path)

    def test_duplicate_json_keys_are_rejected(self):
        path = self.root / "duplicate.json"
        path.write_text('{"passed": false, "passed": true}')
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            gate.read_json(path)


if __name__ == "__main__":
    unittest.main(verbosity=2)
