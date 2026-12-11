#!/usr/bin/env python3
"""Compare exact full-state adapters using archived representative fixture bytes."""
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
    for name in ('repo', 'stage', 'combined', 'fixtures', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--cpu', type=int, default=18)
    parser.add_argument('--mib', type=int, default=16)
    parser.add_argument('--trials', type=int, default=16)
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    parse = runpy.run_path(str(args.repo / 'scripts/terminal-performance/libvte-unicode-compare.py'))['parse']
    binaries = {'stage': args.stage.resolve(), 'combined': args.combined.resolve()}
    report = {'cpu': args.cpu, 'workloads': {}, 'status': 'failed',
              'sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries.items()}}
    fixtures = json.loads((args.fixtures / 'fixtures.json').read_text())
    try:
        for name, fixture in fixtures.items():
            payload = args.fixtures / fixture['file']
            data = payload.read_bytes()
            assert hashlib.sha256(data).hexdigest() == fixture['sha256']
            repeats = math.ceil(args.mib * 1048576 / len(data))
            row = {'history': fixture['history'], 'repeats': repeats, 'process_cpu_ns': {key: [] for key in binaries}}
            report['workloads'][name] = row
            reference = None
            for trial in range(args.trials):
                order = list(binaries) if trial % 2 == 0 else list(reversed(binaries))
                for key in order:
                    result = subprocess.run([str(binaries[key]), str(payload), str(repeats), str(fixture['history'])],
                                            text=True, capture_output=True, timeout=60)
                    if result.returncode:
                        row['failure'] = {'engine': key, 'stdout': result.stdout, 'stderr': result.stderr}
                        result.check_returncode()
                    meta, state, extra = parse(result.stdout)
                    if reference is None:
                        reference = (state, extra)
                    assert reference == (state, extra), (name, key, trial)
                    row['process_cpu_ns'][key].append(meta['cpu_ns'])
            row['fullstate_styles_equal'] = True
            row['ratio'] = statistics.median(stage / combined for stage, combined in
                                              zip(row['process_cpu_ns']['stage'], row['process_cpu_ns']['combined']))
        report['status'] = 'passed'
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        with gzip.open(args.output, 'wt') as output:
            json.dump(report, output)


if __name__ == '__main__':
    main()
