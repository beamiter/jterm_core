#!/usr/bin/env python3
"""Compare full and retained Glow frames using a PTY in a private Xvfb."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import signal
import subprocess
import sys
import termios
import time
import tty

SCRIPT = Path(__file__).resolve()
HERE = SCRIPT.parent


def fill(x, y, r, g, b):
    return f'\x1b[{y};{x}H\x1b[48;2;{r};{g};{b}m' + ' ' * 14 + '\x1b[0m'


STEPS = [
    ('initial', '\x1b[?25l\x1b[2J' + fill(5, 4, 193, 75, 32) + '\x1b[12;6Hfoo e\u0301界'),
    ('recolor', fill(5, 4, 74, 45, 220)),
    ('glyph', '\x1b[12;6Hbar'),
    ('append', '\x1b[13;9Hfoo foo'),
    ('grow', '\x1b[13;16Hfoo'),
    ('shrink', '\x1b[13;16H\x1b[K'),
    ('wrap', '\x1b[15;999Hfoo foo'),
    ('move', '\x1b[4;1H\x1b[2K' + fill(55, 24, 74, 45, 220)),
    ('erase', '\x1b[24;1H\x1b[2K'),
    ('resize', fill(10, 8, 192, 44, 30)),
    ('reverse', '\x1b[8;11H\x1b[7mABC\x1b[0m'),
    ('reset', '\x1b[2J\x1b[Hfinished'),
]


def witness(path):
    old = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        (path / 'ready').touch()
        for name, output in STEPS:
            if os.read(0, 1) != b'x':
                raise RuntimeError(f'unexpected input at {name}')
            sys.stdout.buffer.write(output.encode())
            sys.stdout.buffer.flush()
            (path / name).touch()
        time.sleep(30)
    finally:
        termios.tcsetattr(0, termios.TCSANOW, old)


def wait(path):
    until = time.monotonic() + 20
    while not path.exists():
        if time.monotonic() >= until:
            raise TimeoutError(str(path))
        time.sleep(.025)


def stable_frame(previous):
    from PIL import ImageGrab

    until = time.monotonic() + 10
    last = None
    while time.monotonic() < until:
        time.sleep(.17)
        frame = ImageGrab.grab(xdisplay=os.environ['DISPLAY'])
        digest = hashlib.sha256(frame.tobytes()).hexdigest()
        if digest == last and digest != previous:
            return frame, digest
        last = digest
    raise TimeoutError('expected a distinct, stable frame')


def xdo(*args):
    subprocess.run(['xdotool', *args], check=True, timeout=5)


def trial(folder, binary, cache):
    harness = runpy.run_path(str(HERE / 'family-pixels.py'))
    folder.mkdir(mode=0o700)
    env = os.environ.copy()
    for var in ('HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_DATA_HOME',
                'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR'):
        dest = folder / var.lower()
        dest.mkdir(mode=0o700)
        env[var] = str(dest)
    env.pop('EMBER_DISABLE_GLOW_DAMAGE', None)
    env.update(GDK_BACKEND='x11', LIBGL_ALWAYS_SOFTWARE='1', LP_NUM_THREADS='2',
               GSETTINGS_BACKEND='memory', GTK_A11Y='none', LC_ALL='C.UTF-8',
               SHELL='/bin/sh', ENV='/dev/null', BASH_ENV='/dev/null', EVA_COMPANION_MODE='off',
               JTERM_WORKSPACE_STATE_DIR=str(folder / 'workspace'),
               RUST_LOG='ember_glow_damage=trace,eframe::native::glow_integration=debug')
    if not cache:
        env['EMBER_DISABLE_GLOW_DAMAGE'] = '1'
    command = harness['launch']('ember', binary, folder, env,
                                [sys.executable, str(SCRIPT), '--witness', str(folder)])
    with (folder / 'xdg_config_home/ember/config.toml').open('a') as out:
        # The background conversation scan can toggle a progress label
        # independently of the PTY. Keep every pixel in the comparison.
        out.write('wallpaper_animation = false\nagent_workspace_enabled = false\n')
    with (folder / 'app.log').open('x') as log:
        proc = subprocess.Popen(command, env=env, cwd=env['HOME'], start_new_session=True,
                                stdout=log, stderr=log)
        try:
            window = harness['NATIVE']['native_window'](proc.pid, time.monotonic() + 75)
            xdo('mousemove', '1610', '1130')
            xdo('windowfocus', '--sync', window)
            wait(folder / 'ready')
            time.sleep(1)
            hashes = {}
            previous = None
            for name, _ in STEPS:
                if name == 'resize':
                    xdo('windowsize', '--sync', window, '971', '733')
                    previous = None
                    time.sleep(.6)
                xdo('key', 'x')
                wait(folder / name)
                time.sleep(.65)
                frame, previous = stable_frame(previous)
                frame.save(folder / (name + '.png'))
                hashes[name] = previous
                print(folder.name, name, previous, flush=True)
            if hashes['append'] != hashes['shrink'] or len(set(hashes.values())) != len(STEPS) - 1:
                raise RuntimeError('unexpected duplicate frame or failed erase')
            return hashes
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(4)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()


def compare(root, binary):
    from PIL import Image, ImageChops

    helper = runpy.run_path(str(HERE / 'native-resource-processes.py'))
    if helper['owned_child_pids']():
        raise RuntimeError('comparison worker must start without children')
    helper['enable_subreaper']()
    root.mkdir(mode=0o700)
    with binary.open('rb') as stream:
        data = {'binary_sha256': hashlib.file_digest(stream, 'sha256').hexdigest()}
    for name in ('full', 'cache'):
        try:
            data[name] = trial(root / name, binary, name == 'cache')
        finally:
            teardown = helper['reap_owned_helpers']()
            (root / (name + '-teardown.json')).write_text(json.dumps(teardown, indent=2))
            if teardown['remaining']:
                raise RuntimeError('fixture children still running')
    data['diff'] = {}
    for name, _ in STEPS:
        path = name + '.png'
        with Image.open(root / 'full' / path) as full, Image.open(root / 'cache' / path) as cache:
            diff = ImageChops.difference(full, cache)
            changed = sum(n for n, rgb in diff.getcolors(diff.width * diff.height)
                          if rgb != (0, 0, 0))
            data['diff'][name] = [diff.getbbox(), changed]
    logs = [(root / name / 'app.log').read_text() for name in ('full', 'cache')]
    data['damage'] = [re.findall(r'ember_glow_damage\] update (\d+x\d+) of (\d+x\d+)', log)
                      for log in logs]
    (root / 'result.json').write_text(json.dumps(data, indent=2) + '\n')
    if data['damage'][0] or not any(a != b and not a.startswith('0x') for a, b in data['damage'][1]):
        raise RuntimeError('expected a full control and at least one partial redraw')
    if data['full'] != data['cache']:
        raise RuntimeError(f'pixel comparisons failed, see {root / "result.json"}')
    print('All', len(STEPS), 'frame pairs match')


def main():
    if len(sys.argv) == 3 and sys.argv[1] == '--witness':
        witness(Path(sys.argv[2]))
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    # The worker can only be launched by this entry point on a private display.
    worker = ('import runpy, sys; from pathlib import Path; '
              'runpy.run_path(sys.argv[1])["compare"](Path(sys.argv[2]), Path(sys.argv[3]))')
    subprocess.run(['xvfb-run', '-a', '-s', '-noreset -screen 0 1680x1200x24',
                    'dbus-run-session', '--', sys.executable, '-B', '-c', worker, str(SCRIPT),
                    str(args.output.resolve()), str(args.binary.resolve(strict=True))], check=True)


if __name__ == '__main__':
    main()
