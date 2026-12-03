#!/usr/bin/env python3
"""Exercise actual Eva task creation at three crash cuts in a private GUI."""
from __future__ import annotations

import argparse
import contextlib
import csv
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace


HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


native = module("creation_native_support", HERE.parent / "native.py")
family = module("creation_family_support", HERE.parent / "run.py")
relay_api = module("creation_relay_support", HERE / "relay.py")
require, digest, wait_for = native.require, native.digest, native.wait_for
CASES = ("before_forward", "after_success_reply", "after_created")
ADAPTERS = {"anvil": "gtk_ui", "forge": "gtk_ui", "aether": "aether_ui",
            "ember": "rust_ui", "frost": "rust_ui"}
ZERO = {"coordinator_requests": 0, "task_provider_starts": 0}
ONE = {"coordinator_requests": 1, "task_provider_starts": 0}
QUESTION = "Prepare an isolated task draft for the failed command. Do not start the task."


def reference(path, root):
    return {"path": str(path.relative_to(root)), "sha256": digest(path)}


def write_json(path, value):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")
    path.chmod(0o600)


def initial_ui_configuration(path, declared_digest):
    configured = path.read_bytes()
    require(hashlib.sha256(configured).hexdigest() == declared_digest,
            "private UI configuration differs from its prelaunch receipt")
    return configured


def binding_for(handoff):
    context = handoff["context"]
    return {"operation_id": handoff["operation_id"], "origin_host_id": context["host_id"],
            "project_id": context["project_id"], "origin_revision": context["revision"]}


def driver_files(app, resume_app=None):
    adapter = ADAPTERS[app] + ".py"
    names = {"run.py", "relay.py", "validate_creation.py", adapter, "gtk_ui.py", "../native.py", "../run.py"}
    if resume_app:
        names.add(ADAPTERS[resume_app] + ".py")
    return {name: digest(HERE / name) for name in sorted(names)}


def operation(profile, operation_id):
    path = profile / "operations.json"
    if not path.is_file():
        return None, None
    document = relay_api.decode(path.read_bytes())
    records = document.get("records", [])
    require(len(records) == 1, "a fresh creation case must contain exactly one operation")
    rows = [row for row in records if row["op"]["operation_id"] == operation_id]
    require(len(rows) == 1, "coordinator lost the exact approved operation")
    return rows[0], document


def validate_operation(row, binding, task_id, state=None):
    require(row["op"]["operation_id"] == binding["operation_id"]
            and row["op"]["tool"] == "agent.handoff" and row["op"]["receipt"] is None,
            "a draft was lost or incorrectly reported as completed work")
    require(row["binding"]["host_id"] == binding["origin_host_id"]
            and row["binding"]["project_id"] == binding["project_id"]
            and row["binding"]["origin_revision"] == binding["origin_revision"],
            "operation origin host/project/revision changed")
    require(row["binding"]["created"] == task_id, "operation bound a different created task")
    require(row["op"]["state"] in {"dispatched", "running", "unknown"}, "draft acquired a terminal operation outcome")
    if state is not None:
        require(row["op"]["state"] == state, "operation did not recover the expected state")


def archive_operation_baseline(profile, binding, task_id, output):
    """Read only after confirmed coordinator exit, before its replacement starts."""
    raw = (profile / "operations.json").read_bytes()
    document = relay_api.decode(raw)
    records = document.get("records", [])
    require(len(records) == 1, "restart baseline must contain the one approved operation")
    row = records[0]
    require(row["binding"]["created"] in (None, task_id), "restart baseline bound an unrelated task")
    validate_operation(row, binding, row["binding"]["created"])
    require(type(row["binding"]["reports"]) is int and row["binding"]["reports"] >= 0,
            "restart baseline has an invalid report version")
    path = output / "operations/coordinator-killed.json"
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_bytes(raw)
    path.chmod(0o600)
    return {"operation": row, "operation_document": reference(path, output),
            "captured_monotonic_ns": time.monotonic_ns()}


def validate_report_advanced(row, after_reports):
    require(type(row["binding"]["reports"]) is int and row["binding"]["reports"] > after_reports,
            "coordinator recovery did not advance beyond its killed ledger")


def validate_native(value, save, app, saved=None):
    require(value.get("control") is None, "read-only observer acquired task control")
    snapshot = value["snapshot"]
    task = save["task"]
    require(snapshot["task"] == task and snapshot["namespace"] == save["namespace"],
            "persisted task differs from the real frontend Save frame")
    require(task["status"] == "created" and snapshot["saved_draft"] is (app == "aether")
            and all(snapshot[key] is False for key in ("live", "preparing", "ownership_locked", "interrupted")),
            "recovery started a task or altered the draft lifecycle")
    if saved is not None:
        require(snapshot["id"] == saved["id"] and snapshot["incarnation"] == saved["incarnation"]
                and snapshot["sequence"] >= saved["sequence"], "native identity or revision changed across GUI restart")
    return snapshot


class Observer:
    """Read only commands, independent socket, archived original request/reply."""
    def __init__(self, endpoint, backend_pid, output):
        self.endpoint, self.backend_pid, self.output = Path(endpoint), backend_pid, output
        self.sequence = 0

    def call(self, command):
        require(isinstance(command, dict) and len(command) == 1
                and next(iter(command)) in relay_api.READ_ONLY, "observer cannot submit a mutable command")
        request = json.dumps({"Command": {"version": 2, "command": command}}, separators=(",", ":")).encode() + b"\n"
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(3)
            stream.connect(str(self.endpoint))
            credentials = relay_api.peer(stream)
            require(credentials["pid"] == self.backend_pid, "observer reached a different Workspace process")
            stream.sendall(request)
            response, tail = relay_api.read_line(stream)
        require(not tail, "unexpected bytes following a read-only Workspace reply")
        value = relay_api.packet(response, "newline")
        require("Ok" in value.get("Reply", {}), "independent Workspace inspection failed")
        self.sequence += 1
        root = self.output / "reads"
        root.mkdir(mode=0o700, exist_ok=True)
        request_file, response_file = root / f"{self.sequence:03d}-request.json", root / f"{self.sequence:03d}-reply.json"
        request_file.write_bytes(request)
        response_file.write_bytes(response)
        return value["Reply"]["Ok"], {
            "request": reference(request_file, self.output), "response": reference(response_file, self.output),
            "backend_peer": credentials, "connection_is_independent": True,
            "monotonic_ns": time.monotonic_ns(),
        }


