#!/usr/bin/env python3
"""Validate archived actual-creation evidence; a full matrix has fifteen cases."""
import argparse
import importlib.util
import json
from pathlib import Path


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("creation_contract_runner", HERE / "run.py")
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)
family, relay = runner.family, runner.relay_api
require, digest, read_json, artifact = family.require, family.digest, family.read_json, family.artifact


def jsonl(path):
    data = path.read_bytes()
    require(not data or data.endswith(b"\n"), "truncated JSONL evidence")
    return [relay.decode(line) for line in data.split(b"\n")[:-1] if line]


def process_identity(value, expected_hash):
    require(isinstance(value, dict) and value.get("exe_sha256") == expected_hash
            and all(type(value.get(key)) is int and value[key] > 0 for key in ("pid", "start_ticks")),
            "missing or foreign live process identity")


def read_reply(path, read, expected_command, backend_pid):
    request = read_json(artifact(path, read["request"]))
    response = read_json(artifact(path, read["response"]))
    require(request == {"Command": {"version": 2, "command": expected_command}}
            and read.get("connection_is_independent") is True
            and read.get("backend_peer", {}).get("pid") == backend_pid,
            "read-only backend evidence used the wrong command or process")
    require("Ok" in response.get("Reply", {}), "backend observation did not succeed")
    return response["Reply"]["Ok"]


def validate_checkpoint(path, value, record, persisted, *, recovered, saved):
    binding, save = runner.binding_for(record["handoff"]), record["save"]
    backend = record["workspace_process"]["pid"]
    catalog = read_reply(path, value["reads"]["catalog"], {"NativeCatalog": {"after": None, "limit": 128}}, backend)["NativeCatalog"]
    proof = read_reply(path, value["reads"]["handoff"], {"InspectEvaHandoffByOperation": {"binding": binding}}, backend)["EvaHandoff"]
    require(catalog == value["catalog"] and proof == value["handoff"], "checkpoint differs from original backend bytes")
    evidence = proof["evidence"]
    if persisted:
        require(isinstance(evidence, dict) and evidence["task_id"] == save["task"]["id"]
                and evidence["status"] == "created", "durable handoff did not resolve to this created task")
        native = read_reply(path, value["reads"]["native"], {"InspectNative": {"id": evidence["workspace_id"]}}, backend)["Native"]
        require(native == value["native"], "native checkpoint differs from its original reply")
        snapshot = runner.validate_native(native, save, record["app"], saved)
        require(len(catalog["entries"]) == 1 and catalog["entries"][0]["id"] == snapshot["id"] == evidence["workspace_id"],
                "GUI recovery duplicated, lost, or replaced the persisted draft")
    else:
        require(catalog["entries"] == [] and evidence is None and value["native"] is None
                and set(value["reads"]) == {"catalog", "handoff"}, "uncommitted Save acquired durable state")
    document = read_json(artifact(path, value["operation_document"]))
    require(len(document.get("records", [])) == 1 and document["records"][0] == value["operation"],
            "operation claim differs from its actual ledger snapshot")
    task_id = save["task"]["id"] if persisted else None
    row = value["operation"]
    if recovered:
        runner.validate_operation(row, binding, task_id, "running" if persisted else "unknown")
    else:
        require(row["binding"]["created"] in (None, task_id), "pre-crash operation bound a different task")
        runner.validate_operation(row, binding, row["binding"]["created"])


def validate_build(path, record, inputs):
    binaries, build = record["binary_sha256"], record["build_receipt"]
    messages = jsonl(artifact(path, build))
    target = "tauri-terminal-lab" if record["app"] == "aether" else record["app"]
    rows = [row for row in messages if row.get("reason") == "compiler-artifact"
            and row.get("package_id") == build.get("package_id")
            and row.get("target", {}).get("name") == target
            and "bin" in row.get("target", {}).get("kind", []) and row.get("executable")
            and row.get("profile", {}).get("test") is False]
    require(len(rows) == 1 and build.get("target") == target
            and rows[0].get("features") == build.get("features")
            and "eva-handoff-recovery" in rows[0]["features"]
            and build.get("executable_sha256") == binaries[record["app"]]
            and [row.get("success") for row in messages if row.get("reason") == "build-finished"] == [True],
            "actual GUI lacks a successful recovery-enabled build receipt")
    family.validate_auxiliary_reports(path, record, inputs)


