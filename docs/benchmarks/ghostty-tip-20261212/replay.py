#!/usr/bin/env python3
"""Rotate exact synchronous feed peers; project state after each timed feed."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import runpy
import statistics
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('native', 'stable', 'tip', 'payload', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--repo', type=Path, default=Path(__file__).resolve().parents[3])
    parser.add_argument('--cpu', type=int, default=8)
    parser.add_argument('--trials', type=int, default=10)
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    module = runpy.run_path(str(args.repo / 'scripts/terminal-performance/styled-app-compare.py'))
    parse = module['PROJECTION']['parse']
    report = {'cpu': args.cpu, 'repeats': 15, 'identities': {}, 'regimes': {}}
    for name in ('native', 'stable', 'tip', 'payload'):
        path = getattr(args, name).resolve()
        report['identities'][name] = {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
    for history in (0, 550):
        timings, states, extra = [], {}, {}
        for trial in range(args.trials):
            order = ['native', 'stable', 'tip']
            order = order[trial % 3:] + order[:trial % 3]
            for name in order:
                limit = min(history, 360) if name == 'native' else history
                command = [str(getattr(args, name).resolve()), str(args.payload.resolve()), '15', str(limit)]
                if name != 'native':
                    command.append('--grapheme-mode=on')
                result = subprocess.run(command, capture_output=True, text=True, check=True, timeout=60)
                meta, state, projection = parse(result.stdout)
                if name in states and (state != states[name] or projection != extra[name]):
                    raise ValueError(f'{name} state changed between trials')
                states[name], extra[name] = state, projection
                timings.append({'trial': trial, 'name': name, 'meta': meta})
        compare_states = {**states, 'ghostty': states['tip']}
        compare_extra = {**extra, 'ghostty': extra['tip']}
        comparison = module['compare'](compare_states, compare_extra, min(history, 360))
        assert all(row['common_suffix']['styled_projection_equal'] for row in comparison.values())
        report['regimes'][str(history)] = {
            'timings': timings, 'states': states, 'extra': extra, 'comparison': comparison,
            'median_cpu_mib_s': {name: args.payload.stat().st_size * 15 / 1048576 * 1e9 /
                statistics.median(row['meta']['cpu_ns'] for row in timings if row['name'] == name)
                for name in states}}
    with gzip.open(args.output, 'wt') as output:
        json.dump(report, output)
    print(json.dumps({key: value['median_cpu_mib_s'] for key, value in report['regimes'].items()}, indent=2))


if __name__ == '__main__':
    main()
