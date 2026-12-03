#!/usr/bin/env python3
"""Crash/reopen an actual terminal GUI around one seeded durable Eva draft.

This uses a private Xvfb desktop, a private bus/profile, the production workspace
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
import tomllib
from types import SimpleNamespace

SCHEMA = "jterm-family-eva-draft/v1"
APPS = ("anvil", "forge", "ember", "frost", "aether")
SCOPE = "Seeded durable draft native GUI crash; no real Eva creation UI transaction evidence."
AUXILIARY_FEATURES = {"jsh": [], "jwm": ["backend-x11rb", "x11-backends"]}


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


def auxiliary_build_artifact(path, executable, target):
    require(target in AUXILIARY_FEATURES, "Unknown auxiliary build target")
    records = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    artifacts = [row for row in records if row.get("reason") == "compiler-artifact"
                 and row.get("target", {}).get("name") == target
                 and row.get("executable") == executable
                 and "bin" in row.get("target", {}).get("kind", [])
                 and row.get("profile", {}).get("test") is False]
    require(len(artifacts) == 1, f"Cargo receipt must identify exactly one real {target} executable")
    artifact = artifacts[0]
    require(artifact.get("features") == AUXILIARY_FEATURES[target],
            f"Unexpected {target} features; require its minimal --no-default-features build")
    require([row.get("success") for row in records if row.get("reason") == "build-finished"] == [True],
            f"Cargo did not record a successful {target} build")
    return artifact


def shell_build_artifact(path, executable):
    return auxiliary_build_artifact(path, executable, "jsh")


def wm_build_artifact(path, executable):
    return auxiliary_build_artifact(path, executable, "jwm")


def write_auxiliary_build_identity(path, binary, source, target):
    """Run beside Cargo on the build runner, before uploading immutable bytes."""
    binary = binary.resolve(strict=True)
    artifact = auxiliary_build_artifact(path, str(binary), target)
    identity = runpy.run_path(str(Path(__file__).with_name("run.py")))["identity"](source, target)
    require(identity["dirty"] is False, f"The {target} build source is dirty")
    receipt = {"schema": "eva-auxiliary-build/v1", "source": identity,
               "cargo_sha256": digest(path), "executable": artifact["executable"],
               "executable_sha256": digest(binary)}
    destination = path.with_suffix(".identity.json")
    destination.write_text(json.dumps(receipt, indent=2) + "\n")
    return receipt


def write_shell_build_identity(path, binary, source):
    return write_auxiliary_build_identity(path, binary, source, "jsh")


def write_wm_build_identity(path, binary, source):
    return write_auxiliary_build_identity(path, binary, source, "jwm")


def auxiliary_build_receipt(path, binary, output, target, stem):
    """Bind downloaded bytes to the build runner's source and original Cargo log."""
    identity_path = path.with_suffix(".identity.json")
    identity = json.loads(identity_path.read_text())
    require(identity.get("schema") == "eva-auxiliary-build/v1"
            and identity.get("cargo_sha256") == digest(path)
            and identity.get("executable_sha256") == digest(binary),
            f"Downloaded {target} differs from its original build identity")
    artifact = auxiliary_build_artifact(path, identity.get("executable"), target)
    destination = output / f"{stem}-build.jsonl"
    shutil.copyfile(path, destination)
    stored_identity = output / f"{stem}-build-identity.json"
    shutil.copyfile(identity_path, stored_identity)
    return {"path": destination.name, "sha256": digest(destination),
            "package_id": artifact["package_id"], "target": target, "features": artifact["features"],
            "executable_sha256": digest(binary), "source": identity["source"],
            "identity_artifact": {"path": stored_identity.name, "sha256": digest(stored_identity)}}


def shell_build_receipt(path, binary, output):
    return auxiliary_build_receipt(path, binary, output, "jsh", "shell")


def wm_build_receipt(path, binary, output):
    return auxiliary_build_receipt(path, binary, output, "jwm", "wm")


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


