#!/usr/bin/env python3
"""Collect GTK pane input, VT marker and Wayland receipts in a private Sway."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import subprocess
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("source_revision")
parser.add_argument("output", type=Path)
parser.add_argument("observers", type=Path)
parser.add_argument("keyboard", type=Path)
parser.add_argument("pointer", type=Path)
args = parser.parse_args()
assert os.getuid() != 0, "requires a normal user in an isolated runner"
root = Path(__file__).resolve().parent
out = args.output.resolve()
probes = args.observers.resolve(strict=True)
out.mkdir(parents=True)
env = dict(os.environ)
for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK', 'LD_PRELOAD'):
    env.pop(key, None)
for key, leaf in (('HOME', 'home'), ('XDG_RUNTIME_DIR', 'runtime'),
                  ('XDG_CONFIG_HOME', 'config'), ('XDG_CACHE_HOME', 'cache'),
                  ('XDG_DATA_HOME', 'data'), ('XDG_STATE_HOME', 'state')):
    path = out / leaf
    path.mkdir(mode=0o700)
    env[key] = str(path)
env.update(WLR_BACKENDS='headless', WLR_RENDERER='pixman', WLR_LIBINPUT_NO_DEVICES='1',
           GDK_BACKEND='wayland', GSK_RENDERER='cairo', GTK_A11Y='none',
           JTERM_GTK_TIMING='1', JTERM_GTK_PRESENTATION_TRACE='1')
settings = Path(env['XDG_CONFIG_HOME']) / 'gtk-4.0'
settings.mkdir()
(settings / 'settings.ini').write_text('[Settings]\ngtk-cursor-blink=0\ngtk-enable-animations=0\n')
(out / 'sway.conf').write_text('xwayland disable\noutput * resolution 1280x800\nseat seat0 fallback true\ndefault_border none\n')
binary = args.binary.resolve(strict=True)


def hash_file(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


assert len(args.source_revision) == 40 and all(c in "0123456789abcdef" for c in args.source_revision)
project = "native_rectangle_probe"
receipt = {"status": "passed", "project": project, "source_revision": args.source_revision,
           "core_revision": args.source_revision,
           "binaries": {project: {"path": str(binary), "sha256": hash_file(binary)}}}


def save(name, value):
    (out / name).write_text(json.dumps(value, indent=2) + '\n')


def until(check, error):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if value := check():
            return value
        time.sleep(.025)
    raise TimeoutError(error)


def focused(node, pid):
    return (node.get('pid') == pid and node.get('focused')) or any(
        focused(child, pid) for child in node.get('nodes', []) + node.get('floating_nodes', []))


def arrivals():
    ready = out / 'vt-output.json'
    return json.loads(ready.read_text()) if ready.exists() else []


def presented(marker):
    pending = {}
    feedbacks = {}
    log = out / 'protocol.jsonl'
    if not log.exists():
        return False
    for line in log.read_text().splitlines():
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if row['pid'] != app.pid:
            continue
        if row['class'] == 'wp_presentation' and row['name'] == 'feedback':
            pending.setdefault(row['surface'], []).append(row['feedback'])
        if row['class'] == 'wl_surface' and row['name'] == 'commit':
            for identifier in pending.pop(row['id'], []):
                feedbacks[identifier] = row.get('marker') if row.get('marker_valid') else None
        if row['class'] == 'wp_presentation_feedback' and row['name'] in ('presented', 'discarded'):
            found = feedbacks.pop(row['id'], None)
            if row['name'] == 'presented' and found == marker:
                return True
    return False


server = dict(env, LD_PRELOAD=str(probes / 'server-probe.so'), JTERM_COMMIT_LOG=str(out / 'protocol.jsonl'))
sway_command = ['sway', '--unsupported-gpu', '-c', str(out / 'sway.conf')]
with (out / 'sway.log').open('w') as sway_log, (out / 'application.log').open('w') as app_log:
    sway = subprocess.Popen(sway_command, env=server, stdout=sway_log, stderr=sway_log)
    app = None
    keyboard = None
    pointer = None
    try:
        runtime = out / 'runtime'
        display = until(lambda: next((p for p in runtime.glob('wayland-*') if p.is_socket()), None), 'no private Wayland socket')
        ipc = until(lambda: next(runtime.glob('sway-ipc.*.sock'), None), 'no private Sway IPC')
        env.update(WAYLAND_DISPLAY=display.name, SWAYSOCK=str(ipc))
        command = [str(binary), str(root / 'fixture.py'), str(out)]
        observed_env = dict(env, WAYLAND_DEBUG='client', LD_PRELOAD=str(probes / 'gdk-probe.so'),
                            JTERM_GDK_PROBE_LOG=str(out / 'gdk-timings.jsonl'))
        app = subprocess.Popen(command, env=observed_env, stdout=app_log, stderr=app_log)
        until((out / 'pty-owner.json').is_file, 'no foreground PTY')
        def get_tree():
            return json.loads(subprocess.check_output(['swaymsg', '-s', str(ipc), '-t', 'get_tree'], env=env))
        until(lambda: focused(get_tree(), app.pid), 'private foreground surface lacks keyboard focus')
        app_trace = out / "application.log"
        def active_view(node):
            if node.get("pid") == app.pid and node.get("focused"):
                return node
            return next((child for branch in node.get("nodes", []) + node.get("floating_nodes", [])
                         if (child := active_view(branch)) is not None), None)

        view = until(lambda: active_view(get_tree()), "private pane surface")
        output_list = json.loads(subprocess.check_output(
            ["swaymsg", "-s", str(ipc), "-t", "get_outputs"], env=env))
        active, = [item for item in output_list if item["active"]]
        screen = active["rect"]
        rect = view["rect"]
        assert (screen["x"], screen["y"], screen["width"], screen["height"]) == (0, 0, 1280, 800)
        x, y = rect["x"] + rect["width"] // 2, rect["y"] + rect["height"] // 2
        assert 0 <= x < screen["width"] and 0 <= y < screen["height"], (screen, rect)
        offset = app_trace.stat().st_size
        pulse = {"point": [x, y], "view_rect": rect, "output": active["name"], "phases": []}
        save("focus-preamble.json", pulse)
        pointer_command = [str(args.pointer.resolve(strict=True))]
        pointer = subprocess.Popen(pointer_command, env=env, text=True,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE)

        def read_pointer():
            assert select.select([pointer.stdout], [], [], 5)[0], "virtual pointer receipt timeout"
            return pointer.stdout.readline().strip()

        def since(byte):
            with app_trace.open("rb") as trace:
                trace.seek(byte)
                return trace.read()

        def pointer_step(action, event):
            start = app_trace.stat().st_size
            pointer.stdin.write(f"{action} {x} {y} {screen['width']} {screen['height']}\n")
            pointer.stdin.flush()
            assert read_pointer() == "done", action
            if event is not None:
                until(lambda: re.search(event, since(start)), f"Wayland pointer {action} did not reach the pane")
            pulse["phases"].append(action)
            save("focus-preamble.json", pulse)

        assert read_pointer() == "ready"
        pointer_step("move", None)
        def entered():
            events = re.findall(rb"wl_pointer@\d+\.(enter|leave)\(", since(offset))
            return events and events[-1] == b"enter"
        until(entered, "Wayland pointer did not acquire the pane before pressing")
        pointer_step("down", rb"wl_pointer@\d+\.button\(\d+, \d+, 272, 1\)")
        pointer_step("up", rb"wl_pointer@\d+\.button\(\d+, \d+, 272, 0\)")
        assert focused(get_tree(), app.pid)
        pulse["protocol_button272"] = True
        save("focus-preamble.json", pulse)
        dispatched = []
        # Register one keyboard and keep it alive. In the previous attempt
        # the client acquired wl_keyboard after keydown and only received keyup.
        keyboard_command = [str(args.keyboard.resolve(strict=True)), "30", "none"]
        keyboard = subprocess.Popen(keyboard_command, env=env, text=True,
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        def read_keyboard():
            assert select.select([keyboard.stdout], [], [], 5)[0], "virtual keyboard receipt timeout"
            return keyboard.stdout.readline().strip()
        assert read_keyboard() == "ready"
        app_trace = out / "application.log"
        until(lambda: re.search(r"wl_keyboard@\d+\.enter\(", app_trace.read_text()),
              "client did not acquire and enter its virtual keyboard before input")
        for index, (key, code, marker) in enumerate((('a', 30, 0x13579B), ('b', 48, 0x2468AC), ('c', 46, 0x5AA5C3)), start=1):
            assert focused(get_tree(), app.pid)
            sent = time.monotonic_ns()
            keyboard.stdin.write(f"{code}\n")
            keyboard.stdin.flush()
            returned = read_keyboard()
            assert returned == f"US keycode={code}", returned
            dispatched.append({'key': key, 'evdev_code': code,
                               'command': keyboard_command, 'marker': marker, 'requested_ns': sent,
                               'helper_returned_ns': time.monotonic_ns(), 'helper_stdout': returned})
            save('input-dispatch.json', dispatched)
            until(lambda: len(arrivals()) == index, 'native key failed to reach the expected PTY')
            until(lambda: presented(marker), 'no presented receipt for the key-driven submitted pixels')
        until((out / 'finished.json').is_file, 'foreground fixture did not complete')
        assert hash_file(Path(f'/proc/{app.pid}/exe')) == receipt['binaries'][project]['sha256']
        save('identity.json', {'build': receipt, 'app_pid': app.pid, 'sway_pid': sway.pid,
                              'affinity': sorted(os.sched_getaffinity(app.pid))})
        close = subprocess.run(['swaymsg', '-s', str(ipc), f'[pid="{app.pid}"]', 'kill'], env=env,
                               capture_output=True, text=True, check=True)
        status = app.wait(timeout=8)
        save('launch.json', {'command': command, 'sway': sway_command, 'app_exit': status,
                             'close': close.stdout, 'clock': 'CLOCK_MONOTONIC'})
        assert status == 0
        transport = (out / "application.log").read_text()
        seen = [int(number) for number in re.findall(
            r"wl_keyboard@\d+\.key\(\d+, \d+, (\d+), 1\)", transport)]
        assert seen == [item["evdev_code"] for item in dispatched], seen
        save("keyboard-transport.json", {"press_evdev_codes": seen, "seat_map": "us"})
    finally:
        if pointer is not None and pointer.poll() is None:
            pointer.stdin.close()
            try:
                pointer.wait(timeout=4)
            except subprocess.TimeoutExpired:
                pointer.terminate()
                pointer.wait(timeout=4)
        if keyboard is not None and keyboard.poll() is None:
            if keyboard.stdin is not None:
                keyboard.stdin.close()
            try:
                keyboard.wait(timeout=4)
            except subprocess.TimeoutExpired:
                keyboard.terminate()
                keyboard.wait(timeout=4)
        if app is not None and app.poll() is None:
            app.terminate()
            app.wait(timeout=5)
        if sway.poll() is None:
            sway.terminate()
            sway.wait(timeout=5)
