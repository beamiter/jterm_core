#!/usr/bin/env python3
"""Drive the same one-off tab actions in a private X11 session for each frontend."""

import argparse
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import tomllib
from contextlib import ExitStack
from pathlib import Path

from native_keyboard import PRESENTATIONS, digest, private_x11, wait_for

APPS = ("aether", "anvil", "forge", "ember", "frost")
TERMINAL_BACKGROUND = {
    "default": (17, 24, 32),
    "dark": (17, 24, 32),
    "light": (250, 250, 250),
    "dracula": (40, 42, 54),
}


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def live_shell(pid, tty):
    # Linux stat field 22 distinguishes a live shell from a recycled PID.
    proc = Path("/proc") / str(pid)
    fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    if fields[0] == "Z" or not tty.startswith("/dev/pts/") or os.readlink(proc / "fd/0") != tty:
        raise AssertionError(f"shell {pid} no longer owns {tty}")
    return {"pid": pid, "start_ticks": int(fields[19]), "tty": tty}


def check_new_shell(previous, current):
    for shell in previous:
        if current["pid"] == shell["pid"] or current["tty"] == shell["tty"]:
            raise AssertionError("action reused an existing shell or PTY")
        if live_shell(shell["pid"], shell["tty"]) != shell:
            raise AssertionError("action replaced an existing shell")


def wait_for_shutdown(shells):
    # The PTY supervisor can finish writing jsh history after its GUI exits.
    deadline = time.monotonic() + 8
    for shell in shells.values():
        while True:
            try:
                stat = Path(f"/proc/{shell['pid']}/stat").read_text().rsplit(")", 1)[1].split()
            except (FileNotFoundError, ProcessLookupError):
                break
            # A shell may close stdin and release the PTY before flushing history.
            if stat[0] == "Z" or int(stat[19]) != shell["start_ticks"]:
                break
            if time.monotonic() >= deadline:
                raise TimeoutError(f"shell {shell['pid']} survived shutdown")
            time.sleep(0.05)


def active_indicator(path):
    """Locate the active theme accent in the four-mode bar of a 1320px test window."""
    raw = subprocess.check_output(
        ["convert", path, "-crop", "316x34+930+4", "-alpha", "off", "-depth", "8", "rgb:-"],
        timeout=10,
    )
    if len(raw) != 316 * 34 * 3:
        raise AssertionError(f"missing mode bar in {path.name}")
    # Native headers and fresh Aether profiles keep the shared blue.
    # Aether's named Dark, Light and Dracula chrome uses each theme's accent.
    accents = ((69, 105, 207), (100, 200, 255), (63, 94, 159), (195, 157, 250))
    selected = [
        index % 316 + 930
        for index, pixel in enumerate(zip(raw[0::3], raw[1::3], raw[2::3]))
        if any(all(abs(channel - target) <= 3 for channel, target in zip(pixel, accent))
               for accent in accents)
    ]
    if len(selected) < 500 or max(selected) - min(selected) > 90:
        raise AssertionError(f"missing or ambiguous mode indicator in {path.name}")
    return round(sum(selected) / len(selected))


def check_terminal_background(path, theme):
    """Sample the terminal body, avoiding the header, sidebars and status bar."""
    raw = subprocess.check_output(
        ["convert", path, "-crop", "820x610+410+130", "+repage", "-sample", "82x61!",
         "-alpha", "off", "-depth", "8", "rgb:-"],
        timeout=10,
    )
    expected = TERMINAL_BACKGROUND[theme]
    matches = sum(pixel == expected for pixel in zip(raw[::3], raw[1::3], raw[2::3]))
    total = 82 * 61
    # Allow cards, prompt chrome and glyphs within the sampled area.
    if len(raw) != total * 3 or matches < total * 0.80:
        raise AssertionError(f"{path.name}: only {matches}/{total} pixels match {theme} {expected}")
    return {"rgb": expected, "matches": matches, "total": total}


