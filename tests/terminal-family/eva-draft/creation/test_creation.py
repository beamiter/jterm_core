"""Unit-only archived-evidence fixtures, never native acceptance results.

Every process identity, screenshot and protocol conversation below is invented
test input in a TemporaryDirectory. No GUI, daemon, provider or socket is run.
The tests exercise the real validator, including hashes and raw frame parsing.
"""
import base64
import copy
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import MagicMock, Mock, call, patch


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("creation_validator_under_test", HERE / "validate_creation.py")
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)
runner, family = gate.runner, gate.family


def wire(value, kind="newline"):
    body = json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()
    return struct.pack("!I", len(body)) + body if kind == "length" else body + b"\n"


class UnitArchive:
    """Produce complete synthetic inputs solely for validator regression tests."""
    def __init__(self, root, cut="before_forward"):
        self.root = root
        self.path = root / "anvil-creation-case.json"
        self.cut = cut
        self.events = []
        identities = {}
        for index, name in enumerate(family.REPOSITORIES, 1):
            identities[name] = {"commit": f"{index:040x}", "dirty": False,
                                "manifest_sha256": f"{index:064x}", "lock_sha256": "b" * 64,
                                "locked_core_sources": ["git+https://github.com/beamiter/jterm_core.git#" + "a" * 40]
                                if name in family.APPS else []}
        self.inputs = {"schema": family.SCHEMA, "repositories": identities, "auxiliary": {}, "unit_test_fixture": True}
        self.inputs_path = root / "unit-inputs.json"
        self.put("unit-inputs.json", self.inputs)
        original = {"pid": 1001, "start_ticks": 10, "exe_sha256": "1" * 64, "xid": "101"}
        reopened = {"pid": 1004, "start_ticks": 40, "exe_sha256": "1" * 64, "xid": "104"}
        backend = {"pid": 1002, "start_ticks": 20, "exe_sha256": "2" * 64}
        coordinator = {"pid": 1003, "start_ticks": 30, "exe_sha256": "3" * 64}
        host = "anvil-12345678-1234-4234-8234-123456789abc"
        fact = {"boot_id": "unit-boot", "host_id": host, "host_incarnation": 1,
                "task_id": f"gtk-shell:{host}:unit-pane:4", "project_id": "unit-project",
                "revision": 4, "status": "failed", "observed_at_ms": 1000}
        handoff = {"operation_id": "unit-operation", "title": "Unit-only task", "goal": "Unit-only reviewed goal",
                   "context": {"host_id": host, "pane_id": "unit-pane", "task_id": fact["task_id"],
                               "project_id": fact["project_id"], "revision": 12}}
        self.binding = runner.binding_for(handoff)
        private = str(root / "unit-private-session")
        task = {"id": "unit-task", "title": handoff["title"], "brief": {"goal": handoff["goal"]},
                "provider": "codex", "status": "created", "eva_handoff": self.binding,
                "repo_root": private + "/repository", "worktree_path": private + "/worktrees/unit-task",
                "base_commit": "a" * 40}
        save = {"namespace": "anvil", "task": task}
        self.native = {"control": None, "snapshot": {"id": "unit-workspace", "namespace": "anvil",
                       "incarnation": "unit-incarnation", "sequence": 1, "task": task,
                       "saved_draft": False, "live": False, "preparing": False,
                       "ownership_locked": False, "interrupted": False}}
        crash = {"pid": original["pid"], "start_ticks": original["start_ticks"], "exe_sha256": original["exe_sha256"],
                 "signal": "SIGKILL", "pidfd_exit_observed": True}
        self.record = r = {"schema": family.SCHEMA, "kind": "native_creation", "app": "anvil", "case": cut,
            "unit_test_fixture": True, "passed": True, "variant": "recovery", "acceptance_layer": "actual_native_creation",
            "restart_mode": "both", "inputs_sha256": family.digest(self.inputs_path),
            "driver_sha256": family.digest(HERE / "run.py"), "driver_files": runner.driver_files("anvil"),
            "scope": {"actual_frontend_save": True, "sqlite_mid_transaction_crash": False,
                      "replay": "same GUI after Created" if cut == "after_created" else "not exercised",
                      "real_provider_requests": False},
            "source": identities["anvil"], "sources": {name: identities[name] for name in ("jcompanion", "jterm_core")},
            "binary_sha256": {"anvil": "1" * 64, "jterm-sessiond": "2" * 64, "jcompaniond": "3" * 64},
            "auxiliary_sources": {}, "auxiliary_sources_after": {}, "original_gui": original, "reopened_gui": reopened,
            "workspace_process": backend, "coordinator_original": coordinator, "crash": crash,
            "coordinator_restart": {"performed": True, "crash": {**coordinator, "signal": "SIGKILL", "pidfd_exit_observed": True},
                                    "reopened": {"pid": 1005, "start_ticks": 50, "exe_sha256": "3" * 64}},
            "provider_counts": {"initial": dict(runner.ZERO), **{name: dict(runner.ONE) for name in ("before_crash", "after_reopen", "final")}},
            "source_fact": fact, "handoff": handoff, "save": save,
            "private_session": {"root": private, "runtime": private},
            "repository": {"path": task["repo_root"], "head": task["base_commit"]}, "resolved_worktree": task["worktree_path"]}
        r["source_after"], r["sources_after"] = copy.deepcopy(r["source"]), copy.deepcopy(r["sources"])
        cargo = [{"reason": "compiler-artifact", "package_id": "unit-package", "target": {"name": "anvil", "kind": ["bin"]},
                  "profile": {"test": False}, "features": ["eva-handoff-recovery"], "executable": "/unit/anvil"},
                 {"reason": "build-finished", "success": True}]
        r["build_receipt"] = {**self.put_jsonl("build.jsonl", cargo), "package_id": "unit-package", "target": "anvil",
                              "features": ["eva-handoff-recovery"], "executable_sha256": "1" * 64}
        target = "task:" + fact["task_id"]
        decision = {"mode": "offer_help", "utterance": "Unit-only provider response", "gesture": None,
                    "attention_ref": target, "evidence_refs": [f"evt:{target}:4:failed"],
                    "proposal": {"kind": "offer_agent_task", "target_ref": target, "summary": handoff["title"]},
                    "memory_candidates": [], "explanation": "Unit fixture, no provider was run."}
        r["mock_decision"] = decision
        r["source_dialogue_index"] = self.put("source-dialogue-index.json", {"schema": 1, "results": [fact]})
        r["provider_artifacts"] = {
            "requests": self.put_jsonl("provider/requests.jsonl", [{"input": [{"role": "user", "content": [{"type": "input_text", "text": runner.QUESTION}]}]}]),
            "task_starts": self.put_jsonl("provider/task-starts.jsonl", []),
            "config": self.put("provider/config.json", {"enabled": True, "proactivity": "quiet", "max_requests_per_session": 8,
                                                       "credential": {"source": "file", "path": private + "/absent-key"}}),
            "responses": self.put("provider/responses.json", [{"status": 200, "body": {"output": [{"type": "message",
                "content": [{"type": "output_text", "text": json.dumps(decision)}]}]}}]),
        }
        config = self.put("ui/config.toml", b'ai_enabled = true\nai_share_command_context = true\n')
        r["ui_configuration"] = dict(config)
        script = self.put("ui/source-command.py", b'#!/usr/bin/python3\n# Unit fixture; never executed.\nraise SystemExit(7)\n')
        receipt = {"pid": 1010, "parent": 1009, "pgid": 1010, "foreground_pgid": 1010, "tty": "/dev/pts/99",
                   "parent_executable": "/bin/bash", "cwd": task["repo_root"], "intended_exit_code": 7}
        command_ref = self.put("ui/source-command.json", receipt)
        r["source_command"] = {"receipt": receipt, "receipt_sha256": command_ref["sha256"]}
        actions = [{"action": "source_command_typed", "pid": original["pid"], "monotonic_ns": 2000, "script_sha256": script["sha256"]},
                   {"action": "eva_proposal_approve_clicked", "pid": original["pid"], "monotonic_ns": 2500},
                   {"action": "exact_handoff_draft_reviewed", "pid": original["pid"], "monotonic_ns": 3300,
                    "operation_id": handoff["operation_id"], "title": handoff["title"], "goal": handoff["goal"]},
                   {"action": "create_task_clicked", "pid": original["pid"], "monotonic_ns": 3600}]
        r["ui_evidence"] = self.put("ui/ui-actions.json", {"app": "anvil", "pid": original["pid"], "actions": actions, "unit_test_fixture": True})
        r["relay_closed"] = {"relay_pid": 900, "relay_exit_observed": True, "relay_exit_code": 0,
                             "workspace_socket_restored": True, "kernel_peer_identity_preserved": False}
        self.put("relay/closed.json", r["relay_closed"])
        self.event("relay_started", 400, backend=backend)
        self.event("gui_bound", 1200, gui=original, kernel_peer_identity_preserved=False, backend_peer_pid=900)
        self.handoff_event = self.event("eva_frame", 3000, frame=wire({"type": "agent_handoff", "handoff": handoff}, "length"),
                                       kind="agent_handoff", direction="server", action="forward", gui_peer={"pid": original["pid"]})
        identity = {"command": "SaveEvaDraft", "namespace": save["namespace"], "task_id": task["id"], "binding": self.binding}
        self.save_event = self.event("workspace_save_received", 3700,
            frame=wire({"Command": {"version": 2, "command": {"SaveEvaDraft": {"draft": save}}}}),
            gui_peer={"pid": original["pid"]}, **identity)
        if cut == "before_forward":
            r["held_event"] = self.event("workspace_gate_held", 3800, phase=cut, hold_deadline_monotonic_ns=8_000_000_000, **identity)
        else:
            self.event("workspace_save_forwarded", 3800, **identity)
            self.reply_event = self.event("workspace_save_reply", 4000, frame=wire({"Reply": {"Ok": {"Native": self.native}}}),
                                          success=True, **identity)
            r["save_reply"] = self.native
            r["commit_trace"] = {"task_id": task["id"], "clock": "CLOCK_MONOTONIC", "before_ns": 3850, "after_ns": 3900,
                                 "incarnation": self.native["snapshot"]["incarnation"], "sequence": 1}
            if cut == "after_success_reply":
                r["held_event"] = self.event("workspace_gate_held", 4100, phase=cut, hold_deadline_monotonic_ns=8_000_000_000, **identity)
            else:
                # Legal relay-thread race: sendall delivered the reply before
                # its forwarding log is emitted. Created still follows the
                # successful reply receipt and its durable commit.
                body = {"type": "agent_handoff_receipt", "operation_id": handoff["operation_id"],
                        "outcome": {"outcome": "task_created", "agent_task_id": task["id"]}}
                r["created_event"] = self.event("eva_frame", 4100, frame=wire({"source_seq": 3, "body": body}, "length"),
                    kind="agent_handoff_receipt", direction="client", action="forward", gui_peer={"pid": original["pid"]})
                self.event("workspace_reply_forwarded", 4200, **identity)
                replay = self.event("eva_exact_replay", 4300, frame=wire({"type": "agent_handoff", "handoff": handoff}, "length"),
                                    injected=True, bytes_changed=False)
                r["same_gui_replay"] = {"event": replay, "created_frames": 1, "observation_seconds": 1.2,
                                         "draft_visible_before": False, "draft_visible_after": False}
            r["reopened_ui"] = {"workspace_id": "unit-workspace", "visible_title": handoff["title"]}
        self.event("relay_closed", 6000, workspace_socket_restored=True, sockets_closed=True)
        self.synchronize_relay()
        log = "JTERM_WORKSPACE_NATIVE_COMMIT " + json.dumps(r["commit_trace"]) + "\n" if "commit_trace" in r else ""
        self.put("logs/workspace.log", log.encode())
        r["checkpoints"] = {label: self.checkpoint(label, cut != "before_forward", recovered=label != "before_cut")
                            for label in ("before_cut", "after_crash", "reopened")}
        if cut != "before_forward":
            baseline = copy.deepcopy(r["checkpoints"]["after_crash"]["operation"])
            baseline["binding"]["reports"] = 3
            r["coordinator_restart"].update(
                exit_observed_monotonic_ns=6200, launch_monotonic_ns=6400,
                operation_baseline={"operation": baseline, "captured_monotonic_ns": 6300,
                    "operation_document": self.put("operations/coordinator-killed.json", {"records": [baseline]})})
        if cut == "after_created":
            r["same_gui_replay"]["checkpoint"] = self.checkpoint("replay", True, recovered=True)
        trace = [{"stage": name, "monotonic_ns": timestamp} for name, timestamp in (
            ("inputs", 100), ("session_ready", 500), ("original_open", 1000), ("source_failure", 2400),
            ("handoff_reviewed", 3500), ("cut_reached", 5000), ("crashed", 5500), ("relay_closed", 6100),
            ("coordinator_ready", 6500), ("reopened", 7000), ("recovered", 7500), ("provider_final", 8000), ("completed", 8500))]
        trace[0].update(source=r["source"], sources=r["sources"])
        trace[2]["gui"], trace[9]["gui"] = original, reopened
        trace[6].update(crash)
        trace[-1]["passed"] = True
        execution = self.put_jsonl("creation-driver.jsonl", trace)
        r["execution"] = {"exit_code": 0, "error": None, "log": execution["path"], "sha256": execution["sha256"]}
        png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZ1sAAAAASUVORK5CYII=")
        r["screenshots"] = [{"role": role, **self.put(role + ".png", png)} for role in ("before-save", "reopened")]
        self.refresh()

    def put(self, name, value):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(value if isinstance(value, bytes) else (json.dumps(value, ensure_ascii=False) + "\n").encode())
        return {"path": name, "sha256": family.digest(path)}

    def put_jsonl(self, name, rows):
        return self.put(name, b"".join((json.dumps(row, ensure_ascii=False) + "\n").encode() for row in rows))

    def event(self, name, timestamp, *, frame=None, **fields):
        row = {"event_id": len(self.events) + 1, "event": name, "monotonic_ns": timestamp, "relay_pid": 900, **fields}
        if frame is not None:
            name = f"frames/{row['event_id']:06d}.bin"
            ref = self.put("relay/" + name, frame)
            row.update(frame_file=name, frame_sha256=ref["sha256"], frame_bytes=len(frame))
        self.events.append(row)
        return row

    def synchronize_relay(self):
        for index, event in enumerate(self.events, 1):
            event["event_id"] = index
        self.record["save_event_id"] = self.save_event["event_id"]
        self.record["handoff_event_id"] = self.handoff_event["event_id"]
        if hasattr(self, "reply_event"):
            self.record["save_reply_event_id"] = self.reply_event["event_id"]
        self.put_jsonl("relay/events.jsonl", self.events)

    def checkpoint(self, label, persisted, *, recovered):
        r = self.record
        catalog = {"entries": [{"id": "unit-workspace"}] if persisted else []}
        proof = {"evidence": {"workspace_id": "unit-workspace", "task_id": "unit-task", "status": "created"} if persisted else None}
        value = {"catalog": catalog, "handoff": proof, "native": self.native if persisted else None, "reads": {}}
        commands = [("catalog", {"NativeCatalog": {"after": None, "limit": 128}}, {"NativeCatalog": catalog}),
                    ("handoff", {"InspectEvaHandoffByOperation": {"binding": self.binding}}, {"EvaHandoff": proof})]
        if persisted:
            commands.append(("native", {"InspectNative": {"id": "unit-workspace"}}, {"Native": self.native}))
        for name, command, reply in commands:
            value["reads"][name] = {"request": self.put(f"reads/{label}-{name}-request.json", {"Command": {"version": 2, "command": command}}),
                                    "response": self.put(f"reads/{label}-{name}-reply.json", {"Reply": {"Ok": reply}}),
                                    "backend_peer": {"pid": r["workspace_process"]["pid"]}, "connection_is_independent": True}
        created = "unit-task" if persisted and (recovered or self.cut == "after_created") else None
        state = ("running" if persisted else "unknown") if recovered else ("running" if created else "dispatched")
        op = {"op": {"operation_id": self.binding["operation_id"], "tool": "agent.handoff", "state": state, "receipt": None},
              "binding": {"host_id": self.binding["origin_host_id"], "project_id": self.binding["project_id"],
                          "origin_revision": self.binding["origin_revision"], "created": created,
                          "reports": 4 if label in ("after_crash", "reopened") and persisted else int(created is not None)}}
        value.update(operation=op, operation_document=self.put(f"operations/{label}.json", {"records": [op]}))
        return value

    def refresh(self):
        def hashes(value):
            if isinstance(value, dict):
                key = "path" if "path" in value else "log" if "log" in value else None
                if key and "sha256" in value and isinstance(value[key], str):
                    path = self.root / value[key]
                    if not Path(value[key]).is_absolute() and path.is_file():
                        value["sha256"] = family.digest(path)
                for child in value.values():
                    hashes(child)
            elif isinstance(value, list):
                for child in value:
                    hashes(child)
        hashes(self.record)
        self.record["artifacts"] = [{"path": str(path.relative_to(self.root)), "sha256": family.digest(path)}
                                    for path in sorted(self.root.rglob("*")) if path.is_file() and path != self.path]
        self.put(self.path.name, self.record)

    def validate(self):
        return gate.validate_case(self.path, self.record, self.inputs, self.inputs_path)


