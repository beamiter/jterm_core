#!/usr/bin/env python3
"""Replay captured jq bytes through exact terminal peers with state receipts."""
import argparse
import gzip
import hashlib
import json
import math
import os
from pathlib import Path
import runpy
import statistics
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('repo', 'payload', 'jterm', 'ghostty', 'libvte', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--cpu', type=int, required=True)
    parser.add_argument('--native', type=Path)
    parser.add_argument('--trials', type=int, default=12)
    parser.add_argument('--mib', type=int, default=8)
    parser.add_argument('--repeats', type=int)
    parser.add_argument('--ghostty-lines', type=int, default=550)
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    module = runpy.run_path(str(args.repo / 'scripts/terminal-performance/styled-app-compare.py'))
    parse = module['PROJECTION']['parse']
    binaries = {name: getattr(args, name).resolve() for name in ('jterm', 'ghostty', 'libvte')}
    if args.native:
        binaries['jterm_native'] = args.native.resolve()
    repeats = args.repeats if args.repeats is not None else math.ceil(args.mib * 1048576 / args.payload.stat().st_size)
    if repeats <= 0:
        parser.error("repeats must be positive")
    report = {'status': 'failed', 'cpu': args.cpu, 'repeats': repeats,
              'bytes': repeats * args.payload.stat().st_size, 'identities': {}, 'regimes': {},
              'scope': 'synchronous core feed vs normal realized VTE widget feed with GLib barrier; post-feed projection excluded'}
    for name, path in {**binaries, 'payload': args.payload.resolve()}.items():
        report['identities'][name] = {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
    for history in (0, 360):
        report['regimes'][str(history)] = {'samples': [], 'states': {}, 'extra': {}, 'arguments': {}}
    try:
        names = list(binaries)
        for trial in range(args.trials):
            order = names[trial % len(names):] + names[:trial % len(names)]
            for position, name in enumerate(order):
                histories = (0, 360) if (trial + position) % 2 == 0 else (360, 0)
                for history in histories:
                    limit = (args.ghostty_lines if name == 'ghostty' else 400 if name == 'libvte' else history) if history else 0
                    row = report['regimes'][str(history)]
                    row['arguments'][name] = limit
                    command = [str(binaries[name]), str(args.payload.resolve()), str(repeats), str(limit)]
                    if name == 'ghostty':
                        command.append('--grapheme-mode=on')
                    result = subprocess.run(command, capture_output=True, text=True, timeout=60)
                    if result.returncode:
                        row['failure'] = {'name': name, 'command': command, 'stdout': result.stdout, 'stderr': result.stderr}
                        result.check_returncode()
                    meta, state, extra = parse(result.stdout)
                    if name in row['states']:
                        assert state == row['states'][name] and extra == row['extra'][name], (history, name, trial)
                    row['states'][name], row['extra'][name] = state, extra
                    row['samples'].append({'name': name, 'trial': trial, **meta})
        for history, row in report['regimes'].items():
            row['comparison'] = module['compare'](row['states'], row['extra'], int(history))
            assert all(item['common_suffix'].get('styled_projection_equal', item['common_suffix']['fully_equal'])
                       for item in row['comparison'].values())
            row['cpu_mib_s'] = {name: report['bytes'] / 1048576 * 1e9 /
                statistics.median(item['cpu_ns'] for item in row['samples'] if item['name'] == name) for name in names}
            row['wall_mib_s'] = {name: report['bytes'] / 1048576 * 1e9 /
                statistics.median(item['elapsed_ns'] for item in row['samples'] if item['name'] == name) for name in names}
        report['status'] = 'common_suffix_matched'
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        with gzip.open(args.output, 'wt') as output:
            json.dump(report, output)
    print(json.dumps({key: {'rates': value['cpu_mib_s'], 'saved': {name: state['history_rows'] for name, state in value['states'].items()}}
                      for key, value in report['regimes'].items()}, indent=2))


if __name__ == '__main__':
    main()