def exercise(binary, env, spawn, root, report, restart, split, launch_mode):
    xdo = private_x11(env, spawn, "1440x1000x24")
    # Keep Ctrl+Alt+arrows available to focus real split panes. Openbox's
    # defaults bind these shortcuts to a virtual desktop change.
    rc = Path(env["HOME"]) / "openbox.xml"
    rc.write_text(
        '<openbox_config xmlns="http://openbox.org/3.4/rc"><keyboard>'
        '<keybind key="A-F4"><action name="Close"/></keybind>'
        '</keyboard></openbox_config>'
    )
    wm = spawn("wm", ["openbox", "--config-file", rc])
    wait_for(
        wm,
        "Openbox",
        lambda: (
            "_NET_SUPPORTING_WM_CHECK(WINDOW)"
            in subprocess.check_output(
                ["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"], env=env, text=True, timeout=5
            )
        ),
    )
    host = spawn("host", [binary, "--jterm-session-host"])
    socket = Path(env["JTERM_WORKSPACE_STATE_DIR"]) / "run/host.sock"
    wait_for(host, "private workspace host", socket.is_socket)

    def launch(name):
        options = ["--mode", launch_mode, "--no-restore"] if launch_mode else []
        process = spawn(name, [binary, *options])
        windows = wait_for(
            process,
            "mapped window",
            lambda: xdo("search", "--onlyvisible", "--pid", str(process.pid), check=False),
            timeout=30,
        )
        mapped = windows.splitlines()[-1]
        xdo("windowsize", mapped, "1320", "800")
        xdo("windowactivate", "--sync", mapped)
        xdo("mousemove", "1420", "960")  # keep previews outside the window
        time.sleep(2)  # the first mapped frame can precede PTY startup
        return process, mapped

    app, window = launch("app")

    def send(*args):
        # GTK can move focus into a separate palette window owned by the app.
        if xdo("getwindowfocus", "getwindowpid", check=False) != str(app.pid):
            raise AssertionError("the frontend lost keyboard focus")
        xdo(*args)

    def witness(label):
        path = Path(env["HOME"]) / f"{label}.pty"
        send("type", "--delay", "12", f"mode-check {label}")
        send("key", "Return")
        wait_for(app, f"{label} PTY receipt", lambda: path.exists() and path.read_bytes().count(b"\n") == 2)
        pid, tty = path.read_text().splitlines()
        shell = live_shell(int(pid), tty)
        shutil.copyfile(path, root / path.name)
        # Retain the selected mode for visual review independent of PTY identity.
        time.sleep(0.35)
        subprocess.run(["import", "-window", window, root / f"{label}.png"], env=env, check=True, timeout=10)
        return shell

    def palette(title):
        send("key", "ctrl+shift+p")
        time.sleep(0.5)
        send("type", "--delay", "35", title)
        time.sleep(0.5)
        send("key", "Return")

    def close_window():
        send("key", "alt+F4")
        time.sleep(1.2)
        if app.poll() is None and report["app"] in ("anvil", "forge", "aether"):
            # Confirm only our disposable test window, while it still owns focus.
            send("key", "Tab", "Return")
        if app.wait(timeout=12):
            raise RuntimeError("session did not close normally")
        wait_for_shutdown(shells)

    shells = report["shells"]
    shells["initial"] = witness("initial")
    for mode in PRESENTATIONS:
        palette(f"New {mode.title()} tab")
        time.sleep(1)
        current = witness(mode)
        check_new_shell(shells.values(), current)
        shells[mode] = current

    # Use the four explicit actions as a per-build calibration. The first
    # tab and Ctrl+Shift+T are independent of those actions.
    centers = {mode: active_indicator(root / f"{mode}.png") for mode in PRESENTATIONS}
    report["indicator_x"] = centers
    report["terminal_background"] = {
        mode: check_terminal_background(root / f"{mode}.png", report["theme"])
        for mode in PRESENTATIONS
    }
    if any(centers[b] - centers[a] < 30 for a, b in zip(PRESENTATIONS, PRESENTATIONS[1:])):
        raise AssertionError(f"actions did not select four distinct modes in order: {centers}")

    def check_mode(label, expected):
        x = active_indicator(root / f"{label}.png")
        if abs(centers[expected] - x) > 6:
            raise AssertionError(f"{label}: expected {expected} at {centers[expected]}, got {x}")
        report["observations"][label] = {"mode": expected, "indicator_x": x}

    def verify(label, expected):
        receipt = witness(label)
        check_mode(label, expected)
        return receipt

    check_mode("initial", launch_mode or "block")
    if restart:
        aether = report["app"] == "aether"
        order = list(reversed(("initial", *PRESENTATIONS)))
        if split:
            send("key", "ctrl+shift+e")
            time.sleep(1.3)
            added = verify("split", "chat")
            if aether:
                # With a parked local tab, Aether groups that shell beside the
                # current shell, which stays focused. The roster loses one tab.
                if added != shells["chat"]:
                    raise AssertionError("grouping changed the input owner")
                order.remove("initial")
            else:
                check_new_shell(shells.values(), added)
                shells["split"] = added
        close_window()

        # A changed default must apply to Ctrl+Shift+T, never to old panes.
        if aether:
            env["AETHER_STARTUP"] = "unified"
        else:
            config = Path(env["XDG_CONFIG_HOME"]) / report["app"] / "config.toml"
            text, count = re.subn(r"(?m)^terminal_mode\s*=.*$", 'terminal_mode="unified"', config.read_text())
            if count != 1:
                raise AssertionError("test profile lost its new-tab preference")
            config.write_text(text)
        app, window = launch("reopened")
        if aether:
            palette("Restore shell tabs")
            time.sleep(3)
        restored = report["restored"]
        for index, name in enumerate(order):
            if index:
                send("key", "ctrl+Page_Up")
                time.sleep(0.7)
            current = verify(f"restored-{name}", "block" if name == "initial" else name)
            check_new_shell(restored.values(), current)
            restored[name] = current
            if name == "chat" and split:
                panes = []
                for side in ("Left", "Right"):
                    send("key", "ctrl+alt+" + side)
                    time.sleep(0.8)
                    expected = "block" if aether and side == "Left" else "chat"
                    panes.append(verify("pane-" + side.lower(), expected))
                if current not in panes or panes[0] == panes[1]:
                    raise AssertionError("restored split did not own two independent shells")
                restored["peer"] = panes[1] if current == panes[0] else panes[0]
        send("key", "ctrl+shift+t")
        time.sleep(1)
        current = verify("default", "unified")
        check_new_shell(restored.values(), current)
        restored["default"] = current
    else:
        send("key", "ctrl+shift+t")
        time.sleep(1)
        # GTK launch overrides apply to the window. The other frontends
        # apply them to the initial tab and keep the configured default.
        default = launch_mode if launch_mode and report["app"] in ("anvil", "forge") else "block"
        current = verify("default", default)
        check_new_shell(shells.values(), current)
        shells["default"] = current
        # Return through every opened tab and send fresh input to its original PTY.
        for label in reversed(("initial", *PRESENTATIONS)):
            send("key", "ctrl+Page_Up")
            time.sleep(0.6)
            expected = (launch_mode or "block") if label == "initial" else label
            if verify(f"back-{label}", expected) != shells[label]:
                raise AssertionError(f"previous-tab shortcut did not return to {label}")
            report["returned"].append(label)
        if launch_mode:
            close_window()
            if report["app"] != "aether":
                config = Path(env["XDG_CONFIG_HOME"]) / report["app"] / "config.toml"
                saved = tomllib.loads(config.read_text())["terminal_mode"]
                report["configured_default_after_close"] = saved
                if saved != "block":
                    raise AssertionError(f"launch changed the saved default to {saved!r}")
    if host.poll() is not None:
        raise RuntimeError("workspace host exited during the run")


