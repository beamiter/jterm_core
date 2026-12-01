#!/usr/bin/env python3
"""Crash/reopen an actual terminal GUI around one seeded durable Eva draft.

This uses private Xvfb/Metacity, a private bus/profile, the production workspace
service, a disabled coordinator provider, and CLI invocation canaries. It does
not drive Eva's task-creation UI, press Start, or certify that creation's crash
transaction. The separate adapter and IPC gates cover those other boundaries.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import runpy
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

SCHEMA = "jterm-family-eva-draft/v1"
APPS = ("anvil", "forge", "ember", "frost", "aether")
SCOPE = "Seeded durable draft native GUI crash; no real Eva creation UI transaction evidence."


def digest(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def build_receipt(path, binary, app, output):
    package = "tauri-terminal-lab" if app == "aether" else app
    records = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    artifacts = [row for row in records if row.get("reason") == "compiler-artifact"
                 and row.get("target", {}).get("name") == package
                 and row.get("executable") is not None
                 and Path(row["executable"]).resolve() == binary.resolve()
                 and "bin" in row.get("target", {}).get("kind", [])
                 and not row.get("profile", {}).get("test", False)]
    require(len(artifacts) == 1, "Cargo receipt must identify exactly one candidate GUI executable")
    artifact = artifacts[0]
    require("eva-handoff-recovery" in artifact.get("features", []), "GUI build did not enable recovery")
    require(any(row.get("reason") == "build-finished" and row.get("success") is True for row in records),
            "Cargo did not record a successful GUI build")
    destination = output / "desktop-build.jsonl"
    shutil.copyfile(path, destination)
    return {"path": destination.name, "sha256": digest(destination),
            "package_id": artifact["package_id"], "target": package,
            "features": artifact["features"], "executable_sha256": digest(binary)}


def shell_build_artifact(path, executable):
    records = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    artifacts = [row for row in records if row.get("reason") == "compiler-artifact"
                 and row.get("target", {}).get("name") == "jsh"
                 and row.get("executable") == executable
                 and "bin" in row.get("target", {}).get("kind", [])
                 and row.get("profile", {}).get("test") is False]
    require(len(artifacts) == 1, "Cargo receipt must identify exactly one real jsh executable")
    artifact = artifacts[0]
    require(artifact.get("features") == [], "The fixture shell must be built with --no-default-features")
    require([row.get("success") for row in records if row.get("reason") == "build-finished"] == [True],
            "Cargo did not record a successful jsh build")
    return artifact


def write_shell_build_identity(path, binary, source):
    """Run beside Cargo on the build runner, before uploading immutable bytes."""
    binary = binary.resolve(strict=True)
    artifact = shell_build_artifact(path, str(binary))
    identity = runpy.run_path(str(Path(__file__).with_name("run.py")))["identity"](source, "jsh")
    require(identity["dirty"] is False, "The shell build source is dirty")
    receipt = {"schema": "eva-auxiliary-build/v1", "source": identity,
               "cargo_sha256": digest(path), "executable": artifact["executable"],
               "executable_sha256": digest(binary)}
    destination = path.with_suffix(".identity.json")
    destination.write_text(json.dumps(receipt, indent=2) + "\n")
    return receipt


def shell_build_receipt(path, binary, output):
    """Bind downloaded shell bytes to the build runner's source and Cargo log."""
    identity_path = path.with_suffix(".identity.json")
    identity = json.loads(identity_path.read_text())
    require(identity.get("schema") == "eva-auxiliary-build/v1"
            and identity.get("cargo_sha256") == digest(path)
            and identity.get("executable_sha256") == digest(binary),
            "Downloaded jsh differs from its original build identity")
    artifact = shell_build_artifact(path, identity.get("executable"))
    destination = output / "shell-build.jsonl"
    shutil.copyfile(path, destination)
    stored_identity = output / "shell-build-identity.json"
    shutil.copyfile(identity_path, stored_identity)
    return {"path": destination.name, "sha256": digest(destination),
            "package_id": artifact["package_id"], "target": "jsh", "features": [],
            "executable_sha256": digest(binary), "source": identity["source"],
            "identity_artifact": {"path": stored_identity.name, "sha256": digest(stored_identity)}}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def wait_for(label, read, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = read()
        if value:
            return value
        time.sleep(.1)
    raise RuntimeError("Timed out waiting for " + label)


def process_identity(session, instance, app):
    # Aether's host_processes entry is WebKitWebDriver, not the GUI process.
    pid = session.window_pids[instance]
    process = Path(f"/proc/{pid}")
    binary = session.binaries[app]
    require((process / "exe").samefile(binary), "The X11 window has a foreign executable")
    fields = (process / "stat").read_text().rsplit(") ", 1)[1].split()
    observed = digest(process / "exe")
    require(observed == session.binary_hashes[app], "The live GUI executable digest changed")
    return {"pid": pid, "start_ticks": int(fields[19]),
            "xid": session.windows[instance], "exe_sha256": observed}


def kill_gui(session, instance, identity):
    pid = identity["pid"]
    descriptor = os.pidfd_open(pid)
    try:
        current = process_identity(session, instance, session.args.host[0][0])
        require(current == identity, "The GUI process changed before its crash")
        signal.pidfd_send_signal(descriptor, signal.SIGKILL)
        poll = select.poll()
        poll.register(descriptor, select.POLLIN)
        exited = poll.poll(10000)
        require(any(fd == descriptor and flags & select.POLLIN for fd, flags in exited),
                "The killed GUI did not exit")
    finally:
        os.close(descriptor)
    child = session.host_processes[instance]
    if child.pid == pid:
        require(child.wait(timeout=5) == -signal.SIGKILL, "GUI did not exit from SIGKILL")
    else:
        # Do not reuse a dead WebDriver session to infer that a new GUI opened.
        session.aether_driver = None
        if child.poll() is None:
            os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=3)
    wait_for("the old X11 window to disappear", lambda: session.command(
        "xdotool", "getwindowpid", identity["xid"], check=False).returncode != 0)
    return {"signal": "SIGKILL", "pidfd_exit_observed": True, "pid": pid,
            "start_ticks": identity["start_ticks"]}


