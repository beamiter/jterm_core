#!/usr/bin/env python3
"""Feed-CPU paired replay with byte-exact complete state/style projections."""
import argparse
import gzip
import hashlib
import json
import math
import os
from pathlib import Path
import statistics
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'fixtures', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--cpu', type=int, required=True)
    parser.add_argument('--mib', type=int, default=8)
    parser.add_argument('--trials', type=int, default=12)
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    binaries = {'base': args.baseline.resolve(), 'candidate': args.candidate.resolve()}
    report = {'cpu': args.cpu, 'results': {}, 'status': 'failed',
              'binary_sha256': {key: hashlib.sha256(path.read_bytes()).hexdigest() for key, path in binaries.items()}}
    try:
        fixtures = json.loads((args.fixtures / 'fixtures.json').read_text())
        for name, fixture in fixtures.items():
            payload = args.fixtures / fixture['file']
            data = payload.read_bytes()
            assert hashlib.sha256(data).hexdigest() == fixture['sha256']
            repeats = math.ceil(args.mib * 1048576 / len(data))
            times = {key: [] for key in binaries}
            row = report['results'][name] = {'process_cpu_ns': times, 'repeats': repeats, 'history': fixture['history']}
            reference = None
            for trial in range(args.trials):
                order = list(binaries) if trial % 2 == 0 else list(reversed(binaries))
                for key in order:
                    result = subprocess.run([str(binaries[key]), str(payload), str(repeats), str(fixture['history'])],
                                            capture_output=True, timeout=60)
                    if result.returncode:
                        row['failure'] = {'engine': key, 'stdout': result.stdout.decode(errors='replace'),
                                          'stderr': result.stderr.decode(errors='replace')}
                        result.check_returncode()
                    header, tail = result.stdout.split(b'\n', 1)
                    parts = header.split()
                    assert parts[0] == b'M'
                    state = b' '.join(parts[3:]) + b'\n' + tail
                    digest = hashlib.sha256(state).hexdigest()
                    if reference is None:
                        reference = digest
                    assert reference == digest, (name, key, trial)
                    times[key].append(int(parts[2]))
            row['state_projection_sha256'] = reference
            row['ratio'] = statistics.median(a / b for a, b in zip(times['base'], times['candidate']))
        report['status'] = 'passed'
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        with gzip.open(args.output, 'wt') as output:
            json.dump(report, output)


if __name__ == '__main__':
    main()
