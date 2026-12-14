#!/usr/bin/env python3
"""Run or independently verify the Linux terminal family's native input cases."""
import argparse
from pathlib import Path
import json
import re
import subprocess
import sys

import native_keyboard as driver


APPS = ('anvil', 'forge', 'ember', 'frost')
MODES = ('block', 'chat')
PRESENTATIONS = driver.PRESENTATIONS
GROUPS = {
    'x11': ('x11', None),
    'wayland': ('wayland', None),
    'layout': ('x11', 'layout'),
    'ime': ('wayland', 'ime'),
    'x11-paste': ('x11', 'paste'),
    'wayland-paste': ('wayland', 'paste'),
    'x11-guard': ('x11', 'paste-refusal'),
    'wayland-guard': ('wayland', 'paste-refusal'),
}
DRIVER = Path(driver.__file__).resolve()


def read(path):
    return json.loads(path.read_bytes())


def check(condition, message):
    if not condition:
        raise ValueError(message)


def verify_case(root, index, vector, receipt, report):
    name = vector['id']
    pty = root / 'pty'
    check(receipt == read(pty / f'case-{index:02d}.json'), f'{name} differs from its individual record')
    check(receipt['case'] == index and receipt['id'] == name and receipt['status'] == 'passed',
          f'{name} missing, failed or out of order')
    check(receipt['oracle_sha256'] == driver.digest(DRIVER), f'{name} driver changed')
    check(receipt['setup_hex'] == vector['setup'].hex(), f'{name} setup changed')
    check(receipt['actual_query_hex'] == receipt['expected_query_hex'] == vector['reply'].hex(),
          f'{name} keyboard query reply differs')
    actual = bytes.fromhex(receipt['actual_input_hex'])
    if 'hold' in vector:
        press, repeat, release = vector['repeat_records']
        repetitions = receipt['repeat_count']
        check(type(repetitions) is int and 0 < repetitions <= len(actual),
              f'{name} missing repeat')
        check(read(pty / f'repeat-{index:02d}.json')['prefix'] == (press + repeat).hex(),
              f'{name} repeat handshake missing')
        expected = press + repeat * repetitions + release
    else:
        expected = vector['expected']
        check(receipt['expected_input_hex'] == expected.hex(), f'{name} expected bytes changed')
    check(actual == expected, f'{name} PTY bytes differ')
    if 'clipboard' in vector:
        check(receipt['raw_foreground'] is True and (pty / f'raw-{index}').is_file(),
              f'{name} missing raw PTY proof')
        if vector.get('wait_for_refusal'):
            waited = report['refusal_wait_ms'][name]
            check(type(waited) is int and waited >= 4100, f'{name} insufficient observation time')
    if name == 'wayland-ime-commit':
        check(receipt['preedit_quiet_ms'] == 400 and 'premature_hex' not in receipt,
              'preedit escaped before the IME commit')


def verify_group(root, app, mode, backend, suite, hashes):
    report = read(root / 'report.json')
    result = read(root / 'pty/result.json')
    owner = read(root / 'pty/pty.json')
    check(type(owner['pgrp']) is int and 0 < owner['pgrp'] == owner['foreground_pgrp'],
          'PTY witness was not in the foreground')
    check(report['app'] == app and report['mode'] == mode, 'wrong application or mode')
    check(report['status'] == result['status'] == 'passed', 'unsuccessful capture')
    check(result['profile'] == f'{app} {mode} / {backend}', 'wrong witness profile')
    check(result['witness_sha256'] == driver.digest(driver.ORACLES / 'keyboard_protocol.py'),
          'PTY witness changed')
    check(result['oracle_sha256'] == driver.digest(DRIVER), 'driver changed')
    display = 'private Sway' if backend == 'wayland' else 'private Xvfb'
    check(report['display'] == display, 'wrong display backend')
    sources = {app: report['binary_sha256']}
    if backend == 'wayland':
        sources['native-keyboard'] = report['keyboard_sha256']
        sources['keymap'] = report['keymap_sha256']
        check(sources['keymap'] == driver.digest(root / 'keyboard.xkb'), 'keyboard map changed')
    if suite == 'ime':
        sources['native-ime-client'] = report['ime_sha256']
        for stage in ('connected', 'start', 'preedit', 'commit', 'committed'):
            check((root / 'pty/ime' / stage).is_file(), f'missing IME stage {stage}')
    for target, digest in sources.items():
        check(re.fullmatch('[a-f0-9]{64}', digest), f'{target} digest invalid')
        check(hashes.setdefault(target, digest) == digest, f'{target} changed between runs')
    suites = (suite,) if suite else driver.SUITES
    definitions = {
        name: driver.digest(DRIVER if name in driver.LOCAL_SUITES else driver.ORACLES / f'keyboard_{name}.py')
        for name in suites
    }
    check(report['vector_sha256'] == definitions, 'vector definitions changed')
    cases = driver.vectors(suites, app)
    check(report['passed'] == [case['id'] for case in cases], 'incomplete case list')
    check(len(cases) == len(result['cases']) == len(list((root / 'pty').glob('case-*.json'))),
          'unexpected case count')
    for index, case in enumerate(cases):
        verify_case(root, index, case, result['cases'][index], report)
    return len(cases)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=('run', 'verify'))
    parser.add_argument('output', type=Path)
    parser.add_argument('--bin', type=Path, help='directory containing the frontend executables')
    parser.add_argument('--clients', type=Path, help='directory containing the Wayland fixture clients')
    parser.add_argument('--app', choices=APPS, action='append')
    parser.add_argument('--mode', choices=PRESENTATIONS, action='append',
                        help='presentation to run or verify; repeat for multiple (default: block and chat)')
    args = parser.parse_args(argv)
    apps = tuple(dict.fromkeys(args.app or APPS))
    modes = tuple(dict.fromkeys(args.mode or MODES))
    if args.action == 'run' and not (args.bin and args.clients):
        parser.error('run requires --bin and --clients')
    hashes = {}
    if args.bin:
        hashes.update({app: driver.digest(args.bin / app) for app in apps})
    if args.clients:
        hashes.update({name: driver.digest(args.clients / name)
                       for name in ('native-keyboard', 'native-ime-client')})
    if args.action == 'run':
        args.output.mkdir(mode=0o700, parents=True, exist_ok=False)
    count = 0
    for app in apps:
        for mode in modes:
            for label, (backend, suite) in GROUPS.items():
                root = args.output / f'{app}-{mode}-{label}-checked'
                if args.action == 'run':
                    command = [sys.executable, '-B', DRIVER, app, args.bin / app, root, '--mode', mode]
                    if backend == 'wayland':
                        command.extend(['--wayland-keyboard', args.clients / 'native-keyboard'])
                    if suite == 'ime':
                        command.extend(['--wayland-ime', args.clients / 'native-ime-client'])
                    elif suite:
                        command.extend(['--suite', suite])
                    subprocess.run(command, check=True)
                try:
                    count += verify_group(root, app, mode, backend, suite, hashes)
                except (KeyError, OSError, TypeError, ValueError) as error:
                    sys.exit(f'{root}: {error}')
        print(f'{app} {hashes[app]} verified')
    print(f'{count} native PTY cases verified')


if __name__ == '__main__':
    main()
