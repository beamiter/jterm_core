#!/usr/bin/env python3
"""Real Anvil/Forge controls for the private Eva creation acceptance runner.

This module neither sends Eva/Workspace protocol messages nor edits their data.
The common runner owns the mock provider, relay, fault gate and verdict. Typical
ordering (``session`` is jcompanion.tests.native_windows.NativeSession)::

    configure_session(session, app)
    session.start_display()
    start_accessibility(session)
    # Start coordinator/Workspace/relay, set EVA_COMPANION_SOCKET, launch GUI.
    ui = GtkCreationUI(session, app, instance=app)
    ui.run_failed_command(repository)
    fact = ui.wait_failed_fact(profile)
    # Configure the provider's offer from this actual fact, then:
    ui.open_work_card()
    ui.send_message(question)
    ui.approve()
    # Read the actual AgentHandoff from the relay, not a fabricated identity.
    ui.review_draft(handoff, repository)
    relay.arm(mode, handoff["operation_id"])
    ui.save()  # Only a native click; the relay supplies persistence evidence.

AT-SPI queries use short lived subprocesses on the session's private buses. This
avoids Gio's process-global connection cache when several sessions run in one
acceptance process. Input uses xdotool on that same private Xvfb, including Save:
it does not wait for an AT-SPI Action call to return from a blocked GUI thread.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import time
try:
    import tomllib
except ModuleNotFoundError:
    import tomli as tomllib
from urllib.parse import unquote
import uuid


APPS = {"anvil", "forge"}
SYSTEM_PYTHON = "/usr/bin/python3"
MAX_INDEX_BYTES = 8 * 1024 * 1024
FAILURE_MARKER = "EVA_DRAFT_CREATION_REAL_SHELL_FAILURE"
SHARED_TERMINAL_LABEL = "Shared terminal screen"
PRIVATE_PATHS = ("HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def private_environment(env, *, display=False):
    """Fail before input if any user-facing directory/bus is outside the fixture."""
    root = Path(env["XDG_RUNTIME_DIR"]).resolve(strict=True)
    info = root.stat()
    require(root.is_dir() and info.st_uid == os.geteuid() and stat.S_IMODE(info.st_mode) & 0o077 == 0,
            "GTK creation requires an owned 0700 runtime directory")
    for key in PRIVATE_PATHS:
        path = Path(env[key]).resolve(strict=True)
        require(path.is_dir() and path.is_relative_to(root) and path != root,
                f"{key} is outside the private native session")
    if display:
        require(re.fullmatch(r":\d+(?:\.\d+)?", env.get("DISPLAY", "")) is not None,
                "GTK creation requires the private Xvfb display")
        address = env.get("DBUS_SESSION_BUS_ADDRESS", "")
        require(address.startswith("unix:path=") and ";" not in address,
                "GTK creation requires the private path-based DBus session")
        socket = Path(unquote(address.split("unix:path=", 1)[1].split(",", 1)[0])).resolve()
        require(socket.is_relative_to(root), "DBus socket is outside the private session")
    return root


def update_config(text, values):
    """Change top-level fixture values without accidentally changing a TOML table."""
    tomllib.loads(text)
    remaining = dict(values)
    lines = text.splitlines()
    output = []
    in_table = False
    for line in lines:
        if line.lstrip().startswith("[") and not in_table:
            output.extend(f"{key} = {json.dumps(value)}" for key, value in remaining.items())
            remaining.clear()
            in_table = True
        match = re.match(r"^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=", line)
        key = match.group(1) if match else None
        if not in_table and key in remaining:
            output.append(f"{key} = {json.dumps(remaining.pop(key))}")
        else:
            output.append(line)
    output.extend(f"{key} = {json.dumps(value)}" for key, value in remaining.items())
    result = "\n".join(output) + "\n"
    parsed = tomllib.loads(result)
    require(all(parsed.get(key) == value for key, value in values.items()), "fixture configuration did not apply")
    return result


def configure_session(session, app):
    require(app in APPS, "GTK creation supports only Anvil and Forge")
    root = private_environment(session.env)
    require(not session.host_processes, "configure GTK creation before launching hosts")
    path = (root / "config" / app / "config.toml").resolve(strict=True)
    require(path.is_relative_to(root), "application configuration escaped private session")
    path.write_text(update_config(path.read_text(), {
        "shell": "/bin/bash", "terminal_mode": "block",
        "jsh_update_check": "never", "eva_companion_enabled": True, "agent_tasks_enabled": True,
        # Keep Start available, as in native.py: a provider regression must not
        # be hidden by disabled consent in this all-canary private profile.
        "ai_enabled": True, "ai_share_command_context": True,
    }))
    path.chmod(0o600)
    # Clear inherited desktop addresses before NativeSession.start_display()
    # supplies its owned Xvfb and non-activating DBus session.
    for key in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS",
                "WAYLAND_DISPLAY", "NO_AT_BRIDGE", "BASH_ENV", "ENV", "PROMPT_COMMAND", "INPUTRC"):
        session.env.pop(key, None)
    session.env.update(GDK_BACKEND="x11", GSK_RENDERER="cairo", GTK_A11Y="atspi",
                       GTK_IM_MODULE="simple", GTK_USE_PORTAL="0", GDK_SCALE="1", GDK_DPI_SCALE="1",
                       LIBGL_ALWAYS_SOFTWARE="1", SHELL="/bin/bash", LANG="C.UTF-8",
                       PATH=f"{root / 'bin'}:/usr/bin:/bin")
    integration = _install_shell_integration(session, app, root)
    session.shell_programs[app] = "/bin/bash"
    session._gtk_creation_prepared = app
    return {"config": str(path), "sha256": digest(path), "shell": "/bin/bash",
            "shell_integration": integration}


def _install_shell_integration(session, app, root):
    """Export the actual frozen app's script; only private Bash loads it."""
    binary = Path(session.binaries[app]).resolve(strict=True)
    require(binary.is_file() and binary.is_relative_to(root / "bin")
            and digest(binary) == session.binary_hashes[app],
            "shell integration exporter differs from the isolated frozen app")
    directory = root / ("gtk-creation-shell-" + app)
    directory.mkdir(mode=0o700)
    argv = [str(binary), "--shell-integration", "bash"]
    exported = session.command(*argv, check=False, timeout=10)
    script = directory / "shell-integration.bash"
    script.write_text(exported.stdout)
    script.chmod(0o600)
    export_error = directory / "export.stderr"
    export_error.write_text(exported.stderr)
    require(exported.returncode == 0, f"shell integration export failed with exit {exported.returncode}")
    require(0 < script.stat().st_size <= 128 * 1024 and exported.stdout.strip() and "\0" not in exported.stdout,
            "shell integration export is empty or invalid")
    syntax_argv = ["/bin/bash", "--noprofile", "--norc", "-n", str(script)]
    syntax = session.command(*syntax_argv, check=False, timeout=5)
    syntax_error = directory / "syntax.stderr"
    syntax_error.write_text(syntax.stderr)
    require(syntax.returncode == 0, f"shell integration syntax check failed with exit {syntax.returncode}")
    require(digest(binary) == session.binary_hashes[app], "shell integration exporter changed while running")
    startup = Path(session.env["HOME"]) / ".bashrc"
    require(not startup.is_symlink() and startup.resolve().is_relative_to(root),
            "shell integration Bash startup escaped the private home")
    startup.write_text(f"source {shlex.quote(str(script))}\n")
    startup.chmod(0o600)
    shutil.copyfile(startup, directory / "bashrc")
    receipt = {"schema": 1, "app": app, "binary": str(binary), "binary_sha256": digest(binary),
               "integration": {"path": script.name, "sha256": digest(script)},
               "startup": {"path": "bashrc", "sha256": digest(startup)},
               "export": {"argv": argv, "exit_code": exported.returncode,
                          "stdout_sha256": digest(script),
                          "stderr": {"path": export_error.name, "sha256": digest(export_error)}},
               "syntax_check": {"argv": syntax_argv, "exit_code": syntax.returncode,
                                "stderr": {"path": syntax_error.name, "sha256": digest(syntax_error)}}}
    receipt_path = directory / "export-receipt.json"
    receipt_path.write_text(json.dumps(receipt, ensure_ascii=False, indent=2) + "\n")
    session._gtk_creation_shell = {"directory": directory, "receipt_sha256": digest(receipt_path)}
    return {"path": str(script), "sha256": digest(script), "binary_sha256": digest(binary),
            "receipt_path": str(receipt_path), "receipt_sha256": digest(receipt_path)}


