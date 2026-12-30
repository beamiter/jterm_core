#!/usr/bin/env python3
"""Check foreground PTY cursor reports in isolated X11 sessions of the five applications."""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import select
import subprocess
import sys
import termios
import time
import tty

THIS = Path(__file__).resolve()
FAMILY = runpy.run_path(str(THIS.with_name('family-pixels.py')))
HELPERS = runpy.run_path(str(THIS.with_name('native-resource-processes.py')))
save = FAMILY['NATIVE']['save']
APPS = ('anvil', 'forge', 'aether', 'ember', 'frost')
PROFILES = ('default', 'vte')
# Payload and cell advance under default and VTE widths, respectively.
COLUMNS = (
    ('ascii', 'ABC', 3, 3),
    ('wide-mark', '界e\u0301', 3, 3),
    ('zwj', '👩\u200d💻', 2, 4),
    ('flag', '🇨🇳', 2, 2),
    ('variation', '♥\ufe0f', 2, 1),
    ('joined-overflow', '👩\u200d' * 24 + '🚒🙂X', 9, 53),
    ('bare-keycap', '1\u20e3', 1, 1),
    ('emoji-keycap', '1\ufe0f\u20e3', 2, 1),
    ('modified-zwj', '👩🏽\u200d💻', 2, 6),
    ('family', '👨\u200d👩\u200d👧\u200d👦', 2, 8),
)
CPR = re.compile(rb'\x1b\[([0-9]+);([0-9]+)R')
MIN_COLUMNS = max(max(default, vte) for _, _, default, vte in COLUMNS) + 2


def target(value):
    app, binary = FAMILY['target'](value)
    if app not in APPS:
        raise argparse.ArgumentTypeError('expected one of ' + ', '.join(APPS) + ' as app=binary')
    return app, binary


def environment(folder, profile):
    env = os.environ.copy()
    for name in ('HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_DATA_HOME',
                 'XDG_CACHE_HOME', 'XDG_RUNTIME_DIR'):
        path = folder / name.lower()
        path.mkdir(mode=0o700)
        env[name] = str(path)
    for name in ('JTERM_UNICODE_PROFILE', 'EMBER_EXPERIMENTAL_NATIVE_GRAPHEMES',
                 'FROST_NATIVE_GRAPHEME_PROFILE', 'WAYLAND_DISPLAY', 'SWAYSOCK'):
        env.pop(name, None)
    if profile == 'vte':
        env['JTERM_UNICODE_PROFILE'] = 'vte'
    env.update(GDK_BACKEND='x11', GSK_RENDERER='cairo', LIBGL_ALWAYS_SOFTWARE='1',
               LP_NUM_THREADS='2', GSETTINGS_BACKEND='memory', GTK_A11Y='none',
               LC_ALL='C.UTF-8', SHELL='/bin/sh', ENV='/dev/null', BASH_ENV='/dev/null',
               ICED_BACKEND='tiny-skia', EVA_COMPANION_MODE='off',
               JTERM_WORKSPACE_STATE_DIR=str(folder / 'workspace'))
    return env


def query(text):
    request = b'\r\x1b[2K' + text.encode() + b'\x1b[6n'
    if os.write(1, request) != len(request):
        raise OSError('short PTY write')
    response = b''
    deadline = time.monotonic() + 15
    while not response.endswith(b'R') and len(response) < 128:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([0], [], [], remaining)[0]:
            break
        chunk = os.read(0, 128 - len(response))
        if not chunk:
            break
        response += chunk
    return response


def startup_grid():
    # GTK and WebKit may attach a temporary PTY before the first layout.
    # Cross an actual parser roundtrip before sampling the negotiated grid.
    # A missing or malformed reply is a failure even during startup.
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline:
        raw = query('')
        match = CPR.fullmatch(raw)
        if not match or int(match[2]) != 1:
            raise RuntimeError(f'invalid startup cursor report {raw.hex()}')
        grid = os.get_terminal_size(0)
        time.sleep(.4)
        if grid == os.get_terminal_size(0) and grid.columns >= MIN_COLUMNS and grid.lines:
            return grid
    raise TimeoutError('PTY did not settle on a usable grid')


def witness(folder):
    # The PTY child receives identical inputs for both profiles. The collector
    # derives expected columns independently, without trusting the child.
    data = dict(rows=[])
    try:
        if not os.isatty(0) or not os.isatty(1) or os.tcgetpgrp(0) != os.getpgrp():
            raise RuntimeError('witness requires a foreground PTY')
        old = termios.tcgetattr(0)
        try:
            tty.setraw(0)
            grid = startup_grid()
            data['grid'] = list(grid)
            for name, text, _, _ in COLUMNS:
                raw = query(text)
                data['rows'].append(dict(name=name, text=text, raw=raw.hex()))
                if os.get_terminal_size(0) != grid:
                    raise RuntimeError('PTY resized during probe')
                if not CPR.fullmatch(raw):
                    raise RuntimeError(f'{name}: invalid or missing cursor report')
        finally:
            termios.tcsetattr(0, termios.TCSANOW, old)
    except Exception as error:
        data['error'] = str(error)
    save(folder / 'ready.json', data)
    time.sleep(30)  # Keep the host open until the collector stops it.


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=4)


