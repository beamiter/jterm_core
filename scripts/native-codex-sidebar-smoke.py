#!/usr/bin/env python3
"""Check real Codex CLI sidebar pixels in five native terminal frontends.

Run inside a private Xvfb session, or use --backend wayland on a private
Sway compositor without Xwayland. Pass frontend binaries as NAME=PATH. The
Responses fixture uses loopback and a throwaway Codex profile. The frontend
supplies its normal PTY identity. Clipboard tests (--open-files, --enter-files,
--cold-edit-files, --collection, --merge-excerpts and --image-clipboard)
start their own private Xvfb desktop by default. With --backend wayland,
--enter-files, --cold-edit-files, --collection and --merge-excerpts start
their own headless Sway session with a native clipboard, keyboard and pointer.
--sandbox-hover also checks the pointer over and beside visible Codex artifact
links on a private Xvfb display. It requires python-xlib and XFIXES.
--html-preview opens the real embedded WebKitGTK helper from the source
reader on private Xvfb or Sway and checks rendered pixels before and after a save.
"""

import argparse
import base64
from contextlib import ExitStack, contextmanager, nullcontext
import ctypes
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import random
import re
import select
import shlex
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time

from PIL import Image, ImageChops, ImageDraw


APPS = {"aether", "anvil", "ember", "forge", "frost"}
GTK_APPS = {"anvil", "forge"}
COLORS = ((233, 19, 93), (24, 207, 87), (20, 98, 232), (249, 196, 18))
SECOND_COLORS = ((111, 222, 41), (43, 211, 198), (228, 73, 19), (103, 35, 223))
MARKS = ((67, 233, 143), (232, 113, 28))
MARK_CELLS = ((2, 2), (20, 30))
PRIMARY_COLOR = (186, 80, 166)
SECOND_PRIMARY_COLOR = (201, 72, 130)
PRIMARY_INPUT = "primary-handoff-73961"
COLD_EDIT_PROMPT = "e continued in the original session 73961"
COLD_EDIT_VISIBLE_MARKER = "CITRUS ORCHARD VERIFIED"
COLLECTION_DIGITS = "0123456789"
WINDOW_SIZE = (1356, 850)
LARGE_IMAGE_SIZE = (2560, 1600)
SPLIT_SIZE = (2400, 1000)
SPLIT_RESIZED = (2200, 1000)
STACKED_SIZE = (1550, 1680)
STACKED_RESIZED = (1370, 1460)
SESSION_ENV = ("CODEX_HOME", "HOME", "PATH", "NO_PROXY", "no_proxy")
LINK = "OPEN-TEST-PREVIEW"
SECOND_LINK = "OPEN-SECOND-PREVIEW"
CUP = rb"\x1b\[(\d+);(\d+)H"
ALT_SCREEN = b"\x1b[?1049h"
LEAVE_ALT_SCREEN = b"\x1b[?1049l"
LINK_POSITION = re.compile(CUP + rb"[^H\n]{0,90}" + LINK.encode())
SECOND_POSITION = re.compile(CUP + rb"[^H\n]{0,90}" + SECOND_LINK.encode())
KITTY_UPLOAD = rb"\x1b_Ga=T,t=d,f=100,c=(\d+),r=(\d+),q=2,i=(\d+),m="
UPLOAD = re.compile(CUP + KITTY_UPLOAD + rb"1,C=1;")
# A resized PNG can fit a single packet, even for a large source image.
PLACED_UPLOAD = re.compile(CUP + KITTY_UPLOAD + rb"[01],C=1;")
MOVE = re.compile(
    CUP + rb"\x1b_Ga=d,d=i,i=(\d+),q=2;\x1b\\"
    rb"\x1b_Ga=p,i=\3,c=(\d+),r=(\d+),C=1,q=2;"
)
CONTINUATION = re.compile(rb"\x1b_Gm=0(?:,q=2)?;[^\x1b]*\x1b\\")
DELETE_IMAGE = re.compile(rb"\x1b_Ga=d,d=I,i=(\d+),q=2;")
KITTY_ESCAPE = re.compile(rb"\x1b\[27(?:;[0-9:]+)?u")
UNAVAILABLE = re.compile(
    rb"Image(?: |\x1b\[\d+;\d+H)preview(?: |\x1b\[\d+;\d+H)unavailable"
)


def load_fixture(path):
    spec = importlib.util.spec_from_file_location("responses_fixture", path)
    module = importlib.util.module_from_spec(spec)
    # A family smoke run should leave the sibling checkout untouched.
    previous = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


def is_cold_edit_followup(base, body):
    """Only accept the exact disposable second-turn prompt, never arbitrary text."""
    if (not isinstance(body, dict) or body.get("model") != base.MODEL
            or body.get("stream") is not True or not isinstance(body.get("input"), list)):
        return False
    prompts = []
    contexts = 0
    for item in body["input"]:
        if not isinstance(item, dict) or item.get("role") != "user":
            continue
        content = item.get("content")
        if (item.get("type") != "message" or not isinstance(content, list)
                or len(content) != 1 or not isinstance(content[0], dict)
                or content[0].get("type") != "input_text"):
            return False
        value = content[0].get("text")
        if (isinstance(value, str) and value.startswith("<environment_context>")
                and value.endswith("</environment_context>")):
            contexts += 1
        else:
            prompts.append(value)
    previous = body.get("previous_response_id")
    return (contexts <= 2
            and previous in (None, "resp-sidebar")
            and (prompts == [base.PROMPT, COLD_EDIT_PROMPT]
                 or (previous == "resp-sidebar" and prompts == [COLD_EDIT_PROMPT])))


def preview_response(base, image, second=None, *, inline=False, files=False, sandbox=None,
                     cold_edit=False, merge=False, html_preview=False, cold_edit_visible=False):
    class SidebarHandler(base.Handler):
        def do_POST(self):
            fixture = self.server.fixture
            if not cold_edit or not fixture.claimed:
                return super().do_POST()
            # Existing one-turn requests remain unchanged. Admit one bounded
            # exact synthetic continuation in the opt-in cold chooser case.
            if self.path != "/v1/responses":
                self.send_error(404)
                return
            if getattr(fixture, "cold_edit_claimed", False):
                self.send_error(409)
                return
            lengths = self.headers.get_all("Content-Length", [])
            if (len(lengths) != 1 or not lengths[0].isascii() or not lengths[0].isdecimal()
                    or len(lengths[0]) > 6 or self.headers.get("Transfer-Encoding")):
                self.send_error(411)
                return
            length = int(lengths[0])
            if not 0 < length <= base.MAX_REQUEST:
                self.send_error(413)
                return
            try:
                data = self.rfile.read(length)
                if len(data) != length or not is_cold_edit_followup(base, json.loads(data)):
                    self.send_error(400)
                    return
            except (ValueError, RecursionError, socket.timeout):
                self.send_error(400)
                return
            fixture.cold_edit_claimed = True
            fixture.record("cold-edit-prompt-received")
            try:
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.end_headers()
                def emit(kind, **fields):
                    self.wfile.write(base.sse(kind, **fields))
                    self.wfile.flush()
                answer = "Continuation accepted in the same Codex session."
                if cold_edit_visible:
                    answer += "\n\n" + COLD_EDIT_VISIBLE_MARKER
                emit("response.created", response={"id": "resp-cold-edit"})
                emit("response.output_item.added", item=base.message("") | {"id": "msg-cold-edit"})
                emit("response.output_text.delta", delta=answer)
                emit("response.output_item.done", item=base.message(answer) | {"id": "msg-cold-edit"})
                emit("response.completed", response={
                    "id": "resp-cold-edit", "end_turn": True,
                    "usage": {"input_tokens": 1, "input_tokens_details": None,
                              "output_tokens": 1, "output_tokens_details": None, "total_tokens": 2},
                })
                fixture.record("cold-edit-completed-flushed")
            except OSError:
                fixture.record("client-disconnected")


        def stream(self, fixture):
            def emit(kind, **fields):
                self.wfile.write(base.sse(kind, **fields))
                self.wfile.flush()

            body = f"[{LINK}]({image})"
            if inline:
                body = f"### New interface\n\n!{body}\n\n- Caption following the preview"
            if merge:
                body += ("\n\nCollect lines 42–45."
                         "\n\nThen collect lines 46–49 from the same source."
                         "\n\nMerge the two ranges locally."
                         f"\n\n[{SECOND_LINK}]({second})")
            elif html_preview:
                body += ("\n\nRead the HTML source in the sidebar."
                         "\n\nOpen the local page in a preview window."
                         "\n\nCheck the stylesheet after saving it."
                         f"\n\n[{SECOND_LINK}]({second})")
            elif files:
                body += ("\n\nOpen the Rust source in Vim."
                         "\n\nQuit Vim to return to this session."
                         "\n\nThen open the TSX file with the desktop viewer."
                         f"\n\n[{SECOND_LINK}]({second})")
            elif second is not None:
                body += ("\n\nThe first image shows the original palette."
                         "\n\nThe next image has a different size."
                         "\n\nClick its link to open it in another tab."
                         f"\n\n[{SECOND_LINK}]({second})")
            if sandbox:
                body = "\n\n".join(
                    f"[{title}](sandbox:{str(path).replace(' ', '%20')})"
                    for title, path in sandbox
                )
            emit("response.created", response={"id": "resp-sidebar"})
            emit("response.output_item.added", item=base.message(""))
            emit("response.output_text.delta", delta=body)
            emit("response.output_item.done", item=base.message(body))
            emit("response.completed", response={
                "id": "resp-sidebar", "end_turn": True,
                "usage": {"input_tokens": 1, "input_tokens_details": None,
                          "output_tokens": 1, "output_tokens_details": None, "total_tokens": 2},
            })
            fixture.record("response-completed-flushed")

    return SidebarHandler


def wait_for(read, name, app=None, timeout=22):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if app is not None and app.poll() is not None:
            raise RuntimeError(f"Frontend exited with status {app.returncode} before {name}")
        if result := read():
            return result
        time.sleep(.05)
    raise TimeoutError(f"Timed out waiting for {name}")


def shell(output, cli, primary_color):
    wait_for((output / "calibrate").is_file, "calibration request")
    sys.stdout.write("\033[?1049h\033[2J")
    for (row, col), (r, g, b) in zip(MARK_CELLS, MARKS):
        sys.stdout.write(f"\033[{row};{col}H\033[48;2;{r};{g};{b}m \033[0m")
    # Keep the caret glow out of the color samples on the WebKit canvas.
    sys.stdout.write("\033[H")
    sys.stdout.flush()
    (output / "calibrated").touch()
    wait_for((output / "calibration-seen").is_file, "primary screen fixture request")
    r, g, b = primary_color
    # Paint this once, before Codex enters its alternate screen. A primary
    # marker repainted after exit would mask a lost-screen regression.
    sys.stdout.write(f"\033[?1049l\033[2J\033[5;3H\033[48;2;{r};{g};{b}m./sidebar-colors.png\033[0m\033[8;1H")
    sys.stdout.flush()
    wait_for((output / "go").is_file, "Codex launch request")
    size = os.get_terminal_size()
    identity = dict(term=os.environ.get("TERM"), program=os.environ.get("TERM_PROGRAM"),
                    columns=size.columns, rows=size.lines)
    (output / "pty-device.txt").write_text(os.ttyname(sys.stdin.fileno()))
    (output / "terminal.json").write_text(json.dumps(identity))
    os.chdir(output / "work")
    os.environ["SHELL"] = "/bin/sh"
    follow = shlex.join([sys.executable, str(Path(__file__).resolve()), "--primary-input", str(output)])
    # Keep the terminal-facing foreground executable in place so the smoke
    # uses the same mouse and keyboard routing for Codex and the postlude.
    os.execvp("script", ["script", "-qef", "-I", str(output / "wire-input.log"),
                         "-O", str(output / "wire.log"), "-c", f"{cli} && exec {follow}"])


def primary_input(output):
    (output / "codex-exited").touch()
    (output / "primary-input.txt").write_text(sys.stdin.readline())
    wait_for((output / "checked-primary-input").is_file, "primary screen input check")


def launch_next_session(manifest):
    for index, profile in enumerate(json.loads(manifest.read_text())):
        try:
            (manifest.parent / f"session-{index + 1}-claimed").mkdir()
        except FileExistsError:
            continue
        launcher = profile["SHELL"]
        os.execve(launcher, [launcher], os.environ | profile)
    raise RuntimeError("Native frontend started more sessions than requested")


def direct_children():
    parent = os.getpid()
    try:
        return list(map(int, Path(f"/proc/self/task/{parent}/children").read_text().split()))
    except FileNotFoundError:
        # Some kernels omit the children file. Include only our direct
        # children, including any PTY hosts adopted by the subreaper.
        pids = []
        for status in Path("/proc").glob("[0-9]*/status"):
            try:
                data = status.read_bytes()
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                continue
            if re.search(rb"^PPid:[ \t]+%d$" % parent, data, re.MULTILINE):
                pids.append(int(status.parent.name))
        return pids


