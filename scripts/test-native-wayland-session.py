#!/usr/bin/env python3
"""Exercise the private compositor and native input clients without a frontend."""
import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import runpy
import subprocess
import time
from types import SimpleNamespace
from unittest.mock import patch

from PIL import Image

import native_wayland_desktop as wayland


def run(*command, text=None):
    return subprocess.check_output(command, text=True, input=text, timeout=8)


def check_workspace(expected):
    # wtype and swaymsg use different connections. The first IPC response
    # can still describe the previous workspace even after wtype exits.
    deadline = time.monotonic() + 4
    while True:
        workspaces = json.loads(run("swaymsg", "-r", "-t", "get_workspaces"))
        focused = [workspace["num"] for workspace in workspaces if workspace["focused"]]
        if focused == [expected]:
            return
        if time.monotonic() >= deadline:
            raise AssertionError(f"Input should focus workspace {expected}, got {focused}")
        time.sleep(.05)


def check_keyboard_stream(output, client):
    # Exercise the PTY driver's persistent keymap and per-transition ACKs.
    # Use Sway itself as the recipient, including a release-only binding.
    keys = runpy.run_path(str(Path(__file__).with_name("native-pty-burst-smoke.py")))["WaylandKeys"]
    run("swaymsg", "-r", "bindsym h workspace number 45")
    run("swaymsg", "-r", "bindsym --release z workspace number 46")
    with closing(keys(SimpleNamespace(output=output, env=os.environ.copy()), client)) as keyboard:
        keyboard.transition(keyboard.codes["h"], True)
        check_workspace(45)
        keyboard.transition(keyboard.codes["h"], False)
        keyboard.transition(keyboard.codes["z"], True)
        check_workspace(45)
        keyboard.transition(keyboard.codes["z"], False)
        check_workspace(46)


def check_clipboard(output):
    value = "文件  路径.rs 中文 🎨"
    with wayland._service(["wl-copy", "--foreground", "--type", "text/plain;charset=utf-8", value],
                          os.environ, output / "clipboard.log") as owner:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and owner.poll() is None:
            receipt = subprocess.run(["wl-paste", "--no-newline"], capture_output=True, timeout=4)
            if receipt.returncode == 0:
                if receipt.stdout != value.encode():
                    raise AssertionError(f"Unexpected clipboard bytes {receipt.stdout!r}")
                return
            time.sleep(.05)
        raise RuntimeError("No Wayland clipboard offer")


def probe(output, clients):
    pointer = clients / "native-pointer"
    # Stale handles must not route the test to a pre-existing desktop or bus.
    inherited = dict(DISPLAY=":12345", WAYLAND_DISPLAY="unused", WAYLAND_SOCKET="9999",
                     SWAYSOCK="/missing/ipc", DBUS_SESSION_BUS_ADDRESS="unix:path=/missing/bus")
    with patch.dict(os.environ, inherited), wayland.session(output, pointer):
        runtime = Path(os.environ["XDG_RUNTIME_DIR"])
        if "DISPLAY" in os.environ or "WAYLAND_SOCKET" in os.environ:
            raise AssertionError("Inherited a display connection")
        for key in ("WAYLAND_DISPLAY", "SWAYSOCK"):
            path = Path(os.environ[key])
            if path.parent != runtime or not path.is_socket():
                raise AssertionError(f"Invalid private {key}")
        if os.environ["DBUS_SESSION_BUS_ADDRESS"] != f"unix:path={runtime}/bus":
            raise AssertionError("Unexpected D-Bus address")
        run("dbus-send", "--session", "--print-reply", "--dest=org.freedesktop.DBus",
            "/org/freedesktop/DBus", "org.freedesktop.DBus.GetId")

        # The compositor must act on each input. Successful client exits
        # alone wouldn't prove that the events reached the right seat.
        run("swaymsg", "-r", "bindsym Shift+a workspace number 42")
        run("swaymsg", "-r", "bindsym --whole-window button1 workspace number 43")
        run("swaymsg", "-r", "bindsym F24 workspace number 44")
        run(clients / "native-keyboard", "30", "shift")
        check_workspace(42)
        width, height = wayland.SIZE
        reply = run(pointer, text=f"move 24 18 {width} {height}\nclick 24 18 {width} {height}\n")
        if reply.splitlines() != ["ready", "done", "done"]:
            raise AssertionError(f"Unexpected pointer acknowledgement {reply!r}")
        check_workspace(43)
        run("wtype", "-k", "F24")
        check_workspace(44)
        check_keyboard_stream(output, clients / "native-keyboard")
        check_clipboard(output)
        capture = output / "headless.png"
        run("grim", capture)
        with Image.open(capture) as image:
            if image.size != wayland.SIZE or image.format != "PNG":
                raise AssertionError("Unexpected compositor capture")
            image.verify()
    if runtime.exists():
        raise AssertionError("Private socket directory survived teardown")
    print("Private Sway, D-Bus, native keys and key stream, pointer, wtype, UTF-8 clipboard and grim passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--clients", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    args.output.mkdir(mode=0o700, parents=True)
    probe(args.output, args.clients.resolve())
