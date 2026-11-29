#!/usr/bin/env python3
"""Check real Codex CLI sidebar pixels in five native terminal frontends.

Run with xvfb-run -a -s '-screen 0 1600x1000x24' dbus-run-session --
and pass frontend binaries as NAME=PATH. The Responses fixture uses loopback
and a throwaway Codex profile. The frontend supplies its normal PTY identity.
"""

import argparse
import ctypes
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import random
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time

from PIL import Image, ImageDraw


APPS = {"aether", "anvil", "ember", "forge", "frost"}
GTK_APPS = {"anvil", "forge"}
COLORS = ((233, 19, 93), (24, 207, 87), (20, 98, 232), (249, 196, 18))
SECOND_COLORS = ((111, 222, 41), (43, 211, 198), (228, 73, 19), (103, 35, 223))
MARKS = ((67, 233, 143), (232, 113, 28))
MARK_CELLS = ((2, 2), (20, 30))
PRIMARY_COLOR = (186, 80, 166)
PRIMARY_INPUT = "primary-handoff-73961"
LINK = "OPEN-TEST-PREVIEW"
SECOND_LINK = "OPEN-SECOND-PREVIEW"
CUP = rb"\x1b\[(\d+);(\d+)H"
ALT_SCREEN = b"\x1b[?1049h"
LEAVE_ALT_SCREEN = b"\x1b[?1049l"
LINK_POSITION = re.compile(CUP + rb"[^H\n]{0,90}" + LINK.encode())
SECOND_POSITION = re.compile(CUP + rb"[^H\n]{0,90}" + SECOND_LINK.encode())
KITTY_UPLOAD = rb"\x1b_Ga=T,t=d,f=100,c=(\d+),r=(\d+),q=2,i=(\d+),m=1,C=1;"
UPLOAD = re.compile(CUP + KITTY_UPLOAD)
MOVE = re.compile(
    CUP + rb"\x1b_Ga=d,d=i,i=(\d+),q=2;\x1b\\"
    rb"\x1b_Ga=p,i=\3,c=(\d+),r=(\d+),C=1,q=2;"
)
CONTINUATION = re.compile(rb"\x1b_Gm=0;[^\x1b]*\x1b\\")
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


def preview_response(base, image, second=None):
    class SidebarHandler(base.Handler):
        def stream(self, fixture):
            def emit(kind, **fields):
                self.wfile.write(base.sse(kind, **fields))
                self.wfile.flush()

            body = f"[{LINK}]({image})"
            if second is not None:
                body += ("\n\nThe first image shows the original palette."
                         "\n\nThe next image uses a shorter layout."
                         "\n\nClick its link to open it in another tab."
                         f"\n\n[{SECOND_LINK}]({second})")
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


def shell(output, cli):
    wait_for((output / "calibrate").is_file, "calibration request")
    sys.stdout.write("\033[?1049h\033[2J")
    for (row, col), (r, g, b) in zip(MARK_CELLS, MARKS):
        sys.stdout.write(f"\033[{row};{col}H\033[48;2;{r};{g};{b}m \033[0m")
    sys.stdout.flush()
    (output / "calibrated").touch()
    wait_for((output / "calibration-seen").is_file, "primary screen fixture request")
    r, g, b = PRIMARY_COLOR
    # Paint this once, before Codex enters its alternate screen. A primary
    # marker repainted after exit would mask a lost-screen regression.
    sys.stdout.write(f"\033[?1049l\033[2J\033[5;3H\033[48;2;{r};{g};{b}m./sidebar-colors.png\033[0m\033[8;1H")
    sys.stdout.flush()
    wait_for((output / "go").is_file, "Codex launch request")
    size = os.get_terminal_size()
    identity = dict(term=os.environ.get("TERM"), program=os.environ.get("TERM_PROGRAM"),
                    columns=size.columns, rows=size.lines)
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


def cleanup(app):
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
    children = Path(f"/proc/self/task/{os.getpid()}/children")
    deadline = time.monotonic() + 5
    while pids := children.read_text().split():
        if time.monotonic() > deadline:
            raise RuntimeError("Private frontend processes did not exit")
        sig = signal.SIGTERM if time.monotonic() < deadline - 2 else signal.SIGKILL
        for pid in map(int, pids):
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


