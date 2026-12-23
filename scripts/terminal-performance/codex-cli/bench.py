#!/usr/bin/env python3
"""X11 native terminal benchmark with real Codex CLI and a loopback-only provider."""

import argparse
import ctypes as ct
import hashlib
import json
import os
import platform
import random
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
        inputs = [
            piece["text"]
            for x in body["input"]
            if x.get("role") == "user"
            for piece in x["content"]
            if piece.get("type") == "input_text"
        ]
        index = len(self.server.seen)
        self.server.seen.append((at, inputs[-1] if inputs else ""))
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
        self.test(self.d, code, 1, 0)
        self.test(self.d, code, 0, 0)
        self.flush(self.d)
        return ts

    def pixel(self, x, y):
        pix = self.get(self.d, self.root, x, y, 1, 1, 0xFFFFFFFF, 2)
        val = self.sample(pix, 0, 0)
        self.free(pix)
        return val

    def text(self, text, gap):
        """Absolute timing targets avoid drift. Zero means no intentional delay."""
        start = time.monotonic()
        for i, c in enumerate(text):
            if gap:
                dt = start + gap * i / 1000 - time.monotonic()
                if dt > 0:
                    time.sleep(dt)
            self.key(c)
        return round(1000 * (time.monotonic() - start), 3)


def shot():
    return ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")


def locate(r, g):
    a, b = np.asarray(r, dtype=np.int16), np.asarray(g, dtype=np.int16)
    mask = (a[:, :, 0] - a[:, :, 1] > 40) & (b[:, :, 1] - b[:, :, 0] > 35)
    y, x = np.nonzero(mask)
    if len(x) < 100:
        raise ValueError(f"calibration patch has only {len(x)} pixels")
    return int(np.median(x)), int(np.median(y))


def launch(app, binary, home, url, count):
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


RAPID_WAIT_MS = (0, 100, 550)


def explore_rapid_return(x, http, wait_ms, screenshot):
    """An extra burst after all baseline measurements. Never count a retry as the first key."""
    text = "abcdefghijklmnopqrstuv0123456789" * 4
    span = x.text(text, 0)
    end = now()
    if wait_ms:
        time.sleep(wait_ms / 1000)
    first = x.key("\r")
    result = dict(
        delay_ms=wait_ms,
        send_ms=span,
        settle_ms=round((first - end) / 1e6, 3),
        text=text,
        first={"result": "timeout"},
        second={"result": "not_sent"},
    )

    def find(start, deadline):
        while True:
            hit = next(((t, v) for t, v in http.seen if t >= start), None)
            if hit or now() >= deadline:
                return hit
            time.sleep(0.005)

    def response(start, hit):
        if not hit:
            return {"result": "timeout"}
        t, value = hit
        return dict(
            result="exact" if value == text else "mismatch",
            received_text=value,
            enter_to_post_ms=round((t - start) / 1e6, 3),
        )

    hit = find(first, first + 1_800_000_000)
    if hit:
        result["first"] = response(first, hit)
    else:
        image = shot()
        # A request could have arrived while the screenshot was taken.
        late = find(first, now())
        if late:
            result["first"] = response(first, late)
        else:
            second = x.key("\r")
            result["between_enters_ms"] = round((second - first) / 1e6, 3)
            hit = find(second, second + 4_000_000_000)
            prior = next(((t, v) for t, v in http.seen if first <= t < second), None)
            result["first"] = response(first, prior)
            result["second"] = response(second, hit)
        image.save(screenshot)
        result["screenshot"] = screenshot.name
    return result


