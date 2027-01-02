#!/usr/bin/env python3
"""Exercise five real PTYs through a private JWM relay on a private display.

This never attaches to a user's desktop or starts a public listener. Supply a
flat --bin-dir with the five Linux binaries and jwm-remote. --relay-binary may
point to an unmodified, phone-capable JWM release. Use --mode block, chat,
unified or shell for real bash with OSC 133, or the default raw fixture for
byte-for-byte input, render checks, revocation and reconnection. All sockets
are loopback-only unless --netns isolates the endpoints on private networks.
"""
import argparse
from contextlib import ExitStack
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import shlex
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import tty
import urllib.parse

APPS = ("anvil", "forge", "ember", "frost", "aether")
HOSTS = {"office": ("forge", "frost", "aether"), "lab": ("anvil", "ember")}
SELF = Path(__file__).resolve()


def fixture(folder):
    tty.setraw(0)
    app = folder.name
    host = folder.parent.name
    # The marker includes neither a PIN nor a real machine name. The concealed
    # value and OSC hyperlink must never appear in a serialized phone frame.
    prompt = (f"\033[2J\033[H\033[1;36m{app}\033[0m · {host}\r\n"
              "\033[32m●\033[0m 终端已连接\r\n"
              "\033[8mHIDDEN_SECRET\033[0m\r\n"
              "\033]8;;https://private.invalid\007README.md\033]8;;\007\r\n"
              "<b>JTerm</b>\r\n\r\n"
              f"\033[36m~/src/{app}\033[0m \033[1;32m❯\033[0m ")
    name = "received2" if (folder / "received").exists() else "received"
    with (folder / name).open("xb", buffering=0) as log:
        os.write(1, prompt.encode())
        while data := os.read(0, 4096):
            log.write(data)
            if data == b"jtr-test-grid\r":
                # Far-right cursor on a true alternate screen. The phone
                # must scroll to it without changing native terminal size.
                os.write(1, b"\x1b[?1049h\x1b[2J\x1b[HGrid test\x1b[2;70H*\x1b[?25h")
                continue
            if data == b"jtr-test-main\r":
                os.write(1, b"\x1b[?1049l")
                continue
            if data in (b"jtr-switch-alt", b"jtr-switch-main"):
                # Use DSR to synchronize with the parser without first
                # publishing the new screen to the phone.
                toggle = b"h" if data.endswith(b"alt") else b"l"
                os.write(1, b"\x1b[?1049" + toggle + b"\x1b[5n")
                continue
            if data == b"jtr-app-mode":
                os.write(1, b"\x1b[?1h\x1b[?67h\x1b[?2004h\r\nKEYS:APP\r\n")
                continue
            if data == b"jtr-kitty-mode":
                # Read the terminal's negotiated flags at the PTY itself.
                os.write(1, b"\x1b[?1l\x1b[?67l\x1b[>9u\x1b[?u\r\nKEYS:KITTY\r\n")
                continue
            if data == b"jtr-xterm-mode":
                os.write(1, b"\x1b[<u\x1b[>4;2m\r\nKEYS:XTERM\r\n")
                continue
            if data == b"jtr-format-mode":
                os.write(1, b"\x1b[>4;1f\r\nKEYS:FORMAT\r\n")
                continue
            if data == b"jtr-normal-mode":
                os.write(1, b"\x1b[>4;0m\x1b[>4;0f\x1b[?2004l\r\nKEYS:NORMAL\r\n")
                continue
            echo = data.replace(b"\x1b", b"^[").replace(b"\x03", b"^C\r\n")
            os.write(1, echo.replace(b"\r", b"\r\n"))


def eventually(check, reason, timeout=16, interval=.12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(interval)
    raise RuntimeError("Timeout waiting for " + reason)


def private_env(folder):
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH", "VK_DRIVER_FILES",
                                       "VK_ICD_FILENAMES", "DISPLAY", "XAUTHORITY") if k in os.environ}
    for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_RUNTIME_DIR", "XDG_CACHE_HOME"):
        path = folder / key.lower()
        path.mkdir(mode=0o700, exist_ok=True)
        env[key] = str(path)
    env.update(LANG="C.UTF-8", TERM="xterm-256color", USER="Test",
               GSETTINGS_BACKEND="memory", GTK_A11Y="none", NO_AT_BRIDGE="1",
               GTK_USE_PORTAL="0", GTK_IM_MODULE="simple", WINIT_X11_SCALE_FACTOR="1",
               LIBGL_ALWAYS_SOFTWARE="1", LP_NUM_THREADS="2", WGPU_BACKEND="vulkan",
               GSK_RENDERER="cairo", WEBKIT_DISABLE_DMABUF_RENDERER="1", RUST_LOG="warn")
    return env


def stop(process):
    if process.poll() is not None:
        return
    os.killpg(process.pid, signal.SIGTERM)
    try:
        process.wait(timeout=6)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=4)
        raise RuntimeError(f"{Path(process.args[0]).name} did not stop gracefully") from None


def ports():
    with socket.socket() as a, socket.socket() as b:
        for fd in (a, b):
            fd.bind(("127.0.0.1", 0))
        return [f"127.0.0.1:{fd.getsockname()[1]}" for fd in (a, b)]


