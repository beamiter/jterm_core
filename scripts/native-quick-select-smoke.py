#!/usr/bin/env python3
r"""Exercise Quick Select in the real Linux GUI, PTY and desktop clipboard.

python3 scripts/native-quick-select-smoke.py --output /tmp/new-quick-select \
  forge=/path/to/forge aether=/path/to/tauri-terminal-lab

X11 requires Pillow, xvfb-run, dbus-run-session, ImageMagick import, xclip and
xdotool. For a private Sway session use --backend wayland --pointer-client
/path/to/native-pointer with grim, wtype and wl-clipboard. The raw fixture
records only synthetic keystrokes. No model or network is needed.

Use --history for a separate Block session with an isolated Bash profile
(jsh on PATH for Aether). The visible and concealed paths are printed by
an executable, never typed, and scrolled out of the grid before selection.
"""
import argparse
from contextlib import nullcontext
import ctypes
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import subprocess
import sys
import time
import tty

FIRST = "./src/main.rs"
SECOND = "./src/报告【终稿】.rs"
URL = "https://example.test/src/a【b】.rs"
ARTIFACT = "sandbox:/mnt/data/report v2.pdf"
SOURCE = "./pkg/file name.rs#L1-L2"
LOCATION = "./lib/parse.rs:42:7"
GREP = "lib/读取.rs:25:4"
GREP_ADDRESS = "192.0.2.7:8080"
ENDPOINT = "wss://node.example.test:8443/health"
WINDOWS = r"C:\My Project\Main.cpp(42,9)"
RANGE_URL = "https://example.test/lib/init.rs?view=42#L39-L41"
PYTHON = "/work/项目 甲/code.py:14"
STACK = "/work/a b.ts:14:2"
RUST = "lib/错误 日志.rs:61:9"
JVM = "Main.java:91"
QUOTED = "./parser/my test.cc:23:2"
OLD, NEW, LIVE = "./frozen/first.txt", "./frozen/next.txt", "./frozen/latest.txt"
ROWS = (
    f'{GREP}:let path = "./assets/theme.toml";',
    f"net/config.ini:16:{GREP_ADDRESS}",
    f"{FIRST} {FIRST} 【{SECOND}】 ./src/main.txt",
    URL,
    f'查看[报告]({ARTIFACT} "下载报告")或其他',
    f"[源码]({SOURCE})",
    "[link](sandbox:/mnt/data/bad%xx /tmp/real) sandbox:/mnt/data/safe.txt|./safe",
    "\033[8m./hidden/real\033[0m",
    "\033]8;;https://example.test/real\033\\label\033]8;;\033\\",
    f"{LOCATION} 127.0.0.1:42 {ENDPOINT}",
    f"{WINDOWS}: error",
    RANGE_URL,
    '  File "/work/项目 甲/code.py", line 14, in run',
    f"    at parse ({STACK})",
    f"  --> {RUST}",
    f"    at com.example.Program.start({JVM})",
    '"./parser/my test.cc":23:2: error: expected an identifier',
    '  File "/work/hidden/\033[8mmasked\033[0m.py", line 97, in run',
)
REFRESH_ROW = 2 + len(ROWS)
PROBES = "abcdefghijklmnopqrstuvwxyz0123456789"
CASES = (
    ("filtered", ".rs src type:path", "ctrl+Return", FIRST + "\n" + SECOND),
    ("slot", "type:path src .rs", "alt+2", SECOND),
    ("url", "src type:url", "Return", URL),
    ("artifact", "v2 type:path report", "Return", ARTIFACT),
    ("anchor", "type:path pkg name", "Return", SOURCE),
    ("boundary", "type:path safe", "ctrl+Return", "sandbox:/mnt/data/safe.txt\n./safe"),
    ("frozen", "frozen", "Return", OLD),
    ("refreshed", "frozen", "Return", NEW),
    ("manual-refresh", "type:path frozen", "ctrl+Return", LIVE),
    ("mixed", "type:url,path src .rs", "ctrl+Return", URL + "\n" + FIRST + "\n" + SECOND),
    ("locations", "line:42", "ctrl+Return", WINDOWS + "\n" + LOCATION),
    ("bare-paths", "line:42", "ctrl+shift+Return", "C:\\My Project\\Main.cpp\n./lib/parse.rs"),
    ("file-names", "line:42", "alt+n", "Main.cpp\nparse.rs"),
    ("unicode-name", "ext:rs line:61", "alt+n", "错误 日志.rs"),
    ("mixed-paths", "ext:rs line:41-42", "ctrl+shift+Return", "./lib/parse.rs"),
    ("anchor-name", "type:path pkg name", "alt+n", "file name.rs"),
    ("no-paths", "type:url src", "ctrl+shift+Return", None),
    ("grep", "type:path ext:rs line:25", "ctrl+Return", GREP),
    ("grep-address", "type:address 192.0", "Return", GREP_ADDRESS),
    ("explicit-port", "port:42", "ctrl+Return", "127.0.0.1:42"),
    ("service", "scheme:wss host:*.example.test port:8400-8500", "Return", ENDPOINT),
    ("excluded-service", "port:8080,8443 -scheme:wss", "ctrl+Return", GREP_ADDRESS),
    ("invalid-service", "-scheme:https,typo", "Return", None),
    ("span-json", "ext:rs line:41-42", "shift+Return",
     json.dumps([RANGE_URL, LOCATION], separators=(",", ":"))),
    ("excluded", "line:40,42 -line:42", "Return", RANGE_URL),
    ("invalid-line", "type:path -line:42-", "Return", None),
    ("grid-only", "source:grid type:path line:42", "alt+2", LOCATION),
    ("no-history", "source:history", "Return", None),
    ("invalid-source", "type:path -source:grid,typo", "Return", None),
    ("trace-lines", "line:14", "ctrl+Return", STACK + "\n" + PYTHON),
    ("rust-location", "ext:rs line:61 col:9", "Return", RUST),
    ("jvm-location", "ext:java line:91", "Return", JVM),
    ("quoted-location", "ext:cc line:23 col:2", "Return", QUOTED),
    ("invalid-column", "type:path -col:9-", "Return", None),
    ("concealed-frame", "type:path line:97", "Return", None),
    ("empty", "real", "Return", None),
)
SENTINEL = "private-quick-select-sentinel"
HISTORY_PATH = "./reported/源文件.rs:17:7"
HISTORY_CASES = (
    ("history", "source:history type:path line:17 reported", "ctrl+Return", HISTORY_PATH),
    ("history-name", "source:history type:path line:17 reported", "alt+n", "源文件.rs"),
    ("history-path", "source:history type:path line:17 reported", "ctrl+shift+Return", "./reported/源文件.rs"),
    ("not-grid", "source:grid reported", "Return", None),
    ("concealed", "source:history notshown", "Return", None),
    ("partial-line", "source:history clipped", "Return", None),
)