def validate_relay(path, record):
    root = path.parent / "relay"
    events = jsonl(root / "events.jsonl")
    require([row.get("event_id") for row in events] == list(range(1, len(events) + 1)), "relay event sequence is incomplete")
    require(all(type(row.get("monotonic_ns")) is int and row["monotonic_ns"] > 0 for row in events)
            and all(a["monotonic_ns"] < b["monotonic_ns"] for a, b in zip(events, events[1:])),
            "relay timestamp sequence is invalid")
    require(not any(row["event"] == "relay_error" for row in events), "relay reported a transport/control error")
    started = [row for row in events if row["event"] == "relay_started"]
    bound = [row for row in events if row["event"] == "gui_bound"]
    closed = [row for row in events if row["event"] == "relay_closed"]
    require(len(started) == len(bound) == len(closed) == 1, "relay lifecycle evidence is incomplete")
    require(started[0]["backend"] == record["workspace_process"], "relay reached a different Workspace executable")
    gui = record["original_gui"]
    require(all(bound[0]["gui"][key] == gui[key] for key in ("pid", "start_ticks", "exe_sha256"))
            and bound[0]["kernel_peer_identity_preserved"] is False
            and bound[0]["backend_peer_pid"] != gui["pid"], "relay incorrectly claims preserved GUI kernel identity")
    require(closed[0]["workspace_socket_restored"] is True and closed[0]["sockets_closed"] is True,
            "proxy sockets were not retired")
    close_receipt = read_json(root / "closed.json")
    require(close_receipt == record["relay_closed"] and close_receipt["relay_exit_observed"] is True
            and close_receipt["relay_exit_code"] == 0 and close_receipt["workspace_socket_restored"] is True
            and close_receipt["kernel_peer_identity_preserved"] is False,
            "proxy process did not exit cleanly before reopening")
    frames = {}
    for row in events:
        require(row["relay_pid"] == close_receipt["relay_pid"], "relay PID changed within one GUI lifetime")
        if "frame_file" in row:
            raw = artifact(path, {"path": "relay/" + row["frame_file"], "sha256": row["frame_sha256"]}).read_bytes()
            require(len(raw) == row["frame_bytes"], "original frame length changed")
            frames[row["event_id"]] = raw
    received = [row for row in events if row["event"] == "workspace_save_received"]
    require(len(received) == 1 and received[0]["gui_peer"]["pid"] == gui["pid"]
            and received[0]["event_id"] == record["save_event_id"], "Save was missing, duplicated, or sent by a synthetic host")
    request = relay.packet(frames[received[0]["event_id"]], "newline")
    command = "SaveNativeDraft" if record["app"] == "aether" else "SaveEvaDraft"
    require(set(request["Command"]["command"]) == {command}
            and request["Command"]["command"][command]["draft"] == record["save"], "reported draft differs from the actual GUI Save")
    handoffs = [row for row in events if row["event"] == "eva_frame" and row.get("kind") == "agent_handoff"]
    require(len(handoffs) == 1 and handoffs[0]["event_id"] == record["handoff_event_id"]
            and handoffs[0]["direction"] == "server" and handoffs[0]["action"] == "forward"
            and handoffs[0]["gui_peer"]["pid"] == gui["pid"], "missing exact coordinator-to-GUI AgentHandoff")
    require(relay.exact_handoff(frames[handoffs[0]["event_id"]])["handoff"] == record["handoff"],
            "reported handoff differs from original coordinator bytes")
    created = []
    for row in events:
        if row["event"] != "eva_frame" or row.get("direction") != "client":
            continue
        body = relay.packet(frames[row["event_id"]], "length")["body"]
        require(row["gui_peer"]["pid"] == gui["pid"] and body["operation_id"] == record["handoff"]["operation_id"],
                "foreign GUI or operation sent the recovery receipt")
        if body["type"] == "agent_handoff_receipt" and body["outcome"]["outcome"] == "task_created":
            require(body["outcome"]["agent_task_id"] == record["save"]["task"]["id"], "Created named a different task")
            created.append(row)
        if body["type"] == "agent_task_status":
            require(body["state"] == "created" and body["agent_task_id"] == record["save"]["task"]["id"],
                    "a draft reported execution or completion without Start")
    cut = record["case"]
    require(len(created) == int(cut == "after_created"), "wrong number of actual Created frames at the crash boundary")
    forwarded = [row for row in events if row["event"] == "workspace_save_forwarded"]
    replies = [row for row in events if row["event"] == "workspace_save_reply"]
    delivered = [row for row in events if row["event"] == "workspace_reply_forwarded"]
    require(len(forwarded) == len(replies) == int(cut != "before_forward")
            and len(delivered) == int(cut == "after_created"), "the transport did not stop at the requested persistence cut")
    if replies:
        require(received[0]["event_id"] < forwarded[0]["event_id"] < replies[0]["event_id"],
                "Save success precedes actual request forwarding")
    if delivered:
        require(replies[0]["event_id"] < delivered[0]["event_id"]
                and replies[0]["event_id"] < created[0]["event_id"],
                "Created was reported before the successful persistent Save reply")
    gates = [row for row in events if row["event"] == "workspace_gate_held"]
    require(not any(row["event"] == "workspace_gate_released" for row in events), "a crash cut was accidentally released")
    if cut != "after_created":
        require(len(gates) == 1 and gates[0] == record["held_event"] and gates[0]["phase"] == cut,
                "missing original held frame receipt")
        require(gates[0]["event_id"] > (received[0] if cut == "before_forward" else replies[0])["event_id"],
                "gate was reached before its real transport boundary")
    else:
        require(not gates and created == [record["created_event"]], "after-Created case used a different interruption")
    if replies:
        require(replies[0]["success"] is True and replies[0]["event_id"] == record["save_reply_event_id"], "Save did not succeed")
        original = relay.packet(frames[replies[0]["event_id"]], "newline")["Reply"]["Ok"]["Native"]
        require(original == record["save_reply"], "reported saved draft differs from original success reply")
    replay = [row for row in events if row["event"] == "eva_exact_replay"]
    if cut == "after_created":
        result = record["same_gui_replay"]
        require(len(replay) == 1 and replay[0] == result["event"] and replay[0]["injected"] is True
                and replay[0]["bytes_changed"] is False
                and frames[replay[0]["event_id"]] == frames[handoffs[0]["event_id"]]
                and result["created_frames"] == 1 and result["observation_seconds"] >= 1
                and type(result["draft_visible_before"]) is bool
                and result["draft_visible_after"] == result["draft_visible_before"], "old-operation replay is not exact or changed the composer")
        require(replay[0]["monotonic_ns"] > created[0]["monotonic_ns"], "replay happened before Created")
    else:
        require(not replay, "unexpected replay at a held crash cut")
    return replies[0] if replies else None