class Harness:
    def __init__(self, path, args, stack):
        self.path, self.args, self.stack = path, args, stack
        self.jwm = args.bin_dir / "jwm-remote"
        self.env = {name: private_env(path / name) for name in (*HOSTS, "studio", "vault", "relay")}
        self.relay, self.https = ports()
        self.key = path / "relay.key"
        self.hosts = {}
        self.apps = {}
        self.net = {}
        self.display()
        if args.netns:
            sys.dont_write_bytecode = True
            import terminal_remote_netns as lab
            self.net = lab.isolate(stack, stop, self.env)
            self.relay = lab.REGISTRATION + ":48221"
            self.https = lab.PUBLIC + ":8443"

    def start(self, label, env, *argv, check=False, cwd=None):
        if self.net:
            argv = (*self.net[env["XDG_RUNTIME_DIR"]], *argv)
        with (self.path / (label + ".log")).open("ab") as log:
            process = subprocess.Popen([str(arg) for arg in argv], cwd=cwd or self.path, env=env,
                                       stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                       start_new_session=True)
        self.stack.callback(stop, process)
        if check and process.wait(timeout=15):
            raise RuntimeError(f"Failed to start {label}")
        return process

    def display(self):
        # A session bus without service activation cannot start a real user's
        # desktop portal. A Wayland run has no DISPLAY and forbids Xwayland.
        env = self.env["relay"].copy()
        runtime = Path(env["XDG_RUNTIME_DIR"])
        address = "unix:path=" + str(runtime / "bus")
        config = self.path / "session.conf"
        config.write_text('<busconfig><type>session</type><listen>' + address +
                          '</listen><policy context="default"><allow send_destination="*"/>'
                          '<allow receive_sender="*"/><allow own="*"/></policy></busconfig>')
        self.start("bus", env, "dbus-daemon", "--nofork", "--nopidfile", "--config-file=" + str(config))
        eventually((runtime / "bus").is_socket, "private D-Bus")
        for item in self.env.values():
            item.update(DBUS_SESSION_BUS_ADDRESS=address, XDG_SESSION_TYPE=self.args.backend,
                        GDK_BACKEND=self.args.backend, WINIT_UNIX_BACKEND=self.args.backend)
        if self.args.backend == "wayland":
            config = self.path / "sway.conf"
            config.write_text("xwayland disable\noutput * resolution 1800x1050 scale 1\n"
                              "seat seat0 fallback true\ndefault_border none\nfor_window [app_id=\".*\"] floating enable\n")
            env.update(WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1", WLR_RENDERER="pixman",
                       WLR_LIBINPUT_NO_DEVICES="1", DBUS_SESSION_BUS_ADDRESS=address)
            self.start("sway", env, "sway", "--unsupported-gpu", "-c", config)
            display = eventually(lambda: next((p for p in runtime.glob("wayland-*") if p.is_socket()), None),
                                 "private Wayland display")
            for item in self.env.values():
                item["WAYLAND_DISPLAY"] = str(display)

    def launch(self, machine, app, access=None):
        env = self.env[machine].copy()
        out = self.path / machine / app
        out.mkdir(mode=0o700)
        conf = Path(env["XDG_CONFIG_HOME"]) / app
        conf.mkdir(mode=0o700)
        raw = self.args.mode == "raw"
        if raw:
            shell = out / "fixture-shell"
            fixture_script = getattr(self.args, "fixture_script", SELF)
            shell.write_text("#!/bin/sh\nexec " + shlex.join(
                [sys.executable, str(fixture_script), "--fixture", str(out)]) + "\n")
            shell.chmod(0o700)
        else:
            shell = Path("/bin/bash")
            profile = SELF.with_name("native-command-markers.bash").read_text()
            for name in (".bashrc", ".bash_profile"):
                (Path(env["HOME"]) / name).write_text(profile)
            env["CANVAS_PROBE_READY"] = str(out / "ready")
        mode = "vte" if self.args.mode in ("raw", "shell") else self.args.mode
        env.update(SHELL=str(shell), JTERM_WORKSPACE_STATE_DIR=str(out / "workspace"),
                   JTERM_REMOTE_LABEL=app + " · " + machine)
        env[app.upper() + "_SHELL"] = str(shell)
        if access:
            env["JTERM_REMOTE"] = access
        # The other three frontends use --no-restore below.
        restore = "restore_session = false\n" if app in ("ember", "frost") else ""
        (conf / "config.toml").write_text(
            f'shell = {json.dumps(str(shell))}\nterminal_mode = "{mode}"\n'
            f'jsh_update_check = "never"\n{restore}'
            'show_welcome_on_startup = false\nagent_workspace_enabled = false\n'
            'ascii_organism_enabled = false\neva_companion_enabled = false\n'
            'font = "DejaVu Sans Mono 11"\nfont_scale = 1.0\n')
        binary = self.args.bin_dir / app
        argv = []
        if app in ("anvil", "forge", "aether"):
            argv.append("--no-restore")
        if app == "aether":
            if not binary.exists():
                binary = self.args.bin_dir / "tauri-terminal-lab"
            env["AETHER_STARTUP"] = "terminal" if mode == "vte" else mode
            if mode != "vte":
                # Aether's integrated modes always launch "jsh", ignoring
                # local_shell. Run the same Bash + OSC 133 fixture as the
                # other frontends, isolated to this application's PATH.
                launcher = out / "bin" / "jsh"
                launcher.parent.mkdir(mode=0o700)
                launcher.write_text("#!/bin/sh\nexec /bin/bash -i\n")
                launcher.chmod(0o700)
                env["PATH"] = str(launcher.parent) + os.pathsep + env["PATH"]
            prefs = {"shared_eva": False}
            if getattr(self.args, "aether_scrollback", None) is not None:
                # This preference is applied only to the fixture's new PTY.
                prefs["scrollback_rows"] = self.args.aether_scrollback
            if self.args.tabs or not raw:
                prefs["local_shell"] = str(shell)
            (conf / "appearance.json").write_text(json.dumps(
                {"theme": "aether-default", "preferences": prefs}))
            argv += ["--execute", str(shell)] if raw else ["--mode", self.args.mode]
        # Own the workspace host. Allowing the GUI to start it on demand
        # leaves a detached process behind after its test home is deleted.
        host = self.start(machine + "-" + app + "-workspace", env, binary,
                          "--jterm-session-host", cwd=out)
        endpoint = Path(env["JTERM_WORKSPACE_STATE_DIR"]) / "run/host.sock"

        def ready():
            if host.poll() is not None:
                raise RuntimeError(f"{machine}/{app} workspace host exited with {host.returncode}")
            return endpoint.is_socket()

        eventually(ready, f"{machine}/{app} workspace host")
        self.apps[machine, app] = self.start(machine + "-" + app, env, binary, *argv, cwd=out)

    def start_relay(self):
        if not self.key.exists():
            self.start("keygen", self.env["studio"], self.jwm, "keygen", "--output", self.key, check=True)
        name = "relay-resumed" if hasattr(self, "relay_server") else "relay"
        self.relay_server = self.start(
            name, self.env["relay"], self.args.relay_binary or self.jwm, "relay",
            "--listen", self.relay, "--relay-key-file", self.key,
            "--phone-id", "mobile", "--phone-listen", self.https)
        eventually(lambda: "listening" in (self.path / (name + ".log")).read_text(), "JWM relay")

    def host(self, machine, invite=True):
        file = self.path / f"{machine}.jterm"
        if invite:
            self.start("invite", self.env["studio"], self.jwm, "terminal", "invite",
                       "--relay", machine + "@" + self.relay, "--relay-key-file", self.key,
                       "--output", file, check=True)
            assert file.stat().st_mode & 0o077 == 0
        flags = [] if machine == "vault" else ["--allow-input"]
        self.hosts[machine] = self.start("host-" + machine, self.env[machine], self.jwm,
                                         "terminal", "host", "--invite", file, "--apps", "all", *flags)

    def serve(self, label, direct=False, remember=False, standby=False, control=True):
        invitation = self.path / f"{label}-pair.json"
        flags = ["--name", "studio", "--apps", "ember", "--pair-file", str(invitation)]
        if direct:
            flags += ["--listen", "127.0.0.1:0"]
        else:
            flags += ["--relay", "mobile@" + self.relay, "--relay-key-file", str(self.key)]
            if self.net:
                flags += ["--public-host", self.https.split(":")[0]]
            if control:
                flags += ["--allow-input"]
            for name in self.hosts:
                flags += ["--peer", name]
            if remember:
                flags += ["--remember"]
        proc = self.start(label, self.env["studio"], self.jwm, "terminal", "serve", *flags)
        if standby:
            log = self.path / (label + ".log")
            eventually(lambda: "Waiting for the paired browser" in log.read_text(), "remembered gateway")
            assert not invitation.exists()
            return proc, invitation
        eventually(invitation.is_file, label + " private pairing file")
        assert invitation.stat().st_mode & 0o077 == 0
        return proc, invitation

    def await_apps(self, client):
        def complete():
            listing = client.catalog()
            for (host, app), process in self.apps.items():
                if process.poll() is not None:
                    raise RuntimeError(f"{host}/{app} exited before discovery")
                if host == "vault" and app == "frost":
                    assert (host, app) not in listing
                elif (host, app) not in listing:
                    return None
            return listing
        return eventually(complete, "the five PTYs and read-only instances", 30)