def fixture(out):
    if not os.isatty(0) or not os.isatty(1):
        raise RuntimeError("Quick Select requires a real PTY")
    # Wait until the driver's final resize, including the first WebKit tab.
    deadline = time.monotonic() + 60
    while not (out / "go").is_file():
        if time.monotonic() > deadline:
            raise TimeoutError("The window never became ready")
        time.sleep(.05)
    tty.setraw(0)
    # Keep the redraw probe outside even a tall, centered picker. Use the
    # actual PTY width after resize so sidebar widths and font sizes can vary.
    # Keep the two filtered paths on one line. The grid is scanned bottom-up.
    screen = "\033[2J\033[?25l\033[2;4H" + "\r\n".join(ROWS)
    with (out / "received").open("xb", buffering=0) as stream:
        os.write(1, b"\033[?1049h")
        previous = None
        value, color = OLD, "67;233;143"
        updates = iter((("refresh", NEW, "232;113;28"), ("manual-refresh", LIVE, "67;233;143")))
        pending = next(updates)
        while True:
            # Wayland can finish allocating the sidebar after the parent
            # window is ready. Repaint on the new PTY geometry so a shrink
            # cannot clip the marker. Never re-enter the alternate screen.
            size = os.get_terminal_size(1)
            changed = pending and (out / pending[0]).exists()
            if changed:
                _, value, color = pending
                pending = next(updates, None)
            if size != previous or changed:
                marker = f"\033[{REFRESH_ROW + 1};{max(1, size.columns - 7)}H"
                prefix = screen if size != previous else ""
                os.write(1, f"{prefix}\033[{REFRESH_ROW};4H\033[K{value}{marker}\033[48;2;{color}m     \033[0m".encode())
                previous = size
            if select.select([0], [], [], .05)[0]:
                data = os.read(0, 4096)
                if not data:
                    return
                stream.write(data)


