#!/usr/bin/env python3
"""Drive the same one-off tab actions in a private X11 session for each frontend."""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from native_keyboard import PRESENTATIONS, digest, private_x11, wait_for

APPS = ("aether", "anvil", "forge", "ember", "frost")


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


def exercise(binary, env, spawn, root, report):
    xdo = private_x11(env, spawn, "1440x1000x24")
    wm = spawn("wm", ["openbox"])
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
    app = spawn("app", [binary])
    windows = wait_for(
        app,
        "mapped window",
        lambda: xdo("search", "--onlyvisible", "--pid", str(app.pid), check=False),
        timeout=30,
    )
    window = windows.splitlines()[-1]
    xdo("windowsize", window, "1320", "800")
    xdo("windowactivate", "--sync", window)
    xdo("mousemove", "1420", "960")  # keep path-preview tooltips outside the window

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

    shells = report["shells"]
    time.sleep(2)  # the first mapped frame can precede PTY startup
    shells["initial"] = witness("initial")
    for mode in (*PRESENTATIONS, "default"):
        if mode == "default":
            send("key", "ctrl+shift+t")
        else:
            send("key", "ctrl+shift+p")
            time.sleep(0.5)
            send("type", "--delay", "35", f"New {mode.title()} tab")
            time.sleep(0.5)
            send("key", "Return")
        time.sleep(1)
        current = witness(mode)
        check_new_shell(shells.values(), current)
        shells[mode] = current
    # Return through every opened tab and send fresh input to its original PTY.
    for label in reversed(("initial", *PRESENTATIONS)):
        send("key", "ctrl+Page_Up")
        time.sleep(0.6)
        if witness(f"back-{label}") != shells[label]:
            raise AssertionError(f"previous-tab shortcut did not return to {label}")
        report["returned"].append(label)
    if host.poll() is not None:
        raise RuntimeError("workspace host exited during the run")


def run(app, binary, jsh, root, theme):
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    report = {
        "app": app,
        "theme": theme or "default",
        "binary_sha256": digest(binary),
        "jsh_sha256": digest(jsh),
        "status": "failed",
        "shells": {},
        "returned": [],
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
                    + ("restore_session=false\n" if app in ("ember", "frost") else "")
                    + (f'theme="{theme}"\n' if theme else "")
                    + ('app_renderer="glow"\n' if app == "ember" else "")
                )

            def spawn(name, args, **kwargs):
                kwargs.setdefault("stdout", subprocess.DEVNULL)
                with (root / f"{name}.log").open("wb") as log:
                    child = subprocess.Popen(args, env=env, cwd=env["HOME"], stderr=log, **kwargs)
                if name == "app":
                    cleanup.callback(wait_for_shutdown, report["shells"])
                cleanup.callback(stop, child)
                return child

            exercise(binary, env, spawn, root, report)
            if digest(binary) != report["binary_sha256"] or digest(jsh) != report["jsh_sha256"]:
                raise RuntimeError("test binaries changed during the run")
        report["status"] = "passed"
    finally:
        (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"{app}: {len(report['shells'])} independent PTYs, {len(report['returned'])} returns verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", choices=APPS)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--jsh", type=Path, required=True)
    parser.add_argument("--theme", choices=("dark", "light", "dracula"), help="default: fresh profile")
    args = parser.parse_args()
    os.umask(0o077)
    run(args.app, args.binary.resolve(strict=True), args.jsh.resolve(strict=True), args.output.resolve(), args.theme)
