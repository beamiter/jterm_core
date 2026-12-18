#!/usr/bin/env python3
"""Check real fractional finger travel and wheel reversal on a private Wayland seat.

Build native-pointer and native-keyboard with the GTK test fixture builder first.
Use --drm-device /dev/dri/renderD128 for a hardware compositor. Applications
can independently fall back to software rendering.
No existing desktop socket, real shell profile or provider account is required.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import secrets
import select
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

from PIL import Image

SOURCE = runpy.run_path(str(Path(__file__).with_name('native-cli-reading-smoke.py')))
KEYS = dict(zip('abcdefghijklmnopqrstuvwxyz', [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44]))
KEYS.update(dict(zip('1234567890', range(2, 12))))
KEYS.update({'/': 53, '-': 12})
MAP = """xkb_keymap {
 xkb_keycodes { include "evdev+aliases(qwerty)" };
 xkb_types { include "complete" };
 xkb_compatibility { include "complete" };
 xkb_symbols { include "pc+us+inet(evdev)" };
};"""


def wait_for(read, description, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = read()
        if result:
            return result
        time.sleep(.05)
    raise TimeoutError(description)


def application_window(node, pid):
    if node.get('pid') == pid:
        return node
    for child in node.get('nodes', []) + node.get('floating_nodes', []):
        value = application_window(child, pid)
        if value:
            return value


def measure_finger(args, start, pointer, anchor, report):
    # Separate measurement from the fixed-time functional acceptance.
    # Request each capture only after input dispatch to avoid queued old frames.
    scale = args.scale
    x = int(anchor['x'] / scale) - 10
    y = int(anchor['y'] / scale) - 24
    region = (x, y, 210, 84)
    sensor = start([args.clients / 'native-row', *map(str, region), str(anchor['id'])],
                   'sensor.log', pipe=True)
    assert select.select([sensor.stdout], [], [], 5)[0]
    assert sensor.stdout.readline().strip() == 'ready'
    report['capture_region'] = region

    def poll():
        sensor.stdin.write('read\n')
        sensor.stdin.flush()
        assert select.select([sensor.stdout], [], [], 5)[0], 'capture timeout'
        pos, w, h, received, stamp = sensor.stdout.readline().split()
        assert int(w) == region[2]*scale and int(h) == region[3]*scale
        assert int(pos) >= 0, 'row marker missing from crop'
        return (int(pos)+y*scale-anchor['y'])/scale, float(received), int(stamp)

    controls = [poll() for _ in range(5)]
    report['controls'] = controls
    assert all(abs(v[0]) <= .5 for v in controls), 'unexpected idle row motion'
    samples = report['samples'] = []
    expected = 0
    for delta in [-3, 3, -8, 8, -10, 10] * 2:
        time.sleep(.21)
        stable = poll()
        assert abs(stable[0]-expected) <= .5, 'unexpected motion before dispatch'
        start_t = time.monotonic()
        pointer(f'finger {delta}')
        dispatched = time.monotonic()
        expected -= delta
        observations = []
        while True:
            value, t, protocol = poll()
            observations.append([round(1000 * (t - start_t), 3), value, protocol])
            if abs(expected-value) <= .5 or t-start_t > 2.5:
                break
        samples.append(dict(delta=delta, expected=expected, actual=value,
                            dispatch_ms=1000 * (dispatched - start_t),
                            upper_ms=observations[-1][0], polls=observations))
        assert abs(expected-value) <= .5, 'movement did not reach its target'
    pointer('finger 0')
    time.sleep(.45)
    report['end'] = poll()[0]
    assert abs(report['end']) <= .5, 'drift after finger stop'
    report['median_ms'] = statistics.median(m['upper_ms'] for m in samples)
    report['max_ms'] = max(m['upper_ms'] for m in samples)
    report['scope'] = '12 single finger movements to observed row position, including readback'


def run(args, out, root, processes, report):
    home = root / 'home'
    runtime = root / 'runtime'
    config = home / '.config' / args.app
    config.mkdir(parents=True)
    runtime.mkdir()
    (config / 'config.toml').write_text(
        f'shell = "/bin/bash"\nterminal_mode = "{args.mode}"\nrestore_session = false\n'
        'ascii_organism_enabled = false\nagent_workspace_enabled = false\n'
        'font = "DejaVu Sans Mono 13"\ninitial_width = 1100\ninitial_height = 760\n'
        + ('app_renderer = "glow"\ngpu_rendering = false\n' if args.app == 'ember' else ''))
    for name in ['.bashrc', '.bash_profile']:
        (home / name).write_text(SOURCE['PROFILE'])
    os.mkfifo(root / 'control')
    (root / 'bin').mkdir()
    interpreter = root / 'codex'
    shutil.copyfile(sys.executable, interpreter)
    interpreter.chmod(0o700)
    body = root / 'probe.py'
    body.write_text(SOURCE['FIXTURE'])
    fixture = root / 'bin' / 'codex'
    fixture.write_text('#!/bin/sh\nexport CLI_READING_PROBE=' + shlex.quote(str(root))
                       + '\nexec ' + shlex.join([str(interpreter), str(body), '--no-alt-screen']) + '\n')
    fixture.chmod(0o700)
    env = dict(os.environ)
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'SWAYSOCK', 'XAUTHORITY',
                'DBUS_SESSION_BUS_ADDRESS', 'LIBGL_ALWAYS_SOFTWARE', 'ICED_BACKEND',
                'GSK_RENDERER', 'WLR_RENDER_DRM_DEVICE'):
        env.pop(key, None)
    env.update(XDG_RUNTIME_DIR=str(runtime), HOME=str(home), SHELL='/bin/bash',
               XDG_CONFIG_HOME=str(home / '.config'), XDG_CACHE_HOME=str(home / '.cache'),
               XDG_DATA_HOME=str(home / '.local/share'), XDG_STATE_HOME=str(home / '.local/state'),
               XDG_SESSION_TYPE='wayland', GTK_A11Y='none', GDK_BACKEND='wayland',
               GSETTINGS_BACKEND='memory', WGPU_BACKEND='gl', WGPU_BACKENDS='gl',
               CLI_READING_PROBE=str(root), CLI_READING_INITIAL_LINES='220',
               CLI_READING_SESSION_SCOPE='0', JTERM_AGENT_SCROLLBACK='1')

    def start(argv, log, extra=None, pipe=False):
        with (out / log).open('w') as stream:
            child = subprocess.Popen(argv, env=env | (extra or {}), cwd=root, text=True,
                                     stdin=subprocess.PIPE if pipe else subprocess.DEVNULL,
                                     stdout=subprocess.PIPE if pipe else stream, stderr=stream)
        processes.append(child)
        return child

    def command(*argv):
        return subprocess.run(argv, check=True, env=env, capture_output=True, text=True,
                              timeout=10).stdout

    conf = root / 'sway.conf'
    scale = args.scale
    width, height = int(1280 * scale), int(960 * scale)
    conf.write_text(f'output HEADLESS-1 mode {width}x{height}@{args.hz}Hz scale {scale}\n'
                    'seat seat0 fallback true\nxwayland disable\n')
    backend = dict(WLR_BACKENDS='headless', WLR_HEADLESS_OUTPUTS='1', WLR_RENDERER='pixman')
    if args.drm_device:
        backend.update(WLR_RENDERER='gles2', WLR_RENDER_DRM_DEVICE=args.drm_device)
    compositor = start(['sway', '--unsupported-gpu', '-c', str(conf)], 'sway.log', backend)

    def socket(pattern):
        assert compositor.poll() is None, 'private Sway exited'
        return next((p for p in runtime.glob(pattern) if p.is_socket()), None)

    env['SWAYSOCK'] = str(wait_for(lambda: socket('sway-ipc*sock'), 'private IPC'))
    env['WAYLAND_DISPLAY'] = wait_for(lambda: socket('wayland-*'), 'private Wayland').name
    outputs = json.loads(command('swaymsg', '-r', '-t', 'get_outputs'))
    assert len(outputs) == 1 and outputs[0]['name'] == 'HEADLESS-1'
    mode = report['display'] = outputs[0]['current_mode']
    report['scale'] = outputs[0]['scale']
    assert mode == dict(width=width, height=height, refresh=args.hz*1000) and report['scale'] == scale

    def device(name, *opts):
        proc = start([args.clients / name, *opts], name + '.log', pipe=True)

        def send(message, expected):
            if message:
                proc.stdin.write(message + '\n')
                proc.stdin.flush()
            assert select.select([proc.stdout], [], [], 5)[0], name + ' stalled'
            assert proc.stdout.readline().strip() == expected, name + ' rejected ' + message

        send('', 'ready')
        return send

    keymap = root / 'keymap'
    keymap.write_text(MAP)
    keyboard = device('native-keyboard', '--stream', keymap)

    def key(code):
        for state in [1, 0]:
            keyboard(f'{code} {state}', 'ok')

    app = start([args.binary], 'app.log')
    def window():
        tree = json.loads(command('swaymsg', '-r', '-t', 'get_tree'))
        return application_window(tree, app.pid)

    win = wait_for(window, 'private application window')['id']
    view_w, view_h = map(int, args.window_size.split('x'))
    reply = json.loads(command('swaymsg', f'[con_id={win}] fullscreen disable, floating enable, '
                               f'border none, resize set width {view_w} px height {view_h} px, '
                               'move position 10 10, focus'))
    assert all(r['success'] for r in reply)
    time.sleep(1.5)
    # Window creation and Wayland configure callbacks can race. Record the
    # settled geometry so different viewport sizes never form a timing pair.
    current = window()
    if args.app == 'frost':
        def sized(node):
            return (node['rect']['width'], node['rect']['height']) == (view_w, view_h)

        if not sized(current):
            report['initial_window'] = current['rect']
            resize = f'[con_id={win}] resize set width {view_w} px height {view_h} px'
            assert all(r['success'] for r in json.loads(command('swaymsg', resize)))
            wait_for(lambda: sized(window()), 'requested Frost viewport', 5)
            time.sleep(.25)
            current = window()
        # A standalone resize can re-centre a floating window. Keep the same
        # screen crop and subpixel phase for every paired observation.
        if (current['rect']['x'], current['rect']['y']) != (10, 10):
            move = f'[con_id={win}] move position 10 10'
            assert all(r['success'] for r in json.loads(command('swaymsg', move)))
            time.sleep(.25)
            current = window()
        assert (current['rect']['x'], current['rect']['y']) == (10, 10), 'Frost window moved'
        assert sized(current), 'Frost viewport did not settle'
    report['window'] = current['rect']
    report['focused'] = current['focused']
    assert current['focused'], 'private application window lost keyboard focus'
    mouse = device('native-pointer')

    def pointer(message):
        mouse(message, 'done')

    if args.app == 'aether':
        command('wtype', '-M', 'ctrl', '-M', 'shift', '-k', 't', '-m', 'shift', '-m', 'ctrl')
        time.sleep(1.25)
        if args.mode == 'chat':
            pointer('click 916 30 1280 960')
            time.sleep(.4)
    else:
        wait_for(lambda: (root / 'shell-ready').exists(), 'private Bash profile')
        if args.focus_composer:
            # Opt in only when diagnosing an older build with a known focus
            # failure. Normal runs must deliver the first key without a click.
            pointer('click 600 620 1280 960')
            report['composer_click'] = [600, 620]
            time.sleep(.2)
    command('grim', str(out / 'startup.png'))
    for char in str(fixture):
        if char == '_':
            keyboard('42 1', 'ok')
            key(KEYS['-'])
            keyboard('42 0', 'ok')
        else:
            key(KEYS[char])
        time.sleep(.012)
    key(28)
    try:
        wait_for(lambda: (root / 'state.json').exists(), 'local raw PTY marker producer')
    except TimeoutError:
        # The private prompt preserves the command as received, including
        # any missing first character. Do not retry by typing a second time.
        command('grim', '-s', str(scale), str(out / 'launch-failure.png'))
        raise
    pointer('move 852 410 1280 960')
    time.sleep(1.4)

    def markers(name):
        filename = out / (name + '.png')
        # Decode at the physical resolution, including on fractional scales.
        command('grim', '-s', str(scale), str(filename))
        with Image.open(filename) as frame:
            assert frame.size == (width, height)
            crop = (int(170 * scale), int(700 * scale))
            rows = SOURCE['visible_rows'](frame, *crop)
            if rows and args.app == 'forge' and any(
                    b['id'] != a['id'] + 1 for a, b in zip(rows, rows[1:])):
                # Read the actual bits under the edge of the pinned label.
                # Never interpolate IDs or remove a row to close a gap.
                calibrated = SOURCE['visible_rows'](frame, *crop, grid=rows[len(rows)//2])
                assert len(calibrated) >= len(rows), name + ': lost markers during calibration'
                report.setdefault('calibrated', []).append(name)
                rows = calibrated
        assert len(rows) > 10, name + ': missing markers'
        assert all(b['id'] == a['id'] + 1 for a, b in zip(rows, rows[1:])), name + ': gap'
        return rows

    assert markers('live')[-1]['id'] == 219
    key(104)  # PageUp, so both directions have room.
    time.sleep(.65)
    rows = markers('history')
    anchor = rows[len(rows)//2]
    report['anchor'] = anchor
    assert rows[-1]['id'] < 219, 'PageUp did not leave the live edge'
    pointer(f"move {int(anchor['x']/scale) + 350} {int(anchor['y']/scale) + 4} 1280 960")
    time.sleep(.15)

    if args.measure_finger:
        measure_finger(args, start, pointer, anchor, report)
        check_input(root, report)
        return

    def offset(name):
        row = next((r for r in markers(name) if r['id'] == anchor['id']), None)
        assert row is not None, name + ': reading anchor left the viewport'
        return (row['y'] - anchor['y']) / scale

    def appended():
        try:
            return json.loads((root / 'state.json').read_text())['rows'] == 244
        except json.JSONDecodeError:
            return False  # The producer may still be writing its receipt.

    expected = 0
    samples = report['samples'] = []
    # Integer checkpoints after subpixel batches. Ten native pixels can
    # produce a legacy wheelDeltaY of 120, just as a mouse notch does.
    for i, (delta, count) in enumerate([(-3, 1), (-.375, 8), (-.5, 8), (-8, 1), (2, 2),
                                         (1, 8), (.375, 8), (3, 1), (-10, 1), (10, 1)]):
        for _ in range(count):
            pointer(f'finger {delta}')
            time.sleep(.009)
        expected -= delta * count
        time.sleep(.22)
        samples.append(dict(delta=delta, count=count, expected=expected, actual=offset(f'finger-{i}')))
        if args.append_during_scroll and i == 3:
            # The fixture is in raw mode. Send output through a separate
            # control channel so no local keyboard action moves the reader.
            control = os.open(root / 'control', os.O_WRONLY | os.O_NONBLOCK)
            with os.fdopen(control, 'w') as stream:
                stream.write('append 24\n')
            wait_for(appended, '24 new rows during gesture')
            time.sleep(.6)
            report['append'] = dict(rows=24, before=samples[-1]['actual'],
                                    after=offset('appended'))
    pointer('finger 0')
    time.sleep(.5)
    report['end'] = offset('stop')
    pointer('wheel -1')
    time.sleep(.7)
    report['wheel'] = offset('notch')
    pointer('wheel 1')
    time.sleep(.7)
    report['wheel_end'] = offset('reversed')
    check_input(root, report)
    if args.append_during_scroll:
        step = report['append']
        assert abs(step['before'] - step['after']) <= 1, 'output moved the reading anchor'
    assert all(abs(s['expected'] - s['actual']) <= 1 for s in samples), 'incorrect finger travel'
    assert abs(report['end']) <= 1, 'reader drift after finger stop'
    assert report['wheel'] > 10 and abs(report['wheel_end']) <= 1, 'notch or reversal failed'


def check_input(root, report):
    received = root / 'received.bin'
    data = received.read_bytes() if received.exists() else b''
    report['received_hex'] = data.hex()
    assert all(code not in data for code in (b'\x1b[5~', b'\x1b[<64;', b'\x1b[<65;')), 'reading input leaked to PTY'


def main():
    if not __debug__:
        raise RuntimeError('This probe requires Python assertions')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', choices=['aether', 'anvil', 'ember', 'forge', 'frost'])
    parser.add_argument('mode', choices=['block', 'chat'])
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--clients', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--drm-device')
    parser.add_argument('--hz', type=int, default=144)
    parser.add_argument('--scale', type=float, default=1.0, choices=(1.0, 1.5, 2.0))
    parser.add_argument('--window-size', default='1100x760', choices=('1100x760', '1260x930'),
                        help='logical window size, verified against the private compositor')
    focus = parser.add_mutually_exclusive_group()
    focus.add_argument('--require-startup-focus', action='store_true',
                       help='explicitly require native startup focus in Forge Block or Chat')
    focus.add_argument('--focus-composer', action='store_true',
                       help='click the Forge Chat composer to diagnose older builds')
    probe = parser.add_mutually_exclusive_group()
    probe.add_argument('--measure-finger', action='store_true',
                       help='measure 12 individual movements instead of the functional suite')
    probe.add_argument('--append-during-scroll', action='store_true',
                        help='append 24 rows between forward and reverse finger input')
    args = parser.parse_args()
    if args.require_startup_focus and args.app != 'forge':
        parser.error('--require-startup-focus only applies to Forge')
    if args.focus_composer and (args.app, args.mode) != ('forge', 'chat'):
        parser.error('--focus-composer only applies to Forge Chat')
    if args.window_size != '1100x760' and args.app != 'frost':
        parser.error('the enlarged window case currently exercises Frost')
    args.binary = args.binary.resolve(strict=True)
    args.clients = args.clients.resolve(strict=True)
    if args.measure_finger and not (args.clients / 'native-row').is_file():
        parser.error('--measure-finger requires native-row built with the screencopy XML')
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = dict(app=args.app, mode=args.mode, sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest(),
                  status='fail', backend='Sway headless', hardware_compositor=bool(args.drm_device))
    report['require_startup_focus'] = args.app == 'forge' and not args.focus_composer
    children = []
    try:
        with tempfile.TemporaryDirectory(prefix='jscroll-' + secrets.token_hex(2) + '-', dir='/tmp') as temp:
            try:
                run(args, out, Path(temp), children, report)
                report['status'] = 'pass'
            finally:
                for child in reversed(children):
                    if child.poll() is None:
                        child.terminate()
                        try:
                            child.wait(timeout=4)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait()
    except Exception as error:
        report['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        (out / 'result.json').write_text(json.dumps(report, indent=2))
        print(json.dumps(report))


if __name__ == '__main__':
    main()