def validate_case(path, record, inputs, inputs_path):
    path = Path(path)
    app, cut = record.get("app"), record.get("case")
    require(record.get("schema") == family.SCHEMA and record.get("kind") == "native_creation"
            and record.get("passed") is True and app in family.APPS and cut in runner.CASES,
            "invalid or unsuccessful actual creation report")
    require(record.get("variant") == "recovery" and record.get("acceptance_layer") == "actual_native_creation"
            and record.get("inputs_sha256") == digest(inputs_path)
            and record.get("driver_sha256") == digest(HERE / "run.py")
            and record.get("driver_files") == runner.driver_files(app, record.get("cross_adapter", {}).get("target_app")), "wrong source, driver, feature, or acceptance scope")
    require(record.get("scope") == {"actual_frontend_save": True, "sqlite_mid_transaction_crash": False,
            "replay": "same GUI after Created" if cut == "after_created" else "not exercised",
            "real_provider_requests": False}, "unknown native creation claim")
    family.validate_sources({app: record.get("source"), **record.get("sources", {})},
                            (app, "jcompanion", "jterm_core"), inputs)
    require(record.get("source_after") == record["source"] and record.get("sources_after") == record["sources"],
            "source changed during actual creation")
    references = record.get("artifacts", [])
    names = [reference["path"] for reference in references]
    require(len(names) == len(set(names)) and names, "missing or duplicate artifact digest")
    for reference in references:
        artifact(path, reference)
    for required in ("relay/events.jsonl", "relay/closed.json", "logs/workspace.log", "ui/ui-actions.json",
                     "ui/source-command.json", "ui/source-command.py", "ui/config.toml"):
        require(required in names, "missing mandatory raw artifact: " + required)
    events = jsonl(family.execution_log(path, record["execution"]))
    stages = ["inputs", "session_ready", "original_open", "source_failure", "handoff_reviewed", "cut_reached",
              "crashed", "relay_closed", "coordinator_ready", "reopened", "recovered", "provider_final", "completed"]
    if "cross_adapter" in record:
        stages.insert(-2, "cross_adapter_adopted")
    require([row["stage"] for row in events] == stages and events[-1].get("passed") is True,
            "actual creation execution trace is incomplete")
    require(all(type(row.get("monotonic_ns")) is int for row in events)
            and all(a["monotonic_ns"] < b["monotonic_ns"] for a, b in zip(events, events[1:])), "execution timestamps do not increase")
    require(events[0]["source"] == record["source"] and events[0]["sources"] == record["sources"], "trace used a different source")
    binaries = record["binary_sha256"]
    for name in (app, "jcompaniond", "jterm-sessiond"):
        require(isinstance(binaries.get(name), str) and family.HASH.fullmatch(binaries[name]), "missing binary digest")
    validate_build(path, record, inputs)
    for key in ("original_gui", "reopened_gui"):
        process_identity(record[key], binaries[app])
        require(record[key].get("xid"), "GUI identity lacks a mapped native window")
    for key, name in (("workspace_process", "jterm-sessiond"), ("coordinator_original", "jcompaniond")):
        process_identity(record[key], binaries[name])
    original, reopened, crash = record["original_gui"], record["reopened_gui"], record["crash"]
    require(original["pid"] != reopened["pid"] and original["start_ticks"] != reopened["start_ticks"]
            and crash["pid"] == original["pid"] and crash["start_ticks"] == original["start_ticks"]
            and crash["signal"] == "SIGKILL" and crash["pidfd_exit_observed"] is True,
            "real GUI was not killed and replaced")
    require(events[2]["gui"] == original and events[9]["gui"] == reopened
            and all(events[6].get(key) == value for key, value in crash.items()), "trace GUI identities differ")
    restart = record["coordinator_restart"]
    require(record["restart_mode"] in {"gui", "both"}
            and restart["performed"] is (record["restart_mode"] == "both"), "coordinator restart mode differs")
    if restart["performed"]:
        killed = restart["crash"]
        require(killed["signal"] == "SIGKILL" and killed["pidfd_exit_observed"] is True
                and all(killed[key] == record["coordinator_original"][key] for key in ("pid", "start_ticks", "exe_sha256")),
                "coordinator was not killed at the requested boundary")
        process_identity(restart["reopened"], binaries["jcompaniond"])
        require(restart["reopened"]["pid"] != killed["pid"], "coordinator PID was not replaced")
    counts = record["provider_counts"]
    require(set(counts) == {"initial", "before_crash", "after_reopen", "final"}
            and counts["initial"] == runner.ZERO
            and all(counts[key] == runner.ONE for key in ("before_crash", "after_reopen", "final"))
            and all(type(value) is int for values in counts.values() for value in values.values()),
            "creation/recovery made an extra provider call or did not count it")
    provider = record["provider_artifacts"]
    requests = jsonl(artifact(path, provider["requests"]))
    require(len(requests) == 1 and runner.QUESTION in json.dumps(requests[0], ensure_ascii=False)
            and jsonl(artifact(path, provider["task_starts"])) == [], "raw provider logs contradict counters or the actual question")
    config = read_json(artifact(path, provider["config"]))
    require(config.get("enabled") is True and config.get("proactivity") == "quiet"
            and type(config.get("max_requests_per_session")) is int and config["max_requests_per_session"] >= 2
            and config.get("credential", {}).get("source") == "file", "provider fixture hid extra requests behind its budget")
    fact, handoff = record["source_fact"], record["handoff"]
    index = read_json(artifact(path, record["source_dialogue_index"]))
    require(sum(row == fact for row in index["results"]) == 1 and fact["status"] == "failed"
            and handoff["context"]["host_id"] == fact["host_id"] and handoff["context"]["task_id"] == fact["task_id"]
            and handoff["context"]["project_id"] == fact.get("project_id"),
            "proposal did not originate from the real observed failed command")
    target = "task:" + fact["task_id"]
    decision = record["mock_decision"]
    require(decision["attention_ref"] == target and decision["evidence_refs"] == [f"evt:{target}:{fact['revision']}:failed"]
            and decision["proposal"]["kind"] == "offer_agent_task" and decision["proposal"]["target_ref"] == target,
            "mock proposal invented or used a different task fact")
    responses = read_json(artifact(path, provider["responses"]))
    require(len(responses) == 1 and responses[0]["status"] == 200, "unexpected mock response fixture")
    messages = [item for item in responses[0]["body"]["output"] if item["type"] == "message"]
    require(len(messages) == 1 and relay.decode(messages[0]["content"][0]["text"]) == decision,
            "archived provider response differs from the actual decision")
    task = record["save"]["task"]
    root = Path(record["private_session"]["root"])
    require(task["eva_handoff"] == runner.binding_for(handoff)
            and task["title"] == handoff["title"] and task["brief"]["goal"] == handoff["goal"],
            "Save operation/project/origin or reviewed text changed")
    require(root.is_absolute() and record["private_session"]["runtime"] == str(root)
            and Path(task["repo_root"]).is_relative_to(root) and Path(task["worktree_path"]).is_relative_to(root)
            and Path(record["resolved_worktree"]).is_absolute() and Path(record["resolved_worktree"]).is_relative_to(root)
            and ".." not in Path(record["resolved_worktree"]).parts
            and task["repo_root"] == record["repository"]["path"]
            and task["base_commit"] == record["repository"]["head"], "task repository escaped the isolated profile")
    ui = read_json(artifact(path, record["ui_evidence"]))
    actions = ui["actions"]
    require(ui["pid"] == original["pid"] and ui["app"] == app
            and all(row["pid"] == original["pid"] for row in actions), "UI evidence came from a different process")
    approved = [row for row in actions if row["action"] == "eva_proposal_approve_clicked"]
    reviewed = [row for row in actions if row["action"] == "exact_handoff_draft_reviewed"]
    clicked = [row for row in actions if row["action"] == "create_task_clicked"]
    require(len(approved) == len(reviewed) == len(clicked) == 1
            and approved[0]["monotonic_ns"] < reviewed[0]["monotonic_ns"] < clicked[0]["monotonic_ns"]
            and reviewed[0]["title"] == handoff["title"] and reviewed[0]["goal"] == handoff["goal"]
            and reviewed[0]["operation_id"] == handoff["operation_id"], "actual native approval/review/single Save is missing")
    receipt = read_json(path.parent / "ui/source-command.json")
    require(receipt == record["source_command"]["receipt"] and receipt["intended_exit_code"] == 7
            and receipt["cwd"] == record["repository"]["path"] and receipt["tty"].startswith("/dev/pts/")
            and receipt["pgid"] == receipt["foreground_pgid"]
            and digest(path.parent / "ui/source-command.json") == record["source_command"]["receipt_sha256"],
            "source command did not execute in the private terminal repository")
    typed = [row for row in actions if row["action"] == "source_command_typed"]
    require(len(typed) == 1 and typed[0]["script_sha256"] == digest(path.parent / "ui/source-command.py")
            and digest(path.parent / "ui/config.toml") == record["ui_configuration"]["sha256"],
            "actual source command or private UI configuration differs from its artifact")
    saved_reply = validate_relay(path, record)
    persisted = cut != "before_forward"
    saved = runner.validate_native(record["save_reply"], record["save"], app) if persisted else None
    require(set(record["checkpoints"]) == {"before_cut", "after_crash", "reopened"}, "missing recovery checkpoint")
    for label, value in record["checkpoints"].items():
        validate_checkpoint(path, value, record, persisted, recovered=label != "before_cut", saved=saved)
    if restart["performed"] and persisted:
        baseline = restart.get("operation_baseline")
        require(isinstance(baseline, dict), "missing killed coordinator ledger baseline")
        document = read_json(artifact(path, baseline["operation_document"]))
        row = baseline["operation"]
        require(document.get("records") == [row], "restart baseline differs from its original ledger")
        binding = runner.binding_for(record["handoff"])
        require(row["binding"]["created"] in (None, record["save"]["task"]["id"]),
                "restart baseline bound an unrelated task")
        runner.validate_operation(row, binding, row["binding"]["created"])
        reports = row["binding"]["reports"]
        require(type(reports) is int and reports >= 0, "restart baseline has an invalid report version")
        times = (restart.get("exit_observed_monotonic_ns"), baseline.get("captured_monotonic_ns"),
                 restart.get("launch_monotonic_ns"))
        require(all(type(value) is int for value in times)
                and events[7]["monotonic_ns"] <= times[0] <= times[1] <= times[2] <= events[8]["monotonic_ns"],
                "restart ledger was not captured between confirmed exit and replacement launch")
        for label in ("after_crash", "reopened"):
            runner.validate_report_advanced(record["checkpoints"][label]["operation"], reports)
    trace_rows = []
    for line in (path.parent / "logs/workspace.log").read_text().splitlines():
        marker = "JTERM_WORKSPACE_NATIVE_COMMIT "
        if marker in line:
            row = relay.decode(line.split(marker, 1)[1])
            if row.get("task_id") == record["save"]["task"]["id"]:
                trace_rows.append(row)
    if persisted:
        require(trace_rows == [record["commit_trace"]] and trace_rows[0]["clock"] == "CLOCK_MONOTONIC"
                and 0 <= trace_rows[0]["before_ns"] <= trace_rows[0]["after_ns"] <= saved_reply["monotonic_ns"]
                and trace_rows[0]["incarnation"] == saved["incarnation"] and trace_rows[0]["sequence"] == saved["sequence"],
                "real commit trace does not precede the exact successful Save reply")
        require(record["reopened_ui"]["workspace_id"] == saved["id"]
                and record["reopened_ui"]["visible_title"] == saved["task"]["title"], "reopened GUI did not select the saved task")
    else:
        require(not trace_rows and "commit_trace" not in record, "pre-persistence crash contains a task commit")
    if cut == "after_created":
        validate_checkpoint(path, record["same_gui_replay"]["checkpoint"], record, True, recovered=True, saved=saved)
    if "cross_adapter" in record:
        cross = record["cross_adapter"]
        target = cross.get("target_app")
        require(cut != "before_forward" and cross.get("passed") is True
                and cross.get("source_app") == app and target in family.APPS
                and target != app, "invalid cross-adapter adoption")
        family.validate_sources({target: record.get("resume_source")}, (target,), inputs)
        require(record.get("resume_source_after") == record["resume_source"], "resume source changed")
        validate_build(path, {**record, "app": target, "build_receipt": record["resume_build_receipt"]}, inputs)
        process_identity(cross["target_gui"], binaries[target])
        require(cross["source_gui"] == record["reopened_gui"]
                and binaries[target] != binaries[app], "adoption did not change executable")
        closed = cross["source_close"]
        require(closed["pid"] == cross["source_gui"]["pid"]
                and closed["start_ticks"] == cross["source_gui"]["start_ticks"]
                and closed["signal"] == "SIGKILL" and closed["pidfd_exit_observed"] is True,
                "source adapter did not exit before adoption")
        validate_checkpoint(path, cross["checkpoint"], record, True, recovered=True, saved=saved)
        runner.validate_cross_adapter(saved, cross["checkpoint"]["native"]["snapshot"],
                                      app, target, cross["provider_counts"])
        require(cross["workspace_id"] == saved["id"] and cross["saved_task_id"] == saved["task"]["id"]
                and cross["ui"]["workspace_id"] == saved["id"]
                and cross["ui"]["visible_title"] == saved["task"]["title"], "target UI selected another task")
    screenshots = record["screenshots"]
    expected_roles = {"before-save", "reopened"} | ({"cross-adapter"} if "cross_adapter" in record else set())
    require({item["role"] for item in screenshots} == expected_roles and len(screenshots) == len(expected_roles),
            "native before/reopened screenshots are incomplete")
    for item in screenshots:
        require(artifact(path, item).read_bytes().startswith(b"\x89PNG\r\n\x1a\n"), "screenshot is not an original PNG")
    return {"app": app, "case": cut, "passed": True, "restart_mode": record["restart_mode"],
            "catalog_count": int(persisted), "provider_requests": 1, "task_provider_starts": 0}