def wait_for(description, check, *, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(.05)
    raise TimeoutError(f"Timed out waiting for {description}")


def start_accessibility(session):
    private_environment(session.env, display=True)
    require(getattr(session, "_gtk_creation_prepared", None) in APPS,
            "configure_session must precede GTK accessibility")
    launcher = Path("/usr/libexec/at-spi-bus-launcher")
    require(launcher.is_file(), "install at-spi2-core: /usr/libexec/at-spi-bus-launcher is missing")
    process = session.launch("creation-atspi", [str(launcher), "--launch-immediately", "--a11y=1"])

    def address():
        require(process.poll() is None, "private accessibility launcher exited")
        result = session.command(SYSTEM_PYTHON, str(Path(__file__).resolve()), "--accessibility-address",
                                 check=False, timeout=7)
        if result.returncode:
            return None
        value = json.loads(result.stdout)
        require(isinstance(value.get("address"), str) and value["address"].startswith("unix:"),
                "private accessibility service returned an invalid address")
        return value["address"]

    bus = wait_for("private accessibility bus", address)
    session.env["AT_SPI_BUS_ADDRESS"] = bus
    return {"launcher_pid": process.pid, "address": bus, "session_bus": session.env["DBUS_SESSION_BUS_ADDRESS"]}


def fact_key(row):
    return tuple(row.get(key) for key in ("boot_id", "host_id", "host_incarnation", "task_id", "revision", "status"))


def fresh_failed_fact(document, app, before, started_at_ms):
    """Select a new real shell receipt; ambiguity/stale/foreign facts cannot pass."""
    require(document.get("schema") == 1 and isinstance(document.get("results"), list),
            "unexpected coordinator dialogue-index schema")
    candidates = []
    for row in document["results"]:
        host = row.get("host_id", "")
        if not isinstance(host, str) or not host.startswith(app + "-"):
            continue
        try:
            uuid.UUID(host.removeprefix(app + "-"))
        except ValueError:
            continue
        if row.get("status") != "failed" or fact_key(row) in before:
            continue
        revision, observed = row.get("revision"), row.get("observed_at_ms")
        task = row.get("task_id", "")
        if (type(revision) is not int or revision < 1 or type(observed) is not int or observed < started_at_ms
                or not isinstance(task, str) or not task.startswith(f"gtk-shell:{host}:")
                # GTK ShellLifecycle.finish changes only status. Both its
                # task ID suffix and TaskObservation.context_revision retain
                # the sequence assigned by start (unlike other frontends).
                or not task.endswith(f":{revision}")):
            continue
        candidates.append(row)
    require(len(candidates) <= 1, "more than one new failed GTK shell task; cannot bind the provider offer")
    return dict(candidates[0]) if candidates else None


def read_index(path):
    if not path.is_file():
        return {"schema": 1, "results": []}
    data = path.read_bytes()
    require(len(data) <= MAX_INDEX_BYTES, "oversized coordinator dialogue index")
    return json.loads(data)


def unique_node(nodes, pid):
    require(isinstance(nodes, list), "invalid AT-SPI probe response")
    require(all(node.get("pid") == pid and node.get("showing") is True for node in nodes),
            "AT-SPI probe included a foreign or hidden control")
    require(len(nodes) <= 1, "ambiguous native control; refusing to guess an input target")
    return nodes[0] if nodes else None


def client_geometry(text):
    """Read absolute client geometry, never the parent's relative position."""
    fields = {}
    for key, label in (("x", "Absolute upper-left X"), ("y", "Absolute upper-left Y"),
                       ("width", "Width"), ("height", "Height")):
        values = re.findall(r"^\s*" + re.escape(label) + r":\s*(-?\d+)\s*$", text, re.MULTILINE)
        require(len(values) == 1, "missing or ambiguous X11 client geometry")
        fields[key] = int(values[0])
    require(fields["width"] > 0 and fields["height"] > 0, "X11 client has no visible area")
    return fields


def capture_owned_client(session, instance, prefix):
    """Capture actual compositor pixels cropped to the PID-verified client."""
    from PIL import Image
    window = str(session.windows[instance])
    pid = session.window_pids[instance]
    before = session.command("xdotool", "getwindowpid", window).stdout.strip()
    require(before == str(pid), "X11 capture window belongs to another process")
    geometry_text = session.command("xwininfo", "-id", window).stdout
    geometry = client_geometry(geometry_text)
    root_image = prefix.with_name(prefix.name + "-root.png")
    crop_image = prefix.with_name(prefix.name + "-client.png")
    geometry_path = prefix.with_name(prefix.name + "-geometry.txt")
    geometry_path.write_text(geometry_text)
    session.command("import", "-window", "root", str(root_image), timeout=10)
    after = session.command("xdotool", "getwindowpid", window).stdout.strip()
    require(after == before, "X11 capture owner changed")
    with Image.open(root_image) as pixels:
        x, y, width, height = (geometry[key] for key in ("x", "y", "width", "height"))
        require(x >= 0 and y >= 0 and x + width <= pixels.width and y + height <= pixels.height,
                "owned client is outside the private root capture")
        pixels.crop((x, y, x + width, y + height)).save(crop_image)
    def ref(path):
        return {"path": path.name, "sha256": digest(path)}
    return crop_image, {"window": window, "pid_before": before, "pid_after": after,
                        "geometry": geometry, "xwininfo": ref(geometry_path),
                        "root": ref(root_image), "client": ref(crop_image)}


def click_point(node):
    require(node.get("sensitive") is True, "native control is not enabled")
    require(node.get("coordinate_space") == "window", "native control allocation must be window-relative")
    bounds = node.get("bounds", {})
    x, y, width, height = (bounds.get(key) for key in ("x", "y", "width", "height"))
    require(all(type(value) is int for value in (x, y, width, height))
            and min(x, y) >= 0 and min(width, height) > 0, "native control has no visible window allocation")
    return x + width // 2, y + height // 2


class GtkCreationUI:
    def __init__(self, session, app, *, instance=None):
        require(app in APPS and getattr(session, "_gtk_creation_prepared", None) == app,
                "prepare this private GTK app before creating its UI adapter")
        self.session, self.app, self.instance = session, app, instance or app
        self.root = private_environment(session.env, display=True)
        require(session.env.get("GTK_A11Y") == "atspi" and session.env.get("AT_SPI_BUS_ADDRESS"),
                "start private accessibility before launching the GTK host")
        self.pid = session.window_pids[self.instance]
        self.window = session.windows[self.instance]
        require(type(self.pid) is int and self.pid > 0, "missing actual GUI window PID")
        self.directory = self.root / f"creation-ui-{app}-{self.pid}"
        self.directory.mkdir(mode=0o700, exist_ok=False)
        bootstrap = session._gtk_creation_shell
        bootstrap_directory = bootstrap["directory"].resolve(strict=True)
        receipt_path = bootstrap_directory / "export-receipt.json"
        require(bootstrap_directory.is_relative_to(self.root)
                and digest(receipt_path) == bootstrap["receipt_sha256"], "private shell integration receipt changed")
        shell_receipt = json.loads(receipt_path.read_text())
        for reference in (shell_receipt["integration"], shell_receipt["startup"],
                          shell_receipt["export"]["stderr"], shell_receipt["syntax_check"]["stderr"]):
            require(digest(bootstrap_directory / reference["path"]) == reference["sha256"],
                    "private shell integration artifact changed")
        shutil.copytree(bootstrap_directory, self.directory / "shell-bootstrap")
        self.shell_bootstrap = {"path": "shell-bootstrap/export-receipt.json",
                                "sha256": bootstrap["receipt_sha256"]}
        self.actions = []
        self.screenshots = {}
        self.source = None
        self.reviewed = None
        self.saved = False
        self._assert_live()
        self._record("bound_owned_gui", window=str(self.window))

    def _assert_live(self):
        require(self.session.window_pids.get(self.instance) == self.pid, "GUI instance changed; create a new adapter")
        actual = self.session.command("xdotool", "getwindowpid", str(self.window)).stdout.strip()
        require(actual == str(self.pid), "private window no longer belongs to the expected GUI PID")
        executable = Path(f"/proc/{self.pid}/exe")
        require(executable.samefile(self.session.binaries[self.app]), "actual GUI executable differs from the isolated binary")
        environment = Path(f"/proc/{self.pid}/environ").read_bytes().split(b"\0")
        require(f"XDG_RUNTIME_DIR={self.root}".encode() in environment,
                "actual GUI is outside the private runtime directory")

    def _record(self, action, **fields):
        row = {"action": action, "pid": self.pid, "monotonic_ns": time.monotonic_ns(), **fields}
        self.actions.append(row)
        self._write_receipt()
        return row

    def _write_receipt(self):
        path = self.directory / "ui-actions.json"
        path.write_text(json.dumps({"schema": 1, "app": self.app, "instance": self.instance,
                                   "pid": self.pid, "window": str(self.window), "actions": self.actions,
                                   "screenshots": self.screenshots,
                                   "shell_bootstrap": getattr(self, "shell_bootstrap", None),
                                   "claim": "native UI observations and inputs; persistence verdict belongs to relay"},
                                  ensure_ascii=False, indent=2) + "\n")
        path.chmod(0o600)

    def evidence(self):
        path = self.directory / "ui-actions.json"
        return {"path": str(path), "sha256": digest(path), "pid": self.pid, "screenshots": dict(self.screenshots)}

    def _probe_state(self, query):
        result = self.session.command(SYSTEM_PYTHON, str(Path(__file__).resolve()), "--probe", str(self.pid),
                                      json.dumps(query), timeout=7)
        value = json.loads(result.stdout)
        require(isinstance(value, dict) and value.get("pid") == self.pid
                and type(value.get("application_found")) is bool and isinstance(value.get("nodes"), list),
                "invalid AT-SPI application probe response")
        require(value["application_found"] or not value["nodes"], "unregistered AT-SPI application returned controls")
        return value

    def _probe(self, query):
        return unique_node(self._probe_state(query)["nodes"], self.pid)

    def _visible(self, name=None, *, kind=None, role=None, focused=False, sibling_label=None):
        query = {"name": name, "kind": kind, "role": role, "focused": focused}
        if sibling_label is not None:
            query["sibling_label"] = sibling_label
        return wait_for(f"owned GTK control {name or role}", lambda: self._probe(query))

    def _control_window(self, node):
        title = node.get("window_title")
        require(isinstance(title, str) and title, "native control lacks its containing window title")
        found = self.session.command("xdotool", "search", "--onlyvisible", "--pid", str(self.pid), check=False)
        require(found.returncode == 0, "owned GTK application has no visible X11 window")
        matches = []
        for window in found.stdout.split():
            require(window.isdecimal(), "invalid native X11 window identity")
            pid = self.session.command("xdotool", "getwindowpid", window, check=False)
            name = self.session.command("xdotool", "getwindowname", window, check=False)
            if pid.returncode == 0 and pid.stdout.strip() == str(self.pid) and name.returncode == 0 and name.stdout.strip() == title:
                matches.append(window)
        require(len(matches) == 1, "native control window is missing, foreign or ambiguous")
        return matches[0]

    def _focus_node(self, node, window):
        self.session.command("xdotool", "windowactivate", "--sync", window)
        query = {"name": node["name"], "role": node["role"], "focused": True}
        for _ in range(128):
            if self._probe(query) is not None:
                return
            self._keys("Tab")
        raise RuntimeError("native Tab traversal did not focus the exact owned GTK editor")

    def _click(self, node, *, label):
        self._assert_live()
        require(node.get("sensitive") is True, "native control is not enabled")
        window = self._control_window(node)
        button = node["role"] in {"push button", "toggle button"}
        if button:
            query = {"name": node["name"], "role": node["role"],
                     "window_title": node["window_title"], "request_activate": True}
            if node.get("sibling_label") is not None:
                query["sibling_label"] = node["sibling_label"]
            worker = self.session.launch("gtk-action-" + str(len(self.actions)),
                [SYSTEM_PYTHON, str(Path(__file__).resolve()), "--probe", str(self.pid), json.dumps(query)])
            # AT-SPI performs the button's ordinary activation. Its worker may
            # wait on Save, so the runner observes the real relay independently.
            return self._record(label, control=node["name"], role=node["role"], window=window,
                                activation="atspi-action", worker_pid=worker.pid)
        self._focus_node(node, window)
        return self._record(label, control=node["name"], role=node["role"], window=window,
                            activation="native-tab-focus")

    def _keys(self, *keys):
        self.session.command("xdotool", "key", "--clearmodifiers", *keys)

    def _type(self, value):
        self.session.command("xdotool", "type", "--clearmodifiers", "--delay", "2", "--", value, timeout=15)

    def screenshot(self, name):
        require(re.fullmatch(r"[a-z0-9-]+", name) is not None, "invalid screenshot name")
        path = self.directory / f"{name}.png"
        self.session.command("import", "-window", "root", str(path), timeout=20)
        self.screenshots[name] = {"path": str(path), "sha256": digest(path)}
        self._write_receipt()
        return self.screenshots[name]

    def _source_failure_status(self):
        # Both current GTK Block layouts expose a Failed badge. It proves
        # visible failure, not a numeric exit code; the foreground command
        # receipt and fresh coordinator fact remain required independently.
        observed = self._visible("Failed", role="label")
        return {"label": observed["name"], "role": observed["role"], "observed_exit_code": None}

    def run_failed_command(self, repository, *, profile=None):
        require(self.source is None, "this UI adapter already submitted its source command")
        repository = Path(repository).resolve(strict=True)
        require(repository.is_dir() and repository.is_relative_to(self.root), "source repository must be inside private session")
        profile = Path(profile or self.root / "profile").resolve(strict=True)
        require(profile.is_relative_to(self.root), "coordinator profile escaped private session")
        index = profile / "dialogue-index.json"
        before = {fact_key(row) for row in read_index(index)["results"]}
        receipt = self.directory / "source-command.json"
        script = self.root / "bin" / f"eva-draft-source-{self.pid}"
        script.write_text(f"""#!{SYSTEM_PYTHON}
import json
import os
from pathlib import Path
pid = os.getpid()
parent = os.getppid()
Path({str(receipt)!r}).write_text(json.dumps(dict(pid=pid, parent=parent, pgid=os.getpgrp(),
    parent_executable=os.readlink(f'/proc/{{parent}}/exe'), tty=os.ttyname(0),
    foreground_pgid=os.tcgetpgrp(0), cwd=os.getcwd(), intended_exit_code=7)))
print({FAILURE_MARKER!r}, flush=True)
raise SystemExit(7)
""")
        script.chmod(0o700)
        self.session.focus(self.instance)
        terminal = self._visible(SHARED_TERMINAL_LABEL, focused=True)
        require(terminal["pid"] == self.pid and terminal["name"] == SHARED_TERMINAL_LABEL
                and terminal.get("focused") is True, "source command terminal changed process or focus")
        started_at_ms = time.time_ns() // 1_000_000
        command = f"cd -- {shlex.quote(str(repository))} && {shlex.quote(str(script))}"
        self._type(command)
        self._keys("Return")
        self._record("source_command_typed", command=command, script_sha256=digest(script))
        wait_for("actual foreground source command receipt", lambda: receipt.is_file() and receipt.stat().st_size)
        recorded = json.loads(receipt.read_text())
        require(recorded["pid"] == recorded["pgid"] == recorded["foreground_pgid"]
                and recorded["tty"].startswith("/dev/pts/")
                and Path(recorded["parent_executable"]).resolve() == Path("/bin/bash").resolve()
                and recorded["cwd"] == str(repository) and recorded["intended_exit_code"] == 7,
                "source helper did not run as a foreground command in the private Bash terminal")
        wait_for("source helper process exit", lambda: not Path(f"/proc/{recorded['pid']}").exists())
        ui_status = self._source_failure_status()
        self.source = {"profile": profile, "before": before, "started_at_ms": started_at_ms,
                       "receipt": recorded, "receipt_path": str(receipt), "repository": str(repository),
                       "ui_status": ui_status}
        self.screenshot("real-shell-failure")
        return self._record("source_failure_visible", receipt=recorded, receipt_path=str(receipt),
                            receipt_sha256=digest(receipt), ui_status=ui_status)

    def wait_failed_fact(self, profile=None):
        require(self.source is not None, "execute the real source command before reading its fact")
        profile = Path(profile or self.source["profile"]).resolve(strict=True)
        require(profile == self.source["profile"], "fact profile differs from the source command profile")
        captured = {}

        def observed():
            document = read_index(profile / "dialogue-index.json")
            fact = fresh_failed_fact(document, self.app, self.source["before"], self.source["started_at_ms"])
            if fact:
                captured.update(document=document, fact=fact)
            return fact

        fact = wait_for("coordinator's actual new failed shell receipt", observed)
        snapshot = self.directory / "observed-dialogue-index.json"
        snapshot.write_text(json.dumps(captured["document"], ensure_ascii=False, indent=2) + "\n")
        snapshot.chmod(0o600)
        self._record("failed_fact_observed", fact=fact, index_snapshot=str(snapshot), sha256=digest(snapshot))
        return fact

    def open_work_card(self):
        self._click(self._visible("Eva", kind="button"), label="work_card_open_clicked")
        self._visible("Message Eva", kind="editable")
        self.screenshot("eva-work-card")

    def send_message(self, text):
        require(isinstance(text, str) and text.strip() and "\n" not in text and len(text) <= 4096,
                "creation dialogue requires one bounded text line")
        node = self._visible("Message Eva", kind="editable")
        self._click(node, label="eva_message_focused")
        self._keys("ctrl+a")
        self._type(text)
        wait_for("exact unsent Eva question", lambda: self._visible("Message Eva", kind="editable").get("text") == text)
        self.screenshot("eva-question-before-send")
        self._keys("Return")
        return self._record("eva_question_enter_sent", text=text)

    def approve(self):
        button = self._visible("Approve", kind="button")
        self.screenshot("eva-proposal-before-approval")
        return self._click(button, label="eva_proposal_approve_clicked")

    def review_draft(self, handoff, repository):
        require(isinstance(handoff, dict) and isinstance(handoff.get("operation_id"), str)
                and handoff["operation_id"] and isinstance(handoff.get("title"), str)
                and isinstance(handoff.get("goal"), str), "review needs the observed original AgentHandoff")
        repository = Path(repository).resolve(strict=True)
        require(repository.is_dir() and repository.is_relative_to(self.root), "draft repository escaped the private session")
        title = self._visible("Task title", kind="editable")
        goal = self._visible("Task goal", kind="editable")
        require(title.get("text") == handoff["title"] and goal.get("text") == handoff["goal"],
                "real composer does not contain the exact observed Eva handoff")
        directory = self._visible("Repository directory", kind="editable")
        if directory.get("text") != str(repository):
            self._click(directory, label="repository_field_focused")
            self._keys("ctrl+a")
            self._type(str(repository))
            directory = self._visible("Repository directory", kind="editable")
        require(directory.get("text") == str(repository), "real composer repository differs from private fixture")
        self._visible("Create task", kind="button")
        self.reviewed = handoff["operation_id"]
        self.screenshot("eva-draft-before-save")
        return self._record("exact_handoff_draft_reviewed", operation_id=self.reviewed,
                            title=title["text"], goal=goal["text"], repository=str(repository))

    def save(self):
        require(self.reviewed is not None and not self.saved, "review the exact Eva draft before its single Save click")
        button = self._visible("Create task", kind="button")
        self.saved = True
        receipt = self._click(button, label="create_task_clicked")
        # Deliberately no post-click AT-SPI query, screenshot or success claim.
        # The runner must now wait for the relay's real SaveEvaDraft gate.
        return {**receipt, "operation_id": self.reviewed, "persistence_confirmed": False}

    def draft_visible(self):
        """Read the actual reopened UI; a missing accessibility app is no proof."""
        self._assert_live()

        def registered_probe():
            value = self._probe_state({"name": "Task title", "kind": "editable"})
            return value if value["application_found"] else None

        value = wait_for("reopened GTK accessibility application", registered_probe)
        visible = unique_node(value["nodes"], self.pid) is not None
        self._record("draft_visibility_observed", visible=visible, application_found=True)
        return visible


def _worker(args):
    root = private_environment(os.environ, display=True)
    pid, query = None, None
    if args.probe:
        pid = int(args.probe[0])
        require(pid > 0, "invalid AT-SPI target PID")
        environment = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        require(f"XDG_RUNTIME_DIR={root}".encode() in environment, "AT-SPI target is outside private runtime")
        query = json.loads(args.probe[1])
        require(os.environ.get("AT_SPI_BUS_ADDRESS", "").startswith("unix:"), "private AT-SPI address missing")
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, Gio, GLib

    if args.accessibility_address:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        result = bus.call_sync("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress",
                               None, GLib.VariantType.new("(s)"), Gio.DBusCallFlags.NONE, 5000, None)
        print(json.dumps({"address": result.unpack()[0]}))
        return
    Atspi.init()
    context = GLib.MainContext.default()
    for _ in range(16):
        if not context.iteration(False):
            break
    desktop = Atspi.get_desktop(0)
    found, matching_nodes, applications = [], [], 0
    buttons = {Atspi.Role.PUSH_BUTTON, Atspi.Role.TOGGLE_BUTTON}
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is None or app.get_process_id() != pid:
            continue
        applications += 1
        require(applications == 1, "multiple accessibility applications claim the GUI PID")
        dynamic = Atspi.Cache.STATES | Atspi.Cache.CHILDREN | Atspi.Cache.NAME
        app.set_cache_mask(Atspi.Cache(Atspi.Cache.DEFAULT & ~dynamic))
        pending, count = [app], 0
        while pending:
            node = pending.pop()
            if node is None:
                continue
            count += 1
            require(count <= 4096, "unexpectedly large GTK accessibility tree")
            try:
                pending.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
                states = node.get_state_set()
                if not states.contains(Atspi.StateType.SHOWING):
                    continue
                name, role = node.get_name(), node.get_role_name()
                if query.get("name") is not None and name != query["name"]:
                    continue
                if query.get("role") is not None and role != query["role"]:
                    continue
                if query.get("focused") and not states.contains(Atspi.StateType.FOCUSED):
                    continue
                if query.get("kind") == "button" and node.get_role() not in buttons:
                    continue
                if query.get("kind") == "editable" and not states.contains(Atspi.StateType.EDITABLE):
                    continue
                sibling_evidence = None
                wanted = query.get("sibling_label")
                if wanted is not None:
                    require(isinstance(wanted, str) and 0 < len(wanted.encode("utf-8")) <= 256,
                            "invalid sibling label selector")
                    parent = node.get_parent()
                    if parent is None:
                        continue
                    require(parent.get_child_count() <= 128, "unexpectedly large control parent")
                    siblings = []
                    for child_index in range(parent.get_child_count()):
                        sibling = parent.get_child_at_index(child_index)
                        if sibling is not None and sibling.get_role() == Atspi.Role.LABEL \
                                and sibling.get_name() == wanted \
                                and sibling.get_state_set().contains(Atspi.StateType.SHOWING) \
                                and sibling.get_process_id() == pid:
                            siblings.append(sibling)
                    require(len(siblings) <= 1, "ambiguous shown sibling label")
                    if not siblings:
                        continue
                    anchor = siblings[0]
                    anchor_bounds = Atspi.Component.get_extents(anchor.get_component_iface(), Atspi.CoordType.WINDOW)
                    sibling_evidence = {"pid": pid, "name": anchor.get_name(),
                        "role": anchor.get_role_name(), "showing": True,
                        "same_parent": True, "parent_role": parent.get_role_name(),
                        "bounds": {key: getattr(anchor_bounds, key) for key in ("x", "y", "width", "height")}}
                bounds = Atspi.Component.get_extents(node.get_component_iface(), Atspi.CoordType.WINDOW)
                window = node
                for _ in range(64):
                    parent = window.get_parent()
                    if parent is None or parent.get_role() == Atspi.Role.APPLICATION:
                        break
                    window = parent
                else:
                    raise RuntimeError("GTK control parent chain exceeds the fixture limit")
                if query.get("window_title") is not None and window.get_name() != query["window_title"]:
                    continue
                text = None
                if query.get("kind") == "editable":
                    iface = node.get_text_iface()
                    text = Atspi.Text.get_text(iface, 0, Atspi.Text.get_character_count(iface))
                matching_nodes.append(node)
                found.append({"pid": pid, "name": name, "role": role, "showing": True,
                              "sensitive": states.contains(Atspi.StateType.SENSITIVE),
                              "focused": states.contains(Atspi.StateType.FOCUSED), "text": text,
                              "coordinate_space": "window", "window_title": window.get_name(),
                              "bounds": {key: getattr(bounds, key) for key in ("x", "y", "width", "height")},
                              "sibling_label": query.get("sibling_label"), "sibling_label_evidence": sibling_evidence})
            except GLib.Error:
                continue  # A destroyed node cannot become an input target.
    activated = False
    if query.get("request_activate"):
        require(applications == 1 and len(matching_nodes) == 1 and found[0]["sensitive"],
                "native activation requires one owned enabled control")
        target = matching_nodes[0]
        require(target.get_role() in buttons, "native activation requires a real GTK button")
        action = target.get_action_iface()
        require(action is not None and Atspi.Action.get_n_actions(action) == 1,
                "native button has no unique accessibility action")
        action_name = Atspi.Action.get_action_name(action, 0)
        require(action_name in {"click", "activate", "toggle", "press"}, "unexpected native GTK action")
        activated = bool(Atspi.Action.do_action(action, 0))
        require(activated, "native GTK button activation was refused")
    print(json.dumps({"pid": pid, "application_found": applications == 1, "nodes": found,
                      "activated": activated}, ensure_ascii=False))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--accessibility-address", action="store_true")
    mode.add_argument("--probe", nargs=2, metavar=("PID", "QUERY_JSON"))
    _worker(parser.parse_args())


if __name__ == "__main__":
    main()