def cleanup(app, preserved):
    def stop(pid, sig):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            pass

    # Frontends can start PTY hosts in their own sessions. As a subreaper we
    # can retire only the descendants of this test process, including those hosts.
    try:
        os.killpg(app.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    deadline = time.monotonic() + 5
    while pids := set(direct_children()) - preserved:
        if time.monotonic() > deadline:
            raise RuntimeError("Private frontend processes did not exit")
        sig = signal.SIGTERM if time.monotonic() < deadline - 2 else signal.SIGKILL
        for pid in pids:
            if pid == app.pid:
                if app.poll() is None:
                    stop(pid, sig)
            elif os.waitpid(pid, os.WNOHANG)[0] == 0:
                stop(pid, sig)
        time.sleep(.03)


def color_bounds(path, colors):
    with Image.open(path) as source:
        image = source.convert("RGB")
    bounds = {color: [image.width, image.height, -1, -1, 0] for color in colors}
    for index, color in enumerate(image.getdata()):
        if (box := bounds.get(color)) is not None:
            y, x = divmod(index, image.width)
            box[:] = min(x, box[0]), min(y, box[1]), max(x, box[2]), max(y, box[3]), box[4] + 1
    return [bounds[color] for color in colors]


def painted_width(boxes):
    return max(box[2] for box in boxes) - min(box[0] for box in boxes) + 1


def image_placements(wire):
    matches = [*PLACED_UPLOAD.finditer(wire), *MOVE.finditer(wire)]
    for match in sorted(matches, key=lambda match: match.start()):
        if match.re is PLACED_UPLOAD:
            yield tuple(map(int, match.groups()))
        else:
            row, col, image_id, cols, rows = map(int, match.groups())
            yield row, col, cols, rows, image_id



def cell_grid(boxes):
    (x0, y0), (x1, y1) = [((l + r) / 2, (t + b) / 2) for l, t, r, b, _ in boxes]
    (row0, col0), (row1, col1) = MARK_CELLS
    width = (x1 - x0) / (col1 - col0)
    height = (y1 - y0) / (row1 - row0)
    return x0 - (col0 - .5) * width, y0 - (row0 - .5) * height, width, height


def preview_grid(app_name, grid, boxes, placement):
    row, col, cols, rows = placement
    # Anchor to the actual first image so hiding shell chrome after launch
    # cannot shift the reference used to detect ghost pixels after resize.
    _, _, cw, ch = grid
    if app_name in GTK_APPS:
        # GTK uses integral cells in the fullscreen grid. Its font metrics
        # can differ from those of the primary command block. Measure once
        # before resizing, independently of the placement under test.
        height = max(box[3] for box in boxes) - min(box[1] for box in boxes) + 1
        cw, ch = round(painted_width(boxes) / cols), round(height / rows)
        if min(cw, ch) <= 0 or abs(cw - grid[2]) > 1 or abs(ch - grid[3]) > 1:
            raise RuntimeError(f"Unexpected GTK preview cell {(cw, ch)} for primary grid {grid}")
    left = min(box[0] for box in boxes) - (col - 1) * cw
    top = min(box[1] for box in boxes) - (row - 1) * ch
    return left, top, cw, ch


def link_position(grid, row, col, path, *, require_underline=False):
    left, top, width, height = grid
    x = round(left + (col - .5) * width)
    y = round(top + (row - .5) * height)
    # A frontend can hide shell chrome once Codex takes over. Find the visible
    # OSC 8 link underline near the cell predicted by the pre-launch markers.
    with Image.open(path) as source:
        image = source.convert("RGB")
    pixels = image.load()

    def blue(x, y):
        r, g, b = pixels[x, y]
        return b > 160 and b - g > 20 and g - r > 16

    columns = range(max(0, round(x - 3 * width)), min(image.width, round(x + 11 * width)))
    rows = range(max(0, round(y - 3 * height)), min(image.height, round(y + 3 * height)))
    count, underline = max((sum(blue(c, r) for c in columns), r) for r in rows)
    if count > 28:
        return x, underline - 3
    return None if require_underline else (x, y)


def write_fixture_image(path, size, colors, seed):
    image = Image.new("RGB", size)
    half_width, half_height = (dimension // 2 for dimension in size)
    draw = ImageDraw.Draw(image)
    for index, color in enumerate(colors):
        x, y = index % 2 * half_width, index // 2 * half_height
        draw.rectangle((x, y, x + half_width - 1, y + half_height - 1), color)
    # Force a multi-packet PNG without losing the four measurable color blocks.
    noise = random.Random(seed).randbytes(40 * 40 * 3)
    image.paste(Image.frombytes("RGB", (40, 40), noise), (half_width - 20, half_height - 20))
    image.save(path)


def prepare(base, fixture, output, codex, second_size=None, colors=COLORS, primary_color=PRIMARY_COLOR, *, inline=False):
    env, work = fixture.write_profile(output, mode="fullscreen")
    config = output / "codex-home/config.toml"
    # Exercise Codex's default screen selection. The transcript fixture sets
    # these explicitly because its tests target one renderer at a time.
    config.write_text("\n".join(line for line in config.read_text().splitlines()
                              if not line.startswith(("alternate_screen =", "fullscreen_transcript =")))
                      + "\n")
    bin_dir = output / "bin"
    bin_dir.mkdir()
    (bin_dir / "codex").symlink_to(codex)
    # Keep the user's real viewer out of the private desktop. Save exactly
    # what the desktop would receive, including any accidental extra opens.
    opener = bin_dir / "xdg-open"
    opener.write_text("""#!/bin/sh
set -eu
test "$#" -eq 1
test "$(stat -c %a "$1")" = 600
out=$(dirname "$0")/..
name=$(mktemp "$out/opened-XXXXXXXX")
cp "$1" "$name"
mv "$name" "$name.png"
""")
    opener.chmod(0o700)
    if node := shutil.which("node"):
        (bin_dir / "node").symlink_to(Path(node).resolve())
    env["PATH"] = os.pathsep.join((str(bin_dir), env["PATH"]))
    image_path = work / "sidebar-colors.png"
    write_fixture_image(image_path, (300, 200), colors, 74603)
    second = work / "other-colors.png" if second_size else None
    if second is not None:
        write_fixture_image(second, second_size, SECOND_COLORS, 75923)
    fixture.server.RequestHandlerClass = preview_response(base, image_path, second, inline=inline)
    cli = ["codex", "--no-daemon", base.PROMPT]
    launcher = output / "fixture-shell"
    command = [sys.executable, str(Path(__file__).resolve()), "--fixture-shell", str(output),
               shlex.join(cli), *map(str, primary_color)]
    launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + "\n")
    launcher.chmod(0o700)
    env.update(SHELL=str(launcher))
    return env, work


@contextmanager
def wayland_keyboard(output):
    def input_devices():
        return json.loads(subprocess.check_output(
            ["swaymsg", "-r", "-t", "get_inputs"], text=True, timeout=6
        ))

    before = {device["identifier"] for device in input_devices()}
    with (output / "virtual-keyboard.log").open("w") as log:
        # Keep a keyboard attached between the short-lived wtype keymaps.
        keyboard = subprocess.Popen(["wtype", "-s", "600000", "-k", "F24"], stdout=log, stderr=log)
        try:
            wait_for(lambda: any(device["type"] == "keyboard" and device["identifier"] not in before
                                 for device in input_devices()), "Wayland virtual keyboard", keyboard)
            yield
        finally:
            if keyboard.poll() is None:
                keyboard.terminate()
                keyboard.wait(timeout=5)


@contextmanager
def native_app(app_name, binary, output, env, work, mode, ember_renderer, backend="x11",
               initial_size=WINDOW_SIZE, font="DejaVu Sans Mono 11", font_scale=1.0,
               render_threads=2):
    env = env.copy()
    display_keys = ("WAYLAND_DISPLAY", "SWAYSOCK") if backend == "wayland" else ("DISPLAY", "XAUTHORITY")
    env.update({key: os.environ[key] for key in (*display_keys, "DBUS_SESSION_BUS_ADDRESS")
                if key in os.environ})
    env.update(JTERM_WORKSPACE_STATE_DIR=str(output / "workspace"), USER="Test",
               XDG_SESSION_TYPE=backend, GDK_BACKEND=backend, GTK_A11Y="none",
               NO_AT_BRIDGE="1", GTK_USE_PORTAL="0", GSETTINGS_BACKEND="memory",
               GTK_IM_MODULE="simple", WINIT_X11_SCALE_FACTOR="1", LIBGL_ALWAYS_SOFTWARE="1",
               LP_NUM_THREADS=str(render_threads), WGPU_BACKEND="vulkan", GSK_RENDERER="cairo", RUST_LOG="warn")
    env[f"{app_name.upper()}_SHELL"] = env["SHELL"]
    config_dir = Path(env["XDG_CONFIG_HOME"]) / app_name
    config_dir.mkdir(mode=0o700)
    if app_name == "aether":
        # These drivers type the fixture launcher into a plain shell. When
        # jsh is on PATH, Unified puts the prompt below the click target.
        env.setdefault("AETHER_STARTUP", "terminal")
        # A private display has no shared companion coordinator or DMA-BUF
        # output for the embedded WebKit view.
        workbench = config_dir / "workbench.json"
        workbench.touch(mode=0o600)
        workbench.write_text(json.dumps({"shared_eva": False}))
        env["WEBKIT_DISABLE_DMABUF_RENDERER"] = "1"
    config = (f'shell = {json.dumps(env["SHELL"])}\nterminal_mode = "{mode}"\n'
              'jsh_update_check = "never"\n'
              'agent_workspace_enabled = false\nascii_organism_enabled = false\n'
              f'eva_companion_enabled = false\nfont = {json.dumps(font)}\nfont_scale = {font_scale}\n')
    if app_name not in GTK_APPS:
        dimension_type = ".0" if app_name == "ember" else ""
        width, height = initial_size
        config += (f"initial_width = {width}{dimension_type}\ninitial_height = {height}{dimension_type}\n"
                   "restore_session = false\nui_scale = 1.0\n")
    if app_name == "ember":
        gpu = str(ember_renderer == "wgpu").lower()
        config += f'app_renderer = "{ember_renderer}"\ngpu_rendering = {gpu}\n'
    if app_name in GTK_APPS:
        # A new test profile should expose the PTY calibration markers.
        config += "show_welcome_on_startup = false\n"
    settings = config_dir / "config.toml"
    settings.touch(mode=0o600)
    settings.write_text(config)

    argv = [str(binary), "--no-restore"] if app_name in GTK_APPS else [str(binary)]
    seat = wayland_keyboard(output) if backend == "wayland" else nullcontext()
    with seat, (output / "app.log").open("w") as log:
        # The private Sway compositor, session bus and keyboard may serve
        # several frontends. Their owning context closes them separately.
        preserved = set(direct_children())
        app = subprocess.Popen(argv, cwd=work, env=env, stdout=log, stderr=log,
                               start_new_session=True)
        try:
            with ExitStack() as fixtures:
                app.fixtures = fixtures
                yield app, env
        finally:
            cleanup(app, preserved)


def check_frontend(base, app_name, binary, output, codex, mode, ember_renderer,
                   second_size=None, backend="x11", pointer_client=None, inline=False, clipboard=False):
    with base.LoopbackResponses() as fixture:
        env, work = prepare(base, fixture, output, codex, second_size, inline=inline)
        with native_app(app_name, binary, output, env, work, mode, ember_renderer, backend) as (app, env):
            return exercise(app, app_name, env, output, second_size, backend, pointer_client,
                            inline=inline, clipboard=clipboard)


class NativeWindow:
    def __init__(self, app, env, output, size=WINDOW_SIZE):
        self.app = app
        self.env = env
        self.output = output
        self.window = wait_for(self.visible_window, "native app window", app)
        self.command("xdotool", "windowfocus", "--sync", self.window)
        self.resize(size)
        time.sleep(.65)

    def command(self, *argv, check=True):
        return subprocess.run(argv, env=self.env, check=check, text=True, capture_output=True, timeout=6)

    def visible_window(self):
        result = self.command("xdotool", "search", "--onlyvisible", "--pid", str(self.app.pid), check=False)
        return (result.stdout.split() or [None])[-1]

    def named_windows(self, title):
        return self.command("xdotool", "search", "--onlyvisible", "--name",
                            f"^{re.escape(title)}$", check=False).stdout.split()

    def focus_window(self, window):
        self.command("xdotool", "windowfocus", "--sync", window)

    def screenshot(self, name, *, window=None):
        path = self.output / f"{name}.png"
        # Xvfb supplies 8-bit RGB. A low PNG compression level keeps frequent
        # pixel probes from spending most of their timeout encoding the file.
        self.command("import", "-window", window or self.window, "-depth", "8",
                     "-define", "png:compression-level=1", "-define", "png:compression-filter=0",
                     f"png24:{path}")
        return path

    def resize(self, size):
        self.command("xdotool", "windowsize", "--sync", self.window, *map(str, size))

    def click(self, x, y):
        # Another tab can put its link under the cursor, so there may be no motion event to wait for.
        self.move(x, y)
        time.sleep(.12)
        self.press_release(x, y)

    def move(self, x, y):
        self.command("xdotool", "mousemove", "--window", self.window, str(x), str(y))

    def press_release(self, x, y):
        self.command("xdotool", "click", "1")

    def click_preview(self, grid, match, name):
        row, col = map(int, match.groups())
        self.click(*link_position(grid, row, col + 5, self.screenshot(name)))

    def key(self, key):
        self.command("xdotool", "key", "--clearmodifiers", key)

    def type(self, text, delay="15"):
        self.command("xdotool", "type", "--clearmodifiers", "--delay", delay, "--", text)


class WaylandWindow(NativeWindow):
    def __init__(self, app, env, output, size, pointer_client):
        self.app = app
        self.env = env | {key: os.environ[key] for key in ("PATH", "LD_LIBRARY_PATH") if key in os.environ}
        self.output = output
        displays = json.loads(self.command("swaymsg", "-r", "-t", "get_outputs").stdout)
        active = [display for display in displays if display["active"]]
        if len(active) != 1 or active[0]["scale"] != 1 or not active[0]["name"].startswith("HEADLESS-"):
            raise RuntimeError("Wayland smoke tests require one headless scale-1 output")
        self.display = active[0]["rect"]
        with (output / "virtual-pointer.log").open("w") as log:
            self.pointer = app.fixtures.enter_context(subprocess.Popen(
                [pointer_client], env=self.env, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE, stderr=log, text=True))
            app.fixtures.callback(self.pointer.terminate)
        self.pointer_reply("ready")
        node = wait_for(self.window_node, "native Wayland window", app)
        self.window = node["id"]
        (output / "wayland-surface.json").write_text(json.dumps(node, indent=2) + "\n")
        # Initial toolkit configure requests can supersede the first floating size.
        self.sway(f"[con_id={self.window}] fullscreen disable, floating enable, border none, focus")
        time.sleep(.9)
        self.resize(size)
        # A default cursor over the app can open a tooltip that masks the probe pixels.
        self.send_pointer("move", self.display["width"] - 1, self.display["height"] - 1)

    def window_nodes(self):
        tree = json.loads(self.command("swaymsg", "-r", "-t", "get_tree").stdout)
        stack = [tree]
        while stack:
            node = stack.pop()
            if node.get("shell") == "xdg_shell":
                yield node
            stack.extend(node.get("nodes", ()))
            stack.extend(node.get("floating_nodes", ()))

    def window_node(self):
        return next((node for node in self.window_nodes() if node.get("pid") == self.app.pid), None)

    def named_windows(self, title):
        return [node["id"] for node in self.window_nodes() if node.get("name") == title]

    def focus_window(self, window):
        self.sway(f"[con_id={window}] floating enable, border none, focus")

    def sway(self, operation):
        replies = json.loads(self.command("swaymsg", "-r", operation).stdout)
        for reply in replies:
            if not reply.get("success"):
                raise RuntimeError(f"Sway could not {operation!r}: {reply.get('error', '')}")

    def rectangle(self, window=None):
        node = self.window_node() if window is None else next(
            (item for item in self.window_nodes() if item["id"] == window), None)
        if node is None:
            raise RuntimeError("Native Wayland window is gone")
        return node["rect"]

    def resize(self, size):
        width, height = size
        x, y = self.display["x"] + 8, self.display["y"] + 8
        if width + 8 > self.display["width"] or height + 8 > self.display["height"]:
            raise RuntimeError(f"Wayland output is too small for the requested {width}x{height} window")
        scope = f"[con_id={self.window}]"
        self.sway(f"{scope} resize set width {width} px height {height} px")
        self.sway(f"{scope} move absolute position {x} px {y} px")
        wait_for(lambda: self.rectangle() == dict(x=x, y=y, width=width, height=height),
                 f"Wayland window geometry {size}", self.app)
        time.sleep(.5)

    def screenshot(self, name, *, window=None):
        path = self.output / f"{name}.png"
        rect = self.rectangle(window)
        crop = f'{rect["x"]},{rect["y"]} {rect["width"]}x{rect["height"]}'
        self.command("grim", "-l", "1", "-g", crop, str(path))
        return path

    def pointer_reply(self, expected):
        ready, _, _ = select.select([self.pointer.stdout], [], [], 5)
        if not ready or self.pointer.stdout.readline().strip() != expected:
            raise RuntimeError(f"Wayland virtual pointer did not acknowledge {expected!r}")

    def pointer_action(self, action, x, y):
        rect = self.rectangle()
        display = self.display
        x += rect["x"] - display["x"]
        y += rect["y"] - display["y"]
        self.send_pointer(action, x, y)

    def send_pointer(self, action, x, y):
        display = self.display
        self.pointer.stdin.write(f'{action} {x} {y} {display["width"]} {display["height"]}\n')
        self.pointer.stdin.flush()
        self.pointer_reply("done")

    def move(self, x, y):
        self.pointer_action("move", x, y)

    def press_release(self, x, y):
        # The pointer client positions the cursor before each command. A
        # separate "up" would therefore inject motion with the button held,
        # which can turn a link click into a drag in the terminal. "click"
        # sends distinct press and release frames without intervening motion.
        self.pointer_action("click", x, y)

    def key(self, key):
        *modifiers, name = key.split("+")
        # wtype's -k keymap has a single level. With -M shift the typed
        # letter can still be lowercase. Use the literal uppercase keysym.
        if modifiers == ["shift"] and len(name) == 1 and name.isalpha():
            return self.type(name.upper())
        # Wait for the active client to receive this invocation's keymap.
        chord = ["wtype", "-s", "250"]
        for modifier in modifiers:
            chord.extend(("-M", modifier))
        chord.extend(("-k", name))
        for modifier in reversed(modifiers):
            chord.extend(("-m", modifier))
        self.command(*chord, "-s", "50")

    def type(self, text, delay="15"):
        self.command("wtype", "-s", "250", "-d", delay, "--", text)


def native_window(app, env, output, backend, size=WINDOW_SIZE, pointer_client=None):
    if backend == "wayland":
        return WaylandWindow(app, env, output, size, pointer_client)
    return NativeWindow(app, env, output, size)


def sidebar_chord(desktop, key, delay):
    """Keep Ctrl+X and its unmodified suffix on the same virtual keyboard."""
    if isinstance(desktop, WaylandWindow):
        # Sway can send focus out/in when a new wtype device takes over.
        # With DEC 1004 enabled, that cancels the pending prefix in Codex.
        desktop.command("wtype", "-s", "250", "-M", "ctrl", "-k", "x", "-m", "ctrl",
                        "-s", str(round(delay * 1000)), "-k", key, "-s", "50")
    else:
        desktop.key("ctrl+x")
        time.sleep(delay)
        desktop.key(key)
    time.sleep(delay)


def read_clipboard(desktop):
    # wl-paste normally appends a newline. Exact exports include their own
    # delimiters, so compare the bytes the app actually published.
    command = (["wl-paste", "--no-newline", "--type", "text"]
               if isinstance(desktop, WaylandWindow) else ["xclip", "-selection", "clipboard", "-o"])
    read = subprocess.run(command, env=desktop.env, capture_output=True, timeout=6)
    return read.stdout.decode("utf-8") if read.returncode == 0 else None


def write_clipboard(desktop, text):
    command = (["wl-copy", "--type", "text/plain;charset=utf-8"]
               if isinstance(desktop, WaylandWindow) else ["xclip", "-selection", "clipboard"])
    subprocess.run(command, input=text.encode("utf-8"), env=desktop.env, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=6)


def read_capture(output, name="wire.log"):
    path = output / name
    return path.read_bytes() if path.exists() else b""


def check_clipboard(app, desktop, output, env, point, expected):
    """Run after checking the preview has rendered and before any ordinary click."""
    def clipboard_text(value):
        subprocess.run(["xclip", "-selection", "clipboard", "-i"], input=value,
                       env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3)
        wait_for(lambda: subprocess.run(["xclip", "-selection", "clipboard", "-o"], env=env,
                                       capture_output=True, timeout=3).stdout == value, "X11 text clipboard", app, 4)

    def clipboard_png():
        data = subprocess.run(["xclip", "-selection", "clipboard", "-t", "image/png", "-o"],
                              env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=3)
        return data.stdout if data.returncode == 0 and data.stdout.startswith(b"\x89PNG\r\n\x1a\n") else None

    def ensure_closed():
        if any(output.glob("opened-*.png")):
            raise RuntimeError("Copy or paste unexpectedly launched the image viewer")

    def read_keys():
        return read_capture(output, "wire-input.log")

    def press(chord, label, expected_wire, marker=None):
        incoming, outgoing = len(read_keys()), len(read_capture(output))
        desktop.key(chord)
        try:
            wait_for(lambda: expected_wire in read_keys()[incoming:], f"{label} PTY key", app, 5)
            if marker:
                # Codex positions each double-width character with a CUP escape.
                wait_for(lambda: marker in re.sub(CUP, b"", read_capture(output)[outgoing:]),
                         f"Codex to paint {marker!r}", app, 6)
        finally:
            time.sleep(.25)
            desktop.screenshot(label)
            keys = read_keys()[incoming:]
            events[label] = repr(keys)
            (output / "keys.json").write_text(json.dumps(events, indent=2))
        if keys.count(expected_wire) != 1 or b"\x89PNG" in keys or b"\\89PNG" in keys:
            raise RuntimeError(f"{label} did not deliver exactly once: {keys[:120]!r}")
        ensure_closed()

    # Start with text so pixels from any previous process cannot satisfy a failed copy.
    clipboard_text(b"clipboard-before-copy")
    history = output / "codex-home/history.jsonl"
    original = wait_for(lambda: history.read_bytes() if history.is_file() else None,
                        "Codex prompt history", app, 4)
    start = len(read_capture(output))
    events = {}
    time.sleep(.45)
    desktop.command("xdotool", "mousemove", "--window", desktop.window, *map(str, point),
                    "keydown", "Control_L", "sleep", "0.12", "click", "1",
                    "sleep", "0.1", "keyup", "Control_L")
    ensure_closed()
    png = wait_for(clipboard_png, "Ctrl-click to place image/png on the clipboard", app, 5)
    (output / "copied.png").write_bytes(png)
    with Image.open(io.BytesIO(png)) as image:
        if (image.format != "PNG" or image.size != expected.size
                or image.convert("RGBA").tobytes() != expected.tobytes()):
            raise RuntimeError("Clipboard pixels differ from the PNG uploaded by Codex")
    ensure_closed()
    # Do not replace the clipboard between the two image pastes.
    for number, chord in enumerate(("ctrl+shift+v", "shift+Insert"), 1):
        marker = f"[Image #{number}]".encode()
        if marker in read_capture(output):
            raise RuntimeError(f"Unexpected image already attached before {chord}")
        press(chord, f"image-{number}", b"\x1b[118;5u", marker)
    if b"[Image #3]" in read_capture(output):
        raise RuntimeError("Extra attachment after two desktop paste commands")
    for number, chord in enumerate(("ctrl+shift+v", "shift+Insert"), 1):
        text = ("PASTE-1-ok" if number == 1 else "请看两张图").encode()
        clipboard_text(text)
        press(chord, f"text-{number}", b"\x1b[200~" + text + b"\x1b[201~", text)
    press("shift+Return", "shift-return", b"\x1b[13;2u")
    # Keep editing to ensure the previous command stayed in the composer.
    clipboard_text(b"second-line")
    press("ctrl+shift+v", "second-line", b"\x1b[200~second-line\x1b[201~", b"second-line")
    ensure_closed()
    if history.read_bytes() != original or b"7501;state=working:app=codex" in read_capture(output)[start:]:
        raise RuntimeError("The draft was submitted instead of inserting a newline")
    return {"clipboard_pixels": expected.size, "attachments": 2, "draft_unsubmitted": True, "events": events}


def exercise(app, app_name, env, output, second_size=None, backend="x11", pointer_client=None, *, inline=False, clipboard=False):
    # Aether's 12px cells need extra width for two panes. Otherwise
    # Codex covers the second link with a full-width image.
    size = (1592, 850) if app_name == "aether" and not inline else WINDOW_SIZE
    desktop = native_window(app, env, output, backend, size, pointer_client)
    screenshot = desktop.screenshot

    def read_wire():
        return read_capture(output)

    def visible_colors(name, colors, present):
        boxes = color_bounds(screenshot(name), colors)
        if (all(box[4] >= 100 for box in boxes) if present else not any(box[4] for box in boxes)):
            return boxes

    def active_preview(name, colors, inactive=()):
        boxes = color_bounds(screenshot(name), colors + inactive)
        active = boxes[:len(colors)]
        if all(box[4] >= 100 for box in active) and not any(box[4] for box in boxes[len(colors):]):
            return active

    if app_name == "aether":
        # Open an ordinary local terminal and launch the fixture shell through it.
        open_aether_terminal(desktop)
        launch = ["env", *(f"{key}={env[key]}" for key in ("CODEX_HOME", "NO_PROXY", "no_proxy")),
                  env["SHELL"]]
        desktop.type(shlex.join(launch), delay="2")
        desktop.key("Return")
    (output / "calibrate").touch()
    wait_for((output / "calibrated").is_file, "PTY calibration", app)
    markers = wait_for(lambda: visible_colors("calibration", MARKS, True), "calibration pixels", app)
    grid = cell_grid(markers)
    (output / "calibration-seen").touch()
    primary_color = (PRIMARY_COLOR,)
    wait_for(lambda: visible_colors("primary-before", primary_color, True),
             "primary screen pixels before Codex", app)
    (output / "go").touch()

    def preview_link():
        wire = read_wire()
        if LINK.encode() in wire and ALT_SCREEN not in wire:
            raise RuntimeError("Default codex launch did not enter the alternate screen")
        return next(reversed(list(LINK_POSITION.finditer(wire))), None)

    if not inline:
        wait_for(preview_link, "Codex preview link", app)
    else:
        wait_for(lambda: ALT_SCREEN in read_wire(), "fullscreen Codex reply", app)
    identity = json.loads((output / "terminal.json").read_text())
    if identity["program"] != f"{app_name}-kitty":
        raise RuntimeError(f"Unexpected frontend PTY identity {identity!r}")
    wait_for(lambda: visible_colors("primary-covered", primary_color, False),
             "primary screen hidden by Codex", app)
    if not inline:
        time.sleep(.4)
        # A late frame can move the first link while the primary screen disappears.
        desktop.click_preview(grid, preview_link(), "link")

    def upload():
        wire = read_wire()
        if UNAVAILABLE.search(wire):
            raise RuntimeError("Codex reported that the terminal cannot preview images")
        return UPLOAD.search(wire) if CONTINUATION.search(wire) else None

    first = wait_for(upload, "chunked Codex image upload", app)
    row, col, first_cols, first_rows, _ = map(int, first.groups())
    before = wait_for(lambda: visible_colors("preview", COLORS, True), "preview pixels", app)
    # Compare against the actual PNG uploaded by Codex. It may have
    # downsampled the source before sending it to the terminal.
    chunks = re.findall(rb"\x1b_G[^;\x1b]*;([^\x1b]+)\x1b\\", read_wire()[first.start():])
    with Image.open(io.BytesIO(base64.b64decode(b"".join(chunks)))) as sent:
        expected = sent.convert("RGBA")
    x0, y0, x1, y1, _ = before[0]
    point = ((x0 + x1) // 2, (y0 + y1) // 2)
    if clipboard:
        return {"terminal": identity, **check_clipboard(app, desktop, output, env, point, expected)}
    if inline:
        # The first blank cell beyond the preview must not be a click target.
        desktop.click(max(box[2] for box in before) + 16, point[1])
        time.sleep(.4)
    if backend == "x11":
        desktop.command("xdotool", "mousemove", "--window", desktop.window, *map(str, point),
                        "mousedown", "1", "sleep", "0.12", "mousemove_relative", "22", "10", "sleep", "0.12",
                        "mousemove", "--window", desktop.window, *map(str, point), "mouseup", "1")
        time.sleep(.5)
    if list(output.glob("opened-*.png")):
        raise RuntimeError("Opened an image without a click on the preview")
    desktop.click(*point)
    opened = wait_for(lambda: next(output.glob("opened-*.png"), None),
                      "one desktop image handoff", app)
    with Image.open(opened) as viewed:
        if (viewed.format != "PNG" or viewed.size != expected.size
                or viewed.convert("RGBA").tobytes() != expected.tobytes()):
            raise RuntimeError("Viewer received different pixels from the Codex upload")
    if inline:
        time.sleep(.4)
        if len(list(output.glob("opened-*.png"))) != 1:
            raise RuntimeError("Unexpected additional image viewer launches")
        return {"viewer_pixels": expected.size, "terminal": identity, "inline_preview": before}

    if min(box[0] for box in before) <= size[0] / 2:
        raise RuntimeError(f"Preview outside the right sidebar: {before!r}")

    left, top, cw, ch = preview_grid(app_name, grid, before, (row, col, first_cols, first_rows))
    active_colors = COLORS
    inactive_colors = ()
    switches = {}
    previous = None
    if second_size:
        link = wait_for(lambda: next(
            reversed(list(SECOND_POSITION.finditer(read_wire()))), None),
            "second Codex preview link", app)
        desktop.click_preview(grid, link, "second-link")
        switches["second"] = wait_for(lambda: active_preview("second-open", SECOND_COLORS, COLORS),
                                      "only the second image visible after its click", app)
        desktop.key("Left")
        switches["first_again"] = wait_for(lambda: active_preview("first-again", COLORS, SECOND_COLORS),
                                           "first image selected again", app)
        offset = len(read_wire())
        desktop.key("Right")
        switches["second_again"] = wait_for(lambda: active_preview("second-again", SECOND_COLORS, COLORS),
                                            "second image selected again", app)
        active_colors, inactive_colors = SECOND_COLORS, COLORS
        if second_size == LARGE_IMAGE_SIZE:
            previous = wait_for(lambda: next(image_placements(read_wire()[offset:]), None),
                                "large image placement after switching back", app)
            switches.update(source=second_size, placement_before_resize=previous)
    offset = len(read_wire())
    desktop.resize(WINDOW_SIZE if app_name == "aether" else (1080, 850))

    def moved():
        return next((placement for placement in image_placements(read_wire()[offset:])
                     if previous is None or placement[2] != previous[2]), None)

    row, col, cols, rows, image_id = wait_for(moved, "sidebar placement after resize", app)
    limits = (left + (col - 1) * cw, top + (row - 1) * ch,
              left + (col - 1 + cols) * cw, top + (row - 1 + rows) * ch)

    def resized():
        if boxes := active_preview("resized", active_colors, inactive_colors):
            l, t, r, b = limits
            if all(x0 >= l - 10 and y0 >= t - 10 and x1 <= r + 10 and y1 <= b + 10
                   for x0, y0, x1, y1, _ in boxes):
                return boxes

    after = wait_for(resized, f"resized sidebar pixels inside {limits!r}", app)
    if previous is not None:
        # Codex can expand the preview into the full pane in a narrower window.
        width_change = painted_width(after) - painted_width(switches["second_again"])
        if width_change * (cols - previous[2]) <= 0:
            raise RuntimeError("Painted preview width did not follow the new Codex column span")
        switches["placement_after_resize"] = (row, col, cols, rows, image_id)
    offset = len(read_wire())
    desktop.key("Escape")
    delete = f"\x1b_Ga=d,d=I,i={image_id},q=2;".encode()
    wait_for(lambda: delete in read_wire()[offset:], "Codex image deletion", app)
    if second_size:
        switches["remaining"] = wait_for(lambda: active_preview("remaining", COLORS, SECOND_COLORS),
                                         "only the first tab visible after closing the second", app)
        offset = len(read_wire())
        desktop.key("Escape")
        wait_for(lambda: delete in read_wire()[offset:], "remaining Codex image deletion", app)
    closed = wait_for(lambda: visible_colors("closed", active_colors + inactive_colors, False),
                      "all sidebar pixels removed", app)

    offset = len(read_wire())
    # Leave the sidebar chooser, then exit from the empty composer. Ctrl+D
    # avoids racing its asynchronously filtered slash-command list.
    desktop.key("Escape")
    time.sleep(.2)
    desktop.key("ctrl+d")
    wait_for(lambda: (output / "codex-exited").is_file() and LEAVE_ALT_SCREEN in read_wire()[offset:],
             "Codex exit and alternate-screen release", app)
    primary = wait_for(lambda: visible_colors("primary-returned", primary_color, True),
                       "restored primary screen pixels", app)
    desktop.type(PRIMARY_INPUT)
    desktop.key("Return")
    received = output / "primary-input.txt"
    wait_for(lambda: received.is_file() and received.read_text() == PRIMARY_INPUT + "\n",
             "keyboard input received by the originating PTY", app)
    (output / "checked-primary-input").touch()
    if len(list(output.glob("opened-*.png"))) != 1:
        raise RuntimeError("Unexpected additional image viewer launches")
    return {"viewer_pixels": expected.size, "terminal": identity, "alternate_screen": True,
            "preview": before, "resized": after, "closed": closed,
            **({"switches": switches} if switches else {}),
            "primary_restored": primary, "primary_input_received": True}


def check_sessions(base, app_name, binary, output, codex, mode, ember_renderer,
                   split=None, backend="x11", pointer_client=None):
    output.mkdir(mode=0o700)
    with base.LoopbackResponses() as first_server, base.LoopbackResponses() as second_server:
        first, second = output / "first", output / "second"
        first_env, work = prepare(base, first_server, first, codex)
        second_env, _ = prepare(base, second_server, second, codex, colors=SECOND_COLORS,
                                primary_color=SECOND_PRIMARY_COLOR if split else PRIMARY_COLOR)
        profiles = [{key: env[key] for key in (*SESSION_ENV, "SHELL")} for env in (first_env, second_env)]
        app_env = first_env.copy()
        if app_name != "aether":
            # Both sessions use the configured shell, with a different fixture profile
            # claimed by each actual PTY. The app still supplies its PTY identity.
            manifest = output / "sessions.json"
            manifest.write_text(json.dumps(profiles))
            launcher = output / "session-shell"
            command = [sys.executable, str(Path(__file__).resolve()), "--next-session", str(manifest)]
            launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + "\n")
            launcher.chmod(0o700)
            app_env["SHELL"] = str(launcher)
        if split == "stacked":
            initial, resized = STACKED_SIZE, STACKED_RESIZED
        elif split:
            initial, resized = SPLIT_SIZE, SPLIT_RESIZED
        else:
            initial = WINDOW_SIZE
        initial_config = initial if backend == "wayland" else WINDOW_SIZE
        with native_app(app_name, binary, output, app_env, work, mode, ember_renderer,
                        backend, initial_config) as (app, env):
            if split:
                desktop = native_window(app, env, output, backend, initial, pointer_client)
                return exercise_panes(desktop, app_name, first, second, profiles, split, initial, resized)
            desktop = native_window(app, env, output, backend, pointer_client=pointer_client)
            return exercise_sessions(desktop, app_name, first, second, profiles)


def capture_colors(desktop, name, active, inactive=(), *, bounds=None, size=None, valid=None):
    def sample():
        path = desktop.screenshot(name)
        if size:
            with Image.open(path) as image:
                if image.size != size:
                    return None
        boxes = color_bounds(path, active + inactive)
        painted = boxes[:len(active)]
        if bounds:
            left, top, right, bottom = bounds
            if not all(x0 >= left - 10 and y0 >= top - 10 and x1 <= right + 10
                       and y1 <= bottom + 10 for x0, y0, x1, y1, _ in painted):
                return None
        if (all(box[4] >= 100 for box in painted)
                and not any(box[4] for box in boxes[len(active):])
                and (valid is None or valid(painted))):
            return boxes

    return wait_for(sample, name, desktop.app)


def open_session_preview(desktop, app_name, directory, label, active, inactive, primary_color):
    app = desktop.app
    (directory / "calibrate").touch()
    wait_for((directory / "calibrated").is_file, f"{label} PTY calibration", app)
    markers = capture_colors(desktop, f"{label}-calibration", MARKS, inactive)
    grid = cell_grid(markers[:len(MARKS)])
    (directory / "calibration-seen").touch()
    capture_colors(desktop, f"{label}-primary-before", (primary_color,), inactive)
    (directory / "go").touch()

    def painted_preview_link():
        wire = read_capture(directory)
        if LINK.encode() in wire and ALT_SCREEN not in wire:
            raise RuntimeError(f"{label} Codex did not enter the alternate screen")
        # The PTY can write a link and reflow it before the first frame is
        # painted. Hit the latest physical underline, not an earlier CUP.
        if match := next(reversed(list(LINK_POSITION.finditer(wire))), None):
            row, col = map(int, match.groups())
            return link_position(grid, row, col + 5, desktop.screenshot(f"{label}-link"),
                                 require_underline=True)

    wait_for(painted_preview_link, f"{label} painted Codex preview link", app)
    # A just-painted Codex link can be replaced by a fuller frame on startup.
    # Sample the link again after the first underline is visible.
    time.sleep(.4)
    point = wait_for(painted_preview_link, f"{label} settled Codex preview link", app)
    terminal = json.loads((directory / "terminal.json").read_text())
    if terminal["program"] != f"{app_name}-kitty":
        raise RuntimeError(f"Unexpected {label} frontend PTY identity {terminal!r}")
    desktop.click(*point)

    def uploaded():
        wire = read_capture(directory)
        if UNAVAILABLE.search(wire):
            raise RuntimeError(f"{label} Codex reported that the terminal cannot preview images")
        return UPLOAD.search(wire) if CONTINUATION.search(wire) else None

    match = wait_for(uploaded, f"{label} chunked Codex preview upload", app)
    preview = capture_colors(desktop, f"{label}-preview", active, inactive + (primary_color,))
    row, col, cols, rows, image_id = map(int, match.groups())
    placement = (row, col, cols, rows)
    pixels = preview_grid(app_name, grid, preview[:len(active)], placement)
    return {"terminal": terminal, "pty": (directory / "pty-device.txt").read_text(),
            "preview": preview, "uploaded_image_id": image_id,
            "original_placement": placement, "paint_grid": pixels, "calibration_grid": grid}


def focus_aether_prompt(desktop, mode="block"):
    # With the fixed test geometry, jsh paints the fixture user in
    # cyan inside the bottom editor only after the WebKit startup.
    def editor_ready():
        with Image.open(desktop.screenshot("loading")) as frame:
            colors = frame.convert("RGB").crop((342, 666, 507, 782)).getdata()
        return sum(g > 147 and b > 148 and r < 80 for r, g, b in colors) > 100

    wait_for(editor_ready, "jsh prompt", desktop.app, timeout=40)
    desktop.click(610, 758 if mode == "chat" else 718)


def aether_frame_ready(gray, *, terminal=False):
    # A mapped Wayland window can be uniformly gray (63) or white for
    # several frames before WebKit paints. Require both the dark workbench
    # and a visible amount of text, even when waiting for an empty canvas.
    panel = gray.crop((90, 120, 920, 480))
    low, high = panel.getextrema()
    if high - low < 80 or sum(panel.histogram()[145:]) < 100:
        return False
    if not terminal:
        return True
    # The welcome card stays on screen during "Opening local shell".
    w, h = gray.size
    body = gray.crop((w * 35 // 100, h * 30 // 100, w * 85 // 100, h * 75 // 100))
    return sum(body.histogram()[140:]) < 200


def open_aether_terminal(desktop):
    """Wait for WebKit before issuing the shortcut, then focus the new PTY."""
    def painted(name, terminal=False):
        with Image.open(desktop.screenshot(name)) as image:
            return aether_frame_ready(image.convert("L"), terminal=terminal)

    # The GTK shell can be mapped seconds before the WebKit view accepts
    # events. Never send the launch command into a blank application window.
    wait_for(lambda: painted("aether-initial"), "Aether workbench", desktop.app, timeout=40)
    desktop.key("ctrl+shift+t")
    time.sleep(1.5)
    wait_for(lambda: painted("aether-terminal", True), "Aether terminal", desktop.app, timeout=40)
    desktop.click(610, 315)
    time.sleep(.3)


def launch_aether_session(desktop, profile):
    command = ["env", *(f"{key}={profile[key]}" for key in SESSION_ENV), profile["SHELL"]]
    desktop.type(shlex.join(command), delay="2")
    desktop.key("Return")


def exercise_sessions(desktop, app_name, first, second, profiles):
    app = desktop.app
    all_colors = COLORS + SECOND_COLORS

    def capture(name, active, inactive=(), **geometry):
        return capture_colors(desktop, name, active, inactive, **geometry)

    def open_preview(directory, label, active, inactive):
        session = open_session_preview(desktop, app_name, directory, label, active, inactive, PRIMARY_COLOR)
        if min(box[0] for box in session["preview"][:len(active)]) <= 1356 / 2:
            raise RuntimeError(f"{label} preview outside the right sidebar: {session['preview']!r}")
        return session

    def open_aether_tab(profile):
        open_aether_terminal(desktop)
        launch_aether_session(desktop, profile)

    if app_name == "aether":
        open_aether_tab(profiles[0])
    a = open_preview(first, "first", COLORS, SECOND_COLORS)
    if app_name == "aether":
        open_aether_tab(profiles[1])
    else:
        desktop.key("ctrl+shift+t")
    b = open_preview(second, "second", SECOND_COLORS, COLORS)
    if a["pty"] == b["pty"]:
        raise RuntimeError(f"Both tabs used the same PTY {a['pty']}")

    desktop.key("ctrl+Page_Up")
    switches = {"first_returned": capture("first-returned", COLORS, SECOND_COLORS)}
    desktop.key("ctrl+Page_Down")
    switches["second_returned"] = capture("second-returned", SECOND_COLORS, COLORS)
    desktop.key("ctrl+Page_Up")
    capture("first-before-resize", COLORS, SECOND_COLORS)
    resize_offsets = len(read_capture(first)), len(read_capture(second))
    size = (1180, 850)
    desktop.resize(size)

    def resized(directory, label, session, offset, active, inactive):
        def moved():
            return next((
                placement[:4] for placement in image_placements(read_capture(directory)[offset:])
                if placement[-1] == session["uploaded_image_id"]
                and placement[:4] != session["original_placement"]
            ), None)

        row, col, cols, rows = wait_for(moved, f"{label} updated Codex image placement", app)
        left, top, cell_width, cell_height = session["paint_grid"]
        if app_name == "aether":
            # The sidebar narrows with the window. Infer the new grid origin
            # from the right edge and the resized PTY, independently of paint.
            with open(session["pty"], "rb", buffering=0) as tty:
                current_cols = os.get_terminal_size(tty.fileno()).columns
            left += size[0] - WINDOW_SIZE[0] + (session["terminal"]["columns"] - current_cols) * cell_width
        bounds = (left + (col - 1) * cell_width, top + (row - 1) * cell_height,
                  left + (col - 1 + cols) * cell_width, top + (row - 1 + rows) * cell_height)
        pixels = capture(f"{label}-resized", active, inactive, bounds=bounds, size=size)
        return {"placement": (row, col, cols, rows), "bounds": bounds, "pixels": pixels}

    resized_a = resized(first, "first", a, resize_offsets[0], COLORS, SECOND_COLORS)
    # A hidden terminal may defer resizing or repainting until it is selected.
    desktop.key("ctrl+Page_Down")
    resized_b = resized(second, "second", b, resize_offsets[1], SECOND_COLORS, COLORS)
    desktop.key("ctrl+Page_Up")
    capture("first-before-close", COLORS, SECOND_COLORS, bounds=resized_a["bounds"], size=size)

    def close_preview(directory, inactive, label):
        offset, inactive_offset = len(read_capture(directory)), len(read_capture(inactive))
        desktop.key("Escape")
        deletion = wait_for(lambda: DELETE_IMAGE.search(read_capture(directory)[offset:]),
                            f"{label} image deletion from its focused Codex PTY", app)
        capture(f"{label}-closed", (), all_colors)
        if DELETE_IMAGE.search(read_capture(inactive)[inactive_offset:]):
            raise RuntimeError(f"{label} Escape also closed the other session's Codex preview")
        return int(deletion[1])

    def return_to_primary(directory, inactive, label):
        offset = len(read_capture(directory))
        desktop.key("Escape")
        time.sleep(.2)
        desktop.key("ctrl+d")
        wait_for(lambda: (directory / "codex-exited").is_file()
                 and LEAVE_ALT_SCREEN in read_capture(directory)[offset:], f"{label} Codex exit", app)
        primary = capture(f"{label}-primary-restored", (PRIMARY_COLOR,), all_colors)
        token = f"{PRIMARY_INPUT}-{label}"
        desktop.type(token)
        desktop.key("Return")
        received = directory / "primary-input.txt"
        wait_for(lambda: received.is_file() and received.read_text() == token + "\n",
                 f"{label} primary input from its focused native tab", app)
        if token.encode() in read_capture(inactive, "wire-input.log"):
            raise RuntimeError(f"{label} token leaked to the other native tab")
        (directory / "checked-primary-input").touch()
        return primary

    a["deleted_image_id"] = close_preview(first, second, "first")
    desktop.key("ctrl+Page_Down")
    switches["second_after_first_closed"] = capture(
        "second-after-first-closed", SECOND_COLORS, COLORS, bounds=resized_b["bounds"], size=size
    )
    b["deleted_image_id"] = close_preview(second, first, "second")
    b["primary_restored"] = return_to_primary(second, first, "second")
    desktop.key("ctrl+Page_Up")
    capture("first-after-second-exit", (), all_colors + (PRIMARY_COLOR,))
    a["primary_restored"] = return_to_primary(first, second, "first")
    return {"native_tabs": {"first": a, "second": b, "switches": switches,
                            "resize": {"window_size": size, "first": resized_a, "second": resized_b},
                            "primary_input_isolated": True}}


def exercise_panes(desktop, app_name, first, second, profiles, split, initial, resized):
    app = desktop.app
    all_colors = COLORS + SECOND_COLORS
    stacked = split == "stacked"

    def click_pane(first_pane):
        # Click clear terminal content, away from the preview and native tabs.
        width, height = initial
        part = 1 if first_pane else 3
        if stacked:
            desktop.click(width // 2, height * part // 4)
        else:
            desktop.click(width * part // 4, height * 3 // 4)
        time.sleep(.3)

    if app_name == "aether":
        open_aether_terminal(desktop)
    desktop.key("ctrl+shift+d" if stacked else "ctrl+shift+e")
    time.sleep(.85)
    click_pane(True)
    if app_name == "aether":
        launch_aether_session(desktop, profiles[0])
    a = open_session_preview(desktop, app_name, first, "first", COLORS, SECOND_COLORS, PRIMARY_COLOR)
    click_pane(False)
    if app_name == "aether":
        launch_aether_session(desktop, profiles[1])
    b = open_session_preview(desktop, app_name, second, "second", SECOND_COLORS, (), SECOND_PRIMARY_COLOR)
    if a["pty"] == b["pty"]:
        raise RuntimeError(f"Both panes used the same PTY {a['pty']}")

    def both_previews(name, size, placements=None):
        def separate(boxes):
            a_boxes, b_boxes = boxes[:len(COLORS)], boxes[len(COLORS):]
            axis = 1 if stacked else 0
            if max(box[axis + 2] for box in a_boxes) >= min(box[axis] for box in b_boxes):
                return False
            if stacked and placements:
                for session, position, group in zip((a, b), placements(), (a_boxes, b_boxes)):
                    left, _, cell_width, _ = session["paint_grid"]
                    expected_x = left + (position[1] - 1) * cell_width
                    if abs(min(box[0] for box in group) - expected_x) > 12:
                        return False
            return True

        return capture_colors(desktop, name, all_colors, (PRIMARY_COLOR, SECOND_PRIMARY_COLOR),
                              size=size, valid=separate)

    before = both_previews("both-panes", initial)
    offsets = len(read_capture(first)), len(read_capture(second))
    desktop.resize(resized)

    def latest_move(directory, session, offset):
        return next(reversed([
            placement for placement in image_placements(read_capture(directory)[offset:])
            if placement[-1] == session["uploaded_image_id"]
            and placement[:4] != session["original_placement"]
        ]), None)

    def updated_placements():
        return latest_move(first, a, offsets[0]), latest_move(second, b, offsets[1])

    wait_for(lambda: all(updated_placements()), "each split pane's resized image placement", app)
    after = both_previews("both-panes-resized", resized, updated_placements)
    resized_a, resized_b = updated_placements()

    def close_and_return(directory, inactive, label, image_id, remaining, closed, primary, other_primary):
        offset, inactive_offset = len(read_capture(directory)), len(read_capture(inactive))
        input_log = "wire-input.log"
        input_offset = len(read_capture(directory, input_log))
        inactive_input_offset = len(read_capture(inactive, input_log))
        desktop.key("Escape")
        delete = f"\x1b_Ga=d,d=I,i={image_id},q=2;".encode()
        wait_for(lambda: delete in read_capture(directory)[offset:],
                 f"{label} Escape closed its own pane's image", app)
        wait_for(lambda: KITTY_ESCAPE.search(read_capture(directory, input_log)[input_offset:]),
                 f"{label} Escape reached the focused pane's PTY", app)
        capture_colors(desktop, f"{label}-closed", remaining, closed, size=resized)
        if (DELETE_IMAGE.search(read_capture(inactive)[inactive_offset:])
                or KITTY_ESCAPE.search(read_capture(inactive, input_log)[inactive_input_offset:])):
            raise RuntimeError(f"{label} Escape reached the other pane")
        offset = len(read_capture(directory))
        desktop.key("Escape")
        time.sleep(.2)
        desktop.key("ctrl+d")
        wait_for(lambda: (directory / "codex-exited").is_file()
                 and LEAVE_ALT_SCREEN in read_capture(directory)[offset:], f"{label} Codex exit", app)
        restored = capture_colors(desktop, f"{label}-primary-restored", (primary,) + remaining + other_primary,
                                  closed, size=resized)
        token = f"{PRIMARY_INPUT}-{label}"
        desktop.type(token)
        desktop.key("Return")
        received = directory / "primary-input.txt"
        wait_for(lambda: received.is_file() and received.read_text() == token + "\n",
                 f"{label} primary input from its focused native pane", app)
        if token.encode() in read_capture(inactive, "wire-input.log"):
            raise RuntimeError(f"{label} token leaked to the other native pane")
        return restored

    def focus_preview(box):
        # A transcript click changes Codex's internal focus. Click its image
        # to focus the native pane while keeping Escape on the sidebar.
        x0, y0, x1, y1, _ = box
        desktop.click((x0 + x1) // 2, (y0 + y1) // 2)
        time.sleep(.3)

    focus_preview(after[0])
    both_previews("both-after-focus-first", resized, updated_placements)
    a["primary_restored"] = close_and_return(first, second, "first", resized_a[-1],
                                             SECOND_COLORS, COLORS, PRIMARY_COLOR, ())
    focus_preview(after[len(COLORS)])
    b["primary_restored"] = close_and_return(second, first, "second", resized_b[-1],
                                             (), all_colors, SECOND_PRIMARY_COLOR, (PRIMARY_COLOR,))
    for directory in (first, second):
        (directory / "checked-primary-input").touch()
    return {"native_panes": {"orientation": split, "first": a, "second": b, "simultaneous_pixels": before,
                             "resize": {"window_size": resized, "first": resized_a,
                                        "second": resized_b, "simultaneous_pixels": after},
                             "primary_input_isolated": True}}


def file_links(desktop, name, *, hovered=None):
    """Find the two underlined links without a nested 'script' PTY.

    A recording proxy would be the foreground job instead of the real Codex
    executable. Use only visible link pixels for this case.
    """
    with Image.open(desktop.screenshot(name)) as source:
        image = source.convert("RGB")
    pixels = image.load()
    links = []
    for y in range(90, image.height - 70):
        start = None
        for x in range(image.width * 2 // 3):
            r, g, b = pixels[x, y]
            # GTK can paint an antialiased underline as pale as (83, 109, 151).
            blue = b > 125 and b - g > 20 and g - r > 16
            # Codex 0.180 renders the hovered link in white. WebKit can
            # retain that hover even after opening the corresponding file.
            if blue or (105 < r <= g <= b and b - r < 35):
                if start is None:
                    start = x
                    normal = blue
            elif start is not None:
                if x - start > 70 and (not links or y - links[-1][1] > 12):
                    links.append(((x + start) // 2, y - 4, start, normal))
                start = None
    # Both labels start in the same column and differ by two characters.
    # Never accept two neutral rules or a lone sidebar button as links.
    for index, (x, y, start, normal) in enumerate(links):
        for xx, yy, left, other in links[index + 1:]:
            if ((normal or other) and (hovered is None or not (normal, other)[hovered])
                    and abs(left - start) <= 3
                    and 75 <= yy - y <= 240 and 3 <= xx - x <= 20):
                return [(x, y), (xx, yy)]


def file_link_hover(backend, name, merge):
    # Only WebKit reliably paints the CLI's white hover underline. Other
    # renderers keep the link blue even with the pointer over its glyphs.
    # Verify each click through the active tab and exact clipboard exports.
    return name == "aether" and (backend == "wayland" or merge)


def click_file_link(desktop, point, index, *, hover):
    if not hover:
        desktop.click(*point)
        if index == 0 and not isinstance(desktop, WaylandWindow):
            # Leave both underlines visible for the second reader probe.
            desktop.move(point[0] + 180, point[1])
        return
    # The frontend forwards motion through the PTY. A fixed delay can put the
    # click on the revision that precedes Codex's hover repaint. Observe
    # the requested underline turning white before issuing a single click.
    # The headless compositor can include the software I-beam cursor in
    # grim captures. Keep it above the underline, inside the same text row.
    target = (point[0], point[1] - 7) if isinstance(desktop, WaylandWindow) else point
    desktop.move(*target)

    def at_link():
        links = file_links(desktop, f"hover-{index}", hovered=index)
        return links and links[index] == point

    wait_for(at_link, "hover over the requested Codex link", desktop.app)
    desktop.press_release(*target)


def active_file_tab(desktop, name):
    # The selected tab in this dark test profile is the only broad inverse
    # or blue strip in the top of the right-hand terminal column.
    with Image.open(desktop.screenshot(name)) as source:
        image = source.convert("RGB")
    pixels = image.load()
    for y in range(70, 235):
        start = None
        gaps = 0
        for x in range(image.width * 3 // 5, image.width):
            _, g, b = pixels[x, y]
            if g > 134 and b > 190:
                if start is None:
                    start = x
                    gaps = 0
            elif start is not None:
                # GTK may leave a one-pixel seam between adjacent runs of
                # the same background. Keep the original bright-pixel minimum.
                if gaps < 2 and x + 1 < image.width:
                    _, next_g, next_b = pixels[x + 1, y]
                    if next_g > 134 and next_b > 190:
                        gaps += 1
                        continue
                if x - start - gaps > 75:
                    # In a short Forge block the top of the tab can be
                    # clipped. Keep the click inside the visible highlight.
                    bottom = y
                    for yy in range(y + 1, y + 17):
                        bright = sum(g > 134 and b > 190 for _, g, b in
                                     (pixels[xx, yy] for xx in range(start, x)))
                        if bright * 2 < x - start:
                            break
                        bottom = yy
                    return start + (x - start) // 3, (y + bottom) // 2
                start = None


def double_click_file_tab(desktop):
    x, y = wait_for(lambda: active_file_tab(desktop, "active-tab"),
                    "the active Codex file tab", desktop.app, timeout=5)
    desktop.command("xdotool", "mousemove", "--window", desktop.window, str(x), str(y))
    time.sleep(.15)
    desktop.command("xdotool", "click", "--repeat", "2", "--delay", "175", "1")


def collection_controls(desktop):
    app = desktop.app
    marker = None

    def clipboard():
        return read_clipboard(desktop)

    def sentinel():
        nonlocal marker
        # A previous owner can be visible until the new one claims the clipboard.
        marker = f"collection-sentinel-{time.monotonic_ns()}"
        write_clipboard(desktop, marker)
        wait_for(lambda: clipboard() == marker,
                 "collection clipboard sentinel", app, timeout=4)

    step = 0

    def gesture(key):
        nonlocal step
        step += 1
        desktop.key(key)
        time.sleep(.65)
        desktop.screenshot(f"collection-{step:02}-{key}")

    def unchanged(label):
        if clipboard() != marker:
            raise RuntimeError(label + " changed the clipboard")

    return clipboard, sentinel, gesture, unchanged


def excerpt_text(desktop, name):
    # These fixture rows repeat "fn example_NNN() {}". Sample the code
    # below the four highlighted lines, away from tabs and the scrollbar.
    with Image.open(desktop.screenshot(name)) as frame:
        w, h = frame.size
        code = frame.crop((w * 72 // 100, h * 3 // 10, w * 94 // 100, h // 2))
        text = code.convert("L").point(lambda luma: 255 if luma >= 100 else 0)
    # Discard blank and partial WebKit frames and the opening indicator.
    if text.histogram()[255] * 100 >= text.width * text.height:
        return text


def select_adjacent_excerpt(desktop, point, *, hover):
    before = None
    if isinstance(desktop, WaylandWindow):
        before = wait_for(lambda: excerpt_text(desktop, "merge-before"),
                          "rendered code before the second selection", desktop.app, timeout=8)
    click_file_link(desktop, point, 1, hover=hover)
    time.sleep(.65)
    if before is None:
        return

    # Wayland can acknowledge a click before the new range has rendered.
    # Both ranges share a tab. Wait for two matching frames where the
    # digits changed across several rows but most of the code stayed put.
    previous = None
    ink = before.histogram()[255]

    def settled():
        nonlocal previous
        current = excerpt_text(desktop, "merge-after")
        stable = current is not None and current == previous
        previous = current
        if not stable or current.size != before.size:
            return False
        delta = ImageChops.difference(before, current)
        bounds = delta.getbbox()
        return (bounds is not None and bounds[3] - bounds[1] >= delta.height // 2
                and ink // 50 < delta.histogram()[255] < ink // 3)

    wait_for(settled, "the adjacent code range to finish rendering", desktop.app, timeout=8)


def check_merge_excerpts(desktop, source, vim, system, *, hover=False):
    """Prove that 9 merges real slots while 0 leaves both ranges intact."""
    app = desktop.app
    clipboard, sentinel, gesture, unchanged = collection_controls(desktop)

    def reference(first, last):
        path = str(source).replace(" ", "%20")
        return f"[{source.name}:{first}-{last}]({path}#L{first}-L{last})"

    def code(first, last):
        lines = "".join(f"fn example_{n:03}() {{}}\n" for n in range(first, last + 1))
        return f"\n\n```rust\n{lines}```"

    def expect(key, value, label):
        # Require a fresh write even if a previous probe copied the same text.
        sentinel()
        gesture(key)
        try:
            wait_for(lambda: clipboard() == value, label, app, timeout=5)
        except TimeoutError as error:
            raise TimeoutError(f"{error}. Private clipboard after {key}: {clipboard()!r}") from error

    first = reference(42, 45)
    second = reference(46, 49)
    combined = reference(42, 49)
    portable = f"` {source.name}:42-49 `" + code(42, 49)
    sentinel()
    gesture("a")
    unchanged("Collecting the first range")
    expect("l", first, "first range")
    desktop.key("Escape")
    time.sleep(.4)
    _, point = wait_for(lambda: file_links(desktop, "merge-links"), "adjacent link", app)
    select_adjacent_excerpt(desktop, point, hover=hover)
    # Rendering is only a readiness check. Require the exact new highlight.
    expect("y", second, "second highlight")
    sentinel()
    gesture("a")
    unchanged("Collecting the adjacent range")
    expect("l", first + "\n" + second, "two unmerged ranges in order")
    expect("0", "File 1 · " + portable, "portable export of both ranges")
    expect("2", f"` {source.name}:46-49 `" + code(46, 49), "second slot after export")
    sentinel()
    gesture("9")
    unchanged("Merging adjacent ranges")
    gesture("2")
    unchanged("Copying the released slot")
    expect("1", portable, "merged slot without a directory")
    expect("w", combined + code(42, 49), "merged link and exact source lines")
    # Re-adding the active highlight exercises a contained overlap. The
    # combined excerpt must survive without duplicate lines or a second slot.
    sentinel()
    gesture("a")
    unchanged("Collecting a contained range")
    expect("l", combined + "\n" + second, "reused second slot")
    sentinel()
    gesture("9")
    unchanged("Merging overlapping ranges")
    expect("l", combined, "one remaining link")
    expect("w", combined + code(42, 49), "merged source after overlap")
    sentinel()
    gesture("u")
    gesture("l")
    unchanged("Dropping the merged excerpt")
    # A lost u followed by a lost l would also leave the sentinel intact.
    # Re-add the still-highlighted range. No merged slot may precede it.
    gesture("a")
    unchanged("Re-adding after dropping the merged excerpt")
    expect("l", second, "only the second range after dropping the merged excerpt")
    if vim.exists() or system.exists():
        raise RuntimeError("Merging excerpts launched an editor or viewer")
    return {"merge_adjacent": True, "merge_overlap": True, "merged_lines": [42, 49],
            "export_preserved_slots": True, "slot_reused": True,
            "merge_preserved_clipboard": True, "drop_merged": True}


def check_collection(desktop, source, page, link, vim, system, first_tab, *, hover=False):
    """Start on the highlighted Rust preview with a private clipboard."""
    app = desktop.app
    clipboard, sentinel, gesture, unchanged = collection_controls(desktop)
    rust_reference = f"[{source.name}:42-45]({link})"
    page_reference = f"[{page.name}:1]({page}#L1)"
    rust_quote = rust_reference + "\n\n```rust\n" + "".join(
        f"fn example_{n:03}() {{}}\n" for n in range(42, 46)) + "```"
    page_quote = page_reference + "\n\n```tsx\n" + page.read_text() + "```"
    rust_portable = f"` {source.name}:42-45 `" + rust_quote.removeprefix(rust_reference)
    page_portable = f"` {page.name}:1 `" + page_quote.removeprefix(page_reference)
    sentinel()
    gesture("a")
    unchanged("Collecting Rust")
    desktop.key("Escape")
    time.sleep(.4)
    _, second = wait_for(lambda: file_links(desktop, "collection-links"),
                         "second file link", app)
    click_file_link(desktop, second, 1, hover=hover)
    # The second link opens a new tab to the right. On slower renderers
    # the old frame can persist beyond the key delay. Never type into it.
    def second_tab():
        point = active_file_tab(desktop, "collection-second")
        return point and point[0] > first_tab[0] + 60

    wait_for(second_tab, "the second file tab to become active", app, timeout=6)
    gesture("a")
    gesture("i")
    unchanged("Inspecting collection")
    gesture("9")
    unchanged("Keeping ranges from separate files in distinct slots")
    gesture("8")
    unchanged("Copying an empty slot")
    gesture("0")
    wait_for(lambda: clipboard() == f"File 1 · {rust_portable}\n\nFile 2 · {page_portable}",
             "merged Markdown with no directory names", app, timeout=5)
    gesture("1")
    wait_for(lambda: clipboard() == rust_portable,
             "first excerpt from the inactive file", app, timeout=5)
    gesture("w")
    wait_for(lambda: clipboard() == rust_quote + "\n\n" + page_quote,
             "two collected Markdown excerpts", app, timeout=5)
    gesture("l")
    wait_for(lambda: clipboard() == rust_reference + "\n" + page_reference,
             "two collected reference links", app, timeout=5)
    source.write_text("// inserted above selection\n" + source.read_text())
    sentinel()
    gesture("w")
    unchanged("Shifted source before relocation")
    gesture("n")
    unchanged("Relocating excerpts")
    shifted = f"[{source.name}:43-46]({link.removesuffix('#L42-L45')}#L43-L46)"
    gesture("l")
    wait_for(lambda: clipboard() == shifted + "\n" + page_reference,
             "relocated link and unchanged second file", app, timeout=5)
    gesture("w")
    wait_for(lambda: clipboard() == rust_quote.replace(rust_reference, shifted) + "\n\n" + page_quote,
             "relocated Markdown", app, timeout=5)
    relocated = source.read_text()
    changed = relocated.replace("fn example_042() {}", "fn changed_042() {}")
    source.write_text(changed)
    sentinel()
    gesture("i")
    unchanged("Checking stale excerpts")
    gesture("n")
    unchanged("Rejecting changed source")
    gesture("9")
    unchanged("Rejecting a merge with stale source")
    gesture("w")
    unchanged("Stale Markdown bundle")
    gesture("l")
    unchanged("Stale link bundle")
    gesture("0")
    unchanged("Stale merged Markdown")
    gesture("1")
    unchanged("Stale first slot")
    gesture("2")
    wait_for(lambda: clipboard() == page_portable, "valid second slot beside a stale first slot",
             app, timeout=5)
    # Restore the fixture, without a new Add, to verify both original slots.
    source.write_text(relocated)
    gesture("w")
    wait_for(lambda: clipboard() == rust_quote.replace(rust_reference, shifted) + "\n\n" + page_quote,
             "both excerpts after a refused merge", app, timeout=5)
    source.write_text(changed)
    sentinel()
    gesture("g")
    unchanged("Removing stale excerpts")
    gesture("l")
    wait_for(lambda: clipboard() == page_reference, "retained TSX reference", app, timeout=5)
    gesture("w")
    wait_for(lambda: clipboard() == page_quote, "retained TSX excerpt", app, timeout=5)
    sentinel()
    gesture("u")
    gesture("w")
    unchanged("Removing last excerpt")
    gesture("a")
    gesture("z")
    gesture("l")
    unchanged("Clearing collection")
    # Keep a nonempty collection in both text fields. If a copy key leaks
    # into the local sidebar actions it would overwrite the sentinel.
    gesture("a")
    gesture("l")
    wait_for(lambda: clipboard() == page_reference, "active collection", app, timeout=5)
    sentinel()
    for field, key in (("search", "F3"), ("composer", "Escape")):
        desktop.key(key)
        time.sleep(.2)
        if field == "composer":
            sidebar_chord(desktop, "c", .2)
        desktop.type(COLLECTION_DIGITS + "linwgauz", delay="100")
        time.sleep(.4)
        desktop.screenshot("collection-" + field)
        unchanged("Typing in " + field)
    if vim.exists() or system.exists():
        raise RuntimeError("Collection gestures launched an editor or viewer")
    return {"collection": True, "markdown": True, "links": True,
            "portable_markdown": True, "single_slot": True, "merge_guards": True,
            "relocation": True, "stale_inactive_source": True, "remove_stale": True,
            "remove_last": True, "clear": True, "input_isolated": True}


def check_artifact_cursor(desktop, links):
    from Xlib import display

    connection = display.Display(desktop.env["DISPLAY"])
    try:
        connection.xfixes_query_version()

        def cursor(x, y):
            desktop.command("xdotool", "mousemove", "--window", desktop.window, str(x), str(y))
            time.sleep(.24)
            image = connection.xfixes_get_cursor_image(connection.screen().root)
            # Serial numbers can change for identical shapes. Compare the
            # actual cursor pixels and hotspot instead.
            return image.width, image.height, image.xhot, image.yhot, tuple(image.cursor_image)

        # Some window toolkits inherit Xvfb's root cursor until the first
        # explicit cursor change. Enter a link once before measuring text.
        start, end, y = links[0]
        cursor((start + end) // 2, y)
        samples = []
        for start, end, y in links:
            span = end - start
            plain = cursor(start - 28, y)
            left = cursor(start + span // 8, y)
            right = cursor(end - span // 8, y)
            restored = cursor(end + 28, y)
            samples.append([list(shape[:4]) for shape in (plain, left, right, restored)])
            if left == plain or right != left or restored != plain:
                raise RuntimeError(f"Unstable artifact hover at {start}..{end}, y={y}: {samples[-1]}")
        return samples
    finally:
        connection.close()


def check_sandbox_links(desktop, paths, opened, hover=False):
    """Click visible destinations after wide labels, never hidden link metadata."""
    with Image.open(desktop.screenshot("sandbox")) as pic:
        image = pic.convert("RGB")
    links = []
    pixels = image.load()
    for y in range(90, image.height - 60):
        start = None
        for x in range(330, image.width):
            r, g, b = pixels[x, y]
            if b > 117 and b - g > 16 and g - r > 14:
                if start is None:
                    start = x
            elif start is not None:
                if x - start > 180 and (not links or y - links[-1][2] > 12):
                    links.append((start, x, y - 5))
                start = None
    if len(links) != len(paths):
        raise RuntimeError(f"Found {len(links)} visible sandbox links, expected {len(paths)}")

    def calls():
        return opened.read_text().splitlines() if opened.exists() else []

    hover_samples = check_artifact_cursor(desktop, links[:-1]) if hover else []
    if calls():
        raise RuntimeError("Hover activated a file")
    expected = []
    for (_, path), (start, end, y) in zip(paths[:-1], links):
        desktop.click((start + end) // 2, y)
        expected.append(str(path))
        wait_for(lambda: len(calls()) >= len(expected), f"system viewer for {path.name}",
                 desktop.app, timeout=4)
        if calls() != expected:
            raise RuntimeError(f"Unexpected sandbox viewer targets: {calls()}")
    start, end, y = links[0]
    desktop.click(start - 28, y)
    # Leave and return to the same link. Press/release coordinates alone
    # cannot distinguish this from a click.
    for action in [("mousemove", "--window", desktop.window, str(start + 40), str(y)),
                   ("mousedown", "1"), ("mousemove_relative", "--", "82", "0"),
                   ("mousemove_relative", "--", "-82", "0"), ("mouseup", "1")]:
        desktop.command("xdotool", *action)
        time.sleep(.09)
    left, right, bottom = links[-1]
    desktop.click((left + right) // 2, bottom)
    time.sleep(.85)
    desktop.screenshot("missing")
    if calls() != expected:
        raise RuntimeError("Adjacent text, drag or missing file triggered an extra open")
    return {"sandbox_files": [p.name for _, p in paths[:-1]], "no_extra_opens": True,
            "cursor_samples": hover_samples}


def vim_record_ready(path, index=1):
    # Vim opens the append-only file before writing the path, project and
    # line number. Don't decode a partial UTF-8 path or accept an empty file.
    return path.is_file() and path.read_bytes().count(b"\n") >= 3 * index


def check_enter_files(desktop, source, page, vim, system):
    """Enter previews, e edits from either the reader or the chooser."""
    app = desktop.app
    closed = vim.with_name("vim-closed")
    sentinel = "sidebar-enter"
    write_clipboard(desktop, sentinel)
    wait_for(lambda: read_clipboard(desktop) == sentinel, "Enter clipboard sentinel", app, timeout=4)
    expected = []
    for index, (path, moves) in enumerate(((source, ("Down", "Down")), (page, ("Up",))), 1):
        # The first chooser starts at New side chat. The second keeps the
        # selected Rust file, immediately below the TSX file.
        sidebar_chord(desktop, "t", .25)
        for key in moves:
            desktop.key(key)
            time.sleep(.25)
        desktop.screenshot(f"chooser-{index}")
        if system.exists() or (vim.exists() and vim.read_text().splitlines() != expected):
            raise RuntimeError("Browsing the chooser opened a file")
        if index == 1:
            desktop.key("Return")
            wait_for(lambda: active_file_tab(desktop, "enter-preview"),
                     "Codex file preview after Enter", app, timeout=6)
            # A mistaken automatic launch can briefly show the tab before
            # the workbench opens. Let the VimEnter recorder run as well.
            time.sleep(1)

            def preview_only():
                if vim.exists() or system.exists():
                    raise RuntimeError("Enter did not stay in the Codex preview")
                # WebKit can briefly expose only the damaged region while
                # repainting. Require a second visible tab before editing.
                return active_file_tab(desktop, "preview-only")

            wait_for(preview_only, "the file preview to stay open after Enter", app, timeout=5)
        # Edit the first file from its preview, the second directly from Files.
        desktop.key("e")
        wait_for(lambda: vim_record_ready(vim, index),
                 f"Vim after e on {path.name}", app, timeout=8)
        desktop.screenshot(f"vim-{index}")
        expected.extend([str(path), str(source.parent), "1"])
        if vim.read_text().splitlines() != expected or system.exists():
            raise RuntimeError(f"e did not open just {path.name} in the project Vim")
        if index == 1:
            desktop.key("shift+a")
            desktop.type(" // saved", delay="60")
            desktop.key("Escape")
            wait_for(vim.with_name("vim-edited").is_file, "leaving insert mode", app)
        desktop.type(":wq" if index == 1 else ":q", delay="60")
        desktop.key("Return")
        wait_for(lambda: closed.exists() and len(closed.read_text().splitlines()) == index,
                 "Vim exit", app, timeout=7)
        wait_for(lambda: file_links(desktop, f"reply-{index}")
                 and active_file_tab(desktop, f"returned-{index}"),
                 "original conversation and selected file preview", app, timeout=7)
    if source.read_text().splitlines()[0] != "fn example_001() {} // saved":
        raise RuntimeError("Vim did not save to the original file")
    if read_clipboard(desktop) != sentinel:
        raise RuntimeError("Previewing or editing changed the clipboard")
    if system.exists() or vim.read_text().splitlines() != expected:
        raise RuntimeError("Unexpected additional editor or viewer")
    return {"enter_preview": source.name, "edit_preview": source.name,
            "edit_selection": page.name, "saved": True,
            "returned_to_codex": True, "clipboard_preserved": True}


def cli_identity(pid_file, codex):
    """Pin just the fixture's exec'd CLI and its controlling input device."""
    raw = pid_file.read_text().strip()
    if not raw.isascii() or not raw.isdecimal():
        raise RuntimeError("Invalid fixture CLI identity")
    pid = int(raw)
    proc = Path("/proc") / raw
    try:
        # stat comm may contain spaces or parentheses; starttime is field 22.
        start = proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()[19]
        if not proc.joinpath("exe").samefile(codex):
            raise RuntimeError("Fixture process is no longer the Codex executable")
        descriptor = proc / "fd/0"
        device = descriptor.stat()
        if not stat.S_ISCHR(device.st_mode) or not os.readlink(descriptor).startswith("/dev/pts/"):
            raise RuntimeError("Fixture CLI is not attached to the original PTY")
    except (OSError, IndexError) as error:
        raise RuntimeError("Fixture CLI identity is unavailable") from error
    return pid, start, device.st_dev, device.st_ino, device.st_rdev


def wait_for_draft(desktop):
    # A compositor acknowledgement can precede WebKit rendering the end of
    # the prompt by several frames. Return during that burst inserts a newline.
    # Observe stable light text in the lower pane, ignoring the blue caret.
    previous = None
    changed = 0

    def settled():
        nonlocal previous, changed
        with Image.open(desktop.screenshot("cold-draft")) as frame:
            w, h = frame.size
            text = frame.crop((w // 5, h * 2 // 3, w * 2 // 3, h)).getchannel("R")
            pixels = text.point(lambda r: 255 if r > 175 else 0, "1").tobytes()
        now = time.monotonic()
        if previous != pixels:
            previous, changed = pixels, now
            return False
        return now - changed >= .6

    wait_for(settled, "composer to finish painting the follow-up", desktop.app, timeout=12)


def visible_followup_marker(screenshot):
    # OCR only the disposable frontend window, not the response body or the
    # CLI log: those can be correct even while no reply is painted. Exact
    # complete words on one line; no fuzzy substitutions or normalization.
    result = subprocess.run(
        ["tesseract", str(screenshot), "stdout", "-l", "eng", "--psm", "11"],
        capture_output=True, text=True, check=True, timeout=5,
    )
    return any(re.search(r"(?<!\w)" + re.escape(COLD_EDIT_VISIBLE_MARKER) + r"(?!\w)", line)
               for line in result.stdout.splitlines())


def check_cold_edit(desktop, source, vim, system, fixture, pid_file, codex, *, require_visible=False):
    """Direct e from a fresh chooser, then a real second turn in the same CLI."""
    app = desktop.app
    closed = vim.with_name("vim-closed")
    sentinel = "sidebar-cold-edit"
    write_clipboard(desktop, sentinel)
    wait_for(lambda: read_clipboard(desktop) == sentinel, "cold edit clipboard sentinel", app, timeout=4)
    before = cli_identity(pid_file, codex)
    original = source.read_bytes()
    if vim.exists() or system.exists() or active_file_tab(desktop, "cold-initial"):
        raise RuntimeError("Cold chooser started with a file tab or launch")
    sidebar_chord(desktop, "t", .25)
    for key in ("Down", "Down"):
        desktop.key(key)
        time.sleep(.25)
    desktop.screenshot("cold-chooser")
    if vim.exists() or system.exists():
        raise RuntimeError("Browsing the cold chooser opened a file")
    desktop.key("e")
    wait_for(lambda: vim_record_ready(vim), "Vim after direct e on cold chooser", app, timeout=8)
    expected = [str(source), str(source.parent), "1"]
    if vim.read_text().splitlines() != expected or system.exists():
        raise RuntimeError("Cold e did not open just the exact project file in Vim")
    desktop.screenshot("cold-vim")
    desktop.type(":q", delay="60")
    desktop.key("Return")
    wait_for(lambda: closed.exists() and closed.read_text().splitlines() == ["closed"],
             "cold Vim exit", app, timeout=7)
    wait_for(lambda: file_links(desktop, "cold-returned-links")
             and active_file_tab(desktop, "cold-returned-preview"),
             "original conversation and new file preview", app, timeout=7)
    if cli_identity(pid_file, codex) != before:
        raise RuntimeError("Codex CLI or PTY changed after editor exit")
    if require_visible and visible_followup_marker(desktop.screenshot("cold-before-followup")):
        raise RuntimeError("Follow-up marker was already visible before input")
    # A real ordinary e key must reach the composer, not dispatch to Vim.
    desktop.key("Escape")
    time.sleep(.2)
    sidebar_chord(desktop, "c", .2)
    desktop.key("e")
    desktop.type(COLD_EDIT_PROMPT[1:], delay="60")
    # Wait for Codex's paste-burst timer to settle before a single Return.
    # Otherwise a congested desktop can leave the newline in the draft.
    time.sleep(.35)
    if isinstance(desktop, WaylandWindow):
        wait_for_draft(desktop)
    else:
        desktop.screenshot("cold-draft")
    desktop.key("Return")
    fixture.wait_receipt("cold-edit-prompt-received", timeout=12)
    fixture.wait_receipt("cold-edit-completed-flushed", timeout=6)
    desktop.screenshot("cold-followup")
    if require_visible:
        wait_for(lambda: visible_followup_marker(desktop.screenshot("cold-followup-visible")),
                 "the completed follow-up marker in the native window", app, timeout=12)
    if cli_identity(pid_file, codex) != before:
        raise RuntimeError("Codex CLI or PTY changed during the second turn")
    if (vim.read_text().splitlines() != expected or system.exists()
            or source.read_bytes() != original):
        raise RuntimeError("Composer e or Enter triggered another file action or edit")
    if read_clipboard(desktop) != sentinel:
        raise RuntimeError("Cold edit changed the clipboard")
    return {"cold_edit_selection": source.name, "returned_to_codex": True,
            "same_cli_pty": True, "followup_received": True, "clipboard_preserved": True,
            "followup_visible": require_visible}


def html_fixture(work):
    source, style = work / "report.html", work / "report.css"
    source.write_text("""<!doctype html><link rel="stylesheet" href="report.css">
        <body><div id="top">xneedle</div>
        <div style="margin-top:1500px">Needle</div>
        <div id="bottom" style="margin-top:1500px">needle</div>
        <script>history.scrollRestoration = "manual"; document.body.className = "ready"</script>""")
    style.write_text(".ready div { width:200px; height:80px }"
                     f".ready #top {{background:rgb{COLORS[0]}}}"
                     f".ready #bottom {{background:rgb{COLORS[1]}}}")
    return source, style


def check_html_preview(desktop, name, source, style, vim, system):
    """Distinguish a source-only click, WebKit rendering and the desktop fallback."""
    app = desktop.app
    before = source.read_bytes()

    def window():
        ids = desktop.named_windows(source.name)
        if len(ids) > 1 or desktop.window in ids:
            raise RuntimeError("Expected one separate local HTML preview")
        return ids[0] if ids else None

    if window():
        raise RuntimeError("Opening the source reader ran the HTML page")
    desktop.key("o")
    preview = wait_for(window, "local HTML preview window", app)
    desktop.focus_window(preview)

    def marker(label, color, width):
        def rendered():
            path = desktop.screenshot(f"html-{label}", window=preview)
            box = color_bounds(path, [color])[0]
            if box[4] > 4_000 and abs(painted_width([box]) - width) <= 1:
                return box

        return wait_for(rendered, f"HTML preview {label} ({width}px)", app, timeout=10)

    initial = marker("initial", COLORS[0], 200)
    desktop.key("ctrl+equal")
    width = 220 if name == "frost" else 230
    zoomed = marker("zoom", COLORS[0], width)
    # Only the last hit satisfies both case and word-start constraints.
    for key in ("ctrl+f", "ctrl+i", "ctrl+b"):
        desktop.key(key)
    desktop.type("needle")
    found = marker("found", COLORS[1], width)
    desktop.key("Escape")
    replacement = style.with_suffix(".tmp")
    replacement.write_text(style.read_text().replace(str(COLORS[1]), str(COLORS[2])))
    replacement.replace(style)
    updated = marker("updated", COLORS[2], width)
    desktop.key("ctrl+0")
    reset = marker("reset", COLORS[2], 200)
    desktop.key("Escape")
    wait_for(lambda: not window(), "HTML preview to close", app)
    desktop.focus_window(desktop.window)
    wait_for(lambda: active_file_tab(desktop, "source-after"), "original source tab", app)
    if vim.exists() or system.exists() or source.read_bytes() != before:
        raise RuntimeError("The HTML preview edited the source or launched another app")
    return {"html_preview": source.name, "initial": initial, "zoomed": zoomed,
            "match_case_and_word_start": found, "live_css": updated, "reset": reset,
            "returned_to_source": True}


def check_files(base, name, binary, output, codex, mode, renderer, collection=False, sandbox=None,
                hover=False, collection_helper=None, enter_files=False, cold_edit=False, merge=False,
                backend="x11", pointer_client=None, html_preview=False, cold_edit_visible=False):
    with base.LoopbackResponses() as fixture:
        env, work = prepare(base, fixture, output, codex)
        source = work / ("文  档.rs" if merge else "文 档.rs")
        # A unique row also exercises narrow layouts without line numbers.
        source.write_text("".join(f"fn example_{n:03}() {{}}\n" for n in range(1, 101)))
        page = work / "application.TSX"
        page.write_text("export const App = () => <div />;\n")
        link = str(source).replace(" ", "%20") + "#L42-L45"
        second_link = f"{page}#L1" if collection else page
        if merge:
            second_link = str(source).replace(" ", "%20") + "#L46-L49"
        if html_preview:
            source, page = html_fixture(work)
            link = str(source).replace(" ", "%20") + "#L1"
            second_link = page
        fixture.server.RequestHandlerClass = preview_response(
            base, link, second_link, files=True, sandbox=sandbox, cold_edit=cold_edit, merge=merge,
            html_preview=html_preview, cold_edit_visible=cold_edit_visible)
        # Keep the actual Codex executable in the PTY foreground. The local
        # response fixture doesn't need a background plugin catalog clone.
        launch = shlex.join([str(output / "bin/codex"), "--no-daemon", base.PROMPT])
        # Keep the real CLI in the foreground. An optional test helper can
        # issue synchronized redraws on this fixture's own PTY.
        prelude = ""
        if collection and collection_helper:
            prelude = shlex.join([*collection_helper, str(output)]) + " &\n"
        pid_file = output / "fixture-cli-pid"
        if cold_edit:
            prelude += f'printf "%s\\n" "$$" > {shlex.quote(str(pid_file))}\n'
        if name == "aether":
            # Aether opens its own shell. Put the fixture environment in
            # the launcher so WebKit need only type the executable path.
            variables = [f"{key}={env[key]}" for key in ("CODEX_HOME", "NO_PROXY", "no_proxy")]
            prelude = shlex.join(["export", *variables]) + "\n" + prelude
        Path(env["SHELL"]).write_text(
            f"#!/bin/sh\ncd {shlex.quote(str(work))} || exit 1\n"
            f"export SHELL=/bin/sh GIT_ALLOW_PROTOCOL=file\n{prelude}exec {launch}\n")
        (output / "bin/xdg-open").write_text(
            '#!/bin/sh\nset -eu\ntest "$#" -eq 1\nprintf "%s\\n" "$1" >> "$HOME/system-open"\n')
        home = Path(env["HOME"])
        (home / ".vimrc").write_text(
            "set nocompatible shell=/bin/sh scrolloff=5\n"
            "if exists('+splitkeep') | set splitkeep=screen | endif\n"
            # The first workbench resize can move the cursor after VimEnter.
            "function! CheckPreview(timer)\n"
            "  call writefile([string(getmatches()), &filetype], $HOME .. '/vim-view', 'a')\n"
            "  call writefile([expand('%:p'), $JTERM_VIM9_ROOT, string(line('.'))], "
            "$HOME .. '/vim-open', 'a')\n"
            "endfunction\n"
            "autocmd VimEnter * call timer_start(400, function('CheckPreview'))\n"
            "autocmd InsertLeave * call writefile([string(getmatches())], $HOME .. '/vim-edited')\n"
            "autocmd VimLeavePre * call writefile(['closed'], $HOME .. '/vim-closed', 'a')\n")
        vim, system = home / "vim-open", home / "system-open"
        size = (1592, 850)
        with native_app(name, binary, output, env, work, mode, renderer, backend,
                        initial_size=size if backend == "wayland" else WINDOW_SIZE) as (app, env):
            desktop = native_window(app, env, output, backend, size, pointer_client)
            surface = {"pid": app.pid, "window": desktop.window} if backend == "wayland" else {}
            if name == "aether":
                open_aether_terminal(desktop)
                desktop.type(shlex.quote(env["SHELL"]), delay="2")
                desktop.key("Return")
                desktop.screenshot("terminal-launch")
            # Aether adds a cold WebKit shell and a second process launch
            # before the CLI can contact the private Responses server.
            wait_for(lambda: fixture.claimed, "local Codex response", app,
                     timeout=45 if name == "aether" else 22)
            if sandbox:
                fixture.wait_receipt("response-completed-flushed")
                time.sleep(2)
                return check_sandbox_links(desktop, sandbox, system, hover)
            wait_for(lambda: file_links(desktop, "reply"), "two file links", app)
            time.sleep(.5)
            first, _ = wait_for(lambda: file_links(desktop, "reply"), "settled links", app)
            if enter_files:
                return surface | check_enter_files(desktop, source, page, vim, system)
            if cold_edit:
                return surface | check_cold_edit(desktop, source, vim, system, fixture, pid_file, codex,
                                                 require_visible=cold_edit_visible)
            link_hover = file_link_hover(backend, name, merge)
            click_file_link(desktop, first, 0, hover=link_hover)
            first_tab = wait_for(lambda: active_file_tab(desktop, "source"),
                                 "the first file tab to become active", app, timeout=6)
            if backend == "wayland" and not link_hover:
                # Iced can read the final cursor position for a whole input
                # batch. Move off the underline only after observing the click.
                desktop.move(first[0] + 180, first[1])
            if vim.exists() or system.exists():
                raise RuntimeError("Previewing a file started an editor or viewer")

            if html_preview:
                return surface | check_html_preview(desktop, name, source, page, vim, system)
            if merge:
                return surface | check_merge_excerpts(desktop, source, vim, system, hover=link_hover)
            if collection:
                # The X11 burst driver supplies its own positional callback.
                options = {"hover": True} if link_hover else {}
                return surface | check_collection(desktop, source, page, link, vim, system, first_tab, **options)

            def reference_copied():
                return desktop.command("xclip", "-selection", "clipboard", "-o",
                                       check=False).stdout == f"[{source.name}:42-45]({link})"

            desktop.key("y")
            wait_for(reference_copied, "Markdown reference to lines 42-45", app, timeout=5)
            time.sleep(.35)
            desktop.screenshot("reference")
            if vim.exists() or system.exists():
                raise RuntimeError("Copying a reference launched an editor or viewer")
            desktop.key("o")
            time.sleep(.6)
            desktop.screenshot("editor")
            wait_for(lambda: vim_record_ready(vim), "native Vim with user's vimrc", app, timeout=7)
            expected = [str(source), str(work), "42"]
            if vim.read_text().splitlines() != expected or system.exists():
                raise RuntimeError("Vim did not open the original source at line 42 in the right project")
            matches = (home / "vim-view").read_text().splitlines()[0]
            if "'Visual'" not in matches or not all(f"[{n}]" in matches for n in range(42, 46)):
                raise RuntimeError(f"Vim did not highlight the linked range: {matches}")
            desktop.key("shift+a")
            desktop.type(" // saved", delay="60")
            desktop.key("Escape")
            wait_for((home / "vim-edited").is_file, "leaving insert mode", app, timeout=5)
            if "'Visual'" in (home / "vim-edited").read_text():
                raise RuntimeError("The temporary highlight survived editing")
            desktop.type(":wq", delay="60")
            desktop.key("Return")
            wait_for((home / "vim-closed").is_file, "Vim exit", app, timeout=7)
            if source.read_text().splitlines()[41] != "fn example_042() {} // saved":
                raise RuntimeError("Editing after the first workbench resize changed the wrong line")
            time.sleep(.65)
            _, second = wait_for(lambda: file_links(desktop, "returned"), "original Codex session", app)
            desktop.click(*second)
            time.sleep(.65)
            desktop.screenshot("tsx")
            desktop.key("o")
            time.sleep(.5)
            desktop.screenshot("restored")
            wait_for(system.is_file, "system TSX opener", app, timeout=6)
            if system.read_text().splitlines() != [str(page)] or vim.read_text().splitlines() != expected:
                raise RuntimeError("Expected one native Vim and one desktop launch")
            double_click_file_tab(desktop)
            time.sleep(.65)
            desktop.screenshot("double-click")
            wait_for(lambda: len(system.read_text().splitlines()) >= 2, "double-click on TSX tab", app, timeout=5)
            if system.read_text().splitlines() != [str(page)] * 2:
                raise RuntimeError("Double-click on the file tab did not open the active file exactly once")
            desktop.key("f")
            wait_for(lambda: len(system.read_text().splitlines()) >= 3, "containing folder", app, timeout=5)
            if system.read_text().splitlines() != [str(page), str(page), str(work)]:
                raise RuntimeError("The folder action did not open the parent directory exactly once")
            time.sleep(.5)
            desktop.key("e")
            wait_for(lambda: vim_record_ready(vim, 2), "explicit TSX edit", app, timeout=7)
            if vim.read_text().splitlines() != expected + [str(page), str(work), "1"]:
                raise RuntimeError("The explicit edit action did not open the TSX source")
            if (home / "vim-view").read_text().splitlines()[-1] != "typescriptreact":
                raise RuntimeError("Explicit edit did not detect uppercase TSX")
            desktop.screenshot("tsx-editor")
            desktop.type(":q")
            desktop.key("Return")
            wait_for(lambda: len((home / "vim-closed").read_text().splitlines()) == 2,
                     "second Vim exit", app, timeout=7)
            wait_for(lambda: file_links(desktop, "resumed"), "resumed Codex session", app)
            # Keep the preview visible. The same keys must remain ordinary text
            # in both the sidebar search and the main conversation composer.
            for field, key in (("search", "F3"), ("composer", "Escape")):
                desktop.key(key)
                time.sleep(.15)
                if field == "composer":
                    sidebar_chord(desktop, "c", .15)
                desktop.type("efovtsbdy", delay="100")
                time.sleep(.5)
                desktop.screenshot(field)
                if (vim.read_text().splitlines() != expected + [str(page), str(work), "1"]
                        or system.read_text().splitlines() != [str(page), str(page), str(work)]
                        or not reference_copied()):
                    raise RuntimeError(f"Typing in the {field} triggered a file action")
            return {"vim": source.name, "line": 42, "highlight_end": 45, "reference": True,
                    "desktop": page.name, "saved": True, "returned_to_codex": True,
                    "double_click": True, "folder": True, "edit": page.name, "input_isolated": True}


def main(*, collection_helper=None):
    default_fixture = Path(__file__).resolve().parents[2] / "frost/scripts/native_codex_responses_fixture.py"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path, help="new evidence directory")
    parser.add_argument("--codex", type=Path, default=shutil.which("codex"))
    parser.add_argument("--responses-fixture", type=Path, default=default_fixture)
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--pointer-client", type=Path, help="native-pointer executable for the Wayland backend")
    parser.add_argument("--mode", default="block", choices=("block", "chat", "unified", "vte"))
    cases = parser.add_mutually_exclusive_group()
    cases.add_argument("--collection", action="store_true",
                       help="collect code ranges, verify bundles and reject changed source files")
    cases.add_argument("--merge-excerpts", action="store_true",
                       help="merge real adjacent and overlapping excerpts, then reuse a freed slot")
    cases.add_argument("--sandbox-hover", action="store_true",
                       help="also check artifact pointer feedback with XFIXES")
    cases.add_argument("--sandbox-links", action="store_true",
                       help="click Codex artifacts in a temporary /mnt/data directory")
    cases.add_argument("--open-files", action="store_true",
                       help="copy a source reference, open a range in native Vim, view and edit TSX")
    cases.add_argument("--html-preview", action="store_true",
                       help="open a local page from the source pane and check WebKit zoom, Find and Live")
    cases.add_argument("--enter-files", action="store_true",
                       help="preview with Enter and edit with e from the preview and file list")
    cases.add_argument("--cold-edit-files", action="store_true",
                       help="edit directly from a fresh chooser and send an ordinary prompt in the same CLI")
    cases.add_argument("--image-clipboard", action="store_true",
                       help="copy an inline image, paste two attachments, and edit an unsent draft")
    cases.add_argument("--inline-image", action="store_true",
                       help="click a Markdown image embedded in the assistant reply")
    cases.add_argument("--switch-image", dest="second_size", action="store_const", const=(300, 124),
                       help="switch between two Codex image tabs")
    cases.add_argument("--large-image", dest="second_size", action="store_const", const=LARGE_IMAGE_SIZE,
                       help="switch to a 2560x1600 image and verify that its preview scales on resize")
    cases.add_argument("--switch-terminal", action="store_true",
                       help="switch and resize two native terminal tabs running independent Codex sessions")
    cases.add_argument("--split-terminal", dest="split", action="store_const", const="side-by-side",
                       help="focus and resize two simultaneously visible native Codex sessions (2560x1200 output)")
    cases.add_argument("--split-stacked", dest="split", action="store_const", const="stacked",
                       help="focus and resize two vertically stacked native Codex sessions (1800x1900 output)")
    parser.add_argument("--require-visible-followup", action="store_true",
                        help="with --cold-edit-files, require exact second reply OCR in native window")
    parser.add_argument("--ember-renderer", default="wgpu", choices=("wgpu", "glow"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    if args.require_visible_followup and (not args.cold_edit_files or not shutil.which("tesseract")):
        parser.error("--require-visible-followup needs --cold-edit-files and Tesseract with English data")
    if args.sandbox_hover:
        args.sandbox_links = True
    shared_files = args.enter_files or args.cold_edit_files or args.collection or args.merge_excerpts
    file_case = args.open_files or args.html_preview or shared_files
    private_sway = args.backend == "wayland" and (args.html_preview or shared_files)
    if private_sway:
        if not args.html_preview and not all(shutil.which(tool) for tool in ("wl-copy", "wl-paste")):
            parser.error("the native Wayland file tests need wl-clipboard")
    elif file_case or args.image_clipboard or args.sandbox_links:
        if args.backend != "x11" or (not args.sandbox_links and not args.html_preview and not shutil.which("xclip")):
            parser.error("file tests require X11 and clipboard tests also require xclip")
        if not os.environ.pop("JTERM_PRIVATE_CLIPBOARD_TEST", ""):
            env = os.environ.copy()
            for key in ("WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)
            env["JTERM_PRIVATE_CLIPBOARD_TEST"] = "1"
            return subprocess.call(["xvfb-run", "-a", "-s", "-noreset -screen 0 1700x1100x24",
                                    "dbus-run-session", "--", sys.executable, *sys.argv], env=env)
    if args.backend == "wayland":
        if not private_sway and (os.environ.get("DISPLAY")
                                 or not all(os.environ.get(k) for k in ("WAYLAND_DISPLAY", "SWAYSOCK"))):
            parser.error("launch inside a private native Sway session with Xwayland disabled")
        if not args.pointer_client or not os.access(args.pointer_client, os.X_OK):
            parser.error("provide the executable Wayland fixture with --pointer-client")
        args.pointer_client = args.pointer_client.resolve()
    elif os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in {"", "0"}:
        parser.error("launch inside a private Xvfb session")
    if not args.codex or not os.access(args.codex, os.X_OK):
        parser.error("provide an executable Codex CLI with --codex")
    targets = {}
    for entry in args.frontends:
        name, sep, path = entry.partition("=")
        if not sep or name not in APPS or name in targets or not os.access(path, os.X_OK):
            parser.error(f"invalid frontend executable {entry!r}")
        targets[name] = Path(path).resolve()
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), "Could not become a child subreaper")
    cli = args.codex.resolve()
    version = subprocess.check_output([cli, "--version"], text=True, timeout=10).strip()
    base = load_fixture(args.responses_fixture)
    output = args.output.resolve()
    os.umask(0o077)
    output.mkdir(parents=True, exist_ok=False)
    session = nullcontext()
    if private_sway:
        import native_wayland_desktop
        session = native_wayland_desktop.session(output, args.pointer_client)
    with session:
        return run_frontends(args, targets, cli, version, base, output, file_case, collection_helper)


def run_frontends(args, targets, cli, version, base, output, file_case, collection_helper):
    results = {}
    for name, binary in targets.items():
        # The Ubuntu 22.04 desktop ships Python 3.10, before hashlib.file_digest.
        checksum = hashlib.sha256()
        with binary.open("rb") as executable:
            for chunk in iter(lambda: executable.read(1024 * 1024), b""):
                checksum.update(chunk)
        digest = checksum.hexdigest()
        result = {"binary": str(binary), "sha256": digest}
        try:
            if args.sandbox_links:
                with tempfile.TemporaryDirectory(dir="/mnt/data", prefix="codex-links-") as tmp:
                    folder = Path(tmp)
                    paths = [("查看全身姿态对比", folder / "audit1.jpg"),
                             ("完整报告", folder / "report 1.md"),
                             ("任务记录", folder / "records.csv"),
                             ("文件汇总", folder / "summary.zip"),
                             ("文件已移除", folder / "missing.jpg")]
                    # xdg-open is a recorder, no real file viewer is launched.
                    for _, path in paths[:-1]:
                        path.touch()
                    result.update(check_files(base, name, binary, output / name, cli, args.mode,
                                              args.ember_renderer, sandbox=paths, hover=args.sandbox_hover))
            elif file_case:
                result.update(check_files(base, name, binary, output / name, cli, args.mode, args.ember_renderer,
                                          collection=args.collection, collection_helper=collection_helper,
                                          enter_files=args.enter_files, cold_edit=args.cold_edit_files,
                                          merge=args.merge_excerpts, backend=args.backend,
                                          pointer_client=args.pointer_client, html_preview=args.html_preview,
                                          cold_edit_visible=args.require_visible_followup))
            elif args.switch_terminal or args.split:
                result.update(check_sessions(base, name, binary, output / name, cli,
                                             args.mode, args.ember_renderer, split=args.split,
                                             backend=args.backend, pointer_client=args.pointer_client))
            else:
                result.update(check_frontend(base, name, binary, output / name, cli,
                                             args.mode, args.ember_renderer, args.second_size, args.backend,
                                             args.pointer_client, inline=args.inline_image or args.image_clipboard,
                                             clipboard=args.image_clipboard))
            result["status"] = "pass"
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            result.update(status="fail", error=str(error))
        print(name, result["status"], result.get("error", ""), flush=True)
        results[name] = result
    summary = {"codex": version, "mode": args.mode, "backend": args.backend, "frontends": results}
    if "ember" in targets:
        summary["ember_renderer"] = args.ember_renderer
    (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return 0 if all(result["status"] == "pass" for result in results.values()) else 1


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture-shell"]:
        shell(Path(sys.argv[2]), sys.argv[3], tuple(map(int, sys.argv[4:7])) or PRIMARY_COLOR)
    elif sys.argv[1:2] == ["--primary-input"]:
        primary_input(Path(sys.argv[2]))
    elif sys.argv[1:2] == ["--next-session"]:
        launch_next_session(Path(sys.argv[2]))
    else:
        sys.exit(main())