def checkpoint(observer, profile, output, label, binding, save, app, persisted, saved=None):
    catalog, catalog_ref = observer.call({"NativeCatalog": {"after": None, "limit": 128}})
    proof, proof_ref = observer.call({"InspectEvaHandoffByOperation": {"binding": binding}})
    entries = catalog["NativeCatalog"]["entries"]
    evidence = proof["EvaHandoff"]["evidence"]
    result = {"catalog": catalog["NativeCatalog"], "handoff": proof["EvaHandoff"],
              "native": None, "reads": {"catalog": catalog_ref, "handoff": proof_ref}}
    if persisted:
        require(len(entries) == 1 and evidence is not None and evidence["task_id"] == save["task"]["id"]
                and evidence["status"] == "created", "saved operation did not resolve to its one created task")
        value, native_ref = observer.call({"InspectNative": {"id": evidence["workspace_id"]}})
        snapshot = validate_native(value["Native"], save, app, saved)
        require(entries[0]["id"] == snapshot["id"] == evidence["workspace_id"], "catalog contains a different draft")
        result["native"], result["reads"]["native"] = value["Native"], native_ref
    else:
        require(entries == [] and evidence is None, "uncommitted Save became a task or durable operation binding")
    row, document = operation(profile, binding["operation_id"])
    require(row is not None, "approved operation disappeared")
    path = output / "operations" / f"{label}.json"
    write_json(path, document)
    result["operation"], result["operation_document"] = row, reference(path, output)
    return result


def recovered_operation(profile, binding, task_id, *, after_reports=None):
    row, _ = operation(profile, binding["operation_id"])
    if row is None:
        return None
    require(row["op"]["receipt"] is None and row["op"]["state"] not in {"succeeded", "failed", "cancelled"},
            "recovery fabricated a terminal operation outcome")
    if row["binding"]["created"] != task_id:
        require(row["binding"]["created"] is None, "recovery associated an unrelated task")
        return None
    if after_reports is not None:
        require(type(row["binding"]["reports"]) is int, "recovery has an invalid report version")
        if row["binding"]["reports"] <= after_reports:
            return None
    state = "running" if task_id is not None else "unknown"
    return row if row["op"]["state"] == state else None


def configure_creation_provider(session, arrange_provider):
    profile, coordinator = native.configure_providers(session, arrange_provider)
    config_path = coordinator / "provider.json"
    config = json.loads(config_path.read_text())
    config.update(enabled=True, max_requests_per_session=8, daily_budget_usd=.10,
                  credential={"source": "file", "path": str(coordinator / "deliberately-absent-key")})
    write_json(config_path, config)
    (profile / "launches").touch(mode=0o600)
    (coordinator / "provider-fixture-requests.jsonl").touch(mode=0o600)
    return profile, coordinator


def set_offer(coordinator, fact, envelope):
    require(fact["status"] == "failed" and type(fact["revision"]) is int and fact["revision"] > 0,
            "a real failed command fact is required before offering a draft")
    target = "task:" + fact["task_id"]
    outcome = {"mode": "offer_help", "utterance": "The command failed. I can prepare an isolated task draft.",
               "gesture": None, "attention_ref": target,
               "evidence_refs": [f"evt:{target}:{fact['revision']}:failed"],
               "proposal": {"kind": "offer_agent_task", "target_ref": target, "summary": "EvaCreation"},
               "memory_candidates": [], "explanation": "The real private terminal reported a failed exit status."}
    write_json(coordinator / "provider-fixture-responses.json", [{"status": 200, "body": envelope(outcome)}])
    return outcome


def kill_coordinator(process):
    identity = relay_api.process_identity(process.pid)
    descriptor = os.pidfd_open(process.pid)
    try:
        require(relay_api.process_identity(process.pid) == identity, "coordinator changed before its crash")
        signal.pidfd_send_signal(descriptor, signal.SIGKILL)
        require(select.select([descriptor], [], [], 5)[0], "coordinator pidfd did not observe exit")
        require(process.wait(timeout=3) == -signal.SIGKILL, "coordinator did not exit from SIGKILL")
    finally:
        os.close(descriptor)
    return {"signal": "SIGKILL", "pidfd_exit_observed": True, **identity}


def copy_tree(source, destination):
    for path in sorted(source.rglob("*")):
        require(not path.is_symlink(), "evidence archive contains a symlink")
        if path.is_file():
            target = destination / path.relative_to(source)
            target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            shutil.copyfile(path, target)


def source_record(args):
    result = {"source": family.identity(args.repo, args.app),
              "sources": {"jcompanion": family.identity(args.coordinator_source, "jcompanion"),
                          "jterm_core": family.identity(args.workspace_source, "jterm_core")},
              "auxiliary_sources": {name: family.identity(getattr(args, option + "_source"), name)
                                    for name, option in (("jsh", "shell"), ("jwm", "wm"))
                                    if getattr(args, option + "_source") is not None}}
    if getattr(args, "resume_app", None):
        result["resume_source"] = family.identity(args.resume_repo, args.resume_app)
    return result


def validate_cross_adapter(saved, current, source_app, target_app, counts):
    require(source_app != target_app, "cross-adapter acceptance requires two different products")
    require(current["id"] == saved["id"], "cross-adapter workspace identity changed")
    require(current["namespace"] == saved["namespace"], "cross-adapter task namespace changed")
    require(current["task"] == saved["task"], "cross-adapter task UUID, content or Eva approval binding changed")
    require(current["task"]["status"] == "created", "cross-adapter adoption started the task")
    require(not any(current[key] for key in ("live", "preparing", "ownership_locked")),
            "cross-adapter adoption acquired execution ownership")
    require(counts == ONE, "cross-adapter adoption invoked another provider")


