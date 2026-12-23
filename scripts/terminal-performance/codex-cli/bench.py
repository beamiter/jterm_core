#!/usr/bin/env python3
"""X11 native terminal benchmark with real Codex CLI and a loopback-only provider."""

import argparse
import ctypes as ct
import hashlib
import json
import os
import platform
import shlex
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import traceback
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from time import monotonic_ns as now

import numpy as np
import PIL
import psutil
from PIL import ImageGrab

from protocol import (
    GUARD_MS,
    MODES,
    SCRIPTS,
    SEED,
    TIMEOUT_MS,
    cases,
    cli_args,
    evaluate,
    pause_modes,
    schedule,
    user_request,
)

ROOT = Path(__file__).resolve().parent

APPS = [
    "xterm",
    "xfce4-terminal",
    "alacritty",
    "anvil",
    "forge",
    "ember",
    "frost",
    "aether",
]


def binary(app):
    key = app.upper().replace("-", "_") + "_BIN"
    path = os.environ.get(key) or shutil.which(app)
    if not path and app == "aether":
        path = shutil.which("tauri-terminal-lab")
    if not path or not Path(path).is_file() or not os.access(path, os.X_OK):
        raise SystemExit(f"Set {key} to an executable path for {app}")
    return Path(path).resolve()


def digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