class Phone:
    def __init__(self, invitation):
        pair = json.loads(invitation.read_text())
        self.address = urllib.parse.urlsplit(pair["url"]).netloc
        self.fingerprint = pair["fingerprint"]
        self.token = ""
        self.view = self.seq = 0
        grant = self.post("pair", {"pin": pair["pin"]})
        self.token = grant["token"]
        self.delta = grant.get("delta", False)
        self.versioned_catalog = grant.get("catalog", False)
        self.delta_frames = 0

    def post(self, path, data=None, expected=200, *, catalog_revision=None):
        # Use the out-of-band fingerprint for this short-lived fixture identity.
        conn = http.client.HTTPSConnection(self.address, context=ssl._create_unverified_context(), timeout=12)
        try:
            conn.connect()
            assert hashlib.sha256(conn.sock.getpeercert(binary_form=True)).hexdigest() == self.fingerprint
            headers = {"Content-Type": "application/json", "Origin": "https://" + self.address}
            if self.token:
                headers["Authorization"] = "Bearer " + self.token
            if catalog_revision is not None:
                headers["X-JTerm-Catalog"] = str(catalog_revision)
            conn.request("POST", "/" + path, json.dumps(data).encode() if data is not None else None, headers)
            reply = conn.getresponse()
            body = reply.read()
            assert reply.status == expected, (path, reply.status, expected)
            self.body_size = len(body)
            return json.loads(body) if expected == 200 else {}
        finally:
            conn.close()

    def catalog(self):
        return {(m["id"], p["app"]): p for m in self.post("list")["machines"] for p in m["panes"]}

    def choose(self, machine, pane, ready=None):
        self.view += 1
        self.target = {"machine": machine, "pane": pane["id"], "view": self.view}

        def selected():
            frame = self.read()
            return frame if frame and (ready is None or ready(frame)) else None

        self.frame = eventually(selected, f"ready frame from {machine}/{pane['app']}")
        return self.frame

    def read(self):
        request = dict(self.target, delta=True) if self.delta else self.target
        reply = self.post("frame", request)
        if reply["status"] in ("busy", "gone"):
            return None
        assert reply["status"] == "frame"
        frame = reply["frame"]
        assert "HIDDEN_SECRET" not in str(frame) and "private.invalid" not in str(frame)
        return frame

    def echoed(self, value):
        """Reconstruct a changed screen exactly as the phone would after input."""
        previous = self.frame
        reply = self.post("frame", dict(self.target, known=previous["revision"], delta=True))
        if reply["status"] in ("busy", "unchanged"):
            return False
        assert reply["status"] in ("frame", "delta")
        frame = reply["frame"]
        if reply["status"] == "delta":
            assert reply["base"] == previous["revision"]
            assert frame["generation"] == previous["generation"]
            for i, row in enumerate(frame["rows"]):
                if isinstance(row, list):
                    continue
                assert type(row) is int and 0 <= row < len(previous["rows"])
                frame["rows"][i] = previous["rows"][row]
            self.delta_frames += 1
        self.frame = frame
        assert "HIDDEN_SECRET" not in str(frame) and "private.invalid" not in str(frame)
        return value in text(frame).replace("\n", "")

    def packet(self, data):
        self.seq += 1
        packet = dict(self.target, seq=self.seq, generation=self.frame["generation"], input=data)
        if data.get("kind") == "chord":
            packet["alternate"] = self.frame["alternate"]
        return packet

    def send(self, data):
        packet = self.packet(data)
        status = self.post("input", packet)["status"]
        assert status == "accepted", (self.target["machine"], packet["seq"], status)
        return packet


def text(frame):
    if not frame:
        return ""
    return "\n".join("".join(run[0] for run in row) for row in frame["rows"])


