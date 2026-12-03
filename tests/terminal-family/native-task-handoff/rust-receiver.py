#!/usr/bin/python3
"""Inspect the same official live approval in Ember or Frost, then release its view.

Use as Aether's --native-device-runner. Explicit CLI options override the
RUST_NATIVE_RECEIVER_APP, _BINARY, _SHA256, _PROBE and _OUTPUT defaults.
The source Aether fixture passes the final three positional arguments.
"""
import argparse
import contextlib
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace


def parse_arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    for name, kind, suffix in (
        ("app", str, "APP"), ("binary", Path, "BINARY"),
        ("sha256", str, "SHA256"), ("rust-probe", Path, "PROBE"),
        ("output", Path, "OUTPUT"),
    ):
        environment = "RUST_NATIVE_RECEIVER_" + suffix
        parser.add_argument(
            "--" + name, type=kind, default=os.environ.get(environment),
            required=environment not in os.environ,
        )
    parser.add_argument("aether_binary", type=Path)
    parser.add_argument("workspace_state", type=Path)
    parser.add_argument("conversation")
    args = parser.parse_args()
    if args.app not in ("ember", "frost"):
        parser.error("--app must be ember or frost")
    if not re.fullmatch("[0-9a-f]{64}", args.sha256):
        parser.error("--sha256 requires the full lowercase digest")
    return args


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            value.update(block)
    return value.hexdigest()