def private_session_type(base, edit_setting):
    """Reuse the real private desktop, disabling only JWM's own Eva client."""
    class Session(base):
        def launch(self, name, argv, **kwargs):
            if name == "jwm":
                config = self.root / "config/jwm/config_x11.toml"
                require(not config.is_symlink() and config.resolve(strict=True).is_relative_to(self.root.resolve()),
                        "JWM configuration escaped the private fixture")
                text = edit_setting(config.read_text(), "behavior", "eva_companion_enabled", "false")
                parsed = tomllib.loads(text)
                require(parsed["behavior"]["eva_companion_enabled"] is False
                        and parsed["behavior"]["compositor"] is True
                        and parsed["desktop_shell"]["enabled"] is False
                        and parsed["status_bar"]["show_bar"] is False
                        and parsed["status_bar"]["name"] == "/bin/false",
                        "private JWM must provide frame feedback without Eva or desktop helpers")
                config.write_text(text)
                config.chmod(0o600)
                self.wm_config = config
            process = super().launch(name, argv, **kwargs)
            if name == "jwm":
                self.wm_process = process
            return process
    return Session


def wm_environment_receipt(session, output):
    require(session.args.wm and session.args.frame_sync, "real JWM frame sync is required")
    process = session.wm_process
    require(process.poll() is None, "private JWM exited before the GUI launched")
    proc = Path(f"/proc/{process.pid}")
    require((proc / "exe").samefile(session.binaries["jwm"]), "private WM has a foreign executable")
    fields = (proc / "stat").read_text().rsplit(") ", 1)[1].split()
    identity = {"pid": process.pid, "start_ticks": int(fields[19]), "exe_sha256": digest(proc / "exe")}
    require(identity["exe_sha256"] == session.binary_hashes["jwm"], "live JWM binary digest changed")
    environment = dict(entry.split("=", 1) for entry in (proc / "environ").read_text().split("\0") if "=" in entry)
    expected = {"JWM_COMPOSITOR": "1", "JWM_COMPOSITOR_API": "glx", "JWM_X11_FRAME_SYNC": "1",
                "LIBGL_ALWAYS_SOFTWARE": "1"}
    require(all(environment.get(key) == value for key, value in expected.items()), "private JWM lacks real GLX/frame sync")
    supported = session.command("xprop", "-root", "_NET_SUPPORTED").stdout
    require({"_NET_WM_FRAME_DRAWN", "_NET_WM_FRAME_TIMINGS"} <= set(supported.replace(",", " ").split()),
            "private JWM did not advertise native frame feedback")
    config, hints = output / "wm-config.toml", output / "wm-supported.txt"
    shutil.copyfile(session.wm_config, config)
    hints.write_text(supported)
    return {"backend": "x11rb", "compositor": "glx", "frame_sync": True, "scope": "private Xvfb",
            "process": identity, "environment": expected,
            "configuration": {"path": config.name, "sha256": digest(config)},
            "supported": {"path": hints.name, "sha256": digest(hints)}}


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
        if (key.startswith(("OPENAI_", "ANTHROPIC_", "KIMI_", "MOONSHOT_", "JSH_", "JWM_"))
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
        from native_windows import NativeSession, edit_setting
        from native_eva_attention import prepare_draft, workspace_call
        import native_eva_task_restart as task_ui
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
            for name, option in (("jsh", "shell"), ("jwm", "wm")):
                require((name in frozen_document.get("auxiliary", {})) == (getattr(args, option) is not None),
                        f"{name} binary must match the frozen auxiliary input set")
            if frozen_document.get("auxiliary"):
                report["auxiliary_sources"] = {}
                for name, option, read_receipt in (("jsh", "shell", shell_build_receipt), ("jwm", "wm", wm_build_receipt)):
                    if name not in frozen_document["auxiliary"]:
                        continue
                    binary, source, raw = (getattr(args, option + suffix) for suffix in ("", "_source", "_build_receipt"))
                    require(all((binary, source, raw)), f"Frozen {name} requires source, binary and actual build receipt")
                    report["auxiliary_sources"][name] = identity(source, name)
                    report[option + "_build_receipt"] = read_receipt(raw, binary, output)
                    require(report[option + "_build_receipt"]["source"] == frozen_document["auxiliary"][name],
                            f"{name} build identity differs from frozen auxiliary source")
                require(report["auxiliary_sources"] == frozen_document["auxiliary"],
                        "Auxiliary sources differ from frozen inputs")
        event("inputs", argv=sys.argv, source=report["source"], sources=report["sources"])
        report["build_receipt"] = build_receipt(args.build_receipt, args.binary, args.app, output)
        prior_archive = os.environ.get("EVA_NATIVE_ARCHIVE_DIR")
        os.environ["EVA_NATIVE_ARCHIVE_DIR"] = temporary.name
        try:
            session = private_session_type(NativeSession, edit_setting)(SimpleNamespace(
                host=[(args.app, args.binary)], daemon=args.daemon, wm=args.wm, shell=args.shell,
                renderer="cairo", compositor="glx" if args.wm else "xrender", screen="1600x1050",
                frame_sync=bool(args.wm), task_canvas=False, performance_run=True,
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
        gtk = None
        if args.app in {"anvil", "forge"}:
            # Use the same private native controls as the actual creation gate.
            # The coordinator's standalone driver resolves AT-SPI through a
            # sibling checkout, which may not be the frozen Workspace source.
            directory = Path(__file__).with_name("creation")
            gtk = runpy.run_path(str(directory / "gtk_ui.py"))
            gtk["configure_session"](session, args.app)
            saved_task = runpy.run_path(str(directory / "run.py"))
        settings = session.root / "config" / args.app / "config.toml"
        if gtk is None and args.app != "aether":
            # Enable the private task UI so a regression cannot hide behind a
            # disabled Start control. All executable providers are canaries;
            # the coordinator's cloud provider stays disabled.
            with settings.open("a") as config:
                config.write("ai_enabled = true\nai_share_command_context = true\n")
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
        if args.wm is not None:
            require(report["binary_sha256"]["jwm"] == digest(args.wm), "Window manager binary copy changed")
        session.start_display()
        if args.wm is not None:
            report["wm_environment"] = wm_environment_receipt(session, output)
        if gtk is not None:
            report["accessibility"] = gtk["start_accessibility"](session)
        # The desktop root is already nested inside the private archive. Keep
        # the Workspace state next to it so the local socket stays short.
        workspace = Path(temporary.name) / "workspace"
        session.env["JTERM_WORKSPACE_STATE_DIR"] = str(workspace)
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
            elif gtk is not None:
                capture_dir = session.root / ("saved-task-captures-" + instance)
                try:
                    evidence = saved_task["open_saved_task"](session, instance, args.app, saved, task_ui, args.ocr)
                finally:
                    if capture_dir.is_dir():
                        saved_task["copy_tree"](capture_dir, output / "saved-task-captures" / instance)
                report.setdefault("ui_observations", {})[instance] = evidence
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
                report["auxiliary_sources_after"] = {
                    name: identity(getattr(args, option + "_source"), name)
                    for name, option in (("jsh", "shell"), ("jwm", "wm")) if name in report["auxiliary_sources"]}
                require(report["auxiliary_sources_after"] == report["auxiliary_sources"],
                        "Auxiliary source changed during native acceptance")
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
    for field in ("shell", "shell-source", "shell-build-receipt", "wm", "wm-source", "wm-build-receipt"):
        parser.add_argument("--" + field, type=Path)
    parser.add_argument("--ocr", type=Path, default=Path(shutil.which("tesseract")) if shutil.which("tesseract") else None)
    parser.add_argument("--restart-coordinator", action="store_true")
    args = parser.parse_args()
    for field in ("binary", "workspace", "daemon", "coordinator_source", "repo", "aether_source", "inputs", "workspace_source", "bridge", "build_receipt", "shell", "shell_source", "shell_build_receipt", "wm", "wm_source", "wm_build_receipt"):
        value = getattr(args, field)
        if value is not None:
            setattr(args, field, value.resolve(strict=True))
    if any((args.shell, args.shell_source, args.shell_build_receipt)) and not all((args.shell, args.shell_source, args.shell_build_receipt)):
        parser.error("--shell, --shell-source and --shell-build-receipt are required together")
    if any((args.wm, args.wm_source, args.wm_build_receipt)) and not all((args.wm, args.wm_source, args.wm_build_receipt)):
        parser.error("--wm, --wm-source and --wm-build-receipt are required together")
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
