#!/usr/bin/env python3
"""Exact real-worddiff peer certification; normal VTE widget versus synchronous cores."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import runpy
import statistics
import subprocess


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'ghostty', 'libvte', 'payload', 'output', 'repo'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--cpu', type=int, default=8)
    parser.add_argument('--trials', type=int, default=10)
    parser.add_argument('--repeats', type=int, default=76)
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    module = runpy.run_path(str(args.repo / 'scripts/terminal-performance/styled-app-compare.py'))
    parse = module['PROJECTION']['parse']
    names = ['baseline', 'candidate', 'ghostty', 'libvte']
    report = {'status': 'failed', 'cpu': args.cpu, 'repeats': args.repeats,
              'bytes': args.repeats * args.payload.stat().st_size, 'identities': {}, 'regimes': {}}
    for name in names + ['payload']:
        path = getattr(args, name).resolve()
        report['identities'][name] = {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
    try:
        for history in (0, 360):
            row = {'timings': [], 'states': {}, 'extra': {}, 'digests': {}, 'arguments': {}}
            report['regimes'][str(history)] = row
            for trial in range(args.trials):
                order = names[trial % len(names):] + names[:trial % len(names)]
                for name in order:
                    limit = (550 if name == 'ghostty' else 400 if name == 'libvte' else history) if history else 0
                    row['arguments'][name] = limit
                    command = [str(getattr(args, name).resolve()), str(args.payload.resolve()), str(args.repeats), str(limit)]
                    if name == 'ghostty':
                        command.append('--grapheme-mode=on')
                    result = subprocess.run(command, capture_output=True, text=True, timeout=60)
                    if result.returncode:
                        row['failure'] = {'engine': name, 'command': command, 'stderr': result.stderr, 'stdout': result.stdout}
                        raise RuntimeError(f'{name} failed {result.returncode}')
                    meta, state, projection = parse(result.stdout)
                    current = digest({'state': state, 'extra': projection})
                    if name in row['digests'] and current != row['digests'][name]:
                        raise ValueError(f'{name} state changed between trials')
                    row['states'][name], row['extra'][name], row['digests'][name] = state, projection, current
                    row['timings'].append({'trial': trial, 'name': name, 'meta': meta})
            row['comparison'] = module['compare'](row['states'], row['extra'], history)
            row['native_full_digest_equal'] = row['digests']['baseline'] == row['digests']['candidate']
            assert row['native_full_digest_equal']
            assert all(item['common_suffix'].get('styled_projection_equal', item['common_suffix']['fully_equal']) for item in row['comparison'].values())
            row['median_cpu_mib_s'] = {name: report['bytes'] / 1048576 * 1e9 /
                statistics.median(item['meta']['cpu_ns'] for item in row['timings'] if item['name'] == name) for name in names}
        report['status'] = 'common_suffix_matched'
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        with gzip.open(args.output, 'wt') as output:
            json.dump(report, output)
    print(json.dumps({k: {'rates': v['median_cpu_mib_s'], 'depths': {n: s['history_rows'] for n, s in v['states'].items()}, 'native_full_digest_equal': v['native_full_digest_equal']} for k, v in report['regimes'].items()}, indent=2))


if __name__ == '__main__':
    main()