def cell_grid(boxes):
    (x0, y0), (x1, y1) = [((l + r) / 2, (t + b) / 2) for l, t, r, b, _ in boxes]
    (row0, col0), (row1, col1) = MARK_CELLS
    width = (x1 - x0) / (col1 - col0)
    height = (y1 - y0) / (row1 - row0)
    return x0 - (col0 - .5) * width, y0 - (row0 - .5) * height, width, height


def link_position(grid, row, col, path):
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
    return x, underline - 3 if count > 28 else y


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


def prepare(base, fixture, output, codex, switch_image=False):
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
    if node := shutil.which("node"):
        (bin_dir / "node").symlink_to(Path(node).resolve())
    env["PATH"] = os.pathsep.join((str(bin_dir), env["PATH"]))
    image_path = work / "sidebar-colors.png"
    write_fixture_image(image_path, (300, 200), COLORS, 74603)
    second = work / "other-colors.png" if switch_image else None
    if second is not None:
        write_fixture_image(second, (300, 124), SECOND_COLORS, 75923)
    fixture.server.RequestHandlerClass = preview_response(base, image_path, second)
    cli = ["codex", "--no-daemon", base.PROMPT]
    launcher = output / "fixture-shell"
    command = [sys.executable, str(Path(__file__).resolve()), "--fixture-shell", str(output),
               shlex.join(cli)]
    launcher.write_text("#!/bin/sh\nexec " + shlex.join(command) + "\n")
    launcher.chmod(0o700)
    env.update(SHELL=str(launcher))
    return env, work


def check_frontend(base, app_name, binary, output, codex, mode, ember_renderer, switch_image=False):
    with base.LoopbackResponses() as fixture:
        env, work = prepare(base, fixture, output, codex, switch_image)
        env.update({key: os.environ[key] for key in ("DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS")
                    if key in os.environ})
        env.update(JTERM_WORKSPACE_STATE_DIR=str(output / "workspace"), USER="Test",
                   XDG_SESSION_TYPE="x11", GDK_BACKEND="x11", GTK_A11Y="none",
                   NO_AT_BRIDGE="1", GTK_USE_PORTAL="0", GSETTINGS_BACKEND="memory",
                   GTK_IM_MODULE="simple", WINIT_X11_SCALE_FACTOR="1", LIBGL_ALWAYS_SOFTWARE="1",
                   LP_NUM_THREADS="2", WGPU_BACKEND="vulkan", GSK_RENDERER="cairo", RUST_LOG="warn")
        env[f"{app_name.upper()}_SHELL"] = env["SHELL"]
        config_dir = Path(env["XDG_CONFIG_HOME"]) / app_name
        config_dir.mkdir(mode=0o700)
        dimension_type = ".0" if app_name == "ember" else ""
        config = (f'shell = {json.dumps(env["SHELL"])}\nterminal_mode = "{mode}"\n'
                  f"initial_width = 1356{dimension_type}\ninitial_height = 850{dimension_type}\n"
                  'restore_session = false\njsh_update_check = "never"\nui_scale = 1.0\n'
                  'agent_workspace_enabled = false\nascii_organism_enabled = false\n'
                  'eva_companion_enabled = false\nfont = "DejaVu Sans Mono 11"\nfont_scale = 1.0\n')
        if app_name == "ember":
            gpu = str(ember_renderer == "wgpu").lower()
            config += f'app_renderer = "{ember_renderer}"\ngpu_rendering = {gpu}\n'
        settings = config_dir / "config.toml"
        settings.touch(mode=0o600)
        settings.write_text(config)

        argv = [str(binary), "--no-restore"] if app_name in GTK_APPS else [str(binary)]
        with (output / "app.log").open("w") as log:
            app = subprocess.Popen(argv, cwd=work, env=env, stdout=log, stderr=log,
                                   start_new_session=True)
            try:
                return exercise(app, app_name, env, output, switch_image)
            finally:
                cleanup(app)