def validate_matrix(evidence_dirs, inputs_path, require_restart_mode="both"):
    inputs_path = Path(inputs_path)
    result = {"schema": family.SCHEMA, "kind": "native_creation_matrix", "passed": False,
              "inputs_sha256": digest(inputs_path), "required_restart_mode": require_restart_mode,
              "apps": {}, "errors": []}
    try:
        inputs = family.load_inputs(inputs_path)
        paths = [path for directory in evidence_dirs for path in Path(directory).rglob("*-creation-case.json")]
        by_case = {}
        for path in sorted(paths):
            record = read_json(path)
            key = (record.get("app"), record.get("case"))
            require(key not in by_case, "duplicate actual creation evidence: " + str(key))
            by_case[key] = (path, record)
        expected = {(app, cut) for app in family.APPS for cut in runner.CASES}
        require(set(by_case) == expected, "actual creation matrix requires exactly five apps × three crash cuts (15 cases)")
        for app in family.APPS:
            row = {"passed": True, "cases": {}}
            for cut in runner.CASES:
                path, record = by_case[(app, cut)]
                try:
                    require(record.get("unit_test_fixture") is not True,
                            "unit-only fabricated evidence cannot pass an actual native matrix")
                    require(record.get("restart_mode") == require_restart_mode,
                            "case restart mode differs from the complete matrix requirement")
                    observed = validate_case(path, record, inputs, inputs_path)
                    observed.update(report=str(path), sha256=digest(path))
                    row["cases"][cut] = observed
                except (ValueError, RuntimeError, OSError, KeyError, TypeError, IndexError) as error:
                    row["passed"] = False
                    row["cases"][cut] = {"passed": False, "error": str(error)}
                    result["errors"].append(f"{app}/{cut}: {error}")
            result["apps"][app] = row
        result["passed"] = all(row["passed"] for row in result["apps"].values())
    except (ValueError, RuntimeError, OSError, KeyError, TypeError) as error:
        result["errors"].append(str(error))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inputs", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, nargs="+", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--require-restart-mode", choices=("gui", "both"), default="both")
    args = parser.parse_args()
    result = validate_matrix(args.evidence, args.inputs, args.require_restart_mode)
    runner.write_json(args.output, result)
    print(json.dumps(result, ensure_ascii=False))
    return int(not result["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
