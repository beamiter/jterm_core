#!/usr/bin/env python3
r"""Exercise Quick Select in the real Linux GUI, PTY and desktop clipboard.

python3 scripts/native-quick-select-smoke.py --output /tmp/new-quick-select \
  forge=/path/to/forge aether=/path/to/tauri-terminal-lab

X11 requires Pillow, xvfb-run, dbus-run-session, ImageMagick import, xclip and
xdotool. For a private Sway session use --backend wayland --pointer-client
/path/to/native-pointer with grim, wtype and wl-clipboard. The raw fixture
records only synthetic keystrokes. No model or network is needed.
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
import subprocess
import sys
import time
import tty

FIRST = "./src/main.rs"
SECOND = "./src/报告【终稿】.rs"
URL = "https://example.test/src/a【b】.rs"
ARTIFACT = "sandbox:/mnt/data/report v2.pdf"
SOURCE = "./pkg/file name.rs#L1-L2"
OLD, NEW = "./frozen/first.txt", "./frozen/next.txt"
ROWS = (
    f"{FIRST} {FIRST} 【{SECOND}】 ./src/main.txt",
    URL,
    f'查看[报告]({ARTIFACT} "下载报告")或其他',
    f"[源码]({SOURCE})",
    "[link](sandbox:/mnt/data/bad%xx /tmp/real) sandbox:/mnt/data/safe.txt|./safe",
    "\033[8m./hidden/real\033[0m",
    "\033]8;;https://example.test/real\033\\label\033]8;;\033\\",
)
CASES = (
    ("filtered", ".rs src type:path", "ctrl+Return", FIRST + "\n" + SECOND),
    ("slot", "type:path src .rs", "alt+2", SECOND),
    ("url", "src type:url", "Return", URL),
    ("artifact", "v2 type:path report", "Return", ARTIFACT),
    ("anchor", "type:path pkg name", "Return", SOURCE),
    ("boundary", "type:path safe", "ctrl+Return", "sandbox:/mnt/data/safe.txt\n./safe"),
    ("frozen", "frozen", "Return", OLD),
    ("refreshed", "frozen", "Return", NEW),
    ("mixed", "type:url,path src .rs", "ctrl+Return", URL + "\n" + FIRST + "\n" + SECOND),
    ("empty", "real", "Return", None),
)
SENTINEL = "private-quick-select-sentinel"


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
    # Keep the two filtered paths on one line. The grid is scanned bottom-up.
    screen = "\033[?1049h\033[2J\033[?25l\033[3;4H" + "\r\n".join(ROWS)
    screen += f"\033[13;4H{OLD}\033[15;3H\033[48;2;67;233;143m     \033[0m"
    with (out / "received").open("xb", buffering=0) as stream:
        os.write(1, screen.encode())
        refreshed = False
        while True:
            if not refreshed and (out / "refresh").exists():
                os.write(1, f"\033[13;4H\033[K{NEW}\033[15;3H\033[48;2;232;113;28m     \033[0m".encode())
                (out / "updated").touch()
                refreshed = True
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


def prepare(out):
    out.mkdir(mode=0o700)
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH", "VK_DRIVER_FILES") if k in os.environ}
    for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_RUNTIME_DIR", "XDG_CACHE_HOME"):
        path = out / key.lower()
        path.mkdir(mode=0o700)
        env[key] = str(path)
    work = out / "work"
    work.mkdir()
    shell = out / "fixture-shell"
    argv = [sys.executable, str(Path(__file__).resolve()), "--fixture", str(out)]
    shell.write_text("#!/bin/sh\nexec " + shlex.join(argv) + "\n")
    shell.chmod(0o700)
    env.update(LANG="C.UTF-8", TERM="xterm-256color", SHELL=str(shell))
    return env, work


def trial(desktop, name, query, key, expected):
    app, out = desktop.app, desktop.output
    sidebar.write_clipboard(desktop, SENTINEL)
    sidebar.wait_for(lambda: sidebar.read_clipboard(desktop) == SENTINEL, "private clipboard", app, timeout=4)
    desktop.key("ctrl+shift+space")
    time.sleep(.4)
    desktop.type(query, delay="28")
    time.sleep(.22)
    desktop.screenshot(name)
    if name == "frozen":
        # Change the visible source after opening and before confirming.
        (out / "refresh").touch()
        sidebar.wait_for((out / "updated").exists, "PTY update", app, timeout=4)
        time.sleep(.35)
    desktop.key(key)
    if expected is None:
        # A hidden line, an OSC 8 target and a malformed link all contain
        # 'real'. None may write to the clipboard or forward Enter to the PTY.
        for action in ("ctrl+Return", "Escape"):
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


def run(name, binary, out, args):
    env, work = prepare(out)
    size = (1592, 850)
    with sidebar.native_app(name, binary, out, env, work, args.mode, args.ember_renderer, args.backend,
                            initial_size=size if args.backend == "wayland" else sidebar.WINDOW_SIZE) as (app, env):
        desktop = sidebar.native_window(app, env, out, args.backend, size, args.pointer_client)
        try:
            if name == "aether":
                sidebar.open_aether_terminal(desktop)
                desktop.type(shlex.join(["env", env["SHELL"]]), delay="4")
                desktop.key("Return")
            (out / "go").touch()
            sidebar.capture_colors(desktop, "grid", sidebar.MARKS[:1])
            desktop.click(610, 315)
            sent = probe(desktop, b"", "q")
            passed = []
            for index, case in enumerate(CASES):
                trial(desktop, *case)
                sent = probe(desktop, sent, chr(ord("a") + index))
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


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--backend", choices=("x11", "wayland"), default="x11")
    parser.add_argument("--pointer-client", type=Path, help="native-pointer for a private Wayland seat")
    parser.add_argument("--mode", default="block", choices=("block", "chat", "unified", "vte"))
    parser.add_argument("--ember-renderer", default="wgpu", choices=("wgpu", "glow"))
    parser.add_argument("frontends", nargs="+", metavar="NAME=PATH")
    args = parser.parse_args()
    targets = {}
    for entry in args.frontends:
        name, _, path = entry.partition("=")
        if name not in sidebar.APPS or name in targets or not Path(path).is_file() or not os.access(path, os.X_OK):
            parser.error(f"invalid frontend executable {entry!r}")
        targets[name] = Path(path).resolve()
    if args.backend == "wayland":
        if not args.pointer_client:
            parser.error("Wayland requires --pointer-client /path/to/native-pointer")
        args.pointer_client = args.pointer_client.resolve()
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
        session = native_wayland_desktop.session(out, args.pointer_client)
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