def run(app, binary, jsh, root, theme, restart=False, split=False, launch_mode=None):
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    report = {
        "app": app,
        "theme": theme or "default",
        "launch_mode": launch_mode,
        "binary_sha256": digest(binary),
        "jsh_sha256": digest(jsh),
        "status": "failed",
        "shells": {},
        "returned": [],
        "restored": {},
        "observations": {},
    }
    try:
        with tempfile.TemporaryDirectory(prefix="tab-modes-") as scratch, ExitStack() as cleanup:
            base = Path(scratch)
            env = {
                "PATH": f"{base}:/usr/bin:/bin",
                "LANG": "C.UTF-8",
                "SHELL": "/bin/bash",
                "JTERM_WORKSPACE_STATE_DIR": str(base / "workspace"),
                "GDK_BACKEND": "x11",
                "WINIT_UNIX_BACKEND": "x11",
                "GTK_A11Y": "none",
                # Keep an auto-started desktop portal from mounting a document
                # filesystem in this throwaway profile during teardown.
                "DBUS_SESSION_BUS_ADDRESS": f"unix:path={base}/no-session-bus",
                "GSETTINGS_BACKEND": "memory",
                "GIO_USE_VFS": "local",
                "GSK_RENDERER": "cairo",
                "LIBGL_ALWAYS_SOFTWARE": "1",
                "LP_NUM_THREADS": "2",
            }
            for key in (
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
                "XDG_RUNTIME_DIR",
            ):
                (base / key).mkdir(mode=0o700)
                env[key] = str(base / key)
            (base / "jsh").symlink_to(jsh)
            sample = base / "mode-check"
            sample.write_text(
                '#!/bin/sh\n'
                'printf "Build  ·  编译完成  ·  src/main.rs:42\\n"\n'
                'printf "\\033[32mPASS\\033[0m  12 tests  ·  0 failures\\n"\n'
                'echo "$PPID" > "$HOME/$1.pty"\ntty >> "$HOME/$1.pty"\n'
            )
            sample.chmod(0o700)
            directory = base / "XDG_CONFIG_HOME" / app
            directory.mkdir()
            if app == "aether":
                env.update(
                    AETHER_STARTUP="block", AETHER_AGENT_WORKSPACE="0", WEBKIT_DISABLE_DMABUF_RENDERER="1"
                )
                if theme:
                    (directory / "appearance.json").write_text(json.dumps({"theme": theme}))
            else:
                config = directory / "config.toml"
                config.write_text(
                    f'shell={json.dumps(str(base / "jsh"))}\nterminal_mode="block"\n'
                    "agent_workspace_enabled=false\n"
                    "eva_companion_enabled=false\nascii_organism_enabled=false\n"
                    + (f"restore_session={str(restart).lower()}\n" if app in ("ember", "frost") else "")
                    + (f'theme="{theme}"\n' if theme else "")
                    + ('app_renderer="glow"\n' if app == "ember" else "")
                )

            def spawn(name, args, **kwargs):
                kwargs.setdefault("stdout", subprocess.DEVNULL)
                with (root / f"{name}.log").open("wb") as log:
                    child = subprocess.Popen(args, env=env, cwd=env["HOME"], stderr=log, **kwargs)
                if name == "app":
                    cleanup.callback(wait_for_shutdown, report["shells"])
                if name == "reopened":
                    cleanup.callback(wait_for_shutdown, report["restored"])
                cleanup.callback(stop, child)
                return child

            exercise(binary, env, spawn, root, report, restart, split, launch_mode)
            if digest(binary) != report["binary_sha256"] or digest(jsh) != report["jsh_sha256"]:
                raise RuntimeError("test binaries changed during the run")
        report["status"] = "passed"
    finally:
        (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    if restart:
        print(f"{app}: {len(report['observations'])} mode checks across a clean restart")
    else:
        print(f"{app}: {len(report['shells'])} independent PTYs, {len(report['returned'])} returns verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", choices=APPS)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--jsh", type=Path, required=True)
    parser.add_argument("--theme", choices=("dark", "light", "dracula"), help="default: fresh profile")
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument("--restart", action="store_true", help="reopen the mixed roster with a new default")
    scenario.add_argument("--launch-mode", choices=PRESENTATIONS, help="pass --mode and --no-restore on launch")
    parser.add_argument("--split", action="store_true", help="also restore and focus both sides of a split")
    args = parser.parse_args()
    if args.split and not args.restart:
        parser.error("--split exercises a restored split, pass --restart")
    os.umask(0o077)
    run(args.app, args.binary.resolve(strict=True), args.jsh.resolve(strict=True), args.output.resolve(),
        args.theme, args.restart, args.split, args.launch_mode)
