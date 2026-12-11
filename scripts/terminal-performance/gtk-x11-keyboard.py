#!/usr/bin/env python3
"""Run the literal GTK keyboard oracle against a locked build on private X11."""

import argparse
import ctypes
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import time


DIRECTORY = Path(__file__).resolve().parent
ORACLE = DIRECTORY.parents[1] / 'crates/jterm_gtk_view/tests/keyboard_protocol.py'


def read(path):
    return json.loads(path.read_text())


def wait(observe, message):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if result := observe():
            return result
        time.sleep(.025)
    raise TimeoutError(message)


def configure_repeat():
    x11 = ctypes.CDLL('libX11.so.6')
    pointer, unsigned = ctypes.c_void_p, ctypes.c_uint
    delay, interval = unsigned(), unsigned()
    x11.XOpenDisplay.argtypes, x11.XOpenDisplay.restype = [ctypes.c_char_p], pointer
    x11.XAutoRepeatOn.argtypes = [pointer]
    x11.XkbSetAutoRepeatRate.argtypes = [pointer, unsigned, unsigned, unsigned]
    x11.XkbGetAutoRepeatRate.argtypes = [pointer, unsigned, ctypes.POINTER(unsigned), ctypes.POINTER(unsigned)]
    x11.XCloseDisplay.argtypes = [pointer]
    connection = x11.XOpenDisplay(None)
    if not connection:
        raise RuntimeError('private X11 connection unavailable')
    try:
        core_keyboard = 0x0100  # XkbUseCoreKbd from X11/extensions/XKB.h.
        x11.XAutoRepeatOn(connection)
        assert x11.XkbSetAutoRepeatRate(connection, core_keyboard, 250, 40)
        assert x11.XkbGetAutoRepeatRate(connection, core_keyboard, ctypes.byref(delay), ctypes.byref(interval))
        assert (delay.value, interval.value) == (250, 40)
        return {'delay_ms': delay.value, 'interval_ms': interval.value}
    finally:
        x11.XCloseDisplay(connection)


