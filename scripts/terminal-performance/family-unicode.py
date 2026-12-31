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
# Keep the separators and all twelve bases in one mixed UTF-8 write.
KEYCAP_RUN = '中文 ' + ''.join(base + '\ufe0f\u20e3 ' for base in '0123456789#*')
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
    ('spaced-keycap', '中文 1\ufe0f\u20e3 ', 8, 7),
    ('marked-separator', '中文 #\ufe0f\u20e3 \u0301X', 9, 8),
    ('keycap-joined', '中文 *\ufe0f\u20e3 👩🏽\u200d💻 e\u0301', 12, 15),
    ('consecutive-keycaps', KEYCAP_RUN, 41, 29),
    # The accent takes no columns. REP repeats the final space twice.
    ('keycaps-marked-rep', KEYCAP_RUN + '\u0301\x1b[2b', 43, 31),
)
CPR = re.compile(rb'\x1b\[([0-9]+);([0-9]+)R')
MIN_COLUMNS = max(max(default, vte) for _, _, default, vte in COLUMNS) + 2
EDGE_MIN_GRID = (8, 2)
# The launcher and PTY child must select the same suite as the collector.
WITNESS_MODES = {'witness': None, 'witness-edge': 'vs15', 'witness-edge-growth': 'vs16'}
# CUP is clamped to the visible grid. Home again before the first payload.
GRID_QUERY = b'\x1b[9999;9999H\x1b[6n\x1b[H'


def cases(width, right_edge):
    if not right_edge:
        return [(name, text, default + 1, vte + 1, None) for name, text, default, vte in COLUMNS]

    # Always send the selector with the head. X makes pending wrap observable.
    def case(name, column, text, default, vte):
        request = ('\x1b[?7h\x1b[1;1H\x1b[2K\x1b[2;1H\x1b[2K'
                   f'\x1b[1;{column}H{text}\x1b[6n').encode()
        return name, text, default, vte, request

    if right_edge == 'vs16':
        # VS16 widens a narrow head in the default profile. The whole
        # cluster moves to row two. With scalar widths only X wraps.
        return (
            case('edge-vs16', width, '✈\ufe0fX', (2, 4), (2, 2)),
            case('edge-narrow', width, '✈X', (2, 2), (2, 2)),
            case('interior-vs16', 1, '✈\ufe0fX', (1, 4), (1, 3)),
            case('edge-emoji-keycap', width, '1\ufe0f\u20e3X', (2, 4), (2, 2)),
            case('edge-bare-keycap', width, '1\u20e3X', (2, 2), (2, 2)),
        )

    # VS15 contracts the provisional wide watch. With no scroll, the default
    # profile can restore it at the right edge and wrap only the following X.
    # VTE retains the wide placement.
    return (
        case('edge-vs15', width, '⌚\ufe0eX', (2, 2), (2, 4)),
        case('edge-wide', width, '⌚X', (2, 4), (2, 4)),
        case('interior-vs15', 1, '⌚\ufe0eX', (1, 3), (1, 4)),
    )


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
    return query_bytes(b'\r\x1b[2K' + text.encode() + b'\x1b[6n')


def query_bytes(request):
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


def startup_grid(*, right_edge=False):
    # GTK and WebKit may attach a temporary PTY before the first layout.
    # Cross an actual parser roundtrip before sampling the negotiated grid.
    # A missing or malformed reply is a failure even during startup.
    min_cols, min_rows = EDGE_MIN_GRID if right_edge else (MIN_COLUMNS, 1)
    deadline = time.monotonic() + 25
    previous = None
    while time.monotonic() < deadline:
        raw = query('')
        match = CPR.fullmatch(raw)
        if not match or int(match[2]) != 1:
            raise RuntimeError(f'invalid startup cursor report {raw.hex()}')
        grid = os.get_terminal_size(0)
        time.sleep(.4)
        if grid != os.get_terminal_size(0) or grid.columns < min_cols or grid.lines < min_rows:
            previous = None
            continue
        if not right_edge:
            return grid
        # The first layout can still be queued while the temporary PTY
        # size looks stable. Confirm both sides twice before positioning
        # at the margin. Never retry a payload after measurement starts.
        raw = query_bytes(GRID_QUERY)
        match = CPR.fullmatch(raw)
        if not match or min(int(match[1]), int(match[2])) == 0:
            raise RuntimeError(f'invalid startup grid report {raw.hex()}')
        if (int(match[2]), int(match[1])) != grid or grid != os.get_terminal_size(0):
            previous = None
            continue
        if grid == previous:
            return grid
        previous = grid
    raise TimeoutError('PTY did not settle on a usable grid')


def witness(folder, *, right_edge=None):
    # The PTY child receives identical inputs for both profiles. The collector
    # derives expected columns independently, without trusting the child.
    data = dict(rows=[])
    try:
        if not os.isatty(0) or not os.isatty(1) or os.tcgetpgrp(0) != os.getpgrp():
            raise RuntimeError('witness requires a foreground PTY')
        old = termios.tcgetattr(0)
        try:
            tty.setraw(0)
            grid = startup_grid(right_edge=right_edge)
            data['grid'] = list(grid)
            for name, text, _, _, request in cases(grid.columns, right_edge):
                raw = query_bytes(request) if request is not None else query(text)
                row = dict(name=name, text=text, raw=raw.hex())
                if request is not None:
                    row['request'] = request.hex()
                data['rows'].append(row)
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