def check_direct(h):
    """Direct mode is loopback-only by default and has a server-side write gate."""
    proc, invitation = h.serve("direct", direct=True)
    phone = Phone(invitation)
    pane = eventually(lambda: phone.catalog().get(("studio", "ember")), "local Ember")
    assert not pane["writable"] and not phone.choose("studio", pane)["writable"]
    phone.post("input", phone.packet({"kind": "key", "key": "enter"}), 403)
    phone.post("disconnect", expected=204)
    assert proc.wait(timeout=8) == 0
    assert not (Path(h.env["studio"]["XDG_RUNTIME_DIR"]) / "jterm-remote-v1/ember.sock").exists()
    print("ok  direct / default read-only / socket removed", flush=True)


def hide_wayland_ember(h):
    # A covered surface may never receive another frame callback. Move this
    # first instance out of sight before the input-enabled broker starts.
    runtime = Path(h.env["relay"]["XDG_RUNTIME_DIR"])
    ipc = eventually(lambda: next((p for p in runtime.glob("sway-ipc.*.sock") if p.is_socket()), None),
                     "private Sway IPC")
    pid = h.apps["studio", "ember"].pid

    def sway(*args):
        return json.loads(subprocess.check_output(
            ["swaymsg", "-s", str(ipc), "-r", *args], env=h.env["relay"], timeout=5))

    def find(node):
        if node.get("pid") == pid:
            return node
        for child in node["nodes"] + node["floating_nodes"]:
            if result := find(child):
                return result

    window = eventually(lambda: find(sway("-t", "get_tree")), "Ember Wayland window")
    assert window["visible"]

    assert all(r["success"] for r in sway("workspace number 2"))

    def hidden():
        view = find(sway("-t", "get_tree"))
        return view and not view["visible"]

    eventually(hidden, "hidden Ember workspace")
    print("ok  Ember hidden before broker reconnect", flush=True)
    return hidden


def check_keyboard_modes(phone, report, host, app, expected):
    def switch(mode):
        nonlocal expected
        command = f"jtr-{mode}-mode"
        phone.send(dict(kind="text", text=command, submit=False))
        expected += command.encode()
        eventually(lambda: phone.echoed("KEYS:" + mode.upper()), f"{app} {mode} transition")

    def check(label, data, encoded):
        nonlocal expected
        phone.send(data)
        expected += encoded
        def delivered():
            data = report.read_bytes()
            return data if len(data) >= len(expected) or not expected.startswith(data) else None
        actual = eventually(delivered, f"{app} {label} delivery", interval=.01)
        assert actual == expected, (host, app, label, actual[len(expected)-len(encoded):], encoded)

    def key(name, encoded):
        check(name, dict(kind="key", key=name), encoded)

    def chord(name, encoded, **mods):
        check(f"{name} {mods}", dict(kind="chord", key=name, **mods), encoded)

    before = phone.packet(dict(kind="chord", key="left", shift=True))
    del before["alternate"]
    phone.post("input", before, 409)
    phone.post("input", phone.packet(dict(kind="chord", key="ctrl_c", ctrl=True)), 400)
    phone.post("input", phone.packet(dict(kind="chord", key="\x1b[D", shift=True)), 400)
    chord("left", b"\x1b[1;2D", shift=True)
    chord("right", b"\x1b[1;6C", ctrl=True, shift=True)
    chord("up", b"\x1b[1;8A", ctrl=True, shift=True, alt=True)
    chord("page_down", b"\x1b[6;3~", alt=True)
    chord("delete", b"\x1b[3;5~", ctrl=True)
    chord("tab", b"\x1b[Z", shift=True)
    chord("b", b"\x1bb", alt=True)
    chord("p", b"\x10", ctrl=True)
    chord("2", b"@", shift=True)
    chord("space", b"\0", ctrl=True)
    chord("f12", b"\x1b[24;2~", shift=True)
    switch("app")
    chord("left", b"\x1b[1;2D", shift=True)
    for k, code in zip(("up", "down", "right", "left", "home", "end"), b"ABCDHF"):
        key(k, b"\x1bO" + bytes([code]))
    key("backspace", b"\x08")
    check("non-Codex text", dict(kind="text", text="中文", submit=True), "中文\r".encode())
    switch("kitty")
    flags = eventually(lambda: re.fullmatch(rb"\x1b\[\?(\d+)u", report.read_bytes()[len(expected):]),
                       f"{app} keyboard mode reply")
    expected += flags[0]
    enabled = int(flags[1])
    assert enabled & 1, (host, app, enabled)
    key("escape", b"\x1b[27u")
    key("ctrl_c", b"\x1b[99;5u")
    key("back_tab", b"\x1b[9;2u")
    chord("p", b"\x1b[112;5u", ctrl=True)
    chord("left", b"\x1b[1;2D", shift=True)
    enter = b"\x1b[13u" if enabled & 8 else b"\r"
    key("enter", enter)
    check("submit", dict(kind="text", text="abc", submit=True), b"abc" + enter)
    switch("xterm")
    chord("p", b"\x1b[27;5;112~", ctrl=True)
    key("ctrl_c", b"\x1b[27;5;99~")
    key("ctrl_r", b"\x1b[27;5;114~")
    key("back_tab", b"\x1b[Z")
    switch("format")
    chord("p", b"\x1b[112;5u", ctrl=True)
    key("ctrl_c", b"\x1b[99;5u")
    key("ctrl_r", b"\x1b[114;5u")
    switch("normal")
    key("up", b"\x1b[A")
    key("backspace", b"\x7f")
    key("ctrl_c", b"\x03")
    print("ok ", host, app, f"Shift+Left and stacked chords, application cursor, backarrow, Kitty flags {enabled}, xterm, reset", flush=True)
    return expected


