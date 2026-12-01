#!/usr/bin/env python3
"""Gate regressions using synthetic receipts, never product acceptance evidence."""
import contextlib
import copy
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("eva_draft_gate", Path(__file__).with_name("run.py"))
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)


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

    def make_adapter(self, app):
        folder = self.reports / app
        record = self.header("adapter", app)
        source = copy.deepcopy(self.inputs["repositories"][app])
        record.update(source=source, source_after=copy.deepcopy(source), variants={})
        for variant in ("default", "recovery"):
            enabled = variant == "recovery"
            root = f"path+file:///fixture/{app}#{app}@1.0.0"
            core_id = self.core_source + "#jterm_core@1.0.0"
            manifest = f"/fixture/{app}/" + ("src-tauri/Cargo.toml" if app == "aether" else "Cargo.toml")
            features = ["eva-handoff-recovery"] if enabled else []
            graph = {"packages": [
                {"id": root, "name": app, "manifest_path": manifest},
                {"id": core_id, "name": "jterm_core", "version": "1.0.0", "source": self.core_source}],
                "resolve": {"nodes": [
                    {"id": root, "features": features, "deps": [{"pkg": core_id}]},
                    {"id": core_id, "features": [], "deps": []}]}}
            metadata = self.store(folder / f"{app}-{variant}-metadata.json", graph)
            names = sorted(gate.adapter_tests(app, enabled))
            text = "\n".join(f"test {name} ... ok" for name in names)
            text += f"\ntest result: ok. {len(names)} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
            record["variants"][variant] = {
                "passed": True, "tests": len(names), "metadata": metadata,
                "root_package_id": root, "root_manifest_path": manifest, "root_features": features,
                "resolved_core": [{"id": core_id, "version": "1.0.0", "source": self.core_source}],
                "execution": self.execution(folder / f"{app}-{variant}.log", text),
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
                    "task": {"id": "task-uuid", "status": "created", "eva_handoff": {"operation_id": "op-fixture"}},
                    "live": False, "preparing": False, "ownership_locked": False,
                    "interrupted": False, "saved_draft": app == "aether"}
        record["workspace_receipts"] = {name: {"snapshot": copy.deepcopy(snapshot), "control": None}
                                        for name in ("saved", "original_open", "reopened")}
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
        path = folder / f"{app}-native.json"
        gate.write(path, record)
        return path

    def summarize(self, native=False):
        output = self.root / "summary.json"
        args = SimpleNamespace(reports=self.reports, output=output, inputs=self.inputs_path, require_native=native)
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
        record["variants"] = {"default": {"passed": True}, "recovery": {"passed": True}}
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