def run(app, index, count, x, logs, snapshot, rapid):
    bin = binary(app)
    row = dict(
        app=app,
        round=index,
        other_processes_start=overlap(),
        sha256=digest(bin),
        binary=str(bin),
        start_utc=time.strftime("%FT%TZ", time.gmtime()),
    )
    label = f"{index:02}-{app}"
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
            app, bin, home, f"http://127.0.0.1:{http.server_port}/v1", count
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
                before = step()["exec_ns"]

            def request(since, timeout=12):
                # Codex can send an auxiliary request between the startup prompt
                # and the first Return. Never reuse a POST from before the key.
                deadline = time.monotonic() + timeout
                while not any(ts >= since for ts, _ in http.seen):
                    if time.monotonic() > deadline:
                        raise TimeoutError("Codex POST timeout")
                    time.sleep(0.01)
                return next((ts, txt) for ts, txt in http.seen if ts >= since)

            ts, prompt = request(before)
            assert prompt == "benchmark"
            row["codex_ms"] = round((ts - before) / 1e6, 3)
            time.sleep(0.90)
            row["terminal_pss_mib"], row["pss_processes"] = memory(
                proc.pid, data["pid"]
            )
            row["bursts"] = []
            for i, gap in enumerate((5, 0)):
                base = "0123456789abcdefghijklmnopqrstuv"
                text = (base if i == 0 else base[::-1]) * 4
                span = x.text(text, gap)
                sent_at = now()
                time.sleep(1.8)
                if snapshot:
                    shot().save(logs / f"{label}-{gap}ms.png")
                entered = x.key("\r")
                row["bursts"].append(
                    dict(
                        gap_ms=gap,
                        send_ms=span,
                        settle_ms=round((entered - sent_at) / 1e6, 3),
                        sent=len(text),
                        text=text,
                        match=False,
                    )
                )
                ts, prompt = request(entered, 8)
                row["bursts"][-1].update(
                    dict(
                        enter_to_post_ms=round((ts - entered) / 1e6, 3),
                        received=len(prompt),
                        received_text=prompt,
                        match=prompt == text,
                        expected_sha256=hashlib.sha256(text.encode()).hexdigest(),
                        received_sha256=hashlib.sha256(prompt.encode()).hexdigest(),
                    )
                )
                time.sleep(0.65)
            row["status"] = (
                "ok" if all(v["match"] for v in row["bursts"]) else "mismatch"
            )
            if rapid and row["status"] == "ok":
                # Keep the exploratory result independent of all baseline metrics.
                try:
                    row["rapid"] = explore_rapid_return(
                        x,
                        http,
                        RAPID_WAIT_MS[(index - 1) % 3],
                        logs / f"{label}-rapid.png",
                    )
                except Exception as rapid_error:
                    row["rapid_error"] = str(rapid_error)
                    traceback.print_exc()
        except Exception as exc:
            row["status"] = "error"
            row["error"] = str(exc)
            shot().save(logs / f"{label}-error.png")
            traceback.print_exc()
        finally:
            row["other_processes_end"] = overlap()
            row["post_lengths"] = [len(content) for _, content in http.seen]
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
    parser.add_argument(
        "--rapid",
        action="store_true",
        help="Add a separate short-delay Return probe after each completed trial",
    )
    parser.add_argument("apps", nargs="*")
    args = parser.parse_args()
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
                scripts={
                    file: digest(ROOT / file)
                    for file in ("bench.py", "probe.py", "run.sh", "runner.sh")
                },
                settings={
                    "width": 1440,
                    "height": 880,
                    "backend": "X11",
                    "xvfb": "1600x1000x24",
                    "wait_before_enter_ms": 1800,
                    "pulse_gap_ms": 25,
                    "gap_ms": [5, 0],
                    "rapid_wait_ms": RAPID_WAIT_MS if args.rapid else None,
                },
                display=os.environ["DISPLAY"],
                order_seed=731,
            ),
            indent=2,
        )
        + "\n"
    )
    failed = False
    rng = random.Random(731)
    with (out / "raw.jsonl").open("w") as f:
        for i in range(args.rounds):
            order = apps.copy()
            if args.rounds > 1:
                rng.shuffle(order)
            for app in order:
                row = run(app, i + 1, args.count, x, logs, args.snapshot, args.rapid)
                failed |= row["status"] != "ok"
                print(json.dumps(row), file=f, flush=True)
                print(
                    row["round"],
                    row["app"],
                    row["status"],
                    row.get("error", ""),
                    row.get("ready_ms"),
                    row.get("codex_ms"),
                    round(statistics.median(row.get("paint_ms") or [0]), 2),
                    [v["match"] for v in row.get("bursts", [])],
                    [
                        row.get("rapid", {}).get(k, {}).get("result")
                        for k in ("first", "second")
                    ]
                    if args.rapid
                    else "",
                    flush=True,
                )
                time.sleep(0.2)
    raise SystemExit(1 if failed else 0)