def check_screen_change(phone, report, host, app, pane, expected):
    """A full-screen program can exit between a phone frame and its next key."""
    for alternate, key in [(True, "page_up"), (False, "enter")]:
        assert phone.frame["alternate"] != alternate
        command = "jtr-switch-alt" if alternate else "jtr-switch-main"
        phone.send(dict(kind="text", text=command, submit=False))
        expected += command.encode() + b"\x1b[0n"
        eventually(lambda: len(report.read_bytes()) >= len(expected), f"{app} screen DSR")
        assert report.read_bytes() == expected
        stale = phone.packet(dict(kind="key", key=key))
        assert phone.post("input", stale)["status"] == "gone", (app, key)
        phone.post("input", stale, 409)
        phone.choose(host, pane, lambda f: f["writable"] and f["alternate"] == alternate)
        phone.send(dict(kind="text", text="fresh", submit=False))
        expected += b"fresh"
        eventually(lambda: len(report.read_bytes()) >= len(expected), f"{app} fresh view")
        assert report.read_bytes() == expected, (host, app, key)
    print("ok ", host, app, "no queued PgUp or Enter across screen changes", flush=True)
    return expected


def check_raw(h, phone, catalog):
    assert phone.delta, "gateway did not advertise incremental frames"
    # All named keys available on the phone in normal cursor-key mode.
    # Compare at the receiving PTY, independently of the Rust encoders.
    keys = {
        "enter": b"\r", "backspace": b"\x7f", "tab": b"\t", "back_tab": b"\x1b[Z",
        "escape": b"\x1b", "delete": b"\x1b[3~", "up": b"\x1b[A", "down": b"\x1b[B",
        "left": b"\x1b[D", "right": b"\x1b[C", "home": b"\x1b[H", "end": b"\x1b[F",
        "page_up": b"\x1b[5~", "page_down": b"\x1b[6~",
        **{f"ctrl_{ch}": bytes([ord(ch) & 31]) for ch in "acdeklruwz"},
    }
    for (host, app), pane in sorted(catalog.items()):
        report = h.path / host / app / "received"
        eventually(report.is_file, f"{host}/{app} raw fixture")
        frame = phone.choose(host, pane, lambda f: app in text(f) and "README.md" in text(f)
                             and f["writable"] == (host != "vault"))
        assert frame["writable"] == pane["writable"] == (host != "vault")
        if host == "vault":
            phone.post("input", phone.packet({"kind": "key", "key": "enter"}), 403)
            if h.args.keyboard_modes:
                phone.post("input", phone.packet(dict(kind="chord", key="left", shift=True)), 403)
            assert report.read_bytes() == b""
            print("ok  remote host read-only", flush=True)
            continue
        eventually(lambda: phone.post("frame", dict(phone.target, known=frame["revision"]))["status"]
                   == "unchanged" or update_frame(phone, frame), "conditional read")
        value = f"{host}/{app} 你好"
        first = phone.send({"kind": "text", "text": value, "submit": True})
        eventually(lambda: phone.echoed(value), f"{host}/{app} phone echo")
        phone.post("input", first, 409)
        stale = phone.packet({"kind": "key", "key": "enter"})
        stale["generation"] += 1
        phone.post("input", stale, 409)
        expected = value.encode() + b"\r"
        refreshed = time.monotonic()
        for key, encoded in keys.items():
            # Admission can precede the GUI's FIFO flush. Verify delivery
            # before the next key, and refresh the lease on slow renderers.
            if time.monotonic() - refreshed > 3:
                phone.frame = eventually(phone.read, f"{host}/{app} live view")
                refreshed = time.monotonic()
            phone.send({"kind": "key", "key": key})
            expected += encoded
            eventually(lambda: len(report.read_bytes()) >= len(expected),
                       f"{host}/{app} {key} delivery", interval=.01)
            assert report.read_bytes() == expected, (host, app, key)
        phone.send({"kind": "text", "text": "insert", "submit": False})
        expected += b"insert"
        eventually(lambda: len(report.read_bytes()) >= len(expected), "PTY delivery")
        assert report.read_bytes() == expected, (host, app, report.read_bytes().hex())
        print("ok ", host, app, f"text + {len(keys)} keys / exactly once", flush=True)
        if h.args.keyboard_modes:
            expected = check_keyboard_modes(phone, report, host, app, expected)
            expected = check_screen_change(phone, report, host, app, pane, expected)
        if not h.args.browser:
            # Use a multi-byte last character. With submission the PTY must
            # receive all 4000 bytes plus exactly one complete Enter sequence.
            value = "a" + "字" * 1333
            assert len(value.encode()) == 4000
            for bad in (value + "x", "line\nbreak", "tab\tkey"):
                packet = phone.packet({"kind": "text", "text": bad, "submit": True})
                phone.post("input", packet, 400)
            phone.send({"kind": "text", "text": value, "submit": True})
            expected += value.encode() + b"\r"
            eventually(lambda: len(report.read_bytes()) >= len(expected), "full length input")
            assert report.read_bytes() == expected, (host, app)
            print("ok ", host, app, "4000 UTF-8 bytes + submit / oversize rejected", flush=True)
    assert phone.delta_frames > 0, "no incremental frame from any of the five terminals"
    print("ok  reconstructed", phone.delta_frames, "incremental frames", flush=True)
    # Compare the response bodies over the same authenticated HTTPS endpoint.
    # This counts uncompressed JSON only, excluding HTTP headers and TLS.
    assert phone.versioned_catalog, "gateway did not advertise conditional lists"
    legacy = phone.post("list")
    full_size = phone.body_size
    snapshot = phone.post("list", catalog_revision=0)
    assert legacy == {"machines": [{k: v for k, v in m.items() if k != "chords"}
                                   for m in snapshot["machines"]]}
    if h.args.keyboard_modes:
        for machine in snapshot["machines"]:
            assert set(machine.get("chords", [])) == {p["id"] for p in machine["panes"] if p["writable"]}
    revision = snapshot["revision"]
    assert revision > 0
    phone.post("list", expected=204, catalog_revision=revision)
    assert phone.body_size == 0
    print(f"ok  unchanged list / {len(legacy['machines'])} machines / {len(catalog)} panes / "
          f"response body {full_size} -> 0 bytes", flush=True)
    # Reconnect the same app to a fresh host. A stale view cannot redirect a write.
    target = catalog["office", "forge"]
    previous = phone.choose("office", target)["generation"]
    before = phone.packet({"kind": "key", "key": "enter"})
    stop(h.hosts["office"])
    eventually(lambda: any(m["id"] == "office" and not m["online"] for m in
                           phone.post("list")["machines"]), "peer going offline")
    offline = phone.post("list", catalog_revision=revision)
    assert offline["revision"] != revision
    assert any(m["id"] == "office" and not m["online"] and not m["panes"] for m in offline["machines"])
    phone.choose("lab", catalog["lab", "anvil"])
    phone.post("input", before, 409)
    h.host("office", invite=False)
    panes = h.await_apps(phone)
    restored = phone.post("list", catalog_revision=offline["revision"])
    assert restored["revision"] != offline["revision"]
    assert any(m["id"] == "office" and m["online"] and target in m["panes"] for m in restored["machines"])
    assert panes["office", "forge"]["id"] == target["id"]
    current = phone.choose("office", target)["generation"]
    assert current != previous, "reconnection reused the old writer"
    stale = phone.packet({"kind": "key", "key": "enter"})
    stale["generation"] = previous
    phone.post("input", stale, 409)
    report = h.path / "office/forge/received"
    expected = report.read_bytes() + b"after"
    phone.send({"kind": "text", "text": "after", "submit": False})
    eventually(lambda: report.read_bytes() == expected, "reattached PTY")
    print("ok  peer reconnect / original PTY / previous view rejected", flush=True)