def open_saved_task(session, instance, app, saved, task_ui, ocr, *, reviewed_ui=None):
    """Select by existing UI, then read the exact GTK Start control without invoking it."""
    old_title, old_start, old_hosts = task_ui.TITLE, task_ui.START, session.args.host
    old_screenshot, old_match_words = task_ui.screenshot, task_ui.match_words
    matched_points = []
    captures = []
    capture_dir = session.root / ("saved-task-captures-" + instance)
    task_ui.TITLE, task_ui.START = saved["task"]["title"], "Start " + saved["task"]["provider"].title()
    session.args.host = sorted(old_hosts, key=lambda host: host[0] != app)
    find_control = None
    rendered_start = None
    if app in {"anvil", "forge"}:
        gtk = module("saved_task_gtk_probe", HERE / "gtk_ui.py")
        expected_pid = session.window_pids[instance]
        def start_presence(pid, label):
            require(pid == expected_pid and label == task_ui.START, "GTK Start probe changed its task or GUI owner")
            result = session.command(gtk.SYSTEM_PYTHON, str(HERE / "gtk_ui.py"), "--probe", str(pid),
                                     json.dumps({"name": label, "kind": "button"}), timeout=7)
            response = json.loads(result.stdout)
            require(response.get("pid") == pid, "GTK Start probe returned a different process")
            node = gtk.unique_node(response["nodes"], pid)
            return node if node and node.get("sensitive") is True else None
        find_control = start_presence
        capture_dir.mkdir(mode=0o700)
        def capture_client(current_session, label, window):
            require(current_session is session and str(window) == str(session.windows[instance]),
                    "OCR capture changed its owned client")
            image, receipt = gtk.capture_owned_client(session, instance, capture_dir / f"frame-{len(captures):03d}")
            captures.append(receipt)
            return capture_dir / receipt["root"]["path"]
        def owned_match_words(rows, label, prefer_right=True, *, x_bounds=None):
            point = old_match_words(rows, label, prefer_right, x_bounds=x_bounds)
            if point is None and label == task_ui.TITLE:
                # Sparse OCR can omit a short navigation title. Retry block
                # segmentation on these same owned pixels before clicking.
                from PIL import Image, ImageOps
                require(captures, "title OCR lacks an owned root capture")
                original = capture_dir / captures[-1]["root"]["path"]
                pixels = capture_dir / f"title-ocr-{len(captures) - 1:03d}.png"
                with Image.open(original) as source:
                    gray = ImageOps.autocontrast(ImageOps.invert(ImageOps.grayscale(source)))
                    gray.resize((source.width * 2, source.height * 2)).save(pixels)
                output = session.command(str(ocr), str(pixels), "stdout", "--psm", "6",
                                         "-c", "tessedit_create_tsv=1").stdout
                pixels.with_suffix(".tsv").write_text(output)
                point = old_match_words(csv.DictReader(io.StringIO(output), delimiter="\t"),
                                        label, prefer_right, x_bounds=x_bounds)
            if point is None:
                return None
            require(captures, "OCR input lacks an owned root capture")
            geometry = captures[-1]["geometry"]
            # Existing GTK task OCR uses scale 2. Its ordinary click callback
            # expects client-relative points, while the pixels came from root.
            scale = 2
            x, y = point[0] - geometry["x"] * scale, point[1] - geometry["y"] * scale
            require(0 <= x < geometry["width"] * scale and 0 <= y < geometry["height"] * scale,
                    "OCR matched outside the verified GTK client")
            matched_points.append({"label": label, "root_point": point, "client_point": [x, y],
                                   "scale": scale, "frame": len(captures) - 1})
            return x, y
        task_ui.screenshot, task_ui.match_words = capture_client, owned_match_words
    elif app in {"ember", "frost"}:
        rust = module("saved_task_rust_probe", HERE / "rust_ui.py")
        rendered_start = rust.RustCreationUI(session, app, instance=instance, ocr=ocr)
        directory = session.root / ("saved-task-controls-" + instance)
        rendered_start.directory.rename(directory)
        rendered_start.directory = directory
        reviewed_frost_pane = app == "frost" and getattr(reviewed_ui, "app", None) == "frost"
        if reviewed_frost_pane:
            # Reuse only the pane bounds reviewed before Save. Every poll still
            # captures the new owned window and checks its current geometry.
            rendered_start._draft_left = reviewed_ui._draft_left
            rendered_start._draft_geometry = reviewed_ui._draft_geometry
        expected_pid = session.window_pids[instance]
        def start_presence(pid, label):
            require(pid == expected_pid and label == task_ui.START, "rendered Start probe changed its task or GUI owner")
            try:
                box = rendered_start._locate(label, timeout=4, task_pane=reviewed_frost_pane)
            except (TimeoutError, subprocess.TimeoutExpired):
                # A short presence poll may exhaust its OCR budget while the
                # task pane is still settling. Let open_tasks capture it again.
                return None
            rendered_start._record("saved_start_visible", label=label, bounds=list(box),
                                   **rendered_start._archive_scan("saved-start"))
            return {"pid": pid, "label": label, "bounds": list(box)}
        find_control = start_presence
    try:
        task_ui.open_tasks(session, instance, find_control, ocr)
    finally:
        task_ui.TITLE, task_ui.START, session.args.host = old_title, old_start, old_hosts
        task_ui.screenshot, task_ui.match_words = old_screenshot, old_match_words
        if captures:
            write_json(capture_dir / "index.json", {"schema": "owned-client-root-crop/v1",
                "ocr_coordinate_space": "private-root", "frames": captures, "matches": matched_points})
    return {"workspace_id": saved["id"], "visible_title": saved["task"]["title"],
            "start_action_visible": True, "start_action_invoked": False,
            **({"capture_evidence": {"path": "saved-task-captures/" + instance + "/index.json",
                                     "sha256": digest(capture_dir / "index.json")}} if captures else {}),
            **({"start_evidence": {"path": "saved-task-controls/" + instance + "/ui-actions.json",
                                   "sha256": digest(rendered_start.directory / "ui-actions.json")}}
               if rendered_start is not None else {})}