class HTTP(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        raw = b'{"object":"list","data":[{"id":"bench-local","object":"model","created":0,"owned_by":"benchmark"}]}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        if self.path != "/v1/responses":
            return self.send_error(404)
        n = int(self.headers.get("Content-Length", "0"))
        if not 0 < n < 1024 * 1024:
            return self.send_error(413)
        data = self.rfile.read(n)
        at = now()
        body = json.loads(data)
        index = len(self.server.seen)
        self.server.seen.append(user_request(body, at))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def emit(kind, **fields):
            d = json.dumps({"type": kind, **fields})
            self.wfile.write(f"event: {kind}\ndata: {d}\n\n".encode())

        def message(text):
            return dict(
                id=f"msg{index}",
                type="message",
                role="assistant",
                phase="final_answer",
                content=[dict(type="output_text", text=text)],
            )

        reply = "Bench ready.\n\n" + "\n".join(
            f"Line {i:02} / terminal input sample" for i in range(1, 9)
        )
        emit("response.created", response={"id": f"resp{index}"})
        emit("response.output_item.added", item=message(""))
        emit("response.output_text.delta", delta=reply)
        emit("response.output_item.done", item=message(reply))
        emit(
            "response.completed",
            response=dict(
                id=f"resp{index}",
                end_turn=True,
                usage=dict(
                    input_tokens=1,
                    input_tokens_details=None,
                    output_tokens=1,
                    output_tokens_details=None,
                    total_tokens=2,
                ),
            ),
        )
        self.wfile.flush()


class X:
    def __init__(self):
        self.lib = ct.CDLL("libX11.so.6")
        self.xt = ct.CDLL("libXtst.so.6")
        p, l, i = ct.c_void_p, ct.c_ulong, ct.c_int

        def reg(lib, name, args, ret):
            f = getattr(lib, name)
            f.argtypes = args
            f.restype = ret
            return f

        self.d = reg(self.lib, "XOpenDisplay", [ct.c_char_p], p)(None)
        assert self.d
        self.returns = []
        self.root = reg(self.lib, "XDefaultRootWindow", [p], l)(self.d)
        kc = reg(self.lib, "XKeysymToKeycode", [p, l], ct.c_ubyte)
        self.codes = {
            c: kc(self.d, ord(c)) for c in "abcdefghijklmnopqrstuvwxyz0123456789"
        }
        self.codes["\r"] = kc(self.d, 0xFF0D)
        self.test = reg(self.xt, "XTestFakeKeyEvent", [p, ct.c_uint, i, l], i)
        self.flush = reg(self.lib, "XFlush", [p], i)
        self.get = reg(
            self.lib, "XGetImage", [p, l, i, i, ct.c_uint, ct.c_uint, l, i], p
        )
        self.sample = reg(self.lib, "XGetPixel", [p, i, i], l)
        self.free = reg(self.lib, "XDestroyImage", [p], i)

    def key(self, c):
        code = self.codes[c]
        ts = now()
        if not self.test(self.d, code, 1, 0) or not self.test(self.d, code, 0, 0):
            raise RuntimeError("XTest key injection failed")
        self.flush(self.d)
        if c == "\r":
            self.returns.append(ts)
        return ts

    def pixel(self, x, y):
        pix = self.get(self.d, self.root, x, y, 1, 1, 0xFFFFFFFF, 2)
        val = self.sample(pix, 0, 0)
        self.free(pix)
        return val

    def text(self, text, gap):
        """Absolute timing targets avoid drift. Zero means no intentional delay."""
        start = now()
        for i, c in enumerate(text):
            if gap:
                remaining = start + gap * i * 1_000_000 - now()
                if remaining > 0:
                    time.sleep(remaining / 1e9)
            self.key(c)
        # Measure the pause after the last XFlush, independent of send drift.
        return start, now()


def shot():
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")


def locate(r, g):
    a, b = np.asarray(r, dtype=np.int16), np.asarray(g, dtype=np.int16)
    mask = (a[:, :, 0] - a[:, :, 1] > 40) & (b[:, :, 1] - b[:, :, 0] > 35)
    y, x = np.nonzero(mask)
    if len(x) < 100:
        raise ValueError(f"calibration patch has only {len(x)} pixels")
    return int(np.median(x)), int(np.median(y))


def launch(app, binary, home, url, count, mode):
    """Create a private profile and a PTY child. Only local test settings are inherited."""
    for n in [
        "home",
        "config",
        "data",
        "state",
        "cache",
        "runtime",
        "work",
        "codex-home",
    ]:
        (home / n).mkdir(mode=0o700)
    env = {
        k: os.environ[k]
        for k in (
            "PATH",
            "LD_LIBRARY_PATH",
            "DISPLAY",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
            "VK_DRIVER_FILES",
        )
        if k in os.environ
    }
    for k in ("config", "data", "state", "cache", "runtime"):
        env["XDG_" + k.upper() + ("_DIR" if k == "runtime" else "_HOME")] = str(
            home / k
        )
    script = home / "probe-shell"

    script.write_text(
        "#!/bin/sh\nexec "
        + shlex.join(
            [
                sys.executable,
                "-S",
                str(ROOT / "probe.py"),
                str(home),
                str(CODEX),
                str(count),
                *cli_args(mode),
            ]
        )
        + "\n"
    )
    script.chmod(0o700)
    (home / "codex-home/config.toml").write_text(f'''model="bench-local"
model_provider="offline"
approval_policy="never"
sandbox_mode="read-only"
web_search="disabled"
check_for_update_on_startup=false
[analytics]
enabled=false
[feedback]
enabled=false
[model_providers.offline]
name="Local terminal benchmark"
base_url="{url}"
wire_api="responses"
requires_openai_auth=false
supports_websockets=false
request_max_retries=0
stream_max_retries=0
[tui]
animations=false
alternate_screen="always"
auto_recap=false
notifications=false
''')
    env.update(
        USER="Test",
        HOME=str(home / "home"),
        LANG="C.UTF-8",
        TERM="xterm-256color",
        SHELL="/bin/sh",
        GDK_BACKEND="x11",
        XDG_SESSION_TYPE="x11",
        GTK_A11Y="none",
        NO_AT_BRIDGE="1",
        GSETTINGS_BACKEND="memory",
        GTK_USE_PORTAL="0",
        GTK_IM_MODULE="simple",
        WINIT_X11_SCALE_FACTOR="1",
        LIBGL_ALWAYS_SOFTWARE="1",
        LP_NUM_THREADS="2",
        WGPU_BACKEND="vulkan",
        GSK_RENDERER="cairo",
        RUST_LOG="warn",
        CODEX_HOME=str(home / "codex-home"),
        JTERM_WORKSPACE_STATE_DIR=str(home / "workspace"),
    )
    command = [str(binary)]
    if app == "xterm":
        command += [
            "-fa",
            "DejaVu Sans Mono",
            "-fs",
            "11",
            "-geometry",
            "128x40+0+0",
            "-e",
            str(script),
        ]
    elif app == "xfce4-terminal":
        command += [
            "--disable-server",
            "--font=DejaVu Sans Mono 11",
            "--geometry=128x40+0+0",
            "-x",
            str(script),
        ]
    elif app == "alacritty":
        command += [
            "-o",
            'font.normal.family="DejaVu Sans Mono"',
            "-o",
            "font.size=11.0",
            "-e",
            str(script),
        ]
    elif app == "aether":
        command += ["--terminal"]
        cfg = home / "config/aether"
        cfg.mkdir(mode=0o700)
        settings = {
            "theme": "aether-default",
            "preferences": {
                "font_family": "monospace",
                "font_size": 15,
                "local_shell": str(script),
                "scrollback_rows": 5000,
            },
        }
        (cfg / "appearance.json").write_text(json.dumps(settings))
        (cfg / "appearance.json").chmod(0o600)
    else:
        env["SHELL"] = env[app.upper() + "_SHELL"] = str(script)
        folder = home / "config" / app
        folder.mkdir()
        text = f"""shell = {json.dumps(str(script))}
terminal_mode = "shell"
show_welcome_on_startup = false
jsh_update_check = "never"
agent_workspace_enabled = false
ascii_organism_enabled = false
eva_companion_enabled = false
font = "DejaVu Sans Mono 11"
font_scale = 1.0
"""
        if app == "ember":
            text += 'app_renderer = "wgpu"\ngpu_rendering = true\n'
        (folder / "config.toml").write_text(text)
        if app in ("anvil", "forge"):
            command += ["--no-restore"]
    return env, command


def xdo(*args):
    return subprocess.run(
        ["xdotool", *map(str, args)], capture_output=True, timeout=3, text=True
    ).stdout.strip()


def getwin(p):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if p.poll() is not None:
            raise RuntimeError("terminal exited before the window opened")
        wins = xdo("search", "--onlyvisible", "--pid", p.pid).split()
        if wins:
            return wins[-1]
        time.sleep(0.025)
    raise TimeoutError("No X11 window")


def memory(pid, exclude):
    procs = psutil.Process(pid)
    omit = set()
    try:
        proc = psutil.Process(exclude)
        omit = {exclude, *[p.pid for p in proc.children(recursive=True)]}
    except psutil.Error:
        pass
    parts = []
    for p in [procs, *procs.children(recursive=True)]:
        if p.pid in omit:
            continue
        try:
            parts.append({"name": p.name(), "pss": p.memory_full_info().pss})
        except psutil.NoSuchProcess:
            continue
    return round(sum(part["pss"] for part in parts) / 1048576, 2), parts


def cleanup(p):
    ps = psutil.Process(p.pid)
    children = ps.children(recursive=True)
    for item in children + [ps]:
        try:
            item.terminate()
        except psutil.NoSuchProcess:
            pass
    try:
        p.wait(timeout=1)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait(timeout=2)
    for item in children:
        try:
            if item.is_running():
                item.kill()
        except psutil.NoSuchProcess:
            pass


def overlap():
    # Ignore zombies, which have no execution context.
    other = [
        p.info["name"]
        for p in psutil.process_iter(["name", "status"])
        if p.info["status"] != psutil.STATUS_ZOMBIE
    ]
    return {
        "rustc": other.count("rustc"),
        "cargo": other.count("cargo"),
        "Xvfb": other.count("Xvfb"),
    }


def submit(x, requests, gap, pause, text):
    """One Enter, even on failure. Observe unconditionally for duplicates."""
    start, flushed = x.text(text, gap)
    if pause:
        time.sleep(pause / 1000)
    enter = x.key("\r")
    deadline = enter + TIMEOUT_MS * 1_000_000
    while True:
        first = next((p for p in requests if p["ns"] >= enter), None)
        if first:
            # Keep watching even if the first response missed its deadline.
            end = first["ns"] + GUARD_MS * 1_000_000
        else:
            end = deadline
        left = end - now()
        if left <= 0:
            break
        time.sleep(min(0.01, left / 1e9))
    attempt = dict(
        gap_ms=gap,
        pause_ms=pause,
        sent=len(text),
        text=text,
        start_ns=start,
        flushed_ns=flushed,
        enter_ns=enter,
        stop_ns=now(),
        send_ms=round((flushed - start) / 1e6, 3),
        settle_ms=round((enter - flushed) / 1e6, 3),
    )
    attempt.update(evaluate(attempt, requests))
    return attempt


def run(app, index, count, x, logs, snapshot, mode):
    bin = binary(app)
    row = dict(
        app=app,
        round=index,
        mode=mode,
        other_processes_start=overlap(),
        sha256=digest(bin),
        binary=str(bin),
        start_utc=time.strftime("%FT%TZ", time.gmtime()),
    )
    label = f"{index:02}-{app}-{mode}"
    x.returns.clear()
    http = HTTPServer(("127.0.0.1", 0), HTTP)
    http.seen = []
    threading.Thread(
        target=http.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
    ).start()
    with tempfile.TemporaryDirectory(
        prefix="tbench-", dir=os.environ.get("BENCH_WORKDIR", "/tmp")
    ) as d:
        home = Path(d)
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(home / "probe.sock"))
        listener.listen()
        listener.settimeout(25)
        env, command = launch(
            app, bin, home, f"http://127.0.0.1:{http.server_port}/v1", count, mode
        )
        log = (logs / f"{label}.log").open("wb")
        proc = None
        try:
            start = now()
            proc = subprocess.Popen(
                command,
                env=env,
                cwd=home / "work",
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
            win = getwin(proc)
            xdo("windowfocus", "--sync", win)
            xdo("windowsize", win, "1440", "880")
            xdo("mousemove", "1530", "940")
            c, _ = listener.accept()
            with c:
                c.settimeout(8)
                stream = c.makefile("rb")

                def read():
                    return json.loads(stream.readline())

                def step():
                    c.sendall(b"!")
                    return read()

                data = read()
                row["term"] = data["term"]
                row["ready_ms"] = round((data["ready_ns"] - start) / 1e6, 3)
                time.sleep(0.65)
                step()
                geo = dict(
                    line.split("=", 1)
                    for line in xdo("getwindowgeometry", "--shell", win).splitlines()
                )
                row["geometry"] = [int(geo["WIDTH"]), int(geo["HEIGHT"])]

                def colour(idx):
                    deadline = time.monotonic() + 18
                    while time.monotonic() < deadline:
                        time.sleep(0.075)
                        im = shot()
                        a = np.asarray(im, dtype=np.int16)[::4, ::4]
                        if (
                            np.count_nonzero(a[:, :, idx] - a[:, :, 1 - idx] > 105)
                            > 175
                        ):
                            return im
                    raise ValueError(f"calibration colour {idx} missing")

                red = colour(0)
                step()
                green = colour(1)
                point = locate(red, green)

                def rgb(im):
                    r, g, b = im.getpixel(point)
                    return (r << 16) | (g << 8) | b

                colours = [rgb(red), rgb(green)]
                row["point"] = point
                row["colours"] = colours
                row["grid"] = step()["grid"]
                colour(0)
                time.sleep(0.05)
                assert x.pixel(*point) == colours[0], "unstable marker"
                row["pty_ms"] = []
                row["paint_ms"] = []
                for i in range(count):
                    time.sleep(0.025)
                    t = x.key("a")
                    reply = read()
                    if reply["key"] != "61":
                        raise ValueError("unexpected key " + reply["key"])
                    row["pty_ms"].append(round((reply["pty_ns"] - t) / 1e6, 3))
                    while x.pixel(*point) != colours[(i + 1) % 2]:
                        if now() - t > 5_000_000_000:
                            raise TimeoutError(f"paint {i}")
                        time.sleep(0.0005)
                    row["paint_ms"].append(round((now() - t) / 1e6, 3))
                execution = step()
                row["cli_args"] = execution["cli_args"]
                row["exec_ns"] = execution["exec_ns"]

            deadline = now() + 30_000_000_000
            while not http.seen:
                if now() > deadline:
                    raise TimeoutError("No initial Codex request")
                time.sleep(0.01)
            first = http.seen[0]
            if first["text"] != "benchmark":
                raise ValueError("Unexpected initial Codex prompt")
            row["codex_ms"] = round((first["ns"] - row["exec_ns"]) / 1e6, 3)
            time.sleep(0.90)
            row["terminal_pss_mib"], row["pss_processes"] = memory(
                proc.pid, data["pid"]
            )
            row["bursts"] = []
            for gap, pause, text in cases(mode):
                trial = submit(x, http.seen, gap, pause, text)
                row["bursts"].append(trial)
                if not trial["match"]:
                    # A second payload could change an unsent draft.
                    break
            row["status"] = "ok" if trial["match"] else trial["result"]
            if snapshot or row["status"] != "ok":
                shot().save(logs / f"{label}.png")
        except Exception as exc:
            row["status"] = "error"
            row["error"] = str(exc)
            shot().save(logs / f"{label}-error.png")
            traceback.print_exc()
        finally:
            row["other_processes_end"] = overlap()
            row["enters_ns"] = x.returns.copy()
            row["requests"] = list(http.seen)
            row["wall_s"] = round((now() - start) / 1e9, 3)
            if proc:
                try:
                    cleanup(proc)
                except psutil.NoSuchProcess:
                    pass
            for child in psutil.Process().children(recursive=True):
                try:
                    child.kill()
                except psutil.NoSuchProcess:
                    pass
            limit = time.monotonic() + 1
            while time.monotonic() < limit:
                try:
                    if os.waitpid(-1, os.WNOHANG)[0] == 0:
                        time.sleep(0.01)
                except ChildProcessError:
                    break
            listener.close()
            log.close()
            http.shutdown()
            http.server_close()
    return row


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--count", type=int, default=20)
    parser.add_argument("--snapshot", action="store_true")
    pick = parser.add_mutually_exclusive_group()
    pick.add_argument(
        "--modes", default="standard", help="Comma-separated standard,immediate,fast"
    )
    pick.add_argument(
        "--rapid",
        action="store_true",
        help="Run all three modes in separate fresh windows",
    )
    pick.add_argument(
        "--pauses-ms",
        type=pause_modes,
        metavar="MS,...",
        help="Isolate default CLI submissions at these post-flush pauses",
    )
    parser.add_argument("apps", nargs="*")
    args = parser.parse_args()
    modes = list(MODES) if args.rapid else args.modes.split(",")
    if len(set(modes)) != len(modes) or set(modes) - set(MODES):
        parser.error("Each of standard,immediate,fast may be selected once")
    if args.pauses_ms:
        modes = args.pauses_ms
    if not os.environ.get("BENCH_XVFB"):
        parser.error("Use bash run.sh to start an isolated Xvfb session.")
    if args.count < 1 or args.rounds < 1:
        parser.error("Sample counts must be positive.")
    if set(args.apps) - set(APPS) or len(args.apps) != len(set(args.apps)):
        parser.error("Use each app at most once from " + ", ".join(APPS))
    CODEX = binary("codex")
    for name in args.apps or APPS:
        binary(name)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    logs = out / "logs"
    logs.mkdir()
    apps = args.apps or APPS
    # Reap any short-lived detached helpers in this isolated run.
    if ct.CDLL(None).prctl(36, 1, 0, 0, 0) != 0:
        raise RuntimeError("PR_SET_CHILD_SUBREAPER failed")
    x = X()

    def cgroup_file(name):
        f = Path("/sys/fs/cgroup") / name
        return f.read_text().strip() if f.exists() else None

    def version(app):
        if app in APPS[:3]:
            return subprocess.check_output(
                [binary(app), "-version" if app == "xterm" else "--version"],
                text=True,
                stderr=subprocess.STDOUT,
            ).splitlines()[0]

        cargo = (
            Path(os.environ.get("BENCH_SOURCE_ROOT", ROOT.parent))
            / app
            / ("src-tauri/Cargo.toml" if app == "aether" else "Cargo.toml")
        )
        return (
            tomllib.loads(cargo.read_text())["package"]["version"]
            if cargo.is_file()
            else None
        )

    (out / "meta.json").write_text(
        json.dumps(
            dict(
                apps=apps,
                modes=modes,
                format_version=2,
                rounds=args.rounds,
                count=args.count,
                codex_version=subprocess.check_output(
                    [CODEX, "--version"], text=True
                ).strip(),
                codex_sha256=digest(CODEX),
                platform=platform.platform(),
                python=platform.python_version(),
                cpu_max=cgroup_file("cpu.max"),
                memory_max=cgroup_file("memory.max"),
                cpu=next(
                    (
                        line.split(":")[-1].strip()
                        for line in Path("/proc/cpuinfo").read_text().splitlines()
                        if line.startswith("model name")
                    ),
                    None,
                ),
                os=platform.freedesktop_os_release().get("PRETTY_NAME"),
                package_versions=dict(
                    numpy=np.__version__,
                    psutil=psutil.__version__,
                    pillow=PIL.__version__,
                ),
                frontend_version={a: version(a) for a in apps},
                scripts={file: digest(ROOT / file) for file in SCRIPTS},
                settings={
                    "width": 1440,
                    "height": 880,
                    "backend": "X11",
                    "xvfb": "1600x1000x24",
                    "initial_request_timeout_ms": 30000,
                    "cases": {
                        mode: [
                            {"gap_ms": gap, "pause_ms": wait, "length": len(text)}
                            for gap, wait, text in cases(mode)
                        ]
                        for mode in modes
                    },
                    "pulse_gap_ms": 25,
                    "request_timeout_ms": TIMEOUT_MS,
                    "duplicate_guard_ms": GUARD_MS,
                    "pulse_mode": "standard",
                    "cli_args": {mode: cli_args(mode) for mode in modes},
                },
                display=os.environ["DISPLAY"],
                order_seed=SEED,
            ),
            indent=2,
        )
        + "\n"
    )
    failed = False
    with (out / "raw.jsonl").open("w") as f:
        for app, index, mode in schedule(apps, modes, args.rounds):
            count = args.count if mode == "standard" else 0
            row = run(app, index, count, x, logs, args.snapshot, mode)
            failed |= row["status"] != "ok"
            print(json.dumps(row), file=f, flush=True)
            print(
                index,
                app,
                mode,
                row["status"],
                row.get("error", ""),
                "paint",
                statistics.median(row["paint_ms"]) if row.get("paint_ms") else "-",
                [(b["result"], b["enter_to_post_ms"]) for b in row.get("bursts", [])],
                flush=True,
            )
            time.sleep(0.1)
    raise SystemExit(1 if failed else 0)
