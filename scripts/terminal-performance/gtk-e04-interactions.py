#!/usr/bin/env python3
"""Exercise native two-pane focus, resize, history and stop during E04 traffic."""

import argparse
import json
import os
from pathlib import Path
import runpy
import select
import shlex
import signal
import subprocess
import sys
import termios
import threading
import time
import tty
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
HISTORY_COLOR = (18, 241, 197)
NATIVE = runpy.run_path(str(HERE / 'gtk-native-experiments.py'))
RESOURCE = runpy.run_path(str(HERE / 'gtk-resource-experiment.py'))
FLOOD = runpy.run_path(str(HERE / 'flood-fixture.py'))


def save(path, value):
    NATIVE['save'](path, value)


def await_observation(label, observe, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := observe():
            return result
        time.sleep(.025)
    raise TimeoutError(label)


def read(path):
    return json.loads(path.read_text()) if path.is_file() else None


def watch_input(path, finished, show_echo=False):
    events = []
    while not finished.is_set():
        if select.select([0], [], [], .04)[0]:
            data = os.read(0, 32)
            if not data:
                finished.set()
                break
            events.append({'monotonic_ns': time.monotonic_ns(), 'hex': data.hex()})
            if show_echo:
                os.write(1, b'\r\nE04 echo ' + data.hex().encode() + b'\r\n')
                if data == b'q':
                    finished.set()
        save(path, {'pid': os.getpid(), 'grid': list(os.get_terminal_size(0)), 'input': events})


def witness(args):
    original = termios.tcgetattr(0)
    finished = threading.Event()
    try:
        # Cbreak keeps VINTR enabled for the actual Ctrl-C stop test.
        tty.setcbreak(0)
        if args.role == 'foreground':
            color = b';'.join(str(part).encode() for part in HISTORY_COLOR)
            os.write(1, b'\x1b[2J\x1b[H\x1b[48;2;' + color + b'm' + b' ' * 25 + b'\x1b[0m\r\n')
            # Write a bounded public history so the scroll-head witness is offscreen.
            for index in range(180):
                os.write(1, f'public history row {index:03}\r\n'.encode())
            watch_input(args.output / 'foreground.json', finished, show_echo=True)
            return

        monitor = threading.Thread(target=watch_input, args=(args.output / 'background.json', finished), daemon=True)
        monitor.start()
        observed_interrupt = None

        def interrupted(_number, _frame):
            nonlocal observed_interrupt
            observed_interrupt = time.monotonic_ns()
            raise KeyboardInterrupt

        prior_handler = signal.signal(signal.SIGINT, interrupted)
        try:
            await_observation('flood start gate did not open', (args.output / 'begin').is_file, 30)
            report = FLOOD['emit'](1, args.workload, args.rate, 60)
        finally:
            signal.signal(signal.SIGINT, prior_handler)
            finished.set()
            monitor.join(timeout=1)
        report['process_observed_sigint_ns'] = observed_interrupt
        save(args.output / 'flood.json', report)
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


def history_pixels(display):
    from PIL import ImageChops, ImageGrab

    with ImageGrab.grab(xdisplay=display) as screen:
        bands = screen.convert('RGB').split()
        masks = [band.point([255 if index == value else 0 for index in range(256)])
                 for band, value in zip(bands, HISTORY_COLOR)]
        return ImageChops.multiply(ImageChops.multiply(masks[0], masks[1]), masks[2]).histogram()[255]


def received(path):
    state = read(path)
    return b''.join(bytes.fromhex(event['hex']) for event in state['input']) if state else b''


def measure(args):
    build = read(args.build_receipt)
    args.app = build['project']
    args.source_revision = build['source_revision']
    args.core_revision = build['core_revision']
    binary = build['binaries'][args.app]
    args.binary = Path(binary['path'])
    args.binary_sha256 = binary['sha256']
    RESOURCE['validate_build_record'](build, args)
    if NATIVE['digest'](args.binary) != args.binary_sha256:
        raise ValueError('the exact native binary digest differs from its build receipt')
    environment, _ = RESOURCE['prepare'](args)
    root = args.output
    harness = Path(__file__).resolve()
    configuration = root / 'configuration.toml'
    shell = root / 'flood-shell'
    witness_command = [sys.executable, str(harness), 'witness', str(root)]
    shell.write_text('#!/bin/sh\nexec ' + shlex.join([
        *witness_command, 'background', '--workload', args.workload, '--rate', str(args.rate),
    ]) + '\n')
    shell.chmod(0o700)
    configuration.write_text('eva_companion_enabled = false\nfont = ' + json.dumps(args.font) +
                             '\nshell = ' + json.dumps(str(shell)) + '\n')
    command = [str(args.binary), '--config', str(configuration), '--mode', 'vte', '--no-restore',
               '--execute', *witness_command, 'foreground']
    report = {'schema': 'jterm-e04-native-interactions/1', 'status': 'failed', 'build': build,
              'scope': 'private X11 native interaction and controlled fixture stop',
              'workload': args.workload, 'rate': args.rate, 'steps': [], 'command': command,
              'harness_sha256': NATIVE['digest'](harness),
              'configuration_sha256': NATIVE['digest'](configuration)}
    log_path = root / 'application.log'
    process, observer = None, None

    def xdotool(*arguments):
        return subprocess.check_output(['xdotool', *arguments], env=environment, text=True, timeout=6)

    def geometry(window):
        return {key: int(value) for key, value in (
            line.split('=', 1) for line in xdotool('getwindowgeometry', '--shell', window).splitlines()
        )}

    try:
        with log_path.open('w') as log:
            process = subprocess.Popen(command, env=environment, stdout=log, stderr=log, start_new_session=True)
            window = NATIVE['native_window'](process.pid, time.monotonic() + 20)
            observer = RESOURCE['WindowObserver'](int(window, 0))
            xdotool('windowfocus', '--sync', window)
            foreground = root / 'foreground.json'
            background = root / 'background.json'
            left = await_observation('the foreground PTY never reported readiness', lambda: read(foreground))
            report['foreground_ancestry'] = NATIVE['ancestry'](left['pid'], process.pid)
            xdotool('key', '--window', window, 'ctrl+shift+e')
            right = await_observation('the split flood PTY never reported readiness', lambda: read(background))
            report['background_ancestry'] = NATIVE['ancestry'](right['pid'], process.pid)
            if left['pid'] == right['pid']:
                raise ValueError('flood and foreground roles did not own separate PTYs')

            def focus(side):
                dimensions = geometry(window)
                x = dimensions['WIDTH'] * (1 if side == 'left' else 3) // 4
                y = dimensions['HEIGHT'] // 2
                xdotool('key', '--window', window, 'ctrl+alt+' + side.title())
                xdotool('mousemove', '--window', window, str(x), str(y), 'click', '1')

            def step(name, result):
                report['steps'].append({'name': name, 'monotonic_ns': time.monotonic_ns(), 'observation': result})
                save(root / 'report.json', report)

            def key(name):
                xdotool('key', '--clearmodifiers', name)

            def input_reaches(path, text):
                return await_observation(f'{text!r} did not reach {path.name}',
                                         lambda: read(path) if received(path) == text else None)

            (root / 'begin').touch()
            focus('left')
            key('a')
            step('foreground input', input_reaches(foreground, b'a'))
            focus('right')
            key('r')
            step('focus switches to the producing pane', input_reaches(background, b'r'))
            before_left, before_right = read(foreground)['grid'], read(background)['grid']
            before_window = geometry(window)
            width, height = before_window['WIDTH'] + 160, before_window['HEIGHT'] + 100
            xdotool('windowsize', '--sync', window, str(width), str(height))
            actual = await_observation('resize did not reach both PTYs', lambda: [read(foreground)['grid'], read(background)['grid']]
                                       if read(foreground)['grid'] != before_left and read(background)['grid'] != before_right else None)
            step('live resize', {'before_pty_grids': [before_left, before_right], 'after_pty_grids': actual,
                                 'before_window': before_window, 'after_window': geometry(window)})
            focus('left')
            if history_pixels(environment['DISPLAY']) > 10:
                raise ValueError('the retained-history marker was already visible at the live viewport')
            key('shift+Home')
            visible = await_observation('the retained history marker did not become visible', lambda: history_pixels(environment['DISPLAY']))
            step('retained history becomes visible', {'reference_pixels': visible})
            key('shift+End')
            await_observation('the live viewport did not return', lambda: history_pixels(environment['DISPLAY']) < 10)
            key('b')
            step('foreground input after history', input_reaches(foreground, b'ab'))
            focus('right')
            stopped = time.monotonic_ns()
            key('ctrl+c')
            flood = await_observation('Ctrl-C did not stop the controlled producer', lambda: read(root / 'flood.json'))
            interrupt = flood['process_observed_sigint_ns']
            if flood['status'] != 'interrupted' or flood['bytes_written'] <= 0 or interrupt is None:
                raise ValueError('the observed producer exit was not an interrupted active flood')
            scope = flood['started_monotonic_ns'] <= stopped <= interrupt <= flood['finished_monotonic_ns']
            if not scope or not all(flood['started_monotonic_ns'] <= row['monotonic_ns'] <= stopped for row in report['steps']):
                raise ValueError('a native interaction was outside the active flood interval')
            report['flood'] = flood
            report['stop_ns'] = flood['finished_monotonic_ns'] - stopped
            report['stop_to_observed_sigint_ns'] = interrupt - stopped
            await_observation('the interrupted producer remained under the app', lambda: not Path(f"/proc/{right['pid']}").exists())
            focus('left')
            key('c')
            step('foreground input after the peer stops', input_reaches(foreground, b'abc'))
            key('q')
            input_reaches(foreground, b'abcq')
            await_observation('the foreground witness remained under the app', lambda: not Path(f"/proc/{left['pid']}").exists())
            if process.poll() is None:
                observer.request_close()
            report['application_exit'] = process.wait(timeout=10)
            if report['application_exit'] != 0 or received(background) != b'r':
                raise ValueError('window exit or pane input ownership was not clean')
            report['gtk_timing'] = [json.loads(line.split(' ', 1)[1]) for line in log_path.read_text().splitlines()
                                    if line.startswith('JTERM_GTK_TIMING ')]
            if not report['gtk_timing'] or not any(sum(row['stages']['pty_drive']) for row in report['gtk_timing']):
                raise ValueError('the exact runtime produced no lock/drive timing observations')
            if NATIVE['digest'](args.binary) != args.binary_sha256:
                raise ValueError('the executable changed during measurement')
            report['status'] = 'passed'
    except (ValueError, TimeoutError, OSError, subprocess.SubprocessError) as error:
        report['error'] = str(error)
    finally:
        if observer is not None:
            observer.close()
        if process is not None and process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        save(root / 'report.json', report)
    return int(report['status'] != 'passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    run = modes.add_parser('measure')
    run.add_argument('--build-receipt', type=Path, required=True)
    run.add_argument('--output', type=Path, required=True)
    run.add_argument('--font', default='DejaVu Sans Mono 12')
    child = modes.add_parser('witness')
    child.add_argument('output', type=Path)
    child.add_argument('role', choices=('foreground', 'background'))
    for command in (run, child):
        command.add_argument('--workload', choices=FLOOD['UNITS'], default='ascii')
        command.add_argument('--rate', type=int, default=0)
    args = parser.parse_args()
    if args.rate < 0:
        parser.error('rate must be nonnegative')
    args.output = args.output.resolve()
    return measure(args) if args.mode == 'measure' else witness(args)


if __name__ == '__main__':
    sys.exit(main())