def worker(app, binary, profile, folder, *, right_edge=None):
    # Only adopt descendants in this dedicated process. Never reap sibling
    # applications or the Xvfb / D-Bus processes owned by the outer runner.
    if Path(sys.argv[0]).resolve() != THIS or HELPERS['owned_child_pids']():
        raise RuntimeError('requires a dedicated worker with no children')
    folder.mkdir(mode=0o700)
    env = environment(folder, profile)
    mode = next(name for name, suite in WITNESS_MODES.items() if suite == right_edge)
    command = FAMILY['launch'](app, binary, folder, env,
                               [sys.executable, '-B', str(THIS), mode, str(folder)])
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


def check(data, profile, result, *, right_edge=None):
    errors = result['errors']
    if 'error' in data:
        errors.append(f"witness: {data['error']}")
    result['grid'] = data.get('grid')
    width, height = result['grid'] or (0, 0)
    min_cols, min_rows = EDGE_MIN_GRID if right_edge else (MIN_COLUMNS, 1)
    if width < min_cols or height < min_rows:
        errors.append('unsupported PTY geometry')
    tests = cases(width, right_edge)
    if len(data['rows']) != len(tests):
        errors.append('incomplete or extra cursor reports')
    for row, (name, text, default, vte, request) in zip(data['rows'], tests):
        expected = vte if profile == 'vte' else default
        raw = bytes.fromhex(row['raw'])
        match = CPR.fullmatch(raw)
        line, col = map(int, match.groups()) if match else (None, None)
        correct_payload = (row['name'], row['text']) == (name, text)
        if not correct_payload:
            errors.append(f'{name}: unexpected payload or order')
        if request is not None:
            expected_raw = f'\x1b[{expected[0]};{expected[1]}R'.encode()
            correct_request = row.get('request') == request.hex()
            ok = correct_payload and correct_request and raw == expected_raw
            result['rows'].append(dict(name=name, text=text, request=row.get('request'),
                                       raw=row['raw'], line=line, column=col, expected=list(expected),
                                       expected_raw=expected_raw.hex(), ok=ok))
            if not correct_request:
                errors.append(f'{name}: missing or different request')
            if raw != expected_raw:
                errors.append(f'{name}: {raw!r} ({line},{col}), expected {expected_raw!r}')
            continue
        result['rows'].append(dict(name=name, text=text, raw=row['raw'], line=line,
                                   column=col, expected=expected))
        if not match or not 1 <= line <= height or line != result['rows'][0]['line']:
            errors.append(f'{name}: invalid cursor report or changed row')
        if col != expected:
            errors.append(f'{name}: column {col}, expected {expected}')


def trial(app, binary, profile, root, *, expected_sha256=None, right_edge=None):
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
        if right_edge:
            command.append('--right-edge-growth' if right_edge == 'vs16' else '--right-edge')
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
        check(json.loads((folder / 'ready.json').read_text()), profile, result, right_edge=right_edge)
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
    margin = parser.add_mutually_exclusive_group()
    margin.add_argument('--right-edge', action='store_const', const='vs15',
                        help='run only the VS15 right-margin case and its two controls')
    margin.add_argument('--right-edge-growth', dest='right_edge', action='store_const', const='vs16',
                        help='run only the VS16 right-margin airplane and keycap cases and controls')
    parser.add_argument('--single', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    folder = args.output.resolve()
    if folder.exists() or len(dict(args.apps)) != len(args.apps):
        parser.error('use a fresh output directory and unique application names')
    profiles = PROFILES if args.profile == 'both' else (args.profile,)
    if args.single:
        if len(args.apps) != 1 or len(profiles) != 1:
            parser.error('worker requires one app and one profile')
        return worker(*args.apps[0], args.profile, folder, right_edge=args.right_edge)
    folder.mkdir(parents=True, mode=0o700)
    summary = []
    for app, binary in args.apps:
        first_digest = None
        for profile in profiles:
            result = trial(app, binary, profile, folder, expected_sha256=first_digest,
                           right_edge=args.right_edge)
            if first_digest is None:
                first_digest = result['sha256']
            entry = dict(app=app, profile=profile, ok=result['ok'],
                         errors=result['errors'], sha256=result['sha256'])
            key = 'coordinates' if args.right_edge else 'columns'
            entry[key] = [[r['line'], r['column']] if args.right_edge else r['column']
                          for r in result['rows']]
            summary.append(entry)
            save(folder / 'summary.json', summary)
            print(app, profile, 'ok' if result['ok'] else 'failed', entry[key], flush=True)
    return int(any(not row['ok'] for row in summary))


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] in WITNESS_MODES:
        witness(Path(sys.argv[2]), right_edge=WITNESS_MODES[sys.argv[1]])
    else:
        sys.exit(main(sys.argv[1:]))