class Receiver:
    def __init__(self, args):
        self.args = args
        self.binary = args.binary.resolve(strict=True)
        assert digest(self.binary) == args.sha256, "receiver executable changed"
        self.probe = args.rust_probe.resolve(strict=True)
        assert self.probe.name == "rust_ui.py" and (self.probe.parent / "gtk_ui.py").is_file()
        self.workspace = args.workspace_state.resolve(strict=True)
        assert Path(os.environ["JTERM_WORKSPACE_STATE_DIR"]).resolve() == self.workspace
        self.official = self.workspace.parent
        assert self.official.name.startswith("aether-native-two-")
        info = self.official.stat()
        assert info.st_uid == os.geteuid() and not info.st_mode & 0o077
        self.codex_home = Path(os.environ["CODEX_HOME"]).resolve(strict=True)
        assert self.codex_home.is_relative_to(self.official)
        assert json.loads((self.codex_home / "auth.json").read_text())["tokens"]["access_token"] == "native-fixture-placeholder"
        self.root = args.output.resolve()
        self.root.mkdir(mode=0o700, parents=False, exist_ok=False)
        self.runtime = Path(tempfile.mkdtemp(prefix=args.app + "-native-receiver-"))
        self.env = {key: value for key, value in os.environ.items() if key in (
            "DISPLAY", "XAUTHORITY", "PATH", "CODEX_HOME", "JTERM_WORKSPACE_STATE_DIR",
        )}
        assert re.fullmatch(r":\d+(?:\.\d+)?", self.env["DISPLAY"]) and self.env["XAUTHORITY"]
        for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"):
            directory = self.runtime / key.lower()
            directory.mkdir(mode=0o700)
            self.env[key] = str(directory)
        self.env.update(
            XDG_RUNTIME_DIR=str(self.runtime),
            DBUS_SESSION_BUS_ADDRESS="unix:path=" + str(self.runtime / "bus"),
            WINIT_UNIX_BACKEND="x11", GDK_BACKEND="x11", WGPU_BACKEND="gl",
            LP_NUM_THREADS="2", LIBGL_ALWAYS_SOFTWARE="1", GSETTINGS_BACKEND="memory",
            GIO_USE_VFS="local", GTK_USE_PORTAL="0", LC_ALL="C.UTF-8",
            EVA_COMPANION_MODE="off", ENV="/dev/null", BASH_ENV="/dev/null",
        )
        configuration = Path(self.env["XDG_CONFIG_HOME"]) / args.app / "config.toml"
        configuration.parent.mkdir(mode=0o700)
        values = dict(
            shell="/bin/sh", terminal_mode="block", restore_session=False,
            experimental_task_sidebar=True, agent_workspace_enabled=True,
            ai_enabled=True, ai_share_command_context=True, eva_companion_enabled=False,
            ascii_organism_enabled=False, jsh_update_check="never",
            initial_width=1590, initial_height=1040,
        )
        values["ui_font_size" if args.app == "ember" else "chrome_font_size"] = 14.0
        if args.app == "ember":
            values["app_renderer"] = "glow"
        configuration.write_text("".join(f"{key} = {json.dumps(value)}\n" for key, value in values.items()))
        configuration.chmod(0o600)
        shutil.copy2(configuration, self.root / "configuration.toml")
        self.report = dict(
            passed=False, scope="same live official fake-Codex approval observed in a native GUI",
            receiver_app=args.app, conversation=args.conversation,
            binary=str(self.binary), binary_sha256=args.sha256,
            source_binary=dict(path=str(args.aether_binary.resolve()), sha256=digest(args.aether_binary)),
            rust_probe=dict(path=str(self.probe), sha256=digest(self.probe),
                            gtk_helper_sha256=digest(self.probe.with_name("gtk_ui.py"))),
            receiver_script_sha256=digest(Path(__file__)), runtime=str(self.runtime),
        )
        self.app = None
        self.children = []
        self.ui = None
        self.control = None

    def command(self, *arguments, check=True, timeout=10):
        return subprocess.run(arguments, env=self.env, cwd=self.root, capture_output=True,
                              text=True, check=check, timeout=timeout)

    def wait(self, label, callback, timeout=15):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            result = callback()
            if result:
                return result
            if self.app is not None and self.app.poll() is not None:
                raise RuntimeError(f"{self.args.app} exited while waiting for {label}")
            time.sleep(.1)
        raise TimeoutError(label)

    def wire(self, command):
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(5)
            stream.connect(str(self.workspace / "run/host.sock"))
            stream.sendall(json.dumps({"Command": {"version": 2, "command": command}}).encode() + b"\n")
            with stream.makefile("rb") as reader:
                reply = json.loads(reader.readline(12 * 1024 * 1024 + 1))
        return reply["Reply"]

    def request(self, command):
        reply = self.wire(command)
        assert "Ok" in reply, reply
        return reply["Ok"]

    def snapshot(self):
        return self.request({"InspectNative": {"id": self.args.conversation}})["Native"]["snapshot"]

    def capture(self, label):
        self.ui._scan()
        self.ui.screenshot(label)
        (self.root / (label + ".tsv")).write_text(self.ui._tsv)
        return self.ui._tsv

    def click(self, label, *, scope=None, scroll=False):
        from rust_ui import phrase_boxes, unique_box
        if scroll:
            self.ui._locate(label, scroll=True)
        self.ui._scan()
        boxes = phrase_boxes(self.ui._tsv, label)
        if scope is not None:
            boxes = [box for box in boxes if scope(box)]
        box = unique_box(boxes, self.ui._width, self.ui._height)
        assert box, ("missing rendered native control", label)
        action = "".join(character if character.isalnum() else "_" for character in label)
        self.ui._click_point((round((box[0] + box[2]) / 2), round((box[1] + box[3]) / 2)), action)
        time.sleep(.3)
        return box

    def launch(self):
        from rust_ui import RustCreationUI
        with (self.root / "dbus.log").open("wb") as log:
            bus = subprocess.Popen(
                ["dbus-daemon", "--session", "--nofork", "--address=" + self.env["DBUS_SESSION_BUS_ADDRESS"]],
                env=self.env, cwd=self.root, stdout=log, stderr=log, start_new_session=True,
            )
            self.children.append(bus)
        self.wait("private DBus socket", lambda: (self.runtime / "bus").is_socket())
        with (self.root / (self.args.app + ".log")).open("wb") as log:
            self.app = subprocess.Popen([str(self.binary)], env=self.env, cwd=self.root,
                                        stdout=log, stderr=log, start_new_session=True)
            self.children.append(self.app)

        def window():
            result = self.command("xdotool", "search", "--onlyvisible", "--pid", str(self.app.pid), check=False)
            windows = result.stdout.splitlines()
            return windows[0] if len(windows) == 1 else None

        self.xid = self.wait("owned native window", window)
        self.command("xdotool", "windowsize", self.xid, "1590", "1040")
        self.command("xdotool", "windowmove", self.xid, "0", "0")
        self.command("xdotool", "windowfocus", self.xid)
        session = SimpleNamespace(
            env=self.env, command=self.command, binaries={self.args.app: self.binary},
            window_pids={"receiver": self.app.pid}, windows={"receiver": self.xid},
            _rust_creation_prepared_apps={self.args.app},
        )
        self.ui = RustCreationUI(session, self.args.app, instance="receiver")
        self.report.update(pid=self.app.pid, window=self.xid)
        time.sleep(.5)
        self.capture("initial")

    def select_approval(self):
        if self.args.app == "ember":
            self.ui._keys("ctrl+alt+shift+t")
            time.sleep(.4)
            self.capture("tasks")
            from rust_ui import phrase_boxes, unique_box
            self.ui._scan()
            titles = [box for box in phrase_boxes(self.ui._tsv, "Isolated native approval fixture")
                      if box[0] > 330]
            title = unique_box(titles, self.ui._width, self.ui._height)
            assert title
            selection = (round((title[0] + title[2]) / 2), round((title[1] + title[3]) / 2))
            self.ui._click_point(selection, "select_exact_native_task_card")
            self.report["task_selection"] = dict(title_bounds=title, window_point=selection)
            time.sleep(.4)
            self.click("View")
            self.ui._locate("Allow is disabled", scroll=True)
            self.ui._locate("Allow once", scroll=True)
            self.ui._scan()
            allow = unique_box(phrase_boxes(self.ui._tsv, "Allow once"),
                               self.ui._width, self.ui._height)
            assert allow
            allow_y = (allow[1] + allow[3]) / 2
            controls = [box for box in phrase_boxes(self.ui._tsv, "Deny")
                        if box[0] > allow[2] and abs((box[1] + box[3]) / 2 - allow_y) <= 8]
            deny = unique_box(controls, self.ui._width, self.ui._height)
            assert deny, "the Deny control did not share the approval action row"
            self.capture("approval")
            self.report["approval_bounds"] = dict(allow=allow, deny=deny)
            self.report["approval_visible"] = dict(deny=True, managed_acceptance_disabled=True)
            point = (round((allow[0] + allow[2]) / 2), round(allow_y))
            self.ui._click_point(point, "disabled_allow_once")
            return
        self.click("Isolated native approval fixture", scope=lambda box: box[0] < 340)
        self.ui._locate("Managed approval request", scroll=True)
        self.ui._scan()
        from rust_ui import phrase_boxes, unique_box
        from PIL import Image, ImageOps
        heading = unique_box(phrase_boxes(self.ui._tsv, "Managed approval request"),
                             self.ui._width, self.ui._height)
        assert heading
        with Image.open(self.ui.directory / "current.png") as image:
            line = image.crop((max(0, int(heading[0]) - 5), max(0, int(heading[1]) - 4),
                               self.ui._width - 15, int(heading[3]) + 5)).convert("L")
            line = ImageOps.invert(ImageOps.autocontrast(line))
            line.resize((line.width * 4, line.height * 4)).save(self.root / "managed-approval-row.png")
            captions = ImageOps.invert(image.convert("L").point(lambda value: 255 if value > 160 else 0))
            captions.resize((image.width * 2, image.height * 2)).save(self.root / "control-captions.png")
        statement = self.command("tesseract", str(self.root / "managed-approval-row.png"),
                                 "stdout", "--psm", "7").stdout
        captions = self.command("tesseract", str(self.root / "control-captions.png"), "stdout",
                                "--psm", "11", "-c", "tessedit_create_tsv=1").stdout
        assert "accepting is disabled" in statement, statement
        deny = unique_box(phrase_boxes(captions, "Deny", whole_line=True), self.ui._width, self.ui._height)
        assert deny
        self.report["approval_visible"] = dict(
            deny=True, managed_acceptance_disabled=True, statement=statement.strip(), deny_bounds=deny)
        self.capture("approval")

    def leave_view(self):
        from csv import DictReader
        from io import StringIO
        from rust_ui import phrase_boxes, unique_box
        self.ui._scan()
        heading = unique_box(phrase_boxes(self.ui._tsv, "TERMINALS", whole_line=True),
                             self.ui._width, self.ui._height)
        assert heading
        if self.args.app == "ember":
            terminal_rows = [box for box in phrase_boxes(self.ui._tsv, "Terminal", whole_line=True)
                             if box[2] < 300 and heading[3] < box[1] < heading[3] + 64]
            terminal = unique_box(terminal_rows, self.ui._width, self.ui._height)
            assert terminal, "own ordinary Terminal row was not visible"
            point = (round((terminal[0] + terminal[2]) / 2), round((terminal[1] + terminal[3]) / 2))
        else:
            words = [word for word in DictReader(StringIO(self.ui._tsv), delimiter="\t")
                     if word.get("text", "").strip() and int(word["level"]) == 5
                     and int(word["left"]) / 2 < 320 and int(word["top"]) / 2 > heading[3]]
            assert words
            top = min(int(word["top"]) / 2 for word in words)
            point = (170, round(top + 8))
        self.ui._click_point(point, "ordinary_terminal_row")
        time.sleep(.4)
        self.capture("terminal")

    def close_window(self):
        # Only the fresh local receiver shell is left here; it does not own the hosted task.
        self.command("xdotool", "mousemove", "--window", self.xid, "700", "450", "click", "1")
        self.command("xdotool", "type", "--clearmodifiers", "--delay", "2", "exit")
        self.command("xdotool", "key", "--clearmodifiers", "Return")
        try:
            self.app.wait(timeout=4)
        except subprocess.TimeoutExpired:
            pass
        if self.app.poll() is None:
            helper = self.probe.parents[4] / "scripts/terminal-performance/gtk-resource-experiment.py"
            close = self.command(
                sys.executable, "-B", "-c",
                "import runpy, sys\n"
                "observer = runpy.run_path(sys.argv[1])['WindowObserver'](int(sys.argv[2]))\n"
                "try:\n    observer.request_close()\nfinally:\n    observer.close()",
                str(helper), self.xid, check=False,
            )
            time.sleep(.4)
            if close.returncode and self.app.poll() is None:
                raise RuntimeError(close.stderr)
        if self.app.poll() is None:
            self.ui._locate("Close Ember window", scroll=False)
            self.ui._locate("Shell activity is unavailable", scroll=False)
            self.capture("own-shell-close-review")
            self.click("Close window")
        self.app.wait(timeout=8)
        assert self.app.returncode == 0
        self.report["receiver_graceful_exit"] = True

    def run(self):
        from rust_ui import phrase_boxes
        before = self.snapshot()
        pending = before["view"]["pending_approvals"]
        assert before["live"] and len(pending) == 1
        assert before["task"]["title"] == "Isolated native approval fixture"
        assert Path(before["task"]["repo_root"]).resolve().is_relative_to(self.official)
        assert Path(before["source_profile"]).resolve() == self.codex_home
        starts = (self.official / "native-provider-starts").read_bytes()
        assert len(starts.splitlines()) == 1
        self.report["before"] = dict(task=before["task"]["id"], incarnation=before["incarnation"],
                                     sequence=before["sequence"], pending_approvals=pending)
        self.report["original_provider_launch"] = json.loads(starts.splitlines()[0])
        self.launch()
        self.select_approval()
        assert phrase_boxes(self.ui._tsv, "printf fixture-only"), "actual approval command absent"
        after = self.snapshot()
        assert after["task"]["id"] == before["task"]["id"] and after["incarnation"] == before["incarnation"]
        assert after["view"]["pending_approvals"] == pending
        competing = self.wire({"AttachNative": dict(
            id=self.args.conversation, incarnation=before["incarnation"], view=self.args.app + "-competing-view")})
        if "Ok" in competing:
            self.control = competing["Ok"]["Native"].get("control")
        assert "another live view" in competing.get("Err", "").lower(), competing
        self.report["native_receiver_holds_control"] = True
        self.report["competing_view_rejection"] = competing["Err"]
        assert (self.official / "native-provider-starts").read_bytes() == starts
        assert not (self.official / "native-approval-receipts").exists()
        self.leave_view()

        def detached():
            reply = self.wire({"AttachNative": dict(
                id=self.args.conversation, incarnation=before["incarnation"],
                view=self.args.app + "-detach-witness")})
            native = reply.get("Ok", {}).get("Native")
            return native if native and native.get("control") else None

        try:
            acquired = self.wait("native view release", detached, timeout=3)
        except TimeoutError:
            assert self.args.app == "frost"
            self.ui._keys("ctrl+alt+shift+t")
            acquired = self.wait("native view release after inspector close", detached, timeout=8)
        self.control = acquired["control"]
        assert acquired["snapshot"]["live"] and acquired["snapshot"]["view"]["pending_approvals"] == pending
        assert self.request({"DetachNative": {"control": self.control}}) == "Ack"
        self.control = None
        self.report["native_lease_released_before_receiver_exit"] = True
        self.close_window()
        retained = self.snapshot()
        assert retained["live"] and retained["view"]["pending_approvals"] == pending
        assert (self.official / "native-provider-starts").read_bytes() == starts
        assert not (self.official / "native-approval-receipts").exists()
        self.report.update(passed=True, provider_starts=1, provider_decisions=0,
                           pending_approval_unchanged=True, task_live_after_receiver_cleanup=True)

    def cleanup(self):
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if self.control is not None:
            with contextlib.suppress(Exception):
                self.request({"DetachNative": {"control": self.control}})
        if self.ui is not None:
            shutil.copytree(self.ui.directory, self.root / "ui-evidence", dirs_exist_ok=True)
        for child in reversed(self.children):
            if child.poll() is None:
                if child is self.app:
                    self.report["forced_gui_cleanup"] = True
                os.killpg(child.pid, signal.SIGTERM)
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()
        shutil.rmtree(self.runtime)
        self.report["private_runtime_removed"] = True
        (self.root / "report.json").write_text(json.dumps(self.report, indent=2) + "\n")
        print(json.dumps(dict(passed=self.report["passed"], report=str(self.root / "report.json"))), flush=True)


def interrupted(_signal, _frame):
    raise InterruptedError("receiver supervision requested cleanup")


def main():
    args = parse_arguments()
    sys.dont_write_bytecode = True
    if importlib.util.find_spec("tomllib") is None:
        import tomli
        sys.modules["tomllib"] = tomli
    sys.path.insert(0, str(args.rust_probe.resolve().parent))
    receiver = Receiver(args)
    signal.signal(signal.SIGTERM, interrupted)
    try:
        receiver.run()
    except BaseException as error:
        receiver.report["error"] = repr(error)
        if receiver.ui is not None and receiver.app.poll() is None:
            with contextlib.suppress(Exception):
                receiver.capture("failure")
        raise
    finally:
        receiver.cleanup()


if __name__ == "__main__":
    main()
