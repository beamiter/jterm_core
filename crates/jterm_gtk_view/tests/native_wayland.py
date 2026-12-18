#!/usr/bin/env python3
"""Exercise shared GTK terminals on a private Wayland compositor."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import shlex
import subprocess
import tempfile
import time

from native import (
    Atspi, accessible_text, application_nodes, copy_fullscreen_word, first_named, live_line_visible, prepare_split_line,
    split_line_visible, start_accessibility, wait_for,
)

from fullscreen_apps import exercise_fullscreen_apps
from keyboard_protocol import exercise as exercise_keyboard_protocol
from osc52_policy import exercise as exercise_osc52_policy
from paste_pressure import exercise as exercise_paste_pressure

OUTPUT_WIDTH = 1280
OUTPUT_HEIGHT = 900


@contextmanager
def window_pointer(root, app, env, pointer_client, spawn, name, width, height, *, separate_buttons=False):
    trace_file = root / f"{app}.log"
    original = trace_file.read_text(errors="replace")
    origins = re.findall(rf"set_window_geometry\((\d+), (\d+), {width}, {height}\)", original)
    assert origins, "expected mapped Sway window geometry"
    origin_x, origin_y = map(int, origins[-1])

    def trace():
        return trace_file.read_text(errors="replace")[len(original):]

    pointer = spawn([pointer_client], name, env, subprocess.PIPE)
    try:
        wait_for("Wayland virtual pointer", lambda: "ready" in (root / f"{name}.log").read_text())

        def double_click(x, y):
            # AT-SPI WINDOW uses the logical window origin. The Sway container
            # fills the output, but GTK receives wl_pointer in surface coordinates.
            position = f"{x} {y} {width} {height}\n"

            def send(action):
                pointer.stdin.write((action + " " + position).encode())
                pointer.stdin.flush()

            def at_target():
                movement = (r"(wl_pointer[@#]\d+)\.(?:enter\(\d+, wl_surface[@#]\d+|motion\(\d+), "
                            r"([\d.]+), ([\d.]+)\)")
                for device, px, py in re.findall(movement, trace()):
                    if abs(float(px) - x - origin_x) <= 1 and abs(float(py) - y - origin_y) <= 1:
                        return device

            send("move")
            device = wait_for(f"GTK pointer at surface ({x + origin_x}, {y + origin_y})", at_target)
            button = re.compile(re.escape(device) + r"\.button\(\d+, \d+, 272, ([01])\)")
            # Legacy pointer clients used by the original IME test expose a
            # complete click. The bundled fullscreen fixture can split each edge.
            single_click = (("down", "1"), ("up", "0")) if separate_buttons else (("click", "10"),)
            expected = ""
            for action, states in single_click * 2:
                expected += states
                send(action)
                wait_for(f"GTK left-button events {expected}", lambda: "".join(button.findall(trace())) == expected)

        yield double_click
    finally:
        # Keep the device and its seat capability through the clipboard read.
        pointer.stdin.close()
        pointer.wait(timeout=5)


def exercise(args, process, root, env, ime, control, pointer_client, spawn):
    app = args.app
    def named(name, state=Atspi.StateType.SHOWING):
        return first_named(process.pid, name, state)

    def screen():
        return named("Shared terminal screen", Atspi.StateType.FOCUSED)

    def key(*sequence):
        subprocess.run([args.wtype, "-s", "70", *sequence], env=env, check=True, timeout=5)

    def command(text):
        key(text)
        key("-k", "Return")

    def clipboard():
        return subprocess.check_output(["wl-paste", "--no-newline"], env=env, timeout=5)

    if not (args.ordinary_pane or args.structured_pane):
        new_tab = wait_for("Wayland shared tab action", lambda: named("New shared terminal tab"))
        assert new_tab.get_action_iface().do_action(0)
    focused = wait_for("Wayland shared screen focus", screen)
    if args.structured_pane:
        assert focused.get_description() == "Shared active terminal", focused.get_description()
    elif args.shared_runtime or args.ordinary_pane:
        assert focused.get_description() == "Shared runtime session", focused.get_description()
    if args.ordinary_pane:
        line = prepare_split_line(process.pid, command)
        key("-M", "ctrl", "-M", "shift", "-k", "e", "-m", "shift", "-m", "ctrl")
        wait_for("the original Wayland pane reflows the line", lambda: split_line_visible(process.pid, line))
        command("exit 7")
        wait_for("the widened Wayland pane shows the complete line",
                 lambda: live_line_visible(process.pid, line))
        print(f"{app} Wayland split reflow passed at scale {args.scale}", flush=True)
    if args.fullscreen_apps:
        def press(combo):
            *modifiers, name = combo.split("+")
            sequence = []
            for modifier in modifiers:
                sequence.extend(("-M", modifier))
            sequence.extend(("-k", name))
            for modifier in reversed(modifiers):
                sequence.extend(("-m", modifier))
            key(*sequence)

        def copy_word(word):
            width, height = OUTPUT_WIDTH // args.scale, OUTPUT_HEIGHT // args.scale
            with window_pointer(root, app, env, pointer_client, spawn, "pager-pointer", width, height,
                                separate_buttons=True) as click:
                copy_fullscreen_word(screen, word, click, lambda: press("ctrl+shift+c"), clipboard)

        exercise_fullscreen_apps(root, command, key, press, lambda: accessible_text(screen()), copy_word, wait_for)
    if args.keyboard_protocol:
        exercise_keyboard_protocol(root, command, key, wait_for, args.keyboard_client, env,
                                   physical_modifier_keys=args.physical_modifier_keys)

    if args.osc52_policy:
        exercise_osc52_policy(root, command, wait_for, env, spawn, args.osc52_write_opt_in, args.osc52_expect_supported)
        return

    if args.paste_pressure:
        def status_text():
            values = []
            for node in application_nodes(process.pid):
                try:
                    if node.get_state_set().contains(Atspi.StateType.SHOWING):
                        values.extend([node.get_name(), node.get_description()])
                except Exception:
                    continue
            return {'accessible': '\n'.join(value for value in values if value),
                    'product_log': (root / f'{app}.log').read_text(errors='replace')}

        def toolbar_paste(folder):
            def search_button():
                for node in application_nodes(process.pid):
                    if not node.get_state_set().contains(Atspi.StateType.SHOWING):
                        continue
                    name = node.get_name() or ''
                    description = node.get_description() or ''
                    if 'Search commands' not in name and 'command center' not in description.lower():
                        continue
                    try:
                        if node.get_action_iface().get_n_actions():
                            return node
                    except Exception:
                        continue
                return None
            button = wait_for('visible command toolbar button', search_button)
            name = button.get_name()
            assert button.get_action_iface().do_action(0)
            wait_for('command palette opened from toolbar', lambda: named('Palette') or named('Command Palette'))
            key('> paste')
            wait_for('visible Paste command', lambda: named('Paste'))
            key('-k', 'Return')
            (folder / 'toolbar-paste-action.txt').write_text('toolbar=' + name + '\naction=Paste\n')

        exercise_paste_pressure(root, command, key, lambda: accessible_text(screen()),
                                status_text, wait_for, env, spawn, args.paste_entry, toolbar_paste)
        return

    witness = "waylandcopywitness"
    receipt = root / "pty-receipt"
    keyboard_flags = 26 if args.keyboard_events else 1 if args.keyboard_disambiguation else 0
    negotiate = rf"printf '\033[>{keyboard_flags}u\033[?u'; " if keyboard_flags else ""
    command(f"printf '\\033[2J\\033[H%s\\033[H' {witness}; stty raw -echo; "
            + negotiate + "exec cat > " + shlex.quote(str(receipt)))

    def read_witness():
        text = accessible_text(screen())
        return text if re.search(rf"(?m)^{witness} *$", text) else None

    wait_for("AT-SPI terminal text", read_witness)
    wait_for("live shared PTY capture", receipt.exists)
    keyboard_reply = f"\x1b[?{keyboard_flags}u".encode() if keyboard_flags else b""
    wait_for("keyboard negotiation reply", lambda: receipt.read_bytes() == keyboard_reply)
    (control / "start").touch()
    wait_for("compositor delivered input-method preedit", (control / "preedit").exists)
    composition = wait_for("mapped accessible GTK preedit", lambda: named("ni"))
    assert composition.get_description() == "Terminal composition"
    assert receipt.read_bytes() == keyboard_reply, "composition reached the PTY before commit"
    (control / "commit").touch()
    wait_for("compositor delivered input-method commit", (control / "committed").exists)
    committed = keyboard_reply + "你".encode()
    wait_for("composed UTF-8 bytes in the live PTY", lambda: receipt.stat().st_size >= len(committed))
    assert receipt.read_bytes() == committed, receipt.read_bytes()
    wait_for("GTK preedit cleared after commit", lambda: named("ni") is None)
    assert ime.wait(timeout=5) == 0
    expected = committed
    if keyboard_flags and (args.structured_pane or args.keyboard_events):
        key("-M", "ctrl", "-k", "u", "-m", "ctrl")
        expected += b"\x1b[117;5u"
        if args.keyboard_events:
            expected += b"\x1b[117;5:3u"
        wait_for("disambiguated Ctrl+U in the live PTY", lambda: receipt.read_bytes() == expected)

    clipboard_text = b"wayland-paste\n"
    clipboard_file = root / "clipboard-payload"
    clipboard_file.write_bytes(clipboard_text)
    with clipboard_file.open("rb") as data:
        spawn(["wl-copy", "--foreground", "--type", "text/plain;charset=utf-8"], "clipboard", env, data)
    wait_for("external Wayland clipboard ownership", lambda: clipboard() == clipboard_text)
    key("-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl")
    expected += clipboard_text.rstrip(b"\n")
    wait_for("clipboard in the live PTY", lambda: receipt.stat().st_size >= len(expected))
    time.sleep(0.2)
    assert receipt.read_bytes() == expected, receipt.read_bytes()

    trace_file = root / f"{app}.log"
    trace = trace_file.read_text(errors="replace")
    logical_width, logical_height = OUTPUT_WIDTH // args.scale, OUTPUT_HEIGHT // args.scale
    origins = re.findall(rf"set_window_geometry\((\d+), (\d+), {logical_width}, {logical_height}\)", trace)
    assert origins, "missing expected Wayland window geometry"
    if args.scale > 1:
        assert re.search(rf"wl_output[@#]\d+\.scale\({args.scale}\)", trace), "missing HiDPI output scale"
    # Newer libwayland loggers use # in place of @ for the same object ID.
    preedit = re.search(r'(zwp_text_input_v3[@#]\d+)\.preedit_string\("ni", 2, 2\)', trace)
    assert preedit, "missing text-input-v3 preedit"
    context = preedit[1]
    commit = trace.index(f'{context}.commit_string("你")', preedit.end())
    location = rf"{context}\.set_cursor_rectangle\((\d+), (\d+), (\d+), (\d+)\)"
    rectangles = [tuple(map(int, match)) for match in re.findall(location, trace[preedit.end():commit])]
    assert rectangles and all(measure > 0 for measure in rectangles[-1]), rectangles
    if pointer_client:
        # The shell homed the grid cursor over the leftmost character of the
        # witness. Convert from surface geometry to the single Sway output.
        origin_x, origin_y = map(int, origins[-1])
        x, y, _, height = rectangles[-1]
        with window_pointer(root, app, env, pointer_client, spawn, "pointer", logical_width, logical_height) as click:
            px = x - origin_x + 32
            py = y - origin_y + height // 2 + int(os.environ.get("JTERM_DIAG_COPY_DY", "0"))
            if os.environ.get("JTERM_DIAG_COPY_CAPTURE") == "1":
                print(f"Chat click cursor={rectangles[-1]} origin={(origin_x, origin_y)} output={(px, py)}", flush=True)
                subprocess.run(["grim", str(root / "before-copy.png")], env=env, check=True)
            click(px, py)
            key("-M", "ctrl", "-M", "shift", "-k", "c", "-m", "shift", "-m", "ctrl")
            wait_for("Wayland clipboard contains the selected terminal word", lambda: clipboard() == witness.encode())
            assert receipt.read_bytes() == expected, receipt.read_bytes()
    clipboard_checks = "clipboard paste and pointer copy" if pointer_client else "clipboard paste"
    mode = args.structured_pane or "ordinary"
    print(f"{app} {mode} native Wayland passed at scale {args.scale}: GTK accessible preedit, cursor rectangle, exact UTF-8 PTY commit and {clipboard_checks}")

    if args.ordinary_pane:
        def new_input_method(name):
            directory = root / name
            directory.mkdir()
            method = spawn([str(args.ime_client), str(directory)], name, env)
            wait_for("replacement input method became available", (directory / "connected").exists)
            return directory, method

        old_screen = screen()
        pending, canceled = new_input_method("ime-pending")
        (pending / "start").touch()
        wait_for("uncommitted composition in the first pane", lambda: named("ni"))
        assert receipt.read_bytes() == expected
        key("-M", "ctrl", "-M", "shift", "-k", "t", "-m", "shift", "-m", "ctrl")
        second = wait_for("focus in a different shared terminal", lambda: (
            node if (node := screen()) is not None and node != old_screen else None))
        assert second.get_description() == "Shared runtime session"
        wait_for("old composition cleared on focus transfer", lambda: named("ni") is None)
        canceled.terminate()
        canceled.wait(timeout=5)

        second_receipt = root / "second-pty-receipt"
        command("stty raw -echo; " + negotiate + "exec cat > " + shlex.quote(str(second_receipt)))
        wait_for("second PTY has no interrupted composition bytes", lambda: (
            second_receipt.is_file() and second_receipt.read_bytes() == keyboard_reply))
        next_control, next_ime = new_input_method("ime-second")
        (next_control / "start").touch()
        wait_for("fresh preedit in the second pane", lambda: named("ni"))
        assert second_receipt.read_bytes() == keyboard_reply
        (next_control / "commit").touch()
        wait_for("replacement compositor delivered input-method commit", (next_control / "committed").exists)
        assert next_ime.wait(timeout=5) == 0
        wait_for("fresh commit in the second PTY", lambda: second_receipt.read_bytes() == committed)
        assert receipt.read_bytes() == expected
        print(f"{app} native Wayland focus transfer passed: pending preedit cleared and one fresh commit reached the new pane")


def exercise_vim9(args, process, root, env, ime, control, document):
    def key(*sequence):
        subprocess.run([args.wtype, "-s", "70", *sequence], env=env, check=True, timeout=5)

    def editor():
        return first_named(process.pid, "Vim9 editor", Atspi.StateType.FOCUSED)

    screen = wait_for("focused Vim9 editor", editor)
    assert screen.get_description() == "Shared runtime session"
    display = "GUI · RGB / Pango" if args.vim9 == "native" else "Vim · compatibility display"
    wait_for(display, lambda: first_named(process.pid, display))
    wait_for("real Vim9 buffer content", lambda: "ime-original" in accessible_text(editor()))
    key("-k", "i")
    wait_for("Vim is in insert mode", lambda: "INSERT" in accessible_text(editor()))
    (control / "start").touch()
    wait_for("Vim9 compositor preedit", (control / "preedit").exists)
    assert "niime-original" not in accessible_text(editor())
    (control / "commit").touch()
    wait_for("Vim9 compositor commit", (control / "committed").exists)
    wait_for("exact committed text in the Vim buffer", lambda: "你ime-original" in accessible_text(editor()))
    assert ime.wait(timeout=5) == 0

    trace = (root / f"{args.app}.log").read_text(errors="replace")
    preedit = re.search(r'(zwp_text_input_v3[@#]\d+)\.preedit_string\("ni", 2, 2\)', trace)
    assert preedit
    context = preedit[1]
    commit = trace.index(f'{context}.commit_string("你")', preedit.end())
    rectangles = re.findall(rf"{context}\.set_cursor_rectangle\((\d+), (\d+), (\d+), (\d+)\)", trace[:commit])
    assert rectangles and int(rectangles[-1][2]) > 0 and int(rectangles[-1][3]) > 0, rectangles
    key("-k", "Escape")
    key(":wq")
    key("-k", "Return")
    assert process.wait(timeout=10) == 0
    assert document.read_text(encoding="utf-8") == "你ime-original\n"
    print(f"{args.app} native Wayland Vim9 {args.vim9} passed: preedit, one UTF-8 commit and real file save")


def run(args):
    root = args.output.resolve()
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    start_accessibility()
    env = {name: os.environ[name] for name in ("PATH", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS") if name in os.environ}
    env.update(LC_ALL="C.UTF-8", GDK_BACKEND="wayland", GTK_IM_MODULE="wayland",
               GTK_A11Y="atspi", GSK_RENDERER="cairo", GIO_USE_VFS="local")
    for name in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "HOME"):
        path = root / name
        path.mkdir(mode=0o700)
        env[name] = str(path)
    # The Wayland and Sway Unix-domain socket names must fit inside sun_path.
    runtime = tempfile.TemporaryDirectory(prefix="jterm-gtk-wayland-", dir="/tmp")
    env["XDG_RUNTIME_DIR"] = runtime.name
    compositor_config = root / "sway.conf"
    repeat_configuration = "input * repeat_delay 250\ninput * repeat_rate 25\n" if args.keyboard_protocol else ""
    compositor_config.write_text(
        f"xwayland disable\noutput * resolution {OUTPUT_WIDTH}x{OUTPUT_HEIGHT} scale {args.scale}\n"
        "seat seat0 fallback true\ndefault_border none\n" + repeat_configuration
    )
    compositor_env = dict(env, WLR_BACKENDS="headless", WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1")
    if args.compositor_libraries:
        compositor_env["LD_LIBRARY_PATH"] = str(args.compositor_libraries.resolve(strict=True))
    config = root / f"{args.app}.toml"
    mode = args.structured_pane or "vte"
    contents = f'shell = "/bin/sh"\nterminal_mode = "{mode}"\n'
    if args.osc52_write_opt_in:
        contents += "allow_remote_clipboard_write = true\n"
    document = root / "vim-ime.txt"
    if args.vim9:
        contents += f'[vim9]\nnative_buffer = {str(args.vim9 == "native").lower()}\nstatus_bar = true\n'
        document.write_text("ime-original\n", encoding="utf-8")
    config.write_text(contents)
    config.chmod(0o600)
    env[f"{args.app.upper()}_SHELL"] = "/bin/sh"
    if args.shared_runtime and not args.vim9:
        env["JTERM_SHARED_RUNTIME"] = "1"
    children = []

    def spawn(argv, name, environment, stdin=subprocess.DEVNULL):
        with (root / f"{name}.log").open("wb") as log:
            child = subprocess.Popen(argv, env=environment, cwd=root, stdin=stdin, stdout=log, stderr=subprocess.STDOUT)
        children.append(child)
        return child

    try:
        compositor = spawn([args.sway, "--unsupported-gpu", "-c", str(compositor_config)], "compositor", compositor_env)

        def display_socket():
            if compositor.poll() is not None:
                raise RuntimeError((root / "compositor.log").read_text())
            return next((p for p in Path(runtime.name).glob("wayland-*") if p.is_socket()), None)

        socket = wait_for("isolated Wayland display", display_socket)
        env["WAYLAND_DISPLAY"] = socket.name
        # Keep the virtual key capability present while the compositor input
        # method operates between commands that start short-lived keyboards.
        spawn([args.wtype, "-s", "600000", "-k", "F24"], "seat", env)
        control = root / "ime-control"
        control.mkdir()
        ime = spawn([str(args.ime_client.resolve(strict=True)), str(control)], "ime", env)
        wait_for("Wayland input method connected", (control / "connected").exists)
        target = ["--ide", str(document)] if args.vim9 else ["--no-restore", str(root)]
        process = spawn([str(args.binary.resolve(strict=True)), "--config", str(config), *target],
                        args.app, dict(env, WAYLAND_DEBUG="client"))
        if args.vim9:
            exercise_vim9(args, process, root, env, ime, control, document)
        else:
            pointer = str(args.pointer_client.resolve(strict=True)) if args.pointer_client else None
            exercise(args, process, root, env, ime, control, pointer, spawn)
    finally:
        for child in reversed(children):
            child.terminate()
        for child in reversed(children):
            try:
                child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=3)
        runtime.cleanup()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", choices=("forge", "anvil"))
    parser.add_argument("binary", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--ime-client", type=Path, required=True)
    parser.add_argument("--pointer-client", type=Path)
    parser.add_argument("--keyboard-client", type=Path, help="real-US-keymap physical keyboard fixture")
    parser.add_argument("--fullscreen-apps", action="store_true",
                        help="exercise real fullscreen programs and system clipboard in an ordinary pane")
    parser.add_argument("--shared-runtime", action="store_true")
    parser.add_argument("--keyboard-protocol", action="store_true", help="run literal JTC-IN-001 negotiation, repeat and stack vectors")
    parser.add_argument("--physical-modifier-keys", action="store_true",
                        help="use one native US XKB device for protocol punctuation and lock cases")
    parser.add_argument("--paste-pressure", action="store_true", help="targeted native-runtime JTC-IN-005 blocked paste journey")
    parser.add_argument("--osc52-expect-supported", action="store_true")
    parser.add_argument("--osc52-policy", action="store_true")
    parser.add_argument("--osc52-write-opt-in", action="store_true")
    parser.add_argument("--paste-entry", choices=("keyboard", "toolbar"), default="keyboard")
    pane = parser.add_mutually_exclusive_group()
    pane.add_argument("--ordinary-pane", action="store_true", help="use the normal startup terminal")
    pane.add_argument("--structured-pane", choices=("block", "chat", "unified"),
                      help="use the default structured startup terminal")
    pane.add_argument("--vim9", choices=("native", "compatibility"), help="compose and save inside real Vim9")
    keyboard = parser.add_mutually_exclusive_group()
    keyboard.add_argument("--keyboard-disambiguation", action="store_true",
                          help="negotiate Kitty disambiguation before IME composition")
    keyboard.add_argument("--keyboard-events", action="store_true",
                          help="verify Kitty press and release reports alongside IME composition")
    parser.add_argument("--sway", default="sway")
    parser.add_argument("--wtype", default="wtype")
    parser.add_argument("--compositor-libraries", type=Path)
    parser.add_argument("--scale", type=int, choices=(1, 2), default=1, help="private Wayland output scale")
    args = parser.parse_args()
    if args.paste_pressure and not (args.ordinary_pane and args.shared_runtime):
        parser.error("--paste-pressure requires --ordinary-pane --shared-runtime")
    if args.physical_modifier_keys and not args.keyboard_protocol:
        parser.error("--physical-modifier-keys requires --keyboard-protocol")
    if args.keyboard_protocol and not args.keyboard_client:
        parser.error("--keyboard-protocol requires --keyboard-client")
    if args.fullscreen_apps and not (args.ordinary_pane and args.pointer_client):
        parser.error("--fullscreen-apps requires --ordinary-pane and --pointer-client")
    run(args)


if __name__ == "__main__":
    main()