def socket_ready(path, process):
    if process.poll() is not None:
        raise RuntimeError("A private service exited before listening")
    try:
        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(.25)
            peer.connect(str(path))
        return True
    except OSError:
        return False


def write_provider_canary(canary, receipt):
    """Log starts even when the native launcher removes custom environment."""
    require(receipt.is_absolute(), "The canary receipt path must be absolute")
    # Count every non-version invocation, even malformed or unexpected CLI use.
    # Native Codex reconstructs an allowlisted environment, so neither a custom
    # variable nor a provider-selected HOME may determine the evidence path.
    canary.write_text("""#!/usr/bin/python3
import json, os, pathlib, sys, time
if sys.argv[1:] == ['--version']:
    print('Eva isolated canary 1.0')
    raise SystemExit(0)
with pathlib.Path(""" + repr(str(receipt)) + """).open('a') as stream:
    stream.write(json.dumps({'provider': pathlib.Path(sys.argv[0]).name,
                             'pid': os.getpid(), 'cwd': os.getcwd(),
                             'monotonic_ns': time.monotonic_ns()}) + '\\n')
raise SystemExit(97)
""")
    canary.chmod(0o700)


def configure_providers(session, arrange_provider):
    profile = arrange_provider(session)
    for name in ("claude", "codex", "kimi"):
        write_provider_canary(session.root / "bin" / name, profile / "launches")
    for key in list(session.env):
        if (key.startswith(("OPENAI_", "ANTHROPIC_", "KIMI_", "MOONSHOT_", "JSH_"))
                or key.endswith(("_API_KEY", "_ACCESS_TOKEN", "_AUTH_TOKEN"))
                or key in {"CLAUDE_CODE_OAUTH_TOKEN", "AT_SPI_BUS_ADDRESS", "DISPLAY", "XAUTHORITY",
                           "DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS", "WAYLAND_DISPLAY"}):
            session.env.pop(key)
    codex = session.root / "codex-fixture"
    codex.mkdir(mode=0o700)
    session.env.update(CODEX_HOME=str(codex), CLAUDE_CONFIG_DIR=str(profile),
                       EVA_COMPANION_FIXTURE_TRANSPORT="1")
    coordinator = session.root / "profile"
    coordinator.mkdir(mode=0o700)
    config = coordinator / "provider.json"
    config.write_text(json.dumps({
        "enabled": False, "provider": "openai_responses",
        "endpoint": "https://api.openai.com/v1/responses", "model": "gpt-6.1-sol",
        "structured_outputs": True, "max_output_tokens": 1024,
        "timeout_ms": 5000, "max_requests_per_session": 0, "decision": "v2",
        "reasoning_effort": "low", "proactivity": "quiet", "tools": False,
    }) + "\n")
    config.chmod(0o600)
    (coordinator / "provider-fixture-responses.json").write_text("[]\n")
    return profile, coordinator