def update_frame(phone, frame):
    latest = phone.read()
    if latest:
        frame.update(latest)
    return False


def check_bash(h, phone, catalog):
    # The result cannot be inferred from local echo. In Block/Chat the
    # completed command has already been moved out of the compact live grid.
    for (host, app), pane in sorted(catalog.items()):
        if host == "vault":
            continue
        # Discovery can precede the shell's initialization and PTY attachment.
        # Wait for a fresh writable view before making the one submission.
        eventually((h.path / host / app / "ready").is_file, f"{host}/{app} bash prompt")
        phone.choose(host, pane, lambda f: f["writable"])
        command = "printf 'JTERM_%s_中文\\n' 428"
        phone.send({"kind": "text", "text": command, "submit": True})
        ready = h.path / host / app / "ready"
        eventually(lambda: ready.read_text().strip() == "1", f"{host}/{app} command completed")
        eventually(lambda: "JTERM_428_中文" in text(phone.read()).replace("\n", ""), f"bash in {app}")
        time.sleep(.28)
        frame = eventually(phone.read, f"completed frame from {host}/{app}")
        assert "JTERM_428_中文" in text(frame).replace("\n", ""), (host, app)
        print("ok ", host, app, h.args.mode, "completed command", flush=True)


def check_webkit(h):
    # Load GTK in the fixture environment, after starting private Xvfb/D-Bus.
    os.environ.update(h.env["relay"])
    sys.dont_write_bytecode = True
    from terminal_remote_webkit import Browser

    h.start_relay()
    h.launch("studio", "ember")
    h.host("lab")
    h.launch("lab", "forge")
    server, invitation = h.serve("webkit", remember=True)
    page = Browser(invitation)
    h.stack.callback(page.close)
    page.open(pair=True)
    full_list = "document.querySelectorAll('.session').length === 2"
    connected = "document.querySelector('#live').dataset.state === 'ok'"
    page.wait(full_list)
    assert page.js("location.hash") == ""
    page.click("[data-machine=lab]")
    page.wait(connected)
    page.wait("document.getElementById('screen').innerText.includes('README.md')")
    assert "HIDDEN_SECRET" not in page.js("document.getElementById('screen').innerText")
    page.wait("document.querySelector('#arm:enabled')")
    page.click("#arm")
    page.wait("document.querySelector('#sheet[open] .primary')")
    page.click("#sheet .primary")
    page.wait("!document.getElementById('controls').hidden")
    page.js("document.getElementById('text').value = 'WebKit 验证';"
            "document.getElementById('text').dispatchEvent(new Event('input'))")
    assert page.js("document.getElementById('byte-count').innerText") == "13 / 4000 B"
    report = h.path / "lab/forge/received"
    prefix = b""
    if page.js("!!document.querySelector('#chord-open:not([hidden])')") == "true":
        page.click("#chord-open")
        page.click("#modifiers [data-mod=shift]")
        page.click("#chord-keys [data-chord=left]")
        prefix = b"\x1b[1;2D"
        eventually(lambda: report.read_bytes() == prefix, "WebKit Shift+Left")
        page.wait("document.querySelector('#chord-keys button:enabled')")
        assert page.js("document.querySelector('[data-mod=shift]').getAttribute('aria-pressed')") == "false"
        page.click("#chord-close")
        assert page.js("document.getElementById('text').value") == "WebKit 验证"
        print("ok  WebKit Shift+Left / one-shot / preserved draft", flush=True)
    page.wait("document.querySelector('#send:enabled')")
    page.click("#send")
    eventually(lambda: report.stat().st_size > len(prefix), "WebKit submission to Forge")
    page.wait("document.getElementById('screen').innerText.includes('WebKit 验证')")
    assert report.read_bytes() == prefix + "WebKit 验证\r".encode()
    assert (h.path / "studio/ember/received").read_bytes() == b""
    page.click("#back")
    page.wait("document.getElementById('terminal').hidden")
    page.click("[data-machine=studio]")
    page.wait(connected)
    assert page.js("document.getElementById('controls').hidden") == "true"
    page.open()
    page.wait(full_list)
    assert page.js("document.getElementById('terminal').hidden") == "true"
    print("ok  WebKit pairing / two hosts / Chinese / switch and reload locked", flush=True)

    # Reconnect via the bookmark only. Restarting with a different grant
    # must invalidate the previous scope even for the same browser and port.
    stop(server)
    restarted, _ = h.serve("standby", remember=True, standby=True)
    page.open()
    page.wait(full_list)
    page.click("[data-machine=lab]")
    page.wait(connected)
    assert "WebKit 验证" in page.js("document.getElementById('screen').innerText")
    assert page.js("document.getElementById('controls').hidden") == "true"
    stop(restarted)
    changed, fresh = h.serve("changed", remember=True, control=False)
    assert "#pair=" in json.loads(fresh.read_text())["url"]
    page.open()
    page.wait("!document.getElementById('pair-form').hidden")
    assert page.js("document.getElementById('workspace').hidden") == "true"
    stop(changed)
    print("ok  gateway restart / remembered bookmark / changed grant needs new pairing", flush=True)


