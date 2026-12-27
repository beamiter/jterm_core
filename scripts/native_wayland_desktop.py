"""Private headless Sway session for serial native terminal test drivers.

The drivers launch their own virtual keyboard and pointer with each frontend.
Keep the compositor and session bus alive for the driver, even between apps.
"""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import shutil
import subprocess
import tempfile
import time


SIZE = (1700, 1100)


def check_surface(directory, host, row):
    session = json.loads((directory / "wayland-session.json").read_text())
    if not (session["backend"] == "wayland" and session["compositor"] == "sway"
            and session["xwayland"] is False and str(session["output"]).startswith("HEADLESS-")
            and session["scale"] == 1):
        raise ValueError("missing private headless Wayland session")
    node = json.loads((directory / host / "wayland-surface.json").read_text())
    if not (node["shell"] == "xdg_shell" and node.get("window") is None
            and type(node["pid"]) is int and node["pid"] == row["pid"] > 0
            and type(node["id"]) is int and node["id"] == row["window"] > 0):
        raise ValueError("the native Wayland surface does not match the frontend")
    return session


@contextmanager
def _service(command, env, log):
    with log.open("x") as stream:
        proc = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL,
                                stdout=stream, stderr=stream, start_new_session=True)
        try:
            yield proc
        finally:
            if proc.poll() is None:
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            proc.wait(timeout=5)


def _socket(directory, pattern, process):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{process.args[0]} exited before creating {pattern} (see service log)")
        for path in directory.glob(pattern):
            if path.is_socket():
                return path
        time.sleep(.05)
    raise TimeoutError(f"Timed out waiting for private socket {pattern}")


def _check_display(outputs):
    active = [output for output in outputs if output["active"]]
    if len(active) != 1:
        raise RuntimeError("Expected one active headless Sway output")
    display = active[0]
    width, height = SIZE
    if (not display["name"].startswith("HEADLESS-") or display["scale"] != 1
            or display["rect"] != dict(x=0, y=0, width=width, height=height)):
        raise RuntimeError("Expected a scale-1 headless output at the requested geometry")
    return {"backend": "wayland", "compositor": "sway", "xwayland": False,
            "output": display["name"], "scale": display["scale"], "rect": display["rect"]}


@contextmanager
def session(output: Path, pointer_client: Path, *, repeat_probe=False):
    """Start in an existing evidence directory. Never attach to a caller's seat."""
    if not pointer_client.is_file() or not os.access(pointer_client, os.X_OK):
        raise FileNotFoundError("Provide the executable native-pointer fixture")
    with display_session(output, repeat_probe=repeat_probe):
        yield


def _runtime_mounted(runtime):
    # The private root is always /tmp/jterm-wl-<random> (no mountinfo escapes).
    # Read the mount table without looking up a disappearing FUSE endpoint.
    root = os.fsencode(runtime)
    with open("/proc/self/mountinfo", "rb") as table:
        for line in table:
            target = line.split(maxsplit=5)[4]
            if target == root or target.startswith(root + b"/"):
                return True
    return False


@contextmanager
def _runtime_directory():
    runtime = Path(tempfile.mkdtemp(prefix="jterm-wl-", dir="/tmp"))
    try:
        yield str(runtime)
    finally:
        # D-Bus may exit slightly before its document portal and GVFS
        # unmount. Never recurse into an active mount, even on timeout.
        deadline = time.monotonic() + 5
        while _runtime_mounted(runtime):
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Private Wayland mount is still active under {runtime}")
            time.sleep(.025)
        shutil.rmtree(runtime)


@contextmanager
def display_session(output: Path, *, repeat_probe=False):
    """Own a display and private session bus, including for capture-only tests."""
    config = output.resolve() / "sway.conf"
    with config.open("x") as stream:
        stream.write(f"xwayland disable\noutput * resolution {SIZE[0]}x{SIZE[1]} scale 1\n"
                     "seat seat0 fallback true\ndefault_border none\n")
        # Only the raw PTY hold test needs a short, deterministic delay.
        # Fast repeats can duplicate ordinary wtype taps on a busy compositor.
        if repeat_probe:
            stream.write("input type:keyboard repeat_delay 150\ninput type:keyboard repeat_rate 40\n")
    # The case directory can be too deep for Unix sockets. Pass the display
    # by absolute path because each tested application has its own runtime dir.
    with _runtime_directory() as tmp:
        runtime = Path(tmp)
        env = {key: os.environ[key] for key in
               ("PATH", "LD_LIBRARY_PATH", "VK_DRIVER_FILES", "VK_ICD_FILENAMES") if key in os.environ}
        env.update(HOME=tmp, XDG_RUNTIME_DIR=tmp, XDG_SESSION_TYPE="wayland",
                   LANG="C.UTF-8", GDK_BACKEND="wayland", WINIT_UNIX_BACKEND="wayland",
                   DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/bus")
        bus = ["dbus-daemon", "--session", "--nofork", "--nopidfile",
               "--address=" + env["DBUS_SESSION_BUS_ADDRESS"]]
        with _service(bus, env, output / "dbus.log") as daemon:
            _socket(runtime, "bus", daemon)
            sway_env = dict(env, WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="1",
                            WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
            command = ["sway", "--unsupported-gpu", "-c", str(config)]
            with _service(command, sway_env, output / "sway.log") as sway:
                env["WAYLAND_DISPLAY"] = str(_socket(runtime, "wayland-*", sway))
                env["SWAYSOCK"] = str(_socket(runtime, "sway-ipc.*.sock", sway))
                data = subprocess.check_output(["swaymsg", "-r", "-t", "get_outputs"],
                                               env=env, text=True, timeout=6)
                report = _check_display(json.loads(data))
                report["display"] = env["WAYLAND_DISPLAY"]
                (output / "wayland-session.json").write_text(json.dumps(report, indent=2) + "\n")
                previous = os.environ.copy()
                try:
                    os.environ.clear()
                    os.environ.update(env)
                    yield
                    if sway.poll() is not None or daemon.poll() is not None:
                        raise RuntimeError("Private Wayland session exited during the test")
                finally:
                    os.environ.clear()
                    os.environ.update(previous)