def worker(app, binary, profile, folder):
    # Only adopt descendants in this dedicated process. Never reap sibling
    # applications or the Xvfb / D-Bus processes owned by the outer runner.
    if Path(sys.argv[0]).resolve() != THIS or HELPERS['owned_child_pids']():
        raise RuntimeError('requires a dedicated worker with no children')
    folder.mkdir(mode=0o700)
    env = environment(folder, profile)
    command = FAMILY['launch'](app, binary, folder, env,
                               [sys.executable, '-B', str(THIS), 'witness', str(folder)])
    HELPERS['enable_subreaper']()
    try:
        with (folder / 'application.log').open('x') as log:
            proc = subprocess.Popen(command, env=env, cwd=env['HOME'], start_new_session=True,
                                    stdout=log, stderr=log)
            try:
                deadline = time.monotonic() + 120
                while not (folder / 'ready.json').exists():
                    if proc.poll() is not None:
                        raise RuntimeError(f'host exited before reporting ({proc.returncode})')
                    if time.monotonic() >= deadline:
                        raise TimeoutError('timed out waiting for PTY reports')
                    time.sleep(.1)
            finally:
                stop(proc)
    finally:
        save(folder / 'teardown.json', HELPERS['reap_owned_helpers']())


def check(data, profile, result):
    errors = result['errors']
    if 'error' in data:
        errors.append(f"witness: {data['error']}")
    result['grid'] = data.get('grid')
    width, height = result['grid'] or (0, 0)
    if width < MIN_COLUMNS or height < 1:
        errors.append('unsupported PTY geometry')
    if len(data['rows']) != len(COLUMNS):
        errors.append('incomplete or extra cursor reports')
    for row, (name, text, default, vte) in zip(data['rows'], COLUMNS):
        expected = (vte if profile == 'vte' else default) + 1
        raw = bytes.fromhex(row['raw'])
        match = CPR.fullmatch(raw)
        line, col = map(int, match.groups()) if match else (None, None)
        result['rows'].append(dict(name=name, text=text, raw=row['raw'], line=line,
                                   column=col, expected=expected))
        if (row['name'], row['text']) != (name, text):
            errors.append(f'{name}: unexpected payload or order')
        if not match or not 1 <= line <= height or line != result['rows'][0]['line']:
            errors.append(f'{name}: invalid cursor report or changed row')
        if col != expected:
            errors.append(f'{name}: column {col}, expected {expected}')


def trial(app, binary, profile, root, *, expected_sha256=None):
    folder = root / f'{app}-{profile}'
    result = dict(app=app, profile=profile, binary=str(binary), sha256=None,
                  rows=[], errors=[], teardown=None, ok=False)
    errors = result['errors']
    try:
        result['sha256'] = FAMILY['NATIVE']['digest'](binary)
        if expected_sha256 is not None and result['sha256'] != expected_sha256:
            errors.append('binary changed between profiles')
        command = ['xvfb-run', '-a', '-s', '-noreset -screen 0 2560x1600x24',
                   'dbus-run-session', '--', sys.executable, '-B', str(THIS),
                   '--single', '--profile', profile, '--output', str(folder), f'{app}={binary}']
        with folder.with_suffix('.log').open('x') as log:
            code = subprocess.run(command, stdout=log, stderr=log).returncode
        result['returncode'] = code
        result['sha256_after'] = FAMILY['NATIVE']['digest'](binary)
        if result['sha256'] != result['sha256_after']:
            errors.append('binary changed during trial')
        if code:
            errors.append(f'worker failed ({code}), see {folder.name}.log')
        if (folder / 'teardown.json').is_file():
            result['teardown'] = json.loads((folder / 'teardown.json').read_text())
        if not result['teardown'] or result['teardown']['remaining'] != []:
            errors.append('missing teardown or remaining children')
        check(json.loads((folder / 'ready.json').read_text()), profile, result)
    except Exception as error:
        errors.append(f'{type(error).__name__}: {error}')
    result['ok'] = not errors
    folder.mkdir(mode=0o700, exist_ok=True)
    save(folder / 'receipt.json', result)
    return result


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('apps', nargs='+', type=target, metavar='app=binary')
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--profile', choices=(*PROFILES, 'both'), default='both')
    parser.add_argument('--single', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    folder = args.output.resolve()
    if folder.exists() or len(dict(args.apps)) != len(args.apps):
        parser.error('use a fresh output directory and unique application names')
    profiles = PROFILES if args.profile == 'both' else (args.profile,)
    if args.single:
        if len(args.apps) != 1 or len(profiles) != 1:
            parser.error('worker requires one app and one profile')
        return worker(*args.apps[0], args.profile, folder)
    folder.mkdir(parents=True, mode=0o700)
    summary = []
    for app, binary in args.apps:
        first_digest = None
        for profile in profiles:
            result = trial(app, binary, profile, folder, expected_sha256=first_digest)
            if first_digest is None:
                first_digest = result['sha256']
            cols = [row['column'] for row in result['rows']]
            summary.append(dict(app=app, profile=profile, columns=cols, ok=result['ok'],
                                errors=result['errors'], sha256=result['sha256']))
            save(folder / 'summary.json', summary)
            print(app, profile, 'ok' if result['ok'] else 'failed', cols, flush=True)
    return int(any(not row['ok'] for row in summary))


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == 'witness':
        witness(Path(sys.argv[2]))
    else:
        sys.exit(main(sys.argv[1:]))