def check_tabs(h):
    """Use XTest only on the harness's private Xvfb to create native tabs.

    All screen reads and all PTY submissions still go through phone HTTPS.
    No window lookup or focus control is part of the production adapter.
    """
    display = h.env["studio"]["DISPLAY"].split(":")[-1].split(".")[0]
    server = int(Path(f"/tmp/.X{int(display)}-lock").read_text())
    if Path(f"/proc/{server}/exe").resolve().name != "Xvfb":
        raise RuntimeError("tab tests require a private Xvfb server")
    env = h.env["studio"]

    def x(*parts):
        proc = subprocess.run(["xdotool", *parts], env=env, capture_output=True, timeout=4)
        return proc.stdout.decode().strip()

    def windows():
        return {win: x("getwindowname", win) for win in
                x("search", "--onlyvisible", "--name", ".*").splitlines() if x("getwindowname", win)}

    # Exercise the existing JWM foreground stop control. Its private PIN and
    # browser ticket are never copied to the child process's stdout/stderr.
    preview = h.start("gui", env, h.jwm, "terminal", "serve", "--gui", "--apps", "all",
                      "--listen", "127.0.0.1:0")
    dialog = eventually(lambda: x("search", "--onlyvisible", "--name", "JTerm Remote"),
                        "the terminal pairing window").splitlines()[0]
    x("windowfocus", "--sync", dialog)
    x("key", "Escape")
    assert preview.wait(timeout=8) == 0
    logs = (h.path / "gui.log").read_text()
    assert "PIN:" not in logs and "#pair=" not in logs
    print("ok  local pairing window / Esc stops sharing", flush=True)

    invitation = h.path / "tabs.json"
    gateway = h.start("tabs", env, h.jwm, "terminal", "serve", "--name", "studio",
                      "--apps", "all", "--allow-input", "--listen", "127.0.0.1:0",
                      "--pair-file", invitation)
    eventually(invitation.is_file, "local invitation")
    phone = Phone(invitation)
    # A fresh application home and the original broker's runtime directory
    # simulate relaunch in the same login, with an explicit read-only override.
    h.env["lab"]["XDG_RUNTIME_DIR"] = env["XDG_RUNTIME_DIR"]
    for app in APPS:
        before = windows()
        h.launch("studio", app)
        pid = h.apps["studio", app].pid
        first = eventually(lambda: phone.catalog().get(("studio", app)), "first " + app)
        assert first["pid"] == pid
        phone.choose("studio", first)
        folder = h.path / "studio" / app
        eventually((folder / "received").exists, "first fixture")
        original = phone.frame["generation"]

        def own_window():
            by_pid = x("search", "--onlyvisible", "--pid", str(pid)).splitlines()
            return next(iter(by_pid or [w for w in windows() if w not in before]), None)

        window = eventually(own_window, "the native " + app + " window")
        time.sleep(.65)
        x("windowraise", window)
        x("windowfocus", "--sync", window)
        x("key", "--clearmodifiers", "ctrl+shift+t")

        def second_tab():
            return next((pane for machine in phone.post("list")["machines"] for pane in machine["panes"]
                         if pane["app"] == app and pane["id"] != first["id"] and pane["pid"] == pid), None)

        second = eventually(second_tab, "second " + app)
        assert second["number"] != first["number"]
        eventually((folder / "received2").exists, "second fixture for " + app)
        snapshot = phone.post("list", catalog_revision=0)
        chords = next(m.get("chords", []) for m in snapshot["machines"] if m["id"] == "studio")
        if chords:
            assert {first["id"], second["id"]} <= set(chords)
        # Background first, then foreground. A stale desktop generation
        # cannot retain an Aether writer across a native tab switch.
        for log, pane in (("received", first), ("received2", second)):
            phone.choose("studio", pane)

            def writable_frame():
                frame = phone.read()
                if frame and frame["writable"] and app in text(frame):
                    return frame

            frame = eventually(writable_frame, "writable " + app + " " + log)
            phone.frame = frame
            if app == "aether" and pane is first:
                assert original != frame["generation"]
                old = phone.packet({"kind": "key", "key": "enter"})
                old["generation"] = original
                phone.post("input", old, 409)
            prefix = b""
            if chords:
                # The desktop's focused tab must not receive the other
                # tab's modifier or its arrow, even within a single PID.
                phone.send(dict(kind="chord", key="left", shift=True, ctrl=pane is second))
                prefix = b"\x1b[1;2D" if pane is first else b"\x1b[1;6D"
                eventually(lambda: (folder / log).read_bytes() == prefix, app + " chord " + log)
            data = "tab-" + log
            phone.send({"kind": "text", "text": data, "submit": True})
            eventually(lambda: (folder / log).read_bytes() == prefix + data.encode() + b"\r",
                       app + " independent PTY " + log)
        assert (folder / "received").read_bytes() == (b"\x1b[1;2D" if chords else b"") + b"tab-received\r"
        assert (folder / "received2").read_bytes() == (b"\x1b[1;6D" if chords else b"") + b"tab-received2\r"
        if chords:
            print("ok ", app, "Shift+Left and Ctrl+Shift+Left reached only the selected panes", flush=True)
        print("ok ", app, "one PID / two independent tabs / background and foreground", flush=True)
        old = phone.packet({"kind": "key", "key": "enter"})
        stop(h.apps["studio", app])
        eventually(lambda: ("studio", app) not in phone.catalog(), "retirement of " + app)
        assert phone.post("input", old)["status"] == "gone"
        h.launch("lab", app, "read")
        new = eventually(lambda: phone.catalog().get(("studio", app)), "new instance of " + app)
        assert new["id"] not in (first["id"], second["id"]) and not new["writable"]
        assert not phone.choose("studio", new)["writable"]
        phone.post("input", phone.packet({"kind": "key", "key": "enter"}), 403)
        eventually((h.path / "lab" / app / "received").exists, "replacement PTY")
        assert not (h.path / "lab" / app / "received").read_bytes()
        print("ok ", app, "stale target rejected / replacement read-only", flush=True)
    phone.post("disconnect", expected=204)
    assert gateway.wait(timeout=8) == 0