def provider_counts(profile, coordinator):
    def count(path):
        return len(path.read_text().splitlines()) if path.is_file() else 0
    return {"coordinator_requests": count(coordinator / "provider-fixture-requests.jsonl"),
            "task_provider_starts": count(profile / "launches")}


def open_aether_draft(session, snapshot):
    driver = session.aether_driver
    wait_for("Aether native workspace panel", lambda: driver.execute(
        "return !!document.querySelector('#workspace-native') && !document.querySelector('#workspace-native').hidden"))
    for panel in ("#agent-workspace", "#workspace-native"):
        if not driver.execute("return document.querySelector(arguments[0]).open", [panel]):
            driver.click(panel + " > summary")
    wait_for("Aether native refresh", lambda: driver.execute(
        "return !document.querySelector('#native-refresh').disabled"))
    driver.click("#native-refresh")
    task = snapshot["id"]

    def options():
        return driver.execute("return Array.from(document.querySelector('#native-select').options, o => o.value)")

    wait_for("the exact Aether saved draft option", lambda: task in options())
    selected = driver.execute("return document.querySelector('#native-select').value")
    if selected != task:
        driver.type("#native-select", "\ue011" + "\ue015" * options().index(task))
    wait_for("the exact Aether saved draft selection", lambda: driver.execute(
        "return document.querySelector('#native-select').value") == task)
    wait_for("Aether Open enabled", lambda: driver.execute(
        "return !document.querySelector('#native-open').disabled"))
    driver.click("#native-open")
    wait_for("Aether saved draft details", lambda: driver.execute(
        "return document.querySelector('#native-status').textContent.startsWith('Task draft saved')"))
    title = driver.execute("return document.querySelector('#native-task-title').textContent")
    require(title == snapshot["task"]["title"], "Aether opened a different draft title")
    return {"workspace_id": task, "visible_title": title, "saved_draft_status_visible": True}


def validate_snapshot(current, saved, app):
    require(current["id"] == saved["id"], "Workspace identity changed")
    require(current["incarnation"] == saved["incarnation"], "Task incarnation changed")
    require(current["task"] == saved["task"], "The authored task or exact Eva binding changed")
    require(current["task"]["status"] == "created", "A draft advanced without Start")
    require(current["task"]["eva_handoff"] == saved["task"]["eva_handoff"], "Eva origin changed")
    require(not any(current[key] for key in ("live", "preparing", "ownership_locked")),
            "Opening or restarting a GUI acquired execution ownership")
    require(current["saved_draft"] == (app == "aether"), "Draft admission mode changed")
    require(current["sequence"] >= saved["sequence"], "Workspace evidence sequence regressed")