if __name__ == "__main__" and sys.argv[1:2] == ["--fixture"]:
    fixture(Path(sys.argv[2]))
    sys.exit(0)


def load_sidebar():
    path = Path(__file__).with_name("native-codex-sidebar-smoke.py")
    spec = importlib.util.spec_from_file_location("sidebar", path)
    module = importlib.util.module_from_spec(spec)
    previous = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


sidebar = load_sidebar()


def prepare(out, *, history=False):
    out.mkdir(mode=0o700)
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH", "VK_DRIVER_FILES") if k in os.environ}
    for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_RUNTIME_DIR", "XDG_CACHE_HOME"):
        path = out / key.lower()
        path.mkdir(mode=0o700)
        env[key] = str(path)
    work = out / "work"
    work.mkdir()
    env.update(LANG="C.UTF-8", TERM="xterm-256color")
    if history:
        env.update(SHELL="/bin/bash", PATH=str(out) + os.pathsep + env.get("PATH", os.defpath),
                   AETHER_STARTUP="block", CANVAS_PROBE_READY=str(out / "shell-ready"))
        profile = Path(__file__).with_name("native-command-markers.bash").read_text()
        for file in (".bashrc", ".bash_profile"):
            (Path(env["HOME"]) / file).write_text(profile)
        first = (f"look for {HISTORY_PATH}\n"
                 "./clipped/left\x1b[8m./notshown/hidden.rs:17\x1b[0m./clipped/right\n")
        for name, output in (("quickone", first), ("quicknext", "ordinary log line\n" * 88),
                             ("quickdone", "focus returned\n")):
            program = out / name
            program.write_text("#!/bin/sh\nprintf '%s' " + shlex.quote(output)
                               + "\n: > " + shlex.quote(str(out / (name + ".seen"))) + "\n")
            program.chmod(0o700)
        return env, work
    shell = out / "fixture-shell"
    argv = [sys.executable, str(Path(__file__).resolve()), "--fixture", str(out)]
    shell.write_text("#!/bin/sh\nexec " + shlex.join(argv) + "\n")
    shell.chmod(0o700)
    env["SHELL"] = str(shell)
    return env, work