def run(h):
    h.start_relay()
    h.launch("studio", "ember")
    hidden = None
    if not h.net:
        check_direct(h)
        if h.args.backend == "wayland":
            hidden = hide_wayland_ember(h)
    for name, apps in HOSTS.items():
        h.host(name)
        for app in apps:
            h.launch(name, app)
    h.host("vault")
    h.launch("vault", "ember")
    h.launch("vault", "frost", "off")
    gateway, invitation = h.serve("gateway")
    phone = Phone(invitation)
    assert phone.address == h.https
    catalog = h.await_apps(phone)
    assert len(catalog) == len(APPS) + 2
    if h.args.mode == "raw":
        check_raw(h, phone, catalog)
    else:
        check_bash(h, phone, catalog)
    phone.post("disconnect", expected=204)
    assert gateway.wait(timeout=8) == 0
    if h.args.browser:
        browser, invitation = h.serve("browser", remember=True)
        args = ["node", str(SELF.with_name("terminal-remote-browser.cjs")), str(invitation)]
        if h.args.screenshots:
            args.append(str(h.args.screenshots.resolve()))
        env = os.environ.copy()
        env["JTERM_TEST_PHONE_HOST"] = h.https.split(":")[0]
        env["JTERM_TEST_LATENCY_SAMPLES"] = str(h.args.latency_samples)
        env["JTERM_TEST_CHORDS"] = "1" if h.args.keyboard_modes else "0"
        with subprocess.Popen(args, start_new_session=True, env=env) as client:
            try:
                marker = h.path / "restart-relay"
                eventually(lambda: marker.is_file() or client.poll() is not None, "browser readiness", 85)
                if marker.is_file():
                    stop(h.relay_server)
                    time.sleep(2.4)
                    assert browser.poll() is None, "transient relay outage stopped terminal sharing"
                    h.start_relay()
                assert client.wait(timeout=55 + len(APPS) * h.args.latency_samples * 2) == 0
                assert marker.is_file()
            finally:
                stop(client)
        h.start("revoke", h.env["studio"], h.jwm, "terminal", "forget",
                "--relay", "mobile@" + h.relay, check=True)
        assert browser.wait(timeout=8) == 0
        print("ok  remembered browser revoked while gateway running", flush=True)
    if hidden:
        assert hidden(), "Ember returned to the visible workspace"
        app = h.apps["studio", "ember"]
        stop(app)
        assert app.returncode == 0, app.returncode
        print("ok  covered Wayland window exited gracefully", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True, type=Path)
    parser.add_argument("--relay-binary", type=Path)
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--mode", choices=("raw", "shell", "block", "chat", "unified"), default="raw")
    parser.add_argument("--browser", action="store_true", help="run the Node Playwright phone client")
    parser.add_argument("--keyboard-modes", action="store_true",
                        help="also check application cursor, backarrow, Kitty modes and screen changes on current builds")
    parser.add_argument("--latency-samples", type=int, default=0,
                        help="with --browser, measure 1 to 100 sends per terminal in Chromium")
    parser.add_argument("--netns", action="store_true",
                        help="separate the phone, relay, gateway and each host on Linux (Python 3.12+)")
    parser.add_argument("--webkit", action="store_true", help="test gateway restart with WebKitGTK 4.1")
    parser.add_argument("--tabs", action="store_true", help="test independent native tabs on private Xvfb")
    parser.add_argument("--screenshots", type=Path)
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve()
    if args.relay_binary:
        args.relay_binary = args.relay_binary.resolve()
    if args.netns and (args.tabs or args.webkit or args.backend != "x11"):
        parser.error("--netns requires the Xvfb multi-host test")
    if args.tabs or args.webkit:
        if args.browser or args.mode != "raw" or args.backend != "x11" or (args.tabs and args.webkit):
            parser.error("--tabs and --webkit each run a standalone private Xvfb raw test")
    if args.browser and args.mode != "raw":
        parser.error("--browser requires the raw test fixture")
    if args.keyboard_modes and (args.mode != "raw" or args.tabs or args.webkit):
        parser.error("--keyboard-modes requires the multi-host raw test fixture")
    if not 0 <= args.latency_samples <= 100 or (args.latency_samples and not args.browser):
        parser.error("--latency-samples requires --browser and at most 100 samples per terminal")
    if args.backend == "x11" and not os.environ.pop("JTERM_PRIVATE_PHONE_XVFB", ""):
        with tempfile.TemporaryDirectory(prefix="phone-xvfb-") as root:
            env = private_env(Path(root))
            env["JTERM_PRIVATE_PHONE_XVFB"] = "1"
            for key in ("NODE_PATH", "PLAYWRIGHT_BROWSERS_PATH"):
                if key in os.environ:
                    env[key] = os.environ[key]
            if args.browser:
                env.setdefault("PLAYWRIGHT_BROWSERS_PATH", str(Path.home() / ".cache/ms-playwright"))
            return subprocess.call(["xvfb-run", "-a", "-s", "-screen 0 1650x1050x24 -nolisten tcp",
                                    sys.executable, *sys.argv], env=env)
    if args.backend == "x11" and os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in ("", "0"):
        parser.error("this test requires an isolated Xvfb display")
    if args.backend == "wayland":
        for key in ("DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
            os.environ.pop(key, None)
    if not __debug__:
        parser.error("run Python without -O so test assertions are active")
    with tempfile.TemporaryDirectory(prefix="jtr-", dir="/tmp") as tmp, ExitStack() as stack:
        harness = Harness(Path(tmp), args, stack)
        if args.webkit:
            check_webkit(harness)
        elif args.tabs:
            check_tabs(harness)
        else:
            run(harness)
    return 0


if __name__ == "__main__":
    os.umask(0o077)
    if sys.argv[1:2] == ["--fixture"]:
        fixture(Path(sys.argv[2]))
    else:
        sys.exit(main())