class CreationEvidenceTests(unittest.TestCase):
    def archive(self, cut="before_forward"):
        temporary = tempfile.TemporaryDirectory(prefix="unit-only-eva-creation-evidence-")
        self.addCleanup(temporary.cleanup)
        return UnitArchive(Path(temporary.name), cut)

    def test_private_ui_configuration_receipt_keeps_the_prelaunch_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            config = Path(temporary) / "config.toml"
            prepared = b"eva_companion_enabled = true\n"
            config.write_bytes(prepared)
            expected = runner.digest(config)
            snapshot = runner.initial_ui_configuration(config, expected)
            config.write_bytes(prepared + b"window_scale = 1.0\n")
            self.assertEqual(snapshot, prepared)
            with self.assertRaisesRegex(RuntimeError, "private UI configuration differs"):
                runner.initial_ui_configuration(config, expected)

    def test_gtk_root_ocr_coordinates_translate_to_owned_client_and_restore_helpers(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            hosts = [("aether", "source"), ("anvil", "target")]
            session = SimpleNamespace(root=root, args=SimpleNamespace(host=hosts),
                windows={"migrated": "456"}, window_pids={"migrated": 123},
                command=lambda *args, **kwargs: SimpleNamespace(stdout=json.dumps({"pid": 123,
                    "nodes": [{"pid": 123, "showing": True, "sensitive": True}]})))
            old_screenshot = lambda *args: None
            point = [160, 100]
            old_match = lambda *args, **kwargs: tuple(point)
            task_ui = SimpleNamespace(TITLE="old-title", START="old-start", screenshot=old_screenshot,
                                      match_words=old_match)
            def opened(current, instance, find_control, ocr):
                self.assertEqual(current.args.host[0][0], "anvil")
                self.assertEqual(task_ui.START, "Start Codex")
                task_ui.screenshot(current, "current", "456")
                self.assertEqual(task_ui.match_words([], "Exact task"), (80, 50))
                self.assertTrue(find_control(123, "Start Codex"))
            task_ui.open_tasks = opened
            def capture(current, instance, prefix):
                return prefix, {"geometry": {"x": 40, "y": 25, "width": 300, "height": 200},
                                "root": {"path": "unit-only.png"}}
            gtk = SimpleNamespace(SYSTEM_PYTHON="unit-python", capture_owned_client=capture,
                unique_node=lambda nodes, pid: nodes[0])
            saved = {"id": "same-workspace", "task": {"title": "Exact task", "provider": "codex"}}
            with patch.object(runner, "module", return_value=gtk):
                result = runner.open_saved_task(session, "migrated", "anvil", saved, task_ui, "unit-ocr")
                self.assertFalse(result["start_action_invoked"])
                point[:] = [0, 0]
                session.windows["reopened"] = "456"
                session.window_pids["reopened"] = 123
                with self.assertRaisesRegex(RuntimeError, "outside the verified"):
                    runner.open_saved_task(session, "reopened", "anvil", saved, task_ui, "unit-ocr")
            self.assertIs(task_ui.screenshot, old_screenshot)
            self.assertIs(task_ui.match_words, old_match)
            self.assertEqual((task_ui.TITLE, task_ui.START), ("old-title", "old-start"))
            self.assertIs(session.args.host, hosts)

    def test_saved_rust_start_retries_expired_ocr_and_requires_fresh_visible_control(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            directory = root / "initial-ui"
            directory.mkdir()
            (directory / "ui-actions.json").write_text("{}")
            hosts = [("frost", "source")]
            session = SimpleNamespace(root=root, args=SimpleNamespace(host=hosts),
                                      window_pids={"reopened": 123})
            rendered = Mock(directory=directory)
            rendered._locate.side_effect = [subprocess.TimeoutExpired("tesseract", 1.2),
                                           (10, 20, 80, 40)]
            rendered._archive_scan.return_value = {}
            task_ui = SimpleNamespace(TITLE="old-title", START="old-start",
                                      screenshot=Mock(), match_words=Mock())
            def opened(current, instance, find_control, ocr):
                self.assertIsNone(find_control(123, "Start Claude"))
                rendered._archive_scan.assert_not_called()
                self.assertEqual(find_control(123, "Start Claude")["bounds"], [10, 20, 80, 40])
            task_ui.open_tasks = opened
            saved = {"id": "workspace", "task": {"title": "Exact task", "provider": "claude"}}
            reviewed = SimpleNamespace(app="frost", _draft_left=1304, _draft_geometry=(1600, 1048))
            with patch.object(runner, "module", return_value=SimpleNamespace(
                    RustCreationUI=Mock(return_value=rendered))):
                result = runner.open_saved_task(
                    session, "reopened", "frost", saved, task_ui, "ocr", reviewed_ui=reviewed)
            self.assertFalse(result["start_action_invoked"])
            self.assertEqual(rendered._draft_left, 1304)
            self.assertEqual(rendered._draft_geometry, (1600, 1048))
            self.assertEqual(rendered._locate.call_args_list,
                             [call("Start Claude", timeout=4, task_pane=True)] * 2)
            rendered._record.assert_called_once()
            self.assertEqual((task_ui.TITLE, task_ui.START), ("old-title", "old-start"))

    def test_gtk_saved_title_retries_block_ocr_on_same_owned_pixels(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source_image = SimpleNamespace(width=400, height=300)
            image_context = MagicMock()
            image_context.__enter__.return_value = source_image
            image = Mock()
            image.open.return_value = image_context
            gray = Mock()
            resized = Mock()
            gray.resize.return_value = resized
            image_ops = Mock()
            image_ops.grayscale.return_value = gray
            image_ops.invert.return_value = gray
            image_ops.autocontrast.return_value = gray
            pil = SimpleNamespace(Image=image, ImageOps=image_ops)
            commands = []
            tsv = "level\ttext\n5\tEvaRestart\n"
            def command(*args, **kwargs):
                commands.append(args)
                return SimpleNamespace(stdout=tsv)
            session = SimpleNamespace(root=root, args=SimpleNamespace(host=[("anvil", "binary")]),
                windows={"original": "456"}, window_pids={"original": 123}, command=command)
            def match(rows, label, *args, **kwargs):
                return (160, 100) if any(row["text"] == label for row in rows) else None
            task_ui = SimpleNamespace(TITLE="old-title", START="old-start", screenshot=lambda *args: None,
                                      match_words=match)
            def opened(current, instance, find_control, ocr):
                task_ui.screenshot(current, "current", "456")
                self.assertEqual(task_ui.match_words([], "EvaRestart"), (80, 50))
                self.assertIsNone(task_ui.match_words([], "Unrelated control"))
                self.assertEqual(len(commands), 1)
            task_ui.open_tasks = opened
            def capture(current, instance, prefix):
                (prefix.parent / "unit-only.png").write_bytes(b"unit-only owned screenshot")
                return prefix, {"geometry": {"x": 40, "y": 25, "width": 300, "height": 200},
                                "root": {"path": "unit-only.png"}}
            gtk = SimpleNamespace(SYSTEM_PYTHON="unit-python", capture_owned_client=capture)
            saved = {"id": "same-workspace", "task": {"title": "EvaRestart", "provider": "claude"}}
            with patch.object(runner, "module", return_value=gtk), patch.dict("sys.modules", {"PIL": pil}):
                runner.open_saved_task(session, "original", "anvil", saved, task_ui, "unit-ocr")
            self.assertEqual(commands[0][0], "unit-ocr")
            self.assertEqual(commands[0][3:], ("--psm", "6", "-c", "tessedit_create_tsv=1"))
            pixels = root / "saved-task-captures-original/title-ocr-000.png"
            image.open.assert_called_once_with(pixels.parent / "unit-only.png")
            image_ops.grayscale.assert_called_once_with(source_image)
            image_ops.invert.assert_called_once_with(gray)
            image_ops.autocontrast.assert_called_once_with(gray)
            gray.resize.assert_called_once_with((800, 600))
            resized.save.assert_called_once_with(pixels)
            self.assertEqual(pixels.with_suffix(".tsv").read_text(), tsv)

    def test_cross_adapter_cli_rejects_unit_only_fabricated_reports(self):
        archive = self.archive("after_created")
        cross_gate = runner.module("unit_cross_adapter_cli", HERE / "validate_cross_adapter.py")
        with self.assertRaisesRegex(ValueError, "unit-only fabricated"):
            cross_gate.validate(archive.path, archive.inputs_path, "anvil", "aether")

    def test_complete_cross_adapter_fixture_validates_both_products_and_same_uuid(self):
        archive = self.archive("after_created")
        record = archive.record
        target_hash = "4" * 64
        record["binary_sha256"]["aether"] = target_hash
        record["resume_source"] = copy.deepcopy(archive.inputs["repositories"]["aether"])
        record["resume_source_after"] = copy.deepcopy(record["resume_source"])
        record["driver_files"] = runner.driver_files("anvil", "aether")
        cargo = [{"reason": "compiler-artifact", "package_id": "unit-aether",
                  "target": {"name": "tauri-terminal-lab", "kind": ["bin"]},
                  "profile": {"test": False}, "features": ["eva-handoff-recovery"],
                  "executable": "/unit/aether"}, {"reason": "build-finished", "success": True}]
        record["resume_build_receipt"] = {
            **archive.put_jsonl("resume/desktop-build.jsonl", cargo), "package_id": "unit-aether",
            "target": "tauri-terminal-lab", "features": ["eva-handoff-recovery"],
            "executable_sha256": target_hash}
        record["cross_adapter"] = {
            "passed": True, "source_app": "anvil", "target_app": "aether",
            "source_gui": copy.deepcopy(record["reopened_gui"]),
            "source_close": {**record["reopened_gui"], "signal": "SIGKILL", "pidfd_exit_observed": True},
            "target_gui": {"pid": 1006, "start_ticks": 60, "exe_sha256": target_hash, "xid": "106"},
            "saved_task_id": "unit-task", "workspace_id": "unit-workspace",
            "ui": {"workspace_id": "unit-workspace", "visible_title": record["save"]["task"]["title"]},
            "provider_counts": dict(runner.ONE),
            "checkpoint": archive.checkpoint("cross-adapter", True, recovered=True)}
        trace = [json.loads(line) for line in (archive.root / "creation-driver.jsonl").read_text().splitlines()]
        trace.insert(-2, {"stage": "cross_adapter_adopted", "monotonic_ns": 7750})
        archive.put_jsonl("creation-driver.jsonl", trace)
        png = (archive.root / "reopened.png").read_bytes()
        record["screenshots"].append({"role": "cross-adapter", **archive.put("cross-adapter.png", png)})
        archive.refresh()
        self.assertTrue(archive.validate()["passed"])
        record["cross_adapter"]["target_app"] = "anvil"
        archive.refresh()
        with self.assertRaises(ValueError):
            archive.validate()

    def test_cross_adapter_requires_the_exact_created_task_and_approval_binding(self):
        archive = self.archive("after_created")
        saved = archive.native["snapshot"]
        current = copy.deepcopy(saved)
        runner.validate_cross_adapter(saved, current, "forge", "aether", runner.ONE)
        for field, value in (("id", "another-workspace"), ("namespace", "another-profile"),
                             ("live", True), ("preparing", True), ("ownership_locked", True)):
            changed = copy.deepcopy(current)
            changed[field] = value
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                runner.validate_cross_adapter(saved, changed, "forge", "aether", runner.ONE)
        for field, value in (("id", "another-task"), ("status", "running"), ("eva_handoff", None)):
            changed = copy.deepcopy(current)
            changed["task"][field] = value
            with self.subTest(task_field=field), self.assertRaises(RuntimeError):
                runner.validate_cross_adapter(saved, changed, "forge", "aether", runner.ONE)
        with self.assertRaisesRegex(RuntimeError, "different products"):
            runner.validate_cross_adapter(saved, current, "forge", "forge", runner.ONE)
        with self.assertRaisesRegex(RuntimeError, "another provider"):
            runner.validate_cross_adapter(saved, current, "forge", "aether",
                                          {"coordinator_requests": 2, "task_provider_starts": 0})

    def test_complete_before_persistence_fixture_passes_real_validator(self):
        archive = self.archive()
        observed = archive.validate()
        self.assertTrue(archive.record["unit_test_fixture"])
        self.assertEqual((observed["passed"], observed["catalog_count"], observed["task_provider_starts"]), (True, 0, 0))

    def test_creation_cannot_skip_the_frozen_window_manager_receipt(self):
        archive = self.archive()
        source = copy.deepcopy(archive.inputs["repositories"]["jcompanion"])
        archive.inputs["auxiliary"] = {"jwm": source}
        archive.put("unit-inputs.json", archive.inputs)
        archive.record.update(auxiliary_sources={"jwm": source}, auxiliary_sources_after={"jwm": source},
                              inputs_sha256=family.digest(archive.inputs_path))
        archive.record["binary_sha256"]["jwm"] = "a" * 64
        archive.refresh()
        with self.assertRaisesRegex(ValueError, "missing artifact reference"):
            archive.validate()

    def test_complete_created_fixture_accepts_the_reply_forwarding_log_race(self):
        archive = self.archive("after_created")
        created = archive.record["created_event"]["event_id"]
        delivered = next(row["event_id"] for row in archive.events if row["event"] == "workspace_reply_forwarded")
        self.assertLess(created, delivered)
        self.assertEqual(archive.validate()["catalog_count"], 1)

    def test_created_replay_rejects_a_visible_composer_as_its_baseline(self):
        proof = self.archive("after_created")
        proof.record["same_gui_replay"].update(draft_visible_before=True, draft_visible_after=True)
        proof.refresh()
        with self.assertRaisesRegex(ValueError, "settled composer state"):
            proof.validate()

    def test_complete_commit_before_created_fixture_keeps_the_success_reply_held(self):
        archive = self.archive("after_success_reply")
        self.assertEqual(archive.validate()["catalog_count"], 1)
        self.assertFalse(any(row["event"] == "workspace_reply_forwarded" for row in archive.events))
        self.assertIsNone(archive.record["checkpoints"]["before_cut"]["operation"]["binding"]["created"])
        self.assertEqual(archive.record["checkpoints"]["reopened"]["operation"]["binding"]["created"], "unit-task")

    def test_restart_rejects_old_running_at_either_checkpoint_after_killed_ledger(self):
        for cut in ("after_success_reply", "after_created"):
            for label in ("after_crash", "reopened"):
                for reports in (1, 3):
                    with self.subTest(cut=cut, checkpoint=label, reports=reports):
                        archive = self.archive(cut)
                        value = archive.record["checkpoints"][label]
                        value["operation"]["binding"]["reports"] = reports
                        archive.put(value["operation_document"]["path"], {"records": [value["operation"]]})
                        archive.refresh()
                        # reports=3 exceeds before_cut, but is still the killed
                        # daemon's ledger and proves no new recovery.
                        with self.assertRaisesRegex(RuntimeError, "advance beyond its killed ledger"):
                            archive.validate()

    def test_restart_baseline_preserves_bytes_and_old_running_keeps_waiting(self):
        archive = self.archive("after_created")
        profile = archive.root / "unit-profile"
        profile.mkdir()
        row = copy.deepcopy(archive.record["coordinator_restart"]["operation_baseline"]["operation"])
        raw = (json.dumps({"records": [row]}, indent=3) + "  \n").encode()
        (profile / "operations.json").write_bytes(raw)
        baseline = runner.archive_operation_baseline(profile, archive.binding, "unit-task", archive.root)
        self.assertEqual((archive.root / baseline["operation_document"]["path"]).read_bytes(), raw)
        self.assertEqual(baseline["operation"], row)
        self.assertIsNone(runner.recovered_operation(profile, archive.binding, "unit-task", after_reports=3))
        row["binding"]["reports"] = 4
        (profile / "operations.json").write_bytes(wire({"records": [row]}))
        self.assertEqual(runner.recovered_operation(profile, archive.binding, "unit-task", after_reports=3), row)

    def test_gui_only_diagnostic_does_not_require_coordinator_report_advancement(self):
        archive = self.archive("after_created")
        archive.record["restart_mode"] = "gui"
        archive.record["coordinator_restart"] = {"performed": False}
        for label in ("after_crash", "reopened"):
            value = archive.record["checkpoints"][label]
            value["operation"]["binding"]["reports"] = 1
            archive.put(value["operation_document"]["path"], {"records": [value["operation"]]})
        archive.refresh()
        self.assertTrue(archive.validate()["passed"])

    def test_extra_raw_provider_call_and_counter_change_are_rejected(self):
        archive = self.archive()
        archive.put_jsonl("provider/requests.jsonl", [{"text": runner.QUESTION}, {"text": "unwanted second call"}])
        archive.refresh()
        with self.assertRaisesRegex((RuntimeError, ValueError), "provider logs"):
            archive.validate()
        archive = self.archive()
        archive.record["provider_counts"]["final"]["task_provider_starts"] = 1
        with self.assertRaisesRegex((RuntimeError, ValueError), "extra provider"):
            archive.validate()

    def test_duplicate_original_gui_save_and_created_frames_are_rejected(self):
        for kind in ("workspace_save_received", "agent_handoff_receipt"):
            with self.subTest(kind=kind):
                archive = self.archive("after_created")
                original = archive.save_event if kind == "workspace_save_received" else archive.record["created_event"]
                duplicate = copy.deepcopy(original)
                duplicate["monotonic_ns"] = 5000
                archive.events.insert(-1, duplicate)
                archive.synchronize_relay()
                archive.refresh()
                with self.assertRaises((RuntimeError, ValueError)):
                    archive.validate()

    def test_created_before_successful_save_reply_is_rejected_even_with_valid_hashes(self):
        archive = self.archive("after_created")
        created = archive.record["created_event"]
        times = [row["monotonic_ns"] for row in archive.events]
        archive.events.remove(created)
        archive.events.insert(archive.events.index(archive.reply_event), created)
        for row, timestamp in zip(archive.events, times):
            row["monotonic_ns"] = timestamp
        archive.synchronize_relay()
        archive.refresh()
        with self.assertRaises((RuntimeError, ValueError)):
            archive.validate()

    def test_wrong_project_binding_and_foreign_source_identity_are_rejected(self):
        archive = self.archive()
        archive.record["save"]["task"]["eva_handoff"] = {**archive.binding, "project_id": "foreign-project"}
        with self.assertRaisesRegex((RuntimeError, ValueError), "operation/project/origin"):
            archive.validate()
        archive = self.archive()
        archive.record["source"] = {**archive.record["source"], "commit": "f" * 40}
        with self.assertRaisesRegex((RuntimeError, ValueError), "frozen inputs"):
            archive.validate()

    def test_incomplete_matrix_cannot_be_reported_as_five_terminal_acceptance(self):
        archive = self.archive()
        result = gate.validate_matrix([archive.root], archive.inputs_path)
        self.assertFalse(result["passed"])
        self.assertTrue(any("15 cases" in error for error in result["errors"]))


if __name__ == "__main__":
    unittest.main()