def run(args):
    args.output.mkdir(parents=True, mode=0o700)
    output = args.output.resolve()
    report_path = output / f"{args.app}-native.json"
    report = {"schema": SCHEMA, "kind": "native", "app": args.app,
              "variant": "recovery", "passed": False, "scope": SCOPE,
              "acceptance_layer": "seeded_native_gui_restart", "driver_sha256": digest(__file__),
              "inputs_sha256": digest(args.inputs) if args.inputs else None,
              "screenshots": [], "logs": [], "workspace_receipts": {}}
    trace = (output / "native-driver.log").open("w")

    def event(stage, **data):
        trace.write(json.dumps({"stage": stage, "monotonic_ns": time.monotonic_ns(), **data}) + "\n")
        trace.flush()

    session, profile, coordinator = None, None, None
    temporary = tempfile.TemporaryDirectory(prefix="eva-native-base-")
    identity = runpy.run_path(str(Path(__file__).with_name("run.py")))["identity"]
    sys.path.insert(0, str(args.coordinator_source / "tests"))
    sys.dont_write_bytecode = True
    try:
        from native_windows import NativeSession
        from native_eva_attention import prepare_draft, workspace_call
        from native_eva_task_restart import arrange_provider, open_tasks, screenshot, TITLE

        report["source"] = identity(args.repo, args.app)
        report["sources"] = {"jcompanion": identity(args.coordinator_source, "jcompanion"),
                             "jterm_core": identity(args.workspace_source, "jterm_core")}
        require(not report["source"]["dirty"] and not any(row["dirty"] for row in report["sources"].values()),
                "Commit tracked source changes before native acceptance")
        if args.inputs:
            frozen_document = json.loads(args.inputs.read_text())
            frozen = frozen_document["repositories"]
            for name, row in {args.app: report["source"], **report["sources"]}.items():
                require(row == frozen[name], f"{name} source differs from frozen inputs")
            if frozen_document.get("auxiliary", {}).get("jsh"):
                require(all((args.shell, args.shell_source, args.shell_build_receipt)),
                        "Frozen jsh requires its source, binary and actual build receipt")
                report["auxiliary_sources"] = {"jsh": identity(args.shell_source, "jsh")}
                require(report["auxiliary_sources"] == frozen_document["auxiliary"],
                        "The integrated shell differs from frozen auxiliary inputs")
                report["shell_build_receipt"] = shell_build_receipt(args.shell_build_receipt, args.shell, output)
                require(report["shell_build_receipt"]["source"] == frozen_document["auxiliary"]["jsh"],
                        "jsh build identity differs from frozen auxiliary source")
        event("inputs", argv=sys.argv, source=report["source"], sources=report["sources"])
        report["build_receipt"] = build_receipt(args.build_receipt, args.binary, args.app, output)
        prior_archive = os.environ.get("EVA_NATIVE_ARCHIVE_DIR")
        os.environ["EVA_NATIVE_ARCHIVE_DIR"] = temporary.name
        try:
            session = NativeSession(SimpleNamespace(
                host=[(args.app, args.binary)], daemon=args.daemon, wm=None, shell=args.shell,
                renderer="cairo", compositor="xrender", screen="1600x1050",
                frame_sync=False, task_canvas=False, performance_run=True,
                aether_fixtures=(args.aether_source / "scripts/test-two-local-webkit.py"
                                 if args.aether_source else None),
            ))
        finally:
            if prior_archive is None:
                os.environ.pop("EVA_NATIVE_ARCHIVE_DIR", None)
            else:
                os.environ["EVA_NATIVE_ARCHIVE_DIR"] = prior_archive
        profile, coordinator = configure_providers(session, arrange_provider)
        if args.app == "frost":
            # Match Frost's existing private native smoke configuration.
            session.env.update(LIBGL_ALWAYS_SOFTWARE="1", WGPU_BACKEND="vulkan")
        provider_config = output / "provider-config.json"
        shutil.copyfile(coordinator / "provider.json", provider_config)
        report["provider_configuration"] = {
            "enabled": False, "fixture_transport_requested": True,
            "path": provider_config.name, "sha256": digest(provider_config),
            "config_sha256": digest(provider_config), "real_provider_requests": False,
        }
        settings = session.root / "config" / args.app / "config.toml"
        with settings.open("a") as config:
            # Enable the private task UI so a regression cannot hide behind a
            # disabled Start control. All executable providers are canaries;
            # the coordinator's cloud provider stays disabled.
            if args.app != "aether":
                config.write("ai_enabled = true\nai_share_command_context = true\n")
            if args.app in {"anvil", "forge"}:
                config.write("agent_tasks_enabled = true\n")
            if args.app in {"ember", "frost"}:
                config.write("experimental_task_sidebar = true\n")
        server = session.root / "bin/jterm-sessiond"
        shutil.copyfile(args.workspace, server)
        server.chmod(0o700)
        session.binary_hashes["jterm-sessiond"] = digest(server)
        if args.bridge is not None:
            helper = session.root / "bin/aether-terminal-host"
            shutil.copyfile(args.bridge, helper)
            helper.chmod(0o700)
            session.binary_hashes["aether-terminal-host"] = digest(helper)
            require(digest(helper) == digest(args.bridge), "Aether helper binary copy changed")
        report["binary_sha256"] = dict(session.binary_hashes)
        require(report["binary_sha256"][args.app] == digest(args.binary), "GUI binary copy changed")
        require(report["binary_sha256"]["jterm-sessiond"] == digest(args.workspace), "Workspace binary copy changed")
        require(report["binary_sha256"]["jcompaniond"] == digest(args.daemon), "Coordinator binary copy changed")
        if args.shell is not None:
            require(report["binary_sha256"]["jsh"] == digest(args.shell), "Integrated shell binary copy changed")
        session.start_display()
        workspace = session.root / "workspace-state"
        workspace_process = session.launch("workspace", [str(server), "--jterm-session-host"])
        wait_for("private workspace listener", lambda: socket_ready(workspace / "run/host.sock", workspace_process))
        session.daemon = session.launch("daemon", [str(session.binaries["jcompaniond"]), str(coordinator)])
        wait_for("private coordinator listener", lambda: socket_ready(session.root / "eva.sock", session.daemon))
        _, request = prepare_draft(session, args.app)
        draft = request["SaveNativeDraft"]["draft"]
        draft["source_profile"] = str(profile)
        draft["task"]["title"] = TITLE
        draft["task"]["eva_handoff"] = {"operation_id": "op-" + "e" * 32,
            "origin_host_id": f"{args.app}-fixture", "project_id": "isolated-alpha", "origin_revision": 1}
        if args.app == "aether":
            draft["namespace"] = "aether:workspace-native"
        admission = "SaveNativeDraft" if args.app == "aether" else "SaveEvaDraft"
        native = workspace_call(workspace, {admission: {"draft": draft}})["Native"]
        saved = native["snapshot"]
        require(native["control"] is None, "Seeding acquired task control")
        validate_snapshot(saved, saved, args.app)
        report["workspace_receipts"]["saved"] = native
        report["provider_counts"] = {"before": provider_counts(profile, coordinator)}
        require(report["provider_counts"]["before"] == {"coordinator_requests": 0, "task_provider_starts": 0},
                "A provider was invoked before opening the saved draft")

        def inspect():
            result = workspace_call(workspace, {"InspectNative": {"id": saved["id"]}})["Native"]
            require(result["control"] is None, "The inspection client received control")
            # This read-only observer's lease is not proof of the GUI's view lease.
            validate_snapshot(result["snapshot"], saved, args.app)
            catalog = workspace_call(workspace, {"NativeCatalog": {"after": None, "limit": 16}})["NativeCatalog"]
            require(len(catalog["entries"]) == 1 and catalog["entries"][0]["id"] == saved["id"],
                    "Opening/restarting created another task or lost the original")
            report["catalog_count"] = len(catalog["entries"])
            return result

        def open_draft(instance):
            session.launch_host(0, instance=instance)
            observed = process_identity(session, instance, args.app)
            if args.app == "aether":
                report.setdefault("ui_observations", {})[instance] = open_aether_draft(session, saved)
            else:
                # Returns the genuine Start action after selecting the actual row.
                # Deliberately retain it uninvoked: recovery grants no launch.
                open_tasks(session, instance, None, args.ocr)
            return observed

        report["original_gui"] = open_draft("original")
        report["workspace_receipts"]["original_open"] = inspect()
        screenshot(session, "before", session.windows["original"])
        event("original_open", gui=report["original_gui"], counts=provider_counts(profile, coordinator))
        report["crash"] = kill_gui(session, "original", report["original_gui"])
        event("crashed", **report["crash"])
        if args.restart_coordinator:
            old = session.daemon
            old.kill()
            require(old.wait(timeout=5) == -signal.SIGKILL, "Coordinator did not exit from SIGKILL")
            session.daemon = session.launch("daemon-restarted", [str(session.binaries["jcompaniond"]), str(coordinator)])
            wait_for("restarted private coordinator", lambda: socket_ready(session.root / "eva.sock", session.daemon))
            report["coordinator_restart"] = {"performed": True, "old_pid": old.pid, "new_pid": session.daemon.pid}
        else:
            report["coordinator_restart"] = {"performed": False}
        report["reopened_gui"] = open_draft("reopened")
        require(report["original_gui"]["pid"] != report["reopened_gui"]["pid"], "GUI PID was not replaced")
        require(report["original_gui"]["start_ticks"] != report["reopened_gui"]["start_ticks"], "GUI start identity was not replaced")
        report["workspace_receipts"]["reopened"] = inspect()
        require(report["workspace_receipts"]["reopened"]["snapshot"]["sequence"] >= report["workspace_receipts"]["original_open"]["snapshot"]["sequence"],
                "Workspace evidence regressed across GUI restart")
        screenshot(session, "after", session.windows["reopened"])
        report["provider_counts"]["after"] = provider_counts(profile, coordinator)
        require(report["provider_counts"]["after"] == report["provider_counts"]["before"],
                "GUI recovery invoked a provider")
        event("reopened", gui=report["reopened_gui"], counts=report["provider_counts"]["after"])
        report["passed"] = True
    except Exception as error:
        report["error"] = f"{type(error).__name__}: {error}"
        event("failed", error=report["error"])
        if session is not None:
            with contextlib.suppress(Exception):
                session.command("import", "-window", "root", str(session.root / "failed.png"))
    finally:
        if session is not None:
            try:
                session.close()
            except Exception as error:
                report["passed"] = False
                report["cleanup_error"] = str(error)
                for child in session.processes:
                    if child.poll() is None:
                        with contextlib.suppress(ProcessLookupError):
                            os.killpg(child.pid, signal.SIGKILL)
            if profile is not None and coordinator is not None:
                final_counts = provider_counts(profile, coordinator)
                report.setdefault("provider_counts", {})["after"] = final_counts
                event("provider_final", counts=final_counts)
                if final_counts != {"coordinator_requests": 0, "task_provider_starts": 0}:
                    report["passed"] = False
                    report["provider_error"] = "A provider was invoked during the GUI lifecycle or cleanup"
            for role in ("before", "after", "failed"):
                image = session.root / f"{role}.png"
                if image.is_file():
                    shutil.copyfile(image, output / image.name)
                    report["screenshots"].append({"role": role, "path": image.name,
                                                  "sha256": digest(output / image.name)})
            for log in sorted(session.root.glob("*.log")):
                destination = output / "logs" / log.name
                destination.parent.mkdir(exist_ok=True)
                shutil.copyfile(log, destination)
                report["logs"].append({"path": str(destination.relative_to(output)), "sha256": digest(destination)})
        try:
            report["source_after"] = identity(args.repo, args.app)
            report["sources_after"] = {"jcompanion": identity(args.coordinator_source, "jcompanion"),
                                       "jterm_core": identity(args.workspace_source, "jterm_core")}
            require(report["source_after"] == report.get("source") and report["sources_after"] == report.get("sources"),
                    "Source identity changed during native acceptance")
            if "auxiliary_sources" in report:
                report["auxiliary_sources_after"] = {"jsh": identity(args.shell_source, "jsh")}
                require(report["auxiliary_sources_after"] == report["auxiliary_sources"],
                        "Integrated shell source changed during native acceptance")
        except Exception as error:
            report["passed"] = False
            report["source_error"] = str(error)
        event("completed", passed=report["passed"])
        trace.close()
        report["execution"] = {"exit_code": 0 if report["passed"] else 1,
                               "log": "native-driver.log", "sha256": digest(output / "native-driver.log")}
        report_path.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
        temporary.cleanup()
    print(json.dumps({"app": args.app, "passed": report["passed"], "report": str(report_path),
                      "error": report.get("error")}))
    return int(not report["passed"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", choices=APPS, required=True)
    for field in ("binary", "workspace", "daemon", "coordinator-source", "repo", "output", "build-receipt"):
        parser.add_argument("--" + field, type=Path, required=True)
    parser.add_argument("--aether-source", type=Path)
    parser.add_argument("--workspace-source", type=Path)
    parser.add_argument("--bridge", type=Path)
    parser.add_argument("--inputs", type=Path)
    for field in ("shell", "shell-source", "shell-build-receipt"):
        parser.add_argument("--" + field, type=Path)
    parser.add_argument("--ocr", type=Path, default=Path(shutil.which("tesseract")) if shutil.which("tesseract") else None)
    parser.add_argument("--restart-coordinator", action="store_true")
    args = parser.parse_args()
    for field in ("binary", "workspace", "daemon", "coordinator_source", "repo", "aether_source", "inputs", "workspace_source", "bridge", "build_receipt", "shell", "shell_source", "shell_build_receipt"):
        value = getattr(args, field)
        if value is not None:
            setattr(args, field, value.resolve(strict=True))
    if any((args.shell, args.shell_source, args.shell_build_receipt)) and not all((args.shell, args.shell_source, args.shell_build_receipt)):
        parser.error("--shell, --shell-source and --shell-build-receipt are required together")
    if args.app == "aether" and args.aether_source is None:
        parser.error("Aether requires --aether-source for its real WebKit driver")
    if args.workspace_source is None:
        args.workspace_source = (args.coordinator_source.parent / "jterm_core").resolve(strict=True)
    if args.app == "aether" and args.bridge is None:
        args.bridge = (args.aether_source / "bridge/target/debug/aether-terminal-host").resolve(strict=True)
    if args.app != "aether" and args.ocr is None:
        parser.error("Native task row selection requires Tesseract (--ocr)")
    if args.output.exists() or args.output.is_symlink():
        parser.error("--output must be a new directory")
    if not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
        parser.error("Linux pidfd support is required for an identified GUI crash")
    return run(args)


if __name__ == "__main__":
    raise SystemExit(main())