def run_case(args, cut):
    output = args.output / cut
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    report_path = output / f"{args.app}-creation-case.json"
    report = {"schema": family.SCHEMA, "kind": "native_creation", "app": args.app, "case": cut,
              "variant": "recovery", "restart_mode": args.restart_mode, "passed": False,
              "acceptance_layer": "actual_native_creation", "driver_sha256": digest(__file__),
              "driver_files": driver_files(args.app, getattr(args, "resume_app", None)), "inputs_sha256": digest(args.inputs),
              "scope": {"actual_frontend_save": True, "sqlite_mid_transaction_crash": False,
                        "replay": "same GUI after Created" if cut == "after_created" else "not exercised",
                        "real_provider_requests": False}, "checkpoints": {}, "screenshots": []}
    trace = (output / "creation-driver.jsonl").open("w")

    def event(stage, **data):
        trace.write(json.dumps({"stage": stage, "monotonic_ns": time.monotonic_ns(), **data}) + "\n")
        trace.flush()

    def picture(session, name, instance):
        path = output / f"{name}.png"
        session.command("import", "-window", str(session.windows[instance]), str(path), timeout=10)
        report["screenshots"].append({"role": name, **reference(path, output)})

    session = relay = ui = profile = coordinator = None
    # Leave room for the nested desktop's Workspace Unix socket while keeping
    # its state and task worktrees inside the same owned runtime directory.
    temporary = tempfile.TemporaryDirectory(prefix="ec-")
    sys.path.insert(0, str(args.coordinator_source / "tests"))
    try:
        from native_windows import NativeSession, edit_setting
        import native_eva_task_restart as task_ui
        from cognition_contracts import envelope

        inputs = family.load_inputs(args.inputs)
        report.update(source_record(args))
        family.validate_sources({args.app: report["source"], **report["sources"]},
                                (args.app, "jcompanion", "jterm_core"), inputs)
        if getattr(args, "resume_app", None):
            family.validate_sources({args.resume_app: report["resume_source"]}, (args.resume_app,), inputs)
            resume_output = output / "resume"
            resume_output.mkdir(mode=0o700)
            report["resume_build_receipt"] = native.build_receipt(
                args.resume_build_receipt, args.resume_binary, args.resume_app, resume_output)
            report["resume_build_receipt"]["path"] = "resume/" + report["resume_build_receipt"]["path"]
        require(report["auxiliary_sources"] == inputs.get("auxiliary", {}), "auxiliary sources differ from frozen inputs")
        event("inputs", source=report["source"], sources=report["sources"], auxiliary_sources=report["auxiliary_sources"], argv=sys.argv)
        report["build_receipt"] = native.build_receipt(args.build_receipt, args.binary, args.app, output)
        for name, option, read_receipt in (("jsh", "shell", native.shell_build_receipt), ("jwm", "wm", native.wm_build_receipt)):
            binary = getattr(args, option)
            if binary is not None:
                report[option + "_build_receipt"] = read_receipt(getattr(args, option + "_build_receipt"), binary, output)
                require(report[option + "_build_receipt"]["source"] == inputs.get("auxiliary", {}).get(name),
                        f"{name} build receipt refers to a different frozen source")
        prior = os.environ.get("EVA_NATIVE_ARCHIVE_DIR")
        os.environ["EVA_NATIVE_ARCHIVE_DIR"] = temporary.name
        try:
            session = native.private_session_type(NativeSession, edit_setting)(SimpleNamespace(
                host=[(args.app, args.binary)] + ([(args.resume_app, args.resume_binary)]
                     if getattr(args, "resume_app", None) else []), daemon=args.daemon, wm=args.wm, shell=args.shell,
                renderer="cairo", compositor="glx" if args.wm else "xrender", screen="1600x1050", frame_sync=bool(args.wm),
                task_canvas=False, performance_run=True,
                aether_fixtures=(args.aether_source / "scripts/test-two-local-webkit.py" if args.aether_source else None)))
        finally:
            if prior is None:
                os.environ.pop("EVA_NATIVE_ARCHIVE_DIR", None)
            else:
                os.environ["EVA_NATIVE_ARCHIVE_DIR"] = prior
        profile, coordinator = configure_creation_provider(session, task_ui.arrange_provider)
        if args.app == "frost":
            session.env.update(LIBGL_ALWAYS_SOFTWARE="1", WGPU_BACKEND="vulkan")
        adapter_name = ADAPTERS[args.app]
        adapter = module("creation_adapter_" + args.app, HERE / (adapter_name + ".py"))
        if getattr(args, "resume_app", None):
            target_adapter_name = ADAPTERS[args.resume_app]
            target_adapter = module("resume_adapter", HERE / (target_adapter_name + ".py"))
            report["resume_ui_configuration"] = target_adapter.configure_session(session, args.resume_app)
        report["ui_configuration"] = adapter.configure_session(session, args.app)
        # Some GUIs rewrite their config while closing. Preserve the exact
        # prepared input before the application can mutate its private file.
        ui_config = initial_ui_configuration(session.root / "config" / args.app / "config.toml",
                                             report["ui_configuration"]["sha256"])
        session.env["JTERM_WORKSPACE_NATIVE_TIMING"] = "1"
        server_binary = session.root / "bin/jterm-sessiond"
        shutil.copyfile(args.workspace, server_binary)
        server_binary.chmod(0o700)
        session.binary_hashes["jterm-sessiond"] = digest(server_binary)
        if args.bridge:
            helper = session.root / "bin/aether-terminal-host"
            shutil.copyfile(args.bridge, helper)
            helper.chmod(0o700)
            session.binary_hashes["aether-terminal-host"] = digest(helper)
        report["binary_sha256"] = dict(session.binary_hashes)
        if getattr(args, "resume_app", None):
            require(report["resume_build_receipt"]["executable_sha256"] == session.binary_hashes[args.resume_app],
                    "resume GUI changed between build admission and its private copy")
        for name, binary in ((args.app, args.binary), ("jcompaniond", args.daemon),
                             ("jterm-sessiond", args.workspace), ("jsh", args.shell), ("jwm", args.wm)):
            if binary is not None:
                require(report["binary_sha256"][name] == digest(binary), f"private {name} binary copy changed")
        session.start_display()
        if args.wm is not None:
            report["wm_environment"] = native.wm_environment_receipt(session, output)
        accessibility_adapter = adapter if hasattr(adapter, "start_accessibility") else (
            target_adapter if getattr(args, "resume_app", None) and hasattr(target_adapter, "start_accessibility") else None)
        if accessibility_adapter is not None:
            report["accessibility"] = accessibility_adapter.start_accessibility(session)
        workspace = session.root / "workspace-state"
        workspace_process = session.launch("workspace", [str(server_binary), "--jterm-session-host"])
        workspace_socket, eva_socket = workspace / "run/host.sock", session.root / "eva.sock"
        wait_for("private Workspace listener", lambda: native.socket_ready(workspace_socket, workspace_process))
        session.daemon = session.launch("daemon", [str(session.binaries["jcompaniond"]), str(coordinator)])
        wait_for("private coordinator listener", lambda: native.socket_ready(eva_socket, session.daemon))
        report["workspace_process"] = relay_api.process_identity(workspace_process.pid)
        report["coordinator_original"] = relay_api.process_identity(session.daemon.pid)
        relay = relay_api.CreationRelay(workspace_socket=workspace_socket, eva_socket=eva_socket,
                  output_dir=session.root / "relay", env=session.env, commit_log=session.root / "workspace.log").start()
        observer = Observer(relay.ready["socket_restoration"]["upstream"], workspace_process.pid, output)
        session.env["EVA_COMPANION_SOCKET"] = str(relay.eva_socket)
        repository = session.root / "repository"
        repository.mkdir(mode=0o700)
        session.command("git", "init", "--quiet", str(repository))
        session.command("git", "-C", str(repository), "-c", "user.name=Eva Fixture", "-c",
                        "user.email=eva-fixture@example.invalid", "-c", "commit.gpgsign=false",
                        "commit", "--quiet", "--allow-empty", "-m", "Isolated creation fixture")
        report["repository"] = {"path": str(repository), "head": session.command(
            "git", "-C", str(repository), "rev-parse", "HEAD").stdout.strip()}
        report["private_session"] = {"root": str(session.root), "display": session.env["DISPLAY"],
                                     "runtime": session.env["XDG_RUNTIME_DIR"], "workspace": str(workspace)}
        report["provider_counts"] = {"initial": native.provider_counts(profile, coordinator)}
        require(report["provider_counts"]["initial"] == ZERO, "a provider ran before the real GUI proposal")
        event("session_ready", counts=ZERO, workspace=report["workspace_process"], coordinator=report["coordinator_original"])
        session.launch_host(0, instance="original")
        report["original_gui"] = native.process_identity(session, "original", args.app)
        relay.set_gui(report["original_gui"]["pid"])
        constructor = getattr(adapter, "GtkCreationUI" if adapter_name == "gtk_ui" else
                              "AetherCreationUI" if adapter_name == "aether_ui" else "RustCreationUI")
        options = {"ocr": args.ocr} if adapter_name == "rust_ui" else {}
        ui = constructor(session, args.app, instance="original", **options)
        event("original_open", gui=report["original_gui"])
        report["source_command"] = ui.run_failed_command(repository, profile=coordinator)
        fact = ui.wait_failed_fact(coordinator)
        report["source_fact"] = fact
        write_json(output / "source-dialogue-index.json", relay_api.decode((coordinator / "dialogue-index.json").read_bytes()))
        report["source_dialogue_index"] = reference(output / "source-dialogue-index.json", output)
        event("source_failure", fact=fact)
        report["mock_decision"] = set_offer(coordinator, fact, envelope)
        ui.open_work_card()
        ui.send_message(QUESTION)
        ui.approve()
        handoff_event = relay.wait_event("eva_frame", timeout=15,
            predicate=lambda row: row["direction"] == "server" and row["kind"] == "agent_handoff")
        handoff = relay_api.exact_handoff((relay.root / handoff_event["frame_file"]).read_bytes())["handoff"]
        require(handoff["context"]["host_id"] == fact["host_id"]
                and handoff["context"]["task_id"] == fact["task_id"]
                and handoff["context"]["project_id"] == fact.get("project_id"),
                "real handoff refers to a different shell fact or project")
        binding = binding_for(handoff)
        report["handoff"], report["handoff_event_id"] = handoff, handoff_event["event_id"]
        report["provider_counts"]["before_crash"] = native.provider_counts(profile, coordinator)
        require(report["provider_counts"]["before_crash"] == ONE, "real UI proposal did not make exactly one mock request")
        ui.review_draft(handoff, repository)
        picture(session, "before-save", "original")
        event("handoff_reviewed", operation_id=handoff["operation_id"], counts=ONE)
        if cut != "after_created":
            relay.arm(cut, operation_id=handoff["operation_id"])
        report["save_click"] = ui.save()
        received = relay.wait_event("workspace_save_received", timeout=15)
        request = relay_api.packet((relay.root / received["frame_file"]).read_bytes(), "newline")
        command = "SaveNativeDraft" if args.app == "aether" else "SaveEvaDraft"
        require(set(request["Command"]["command"]) == {command}, "GUI used a different draft storage contract")
        save = request["Command"]["command"][command]["draft"]
        worktree = Path(save["task"]["worktree_path"]).resolve(strict=True)
        require(save["task"]["eva_handoff"] == binding and save["task"]["repo_root"] == str(repository)
                and worktree.is_dir() and worktree.is_relative_to(session.root.resolve())
                and Path(save["task"]["repo_root"]).resolve(strict=True) == repository.resolve()
                and save["task"]["base_commit"] == report["repository"]["head"]
                and save["task"]["title"] == handoff["title"]
                and save["task"]["brief"]["goal"] == handoff["goal"],
                "GUI changed Eva origin, reviewed draft, or private repository")
        report["save"], report["save_event_id"] = save, received["event_id"]
        report["resolved_worktree"] = str(worktree)
        if cut == "after_created":
            report["created_event"] = relay.wait_event("eva_frame", timeout=15,
                predicate=lambda row: row["direction"] == "client" and row["kind"] == "agent_handoff_receipt"
                    and row.get("operation_id") == binding["operation_id"]
                    and row.get("outcome", {}).get("outcome") == "task_created")
            require(report["created_event"]["outcome"]["agent_task_id"] == save["task"]["id"], "Created receipt names a different task")
            wait_for("coordinator persisted the actual Created receipt", lambda: recovered_operation(coordinator, binding, save["task"]["id"]))
        else:
            report["held_event"] = relay.wait_event("workspace_gate_held", timeout=5)
        persisted = cut != "before_forward"
        before = checkpoint(observer, coordinator, output, "before-cut", binding, save, args.app, persisted)
        report["checkpoints"]["before_cut"] = before
        saved = None
        if persisted:
            replied = relay.wait_event("workspace_save_reply", timeout=1, predicate=lambda row: row["success"] is True)
            report["save_reply_event_id"] = replied["event_id"]
            report["save_reply"] = relay_api.packet((relay.root / replied["frame_file"]).read_bytes(), "newline")["Reply"]["Ok"]["Native"]
            saved = validate_native(report["save_reply"], save, args.app)
            validate_native(before["native"], save, args.app, saved)
            report["commit_trace"] = relay.commit_trace(save["task"]["id"])
            require(report["commit_trace"]["incarnation"] == saved["incarnation"]
                    and report["commit_trace"]["sequence"] == saved["sequence"]
                    and report["commit_trace"]["after_ns"] <= replied["monotonic_ns"],
                    "commit trace belongs to a different native revision or follows its Save reply")
        if cut == "after_created":
            # The one Created receipt is already durable. Let the original
            # GUI finish its own Save before using it as the replay baseline.
            if args.app in {"ember", "frost"}:
                visibility_before = ui.wait_for_saved_draft_absence(
                    save["task"]["title"], save["task"]["provider"])
            else:
                wait_for("normal Save UI completion", lambda: not ui.draft_visible())
                visibility_before = False
            # Same GUI, exact old server bytes. No synthetic host receipt is sent.
            replayed = relay.replay_handoff(handoff_event)
            deadline = time.monotonic() + 1.2
            while time.monotonic() < deadline:
                require(native.provider_counts(profile, coordinator) == ONE, "same-GUI replay invoked a provider")
                time.sleep(.05)
            visibility_after = ui.draft_visible()
            require(visibility_after == visibility_before, "same-GUI replay changed the visible Eva composer")
            replay_check = checkpoint(observer, coordinator, output, "after-replay", binding, save, args.app, True, saved)
            validate_operation(replay_check["operation"], binding, save["task"]["id"], "running")
            created = [row for row in relay.read() if row.get("kind") == "agent_handoff_receipt"
                       and row.get("direction") == "client" and row.get("outcome", {}).get("outcome") == "task_created"]
            require(len(created) == 1, "same-GUI replay sent another Created receipt")
            report["same_gui_replay"] = {"event": replayed, "observation_seconds": 1.2,
                                         "created_frames": len(created), "checkpoint": replay_check,
                                         "draft_visible_before": visibility_before, "draft_visible_after": visibility_after}
        event("cut_reached", case=cut, task_id=save["task"]["id"], counts=native.provider_counts(profile, coordinator))
        report["crash"] = native.kill_gui(session, "original", report["original_gui"])
        event("crashed", **report["crash"])
        report["relay_closed"] = relay.close()
        require(report["relay_closed"]["relay_exit_observed"] and report["relay_closed"]["workspace_socket_restored"]
                and report["relay_closed"]["relay_exit_code"] == 0,
                "old proxy process/socket was not retired before GUI reopening")
        observer.endpoint = workspace_socket
        event("relay_closed", receipt=report["relay_closed"])
        session.env["EVA_COMPANION_SOCKET"] = str(eva_socket)
        report["coordinator_restart"] = {"performed": args.restart_mode == "both"}
        after_reports = None
        if args.restart_mode == "both":
            restart = report["coordinator_restart"]
            restart["crash"] = kill_coordinator(session.daemon)
            if persisted:
                restart["exit_observed_monotonic_ns"] = time.monotonic_ns()
                baseline = archive_operation_baseline(coordinator, binding, save["task"]["id"], output)
                restart["operation_baseline"] = baseline
                after_reports = baseline["operation"]["binding"]["reports"]
                restart["launch_monotonic_ns"] = time.monotonic_ns()
            session.daemon = session.launch("daemon-restarted", [str(session.binaries["jcompaniond"]), str(coordinator)])
            wait_for("restarted private coordinator listener", lambda: native.socket_ready(eva_socket, session.daemon))
            report["coordinator_restart"]["reopened"] = relay_api.process_identity(session.daemon.pid)
        event("coordinator_ready", restart=report["coordinator_restart"])
        expected_id = save["task"]["id"] if persisted else None
        wait_for("recovered exact operation", lambda: recovered_operation(
            coordinator, binding, expected_id, after_reports=after_reports), timeout=15)
        after_crash = checkpoint(observer, coordinator, output, "after-crash", binding, save, args.app, persisted, saved)
        validate_operation(after_crash["operation"], binding, expected_id, "running" if persisted else "unknown")
        if after_reports is not None:
            validate_report_advanced(after_crash["operation"], after_reports)
        report["checkpoints"]["after_crash"] = after_crash
        session.launch_host(0, instance="reopened")
        report["reopened_gui"] = native.process_identity(session, "reopened", args.app)
        require(report["reopened_gui"]["pid"] != report["original_gui"]["pid"]
                and report["reopened_gui"]["start_ticks"] != report["original_gui"]["start_ticks"], "GUI identity was not replaced")
        if persisted:
            if args.app == "aether":
                report["reopened_ui"] = native.open_aether_draft(session, saved)
            else:
                report["reopened_ui"] = open_saved_task(
                    session, "reopened", args.app, saved, task_ui, args.ocr, reviewed_ui=ui)
        event("reopened", gui=report["reopened_gui"])
        wait_for("operation after real GUI reopen", lambda: recovered_operation(
            coordinator, binding, expected_id, after_reports=after_reports), timeout=15)
        reopened = checkpoint(observer, coordinator, output, "reopened", binding, save, args.app, persisted, saved)
        validate_operation(reopened["operation"], binding, expected_id, "running" if persisted else "unknown")
        if after_reports is not None:
            validate_report_advanced(reopened["operation"], after_reports)
        report["checkpoints"]["reopened"] = reopened
        picture(session, "reopened", "reopened")
        report["provider_counts"]["after_reopen"] = native.provider_counts(profile, coordinator)
        require(report["provider_counts"]["after_reopen"] == ONE, "crash/restart invoked another provider")
        event("recovered", counts=ONE, catalog_count=len(reopened["catalog"]["entries"]))
        if getattr(args, "resume_app", None):
            require(persisted, "cross-adapter adoption needs a saved task")
            cross = {"source_app": args.app, "target_app": args.resume_app,
                     "source_gui": report["reopened_gui"], "saved_task_id": saved["task"]["id"],
                     "workspace_id": saved["id"]}
            report["cross_adapter"] = cross
            cross["source_close"] = native.kill_gui(session, "reopened", report["reopened_gui"])
            if args.resume_app == "aether":
                session.env["GTK_A11Y"] = "none"
            elif args.resume_app in {"anvil", "forge"}:
                startup_receipt = Path(report["resume_ui_configuration"]["shell_integration"]["receipt_path"])
                require(startup_receipt.resolve().is_relative_to(session.root), "target shell startup escaped private session")
                startup = startup_receipt.parent / "bashrc"
                shutil.copyfile(startup, Path(session.env["HOME"]) / ".bashrc")
                session.env["GTK_A11Y"] = "atspi"
            else:
                session.env["GTK_A11Y"] = "none"
                if args.resume_app == "frost":
                    session.env.update(LIBGL_ALWAYS_SOFTWARE="1", WGPU_BACKEND="vulkan")
            def place_adopted_window(index, instance, window):
                session.command("xdotool", "windowsize", window, "1400", "1000")
                session.command("xdotool", "windowmove", window, "0", "0")
                session.focus(instance)
            session.launch_host(1, instance="migrated", place_window=place_adopted_window)
            cross["target_gui"] = native.process_identity(session, "migrated", args.resume_app)
            require(cross["target_gui"]["exe_sha256"] != cross["source_gui"]["exe_sha256"],
                    "cross-adapter adoption launched the same executable")
            if args.resume_app == "aether":
                cross["ui"] = native.open_aether_draft(session, saved)
            else:
                cross["ui"] = open_saved_task(session, "migrated", args.resume_app, saved, task_ui, args.ocr)
            adopted = checkpoint(observer, coordinator, output, "cross-adapter", binding,
                                 save, args.app, True, saved)
            cross["checkpoint"] = adopted
            cross["provider_counts"] = native.provider_counts(profile, coordinator)
            validate_cross_adapter(saved, adopted["native"]["snapshot"], args.app, args.resume_app, cross["provider_counts"])
            validate_operation(adopted["operation"], binding, saved["task"]["id"], "running")
            picture(session, "cross-adapter", "migrated")
            event("cross_adapter_adopted", source=args.app, target=args.resume_app,
                  workspace_id=saved["id"], task_id=saved["task"]["id"])
            cross["passed"] = True
        report["passed"] = True
    except Exception as error:
        report["error"] = f"{type(error).__name__}: {error}"
        event("failed", error=report["error"])
        if session is not None and "DISPLAY" in session.env:
            with contextlib.suppress(Exception):
                session.command("import", "-window", "root", str(output / "failed.png"), timeout=5)
    finally:
        if relay is not None:
            try:
                report["relay_closed"] = relay.close()
                copy_tree(relay.root, output / "relay")
            except Exception as error:
                report["passed"], report["relay_cleanup_error"] = False, str(error)
        if ui is not None:
            try:
                report["ui_evidence"] = ui.evidence()
                copy_tree(ui.directory, output / "ui")
                report["ui_evidence"]["path"] = "ui/ui-actions.json"
                script = session.root / "bin" / f"eva-draft-source-{ui.pid}"
                if script.is_file():
                    shutil.copyfile(script, output / "ui/source-command.py")
                (output / "ui/config.toml").write_bytes(ui_config)
            except Exception as error:
                report["passed"], report["ui_archive_error"] = False, str(error)
        if session is not None:
            try:
                session.close()
            except Exception as error:
                report["passed"], report["cleanup_error"] = False, str(error)
                for child in session.processes:
                    if child.poll() is None:
                        with contextlib.suppress(ProcessLookupError):
                            os.killpg(child.pid, signal.SIGKILL)
            if profile is not None and coordinator is not None:
                counts = native.provider_counts(profile, coordinator)
                report.setdefault("provider_counts", {})["final"] = counts
                if counts != ONE:
                    report["passed"], report["provider_error"] = False, "provider counters did not remain one mock request and zero task starts"
                event("provider_final", counts=counts)
                for source, destination in ((profile / "launches", output / "provider/task-starts.jsonl"),
                                            (coordinator / "provider-fixture-requests.jsonl", output / "provider/requests.jsonl"),
                                            (coordinator / "provider.json", output / "provider/config.json"),
                                            (coordinator / "provider-fixture-responses.json", output / "provider/responses.json")):
                    if source.is_file():
                        destination.parent.mkdir(mode=0o700, exist_ok=True)
                        shutil.copyfile(source, destination)
                report["provider_artifacts"] = {name: reference(output / "provider" / file, output)
                    for name, file in (("requests", "requests.jsonl"), ("task_starts", "task-starts.jsonl"),
                                       ("config", "config.json"), ("responses", "responses.json"))
                    if (output / "provider" / file).is_file()}
            for directory in session.root.glob("saved-task-captures-*"):
                if directory.is_dir():
                    instance = directory.name.removeprefix("saved-task-captures-")
                    copy_tree(directory, output / "saved-task-captures" / instance)
            for directory in session.root.glob("saved-task-controls-*"):
                if directory.is_dir():
                    instance = directory.name.removeprefix("saved-task-controls-")
                    copy_tree(directory, output / "saved-task-controls" / instance)
            report["private_bus"] = {"address": session.env.get("DBUS_SESSION_BUS_ADDRESS")}
            for name in ("bus.conf", "dbus-listener-override.json"):
                source = session.root / name
                if source.is_file():
                    destination = output / "runtime" / name
                    destination.parent.mkdir(mode=0o700, exist_ok=True)
                    shutil.copyfile(source, destination)
                    report["private_bus"][name] = reference(destination, output)
            for log in session.root.glob("*.log"):
                target = output / "logs" / log.name
                target.parent.mkdir(mode=0o700, exist_ok=True)
                shutil.copyfile(log, target)
        try:
            final_sources = source_record(args)
            for key, value in final_sources.items():
                report[key + "_after"] = value
                require(value == report.get(key), "source identity changed during real GUI creation")
        except Exception as error:
            report["passed"], report["source_error"] = False, str(error)
        event("completed", passed=report["passed"])
        trace.close()
        report["execution"] = {"exit_code": 0 if report["passed"] else 1,
                               "log": "creation-driver.jsonl", "sha256": digest(output / "creation-driver.jsonl")}
        report["artifacts"] = [reference(path, output) for path in sorted(output.rglob("*")) if path.is_file()]
        write_json(report_path, report)
        temporary.cleanup()
    print(json.dumps({"app": args.app, "case": cut, "passed": report["passed"], "report": str(report_path), "error": report.get("error")}))
    return report_path, report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", choices=native.APPS, required=True)
    parser.add_argument("--resume-app", choices=native.APPS)
    for field in ("resume-binary", "resume-repo", "resume-build-receipt"):
        parser.add_argument("--" + field, type=Path)
    for field in ("binary", "workspace", "daemon", "coordinator-source", "repo", "output", "build-receipt", "inputs"):
        parser.add_argument("--" + field, type=Path, required=True)
    for field in ("aether-source", "workspace-source", "bridge", "shell", "shell-source", "shell-build-receipt",
                  "wm", "wm-source", "wm-build-receipt"):
        parser.add_argument("--" + field, type=Path)
    parser.add_argument("--ocr", type=Path, default=Path(shutil.which("tesseract")) if shutil.which("tesseract") else None)
    parser.add_argument("--restart-mode", choices=("gui", "both"), default="both")
    parser.add_argument("--case", choices=CASES, action="append", help="Diagnostic subset; complete acceptance needs all three")
    args = parser.parse_args()
    for field, value in vars(args).items():
        if isinstance(value, Path) and field != "output":
            setattr(args, field, value.resolve(strict=True))
    args.output = args.output.absolute()
    if args.output.exists() or args.output.is_symlink():
        parser.error("--output must be a new directory")
    if args.workspace_source is None:
        args.workspace_source = (args.coordinator_source.parent / "jterm_core").resolve(strict=True)
    if args.resume_app:
        if args.resume_app == args.app or not all((args.resume_binary, args.resume_repo, args.resume_build_receipt)):
            parser.error("cross-adapter resume needs a different product and its binary, repository and build receipt")
        if not args.case or "before_forward" in args.case:
            parser.error("cross-adapter resume requires explicit saved cuts (--case after_created or after_success_reply)")
    elif any((args.resume_binary, args.resume_repo, args.resume_build_receipt)):
        parser.error("resume build inputs require --resume-app")
    if "aether" in (args.app, args.resume_app) and args.aether_source is None:
        parser.error("Aether requires --aether-source")
    if "aether" in (args.app, args.resume_app) and args.bridge is None:
        args.bridge = (args.aether_source / "bridge/target/debug/aether-terminal-host").resolve(strict=True)
    if any(app and app != "aether" for app in (args.app, args.resume_app)) and args.ocr is None:
        parser.error("reopening a real Rust task row requires --ocr")
    inputs = family.load_inputs(args.inputs)
    if "jsh" in inputs.get("auxiliary", {}) or args.app in {"ember", "frost", "aether"} or args.resume_app in {"ember", "frost", "aether"}:
        if not all((args.shell, args.shell_source, args.shell_build_receipt)):
            parser.error("this input set requires --shell, --shell-source and --shell-build-receipt")
    for name, option in (("jsh", "shell"), ("jwm", "wm")):
        supplied = tuple(getattr(args, option + suffix) for suffix in ("", "_source", "_build_receipt"))
        if any(supplied) != all(supplied) or (name in inputs.get("auxiliary", {})) != all(supplied):
            parser.error(f"frozen {name} requires matching --{option}, --{option}-source and --{option}-build-receipt")
    if not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
        parser.error("Linux pidfd support is required")
    cases = args.case or list(CASES)
    if len(cases) != len(set(cases)):
        parser.error("duplicate --case")
    args.output.mkdir(mode=0o700, parents=True)
    results = [run_case(args, cut) for cut in cases]
    summary = {"schema": family.SCHEMA, "kind": "native_creation_app", "app": args.app,
               "passed": all(record["passed"] for _, record in results),
               "complete_three_cuts": set(cases) == set(CASES), "inputs_sha256": digest(args.inputs),
               "cases": [{"case": record["case"], "passed": record["passed"], **reference(path, args.output)}
                         for path, record in results]}
    write_json(args.output / f"{args.app}-creation.json", summary)
    return int(not summary["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