def exercise(app, app_name, env, output, switch_image=False):
    def command(*argv, check=True):
        return subprocess.run(argv, env=env, check=check, text=True, capture_output=True, timeout=6)

    def visible_window():
        result = command("xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False)
        return (result.stdout.split() or [None])[-1]

    def screenshot(name):
        path = output / f"{name}.png"
        command("import", "-window", window, str(path))
        return path

    def read_wire():
        path = output / "wire.log"
        return path.read_bytes() if path.exists() else b""

    def visible_colors(name, colors, present):
        boxes = color_bounds(screenshot(name), colors)
        if (all(box[4] >= 100 for box in boxes) if present else not any(box[4] for box in boxes)):
            return boxes

    def active_preview(name, colors, inactive=()):
        boxes = color_bounds(screenshot(name), colors + inactive)
        active = boxes[:len(colors)]
        if all(box[4] >= 100 for box in active) and not any(box[4] for box in boxes[len(colors):]):
            return active

    def click_preview(match, name):
        row, col = map(int, match.groups())
        x, y = link_position(grid, row, col + 5, screenshot(name))
        command("xdotool", "mousemove", "--sync", "--window", window, str(x), str(y))
        time.sleep(.12)
        command("xdotool", "click", "1")

    window = wait_for(visible_window, "native app window", app)
    command("xdotool", "windowfocus", "--sync", window)
    command("xdotool", "windowsize", "--sync", window, "1356", "850")
    time.sleep(.65)
    if app_name == "aether":
        # Open an ordinary local terminal and launch the fixture shell through it.
        command("xdotool", "key", "--clearmodifiers", "ctrl+shift+t")
        time.sleep(1.25)
        launch = ["env", *(f"{key}={env[key]}" for key in ("CODEX_HOME", "NO_PROXY", "no_proxy")),
                  env["SHELL"]]
        command("xdotool", "type", "--clearmodifiers", "--delay", "2", shlex.join(launch))
        command("xdotool", "key", "Return")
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
        return LINK_POSITION.search(wire)

    link = wait_for(preview_link, "Codex preview link", app)
    identity = json.loads((output / "terminal.json").read_text())
    if identity["program"] != f"{app_name}-kitty":
        raise RuntimeError(f"Unexpected frontend PTY identity {identity!r}")
    wait_for(lambda: visible_colors("primary-covered", primary_color, False),
             "primary screen hidden by Codex", app)
    time.sleep(.4)
    click_preview(link, "link")

    def upload():
        wire = read_wire()
        if UNAVAILABLE.search(wire):
            raise RuntimeError("Codex reported that the terminal cannot preview images")
        return UPLOAD.search(wire) if CONTINUATION.search(wire) else None

    first = wait_for(upload, "chunked Codex sidebar upload", app)
    row, col, *_ = map(int, first.groups())
    before = wait_for(lambda: visible_colors("preview", COLORS, True), "sidebar pixels", app)
    if min(box[0] for box in before) <= 1356 / 2:
        raise RuntimeError(f"Preview outside the right sidebar: {before!r}")

    # Anchor to the actual first image so hiding shell chrome after launch
    # cannot shift the reference used to detect ghost pixels after resize.
    _, _, cw, ch = grid
    left = min(box[0] for box in before) - (col - 1) * cw
    top = min(box[1] for box in before) - (row - 1) * ch
    active_colors = COLORS
    inactive_colors = ()
    switches = {}
    if switch_image:
        link = wait_for(lambda: next(
            reversed(list(SECOND_POSITION.finditer(read_wire()))), None),
            "second Codex preview link", app)
        click_preview(link, "second-link")
        switches["second"] = wait_for(lambda: active_preview("second-open", SECOND_COLORS, COLORS),
                                      "only the second image visible after its click", app)
        command("xdotool", "key", "Left")
        switches["first_again"] = wait_for(lambda: active_preview("first-again", COLORS, SECOND_COLORS),
                                           "first image selected again", app)
        command("xdotool", "key", "Right")
        switches["second_again"] = wait_for(lambda: active_preview("second-again", SECOND_COLORS, COLORS),
                                            "second image selected again", app)
        active_colors, inactive_colors = SECOND_COLORS, COLORS
    offset = len(read_wire())
    command("xdotool", "windowsize", "--sync", window, "1080", "850")

    def moved():
        wire = read_wire()[offset:]
        if match := UPLOAD.search(wire):
            return tuple(map(int, match.groups()))
        if match := MOVE.search(wire):
            row, col, image_id, cols, rows = map(int, match.groups())
            return row, col, cols, rows, image_id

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
    offset = len(read_wire())
    command("xdotool", "key", "Escape")
    delete = f"\x1b_Ga=d,d=I,i={image_id},q=2;".encode()
    wait_for(lambda: delete in read_wire()[offset:], "Codex image deletion", app)
    if switch_image:
        switches["remaining"] = wait_for(lambda: active_preview("remaining", COLORS, SECOND_COLORS),
                                         "only the first tab visible after closing the second", app)
        offset = len(read_wire())
        command("xdotool", "key", "Escape")
        wait_for(lambda: delete in read_wire()[offset:], "remaining Codex image deletion", app)
    closed = wait_for(lambda: visible_colors("closed", active_colors + inactive_colors, False),
                      "all sidebar pixels removed", app)

    offset = len(read_wire())
    # Leave the sidebar chooser, then exit from the empty composer. Ctrl+D
    # avoids racing its asynchronously filtered slash-command list.
    command("xdotool", "key", "Escape")
    time.sleep(.2)
    command("xdotool", "key", "--clearmodifiers", "ctrl+d")
    wait_for(lambda: (output / "codex-exited").is_file() and LEAVE_ALT_SCREEN in read_wire()[offset:],
             "Codex exit and alternate-screen release", app)
    primary = wait_for(lambda: visible_colors("primary-returned", primary_color, True),
                       "restored primary screen pixels", app)
    command("xdotool", "type", "--clearmodifiers", "--delay", "15", PRIMARY_INPUT)
    command("xdotool", "key", "Return")
    received = output / "primary-input.txt"
    wait_for(lambda: received.is_file() and received.read_text() == PRIMARY_INPUT + "\n",
             "keyboard input received by the originating PTY", app)
    (output / "checked-primary-input").touch()
    return {"terminal": identity, "alternate_screen": True,
            "preview": before, "resized": after, "closed": closed,
            **({"switches": switches} if switches else {}),
            "primary_restored": primary, "primary_input_received": True}


def main():
    default_fixture = Path(__file__).resolve().parents[2] / "frost/scripts/native_codex_responses_fixture.py"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path, help="new evidence directory")
    parser.add_argument("--codex", type=Path, default=shutil.which("codex"))
    parser.add_argument("--responses-fixture", type=Path, default=default_fixture)
    parser.add_argument("--mode", default="block", choices=("block", "chat", "unified", "vte"))
    parser.add_argument("--switch-image", action="store_true", help="switch between two Codex image tabs")
    parser.add_argument("--ember-renderer", default="wgpu", choices=("wgpu", "glow"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    if os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in {"", "0"}:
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
    results = {}
    for name, binary in targets.items():
        with binary.open("rb") as executable:
            digest = hashlib.file_digest(executable, "sha256").hexdigest()
        result = {"binary": str(binary), "sha256": digest}
        try:
            result.update(check_frontend(base, name, binary, output / name, cli,
                                         args.mode, args.ember_renderer, args.switch_image))
            result["status"] = "pass"
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            result.update(status="fail", error=str(error))
        print(name, result["status"], result.get("error", ""), flush=True)
        results[name] = result
    summary = {"codex": version, "mode": args.mode, "frontends": results}
    if "ember" in targets:
        summary["ember_renderer"] = args.ember_renderer
    (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return 0 if all(result["status"] == "pass" for result in results.values()) else 1


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture-shell"]:
        shell(Path(sys.argv[2]), sys.argv[3])
    elif sys.argv[1:2] == ["--primary-input"]:
        primary_input(Path(sys.argv[2]))
    else:
        sys.exit(main())