def measure(build_receipt, output, oracle_path):
    oracle = runpy.run_path(str(oracle_path))
    native = runpy.run_path(str(DIRECTORY / 'gtk-native-experiments.py'))
    resource = runpy.run_path(str(DIRECTORY / 'gtk-resource-experiment.py'))
    build = read(build_receipt)
    app = build['project']
    if app not in {'anvil', 'forge'} or build['status'] != 'passed':
        raise ValueError('a passed locked Anvil or Forge build is required')
    identity = build['binaries'][app]
    binary = Path(identity['path'])
    if native['digest'](binary) != identity['sha256']:
        raise ValueError('the executable does not match its build receipt')
    output.mkdir()
    witness = output / 'keyboard-protocol'
    witness.mkdir()
    config = output / f'{app}.toml'
    config.write_text('eva_companion_enabled=false\nfont="DejaVu Sans Mono 12"\n')
    env = dict(os.environ, GDK_BACKEND='x11', GTK_IM_MODULE='simple', GSK_RENDERER='cairo')
    for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME', 'XDG_RUNTIME_DIR'):
        path = output / key
        path.mkdir(mode=0o700)
        env[key] = str(path)
    command = [str(binary), '--config', str(config), '--mode', 'vte', '--no-restore', '--execute',
               sys.executable, str(oracle_path), 'witness', str(witness), '--physical-modifiers']
    report = {'status': 'failed', 'build': build, 'scope': 'private X11 keys and exact native GTK PTY bytes',
              'command': command, 'cpu_affinity': sorted(os.sched_getaffinity(0)),
              'oracle_sha256': native['digest'](oracle_path), 'harness_sha256': native['digest'](Path(__file__))}

    def key(*arguments):
        return subprocess.check_output(['xdotool', *arguments], env=env, text=True, timeout=5)

    def ready(number):
        state = witness / 'state.json'
        if not state.is_file():
            return False
        current = read(state)
        if current.get('status') == 'failed':
            raise ValueError(current)
        return current == {'case': number, 'status': 'ready'}

    process = observer = None
    original_keymap = None
    try:
        with (output / 'application.log').open('w') as log:
            process = subprocess.Popen(command, env=env, stdout=log, stderr=log)
            window = native['native_window'](process.pid, time.monotonic() + 20)
            assert native['digest'](Path(f'/proc/{process.pid}/exe')) == identity['sha256']
            report['repeat_settings'] = configure_repeat()
            wait(lambda: ready(0), 'the initial keyboard mode query did not reply')
            owner = read(witness / 'pty.json')
            assert owner['pgrp'] == owner['foreground_pgrp']
            report['pty_ancestry'] = native['ancestry'](owner['pid'], process.pid)
            key('windowfocus', '--sync', window)
            geometry = dict(row.split('=', 1) for row in key('getwindowgeometry', '--shell', window).splitlines())
            x, y = int(geometry['WIDTH']) // 2, int(geometry['HEIGHT']) * 2 // 3
            key('mousemove', '--window', window, str(x), str(y), 'click', '1')
            report['window'] = window
            dispatched = []
            for number, case in enumerate(oracle['CASES']):
                wait(lambda: ready(number), f'no keyboard mode reply for {case["id"]}')
                if layout := case.get('x11_layout'):
                    if original_keymap is None:
                        original_keymap = subprocess.check_output(
                            ['xkbcomp', env['DISPLAY'], '-'], env=env, stderr=subprocess.PIPE)
                        report['original_keymap_sha256'] = hashlib.sha256(original_keymap).hexdigest()
                    subprocess.run(['setxkbmap', '-layout', layout], env=env, check=True)
                    report.setdefault('layouts', []).append({
                        'case': number, 'requested': layout,
                        'observed': subprocess.check_output(['setxkbmap', '-query'], env=env, text=True)})
                    time.sleep(.05)
                for combo in case['keys']:
                    *modifiers, symbol = combo.split('+')
                    sequence = []
                    for modifier in modifiers:
                        sequence.extend(['keydown', modifier])
                    sequence.extend(['keydown', symbol, 'keyup', symbol])
                    for modifier in reversed(modifiers):
                        sequence.extend(['keyup', modifier])
                    key(*sequence)
                if hold := case.get('hold'):
                    key('keydown', '--clearmodifiers', hold, 'sleep', '0.90', 'keyup', hold)
                if case.get('physical_shift_a'):
                    key('keydown', 'Shift_L', 'keydown', 'a', 'sleep', '0.04', 'keyup', 'a', 'keyup', 'Shift_L')
                dispatched.append({'case': number, 'keys': case['keys'], 'hold': case.get('hold'),
                                   'physical_shift_a': case.get('physical_shift_a', False),
                                   'monotonic_ns': time.monotonic_ns()})
                oracle['save'](output / 'dispatched.json', dispatched)
                oracle['save'](witness / 'sent.json', {'case': number})
                receipt = witness / f'case-{number:02d}.json'
                wait(receipt.is_file, f'no PTY input report for {case["id"]}')
                actual = read(receipt)
                if actual['status'] != 'passed':
                    raise ValueError(actual)
            final = witness / 'result.json'
            wait(final.is_file, 'no completed foreground keyboard receipt')
            report['cases'] = len(read(final)['cases'])
            try:
                report['app_exit'] = process.wait(timeout=1)
            except subprocess.TimeoutExpired:
                window = native['native_window'](process.pid, time.monotonic() + 10)
                observer = resource['WindowObserver'](int(window, 0))
                observer.request_close()
                report['app_exit'] = process.wait(timeout=10)
            assert report['app_exit'] == 0 and native['digest'](binary) == identity['sha256']
            report['status'] = 'passed'
    except (OSError, ValueError, RuntimeError, AssertionError, subprocess.SubprocessError) as error:
        report['error'] = str(error)
    finally:
        if original_keymap is not None:
            restored = subprocess.run(['xkbcomp', '-', env['DISPLAY']], input=original_keymap,
                                      env=env, capture_output=True)
            report['keymap_restored'] = restored.returncode == 0
            if restored.returncode != 0:
                report['status'] = 'failed'
                report['keymap_restore_error'] = restored.stderr.decode(errors='replace')
        if observer is not None:
            observer.close()
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=5)
        oracle['save'](output / 'report.json', report)
    print(json.dumps({name: report.get(name) for name in ('status', 'cases', 'app_exit', 'error')}))
    return int(report['status'] != 'passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-receipt', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--oracle', default=ORACLE, type=Path)
    args = parser.parse_args()
    return measure(args.build_receipt.resolve(), args.output.resolve(), args.oracle.resolve())


if __name__ == '__main__':
    raise SystemExit(main())