def wait_for_redraw(desktop, name, marker, green):
    # The modal scrim darkens the PTY. Compare the dominant channel at
    # the calibrated mark, not an absolute RGB value or a timer. This
    # ensures the app has actually painted the redraw before F5 or Enter.
    left, top, right, bottom, _ = marker
    center = ((left + right) // 2, (top + bottom) // 2)

    def painted():
        with sidebar.Image.open(desktop.screenshot(name + "-redraw")) as image:
            red, lime, _ = image.convert("RGB").getpixel(center)
        return lime - red >= 18 if green else red - lime >= 18

    sidebar.wait_for(painted, name + " underlying PTY redraw", desktop.app, timeout=8)


def trial(desktop, name, query, key, expected, *, marker=None):
    app, out = desktop.app, desktop.output
    sidebar.write_clipboard(desktop, SENTINEL)
    sidebar.wait_for(lambda: sidebar.read_clipboard(desktop) == SENTINEL, "private clipboard", app, timeout=4)
    desktop.key("ctrl+shift+space")
    time.sleep(.4)
    desktop.type(query, delay="28")
    time.sleep(.22)
    desktop.screenshot(name)
    if name in ("frozen", "manual-refresh"):
        manual = name == "manual-refresh"
        (out / ("manual-refresh" if manual else "refresh")).touch()
        wait_for_redraw(desktop, name, marker, green=manual)
    if name == "frozen":
        # A modified F5 must leave the opening snapshot alone.
        desktop.key("shift+F5")
        time.sleep(.25)
    if name in ("manual-refresh", "invalid-line"):
        desktop.key("F5")
        time.sleep(.4)
        desktop.screenshot(name + "-after-f5")
        if sidebar.read_clipboard(desktop) != SENTINEL:
            raise RuntimeError("Refresh changed the clipboard")
    desktop.key(key)
    if expected is None:
        # Empty and malformed filters must leave the clipboard untouched
        # and must not forward any confirmation shortcut to the PTY.
        # A URL-only result is valid for regular copying. Neither of the
        # path actions may fall back to that URL if the path set is empty.
        actions = ("alt+n", "Escape") if name == "no-paths" else (
            "ctrl+Return", "shift+Return", "ctrl+shift+Return", "alt+n", "Escape")
        for action in actions:
            time.sleep(.3)
            if sidebar.read_clipboard(desktop) != SENTINEL:
                raise RuntimeError("Empty selection changed the clipboard")
            desktop.key(action)
        expected = SENTINEL
    else:
        # WebKit can queue input behind the first paint of the snapshot.
        # Wait for an actual write and still compare every byte below.
        sidebar.wait_for(lambda: sidebar.read_clipboard(desktop) not in (None, SENTINEL),
                         f"{name} clipboard", app, timeout=12)
    time.sleep(.38)
    actual = sidebar.read_clipboard(desktop)
    if actual != expected:
        raise RuntimeError(f"{name} expected {expected!r}, got {actual!r}")
    if name == "frozen":
        sidebar.capture_colors(desktop, "new-grid", sidebar.MARKS[1:], sidebar.MARKS[:1])


def probe(desktop, prefix, key):
    path = desktop.output / "received"
    desktop.key(key)
    want = prefix + key.encode()
    sidebar.wait_for(lambda: path.stat().st_size >= len(want), "focus returning to the PTY",
                     desktop.app, timeout=5)
    actual = path.read_bytes()
    if actual != want:
        raise RuntimeError(f"Unexpected PTY input, expected {want!r}, got {actual!r}")
    return want


def history_trials(desktop, name):
    app, out = desktop.app, desktop.output
    ready = out / "shell-ready"
    if name == "aether":
        sidebar.focus_aether_prompt(desktop)
    else:
        sidebar.wait_for(ready.is_file, "Bash prompt", app, timeout=20)
    time.sleep(.4)

    def command(program, sequence):
        desktop.type(program, delay="45")
        desktop.key("Return")
        sidebar.wait_for((out / (program + ".seen")).is_file, program, app, timeout=12)
        if name != "aether":
            sidebar.wait_for(lambda: ready.read_text().strip() == str(sequence),
                             "completed Bash block", app, timeout=8)
        time.sleep(.7)
        desktop.screenshot(program)

    command("quickone", 1)
    command("quicknext", 2)
    passed = []
    for case in HISTORY_CASES:
        trial(desktop, *case)
        passed.append(case[0])
        print(name, case[0], "ok", flush=True)
    command("quickdone", 3)
    if sidebar.read_clipboard(desktop) != SENTINEL:
        raise RuntimeError("Late clipboard write after a hidden or partial line")
    return passed


def run(name, binary, out, args):
    env, work = prepare(out, history=args.history)
    size = (1592, 850)
    with sidebar.native_app(name, binary, out, env, work, args.mode, args.ember_renderer, args.backend,
                            initial_size=size if args.backend == "wayland" else sidebar.WINDOW_SIZE) as (app, env):
        desktop = sidebar.native_window(app, env, out, args.backend, size, args.pointer_client)
        try:
            if args.history:
                return {"passed": history_trials(desktop, name), "backend": args.backend,
                        "pid": app.pid, "window": desktop.window, "focus_returned": True}
            if name == "aether":
                sidebar.open_aether_terminal(desktop)
                desktop.type(shlex.join(["env", env["SHELL"]]), delay="4")
                desktop.key("Return")
            (out / "go").touch()
            marker, = sidebar.capture_colors(desktop, "grid", sidebar.MARKS[:1])
            desktop.click(610, 315)
            sent = probe(desktop, b"", "q")
            if args.hold_test is not None:
                return args.hold_test(desktop, name, args, sent)
            passed = []
            for probe_key, case in zip(PROBES[:len(CASES)], CASES, strict=True):
                trial(desktop, *case, marker=marker)
                sent = probe(desktop, sent, probe_key)
                if case[3] is None and sidebar.read_clipboard(desktop) != SENTINEL:
                    raise RuntimeError("Late clipboard write after empty confirmation")
                passed.append(case[0])
                print(name, case[0], "ok", flush=True)
            return {"passed": passed, "pty_bytes": len(sent), "backend": args.backend,
                    "pid": app.pid, "window": desktop.window}
        except Exception:
            if app.poll() is None:
                desktop.screenshot("failure")
            raise


def main(*, hold_test=None, cases=(), description=__doc__):
    parser = argparse.ArgumentParser(description=description, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--pointer-client", type=Path, help="native-pointer for a private Wayland seat")
    parser.add_argument("--mode", default="block", choices=("block", "chat", "unified", "vte"))
    parser.set_defaults(hold_test=hold_test, history=False)
    if hold_test is None:
        parser.add_argument("--history", action="store_true", help="probe completed commands in Block mode")
    else:
        parser.add_argument("--case", action="append", choices=cases, help="limit the held shortcuts (repeatable)")
    parser.add_argument("--ember-renderer", default="wgpu", choices=("wgpu", "glow"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    targets = {}
    for entry in args.frontends:
        name, _, path = entry.partition("=")
        if name not in sidebar.APPS or name in targets or not Path(path).is_file() or not os.access(path, os.X_OK):
            parser.error(f"invalid frontend executable {entry!r}")
        targets[name] = Path(path).resolve()
    if args.history and args.mode != "block":
        parser.error("--history requires --mode block")
    if args.history and "aether" in targets and not shutil.which("jsh"):
        parser.error("--history with Aether requires jsh on PATH")
    if args.backend == "wayland":
        if not args.pointer_client:
            parser.error("Wayland requires --pointer-client /path/to/native-pointer")
        args.pointer_client = args.pointer_client.resolve()
        keyboard = args.pointer_client.with_name("native-keyboard")
        if hold_test is not None and (not keyboard.is_file() or not os.access(keyboard, os.X_OK)):
            parser.error("Wayland requires native-keyboard beside native-pointer")
    elif not os.environ.pop("JTERM_PRIVATE_QUICK_SELECT_TEST", ""):
        env = os.environ.copy()
        for key in ("WAYLAND_DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        env["JTERM_PRIVATE_QUICK_SELECT_TEST"] = "1"
        return subprocess.call(["xvfb-run", "-a", "-s", "-noreset -screen 0 1700x1100x24",
                                "dbus-run-session", "--", sys.executable, *sys.argv], env=env)
    elif os.environ.get("DISPLAY", "").split(":")[-1].split(".")[0] in {"", "0"}:
        parser.error("launch inside a private Xvfb session")
    if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), "Could not become a child subreaper")
    out = args.output.resolve()
    os.umask(0o077)
    out.mkdir(parents=True, exist_ok=False)
    session = nullcontext()
    if args.backend == "wayland":
        import native_wayland_desktop
        session = native_wayland_desktop.session(out, args.pointer_client, repeat_probe=hold_test is not None)
    with session:
        return check_targets(targets, out, args)


def check_targets(targets, out, args):
    results = {}
    for name, binary in targets.items():
        try:
            results[name] = run(name, binary, out / name, args)
        except Exception as error:
            results[name] = {"error": str(error), "backend": args.backend}
            print(name, "FAILED", error, file=sys.stderr)
        digest = hashlib.sha256()
        with binary.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        results[name]["binary_sha256"] = digest.hexdigest()
        (out / "summary.json").write_text(json.dumps(results, indent=2) + "\n")
    return int(any("error" in result for result in results.values()))


if __name__ == "__main__":
    sys.exit(main())
