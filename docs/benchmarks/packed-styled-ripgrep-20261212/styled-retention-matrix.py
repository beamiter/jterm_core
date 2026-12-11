#!/usr/bin/env python3
"""Interleave exact-zero and aligned-final-history replay with CPU-time receipts."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import runpy
import statistics
import subprocess
import tempfile

SHARED = runpy.run_path(str(Path(__file__).with_name('styled-app-compare.py')))
PROJECTION = SHARED['PROJECTION']


def observation(cpu):
    path = Path(f'/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_cur_freq')
    return {'load': list(os.getloadavg()), 'current_frequency_khz': path.read_text().strip() if path.exists() else None}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--corpus', type=Path, required=True)
    for name in ['local-base', 'preturn', 'candidate', 'ghostty', 'libvte']:
        parser.add_argument('--' + name, dest=name.replace('-', '_'), type=Path, required=True)
    parser.add_argument('--cpu', type=int, required=True)
    parser.add_argument('--trials', type=int, default=10)
    parser.add_argument('--mib', type=int, default=8)
    parser.add_argument('--ghostty-retained-request', type=int, default=64,
                        help='Ghostty history request for the 360-row comparison')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0) or args.trials < 1 or args.mib < 1:
        parser.error('available CPU and positive trials/MiB required')
    if args.ghostty_retained_request < 1:
        parser.error('positive Ghostty history request required')
    os.sched_setaffinity(0, {args.cpu})
    binaries = {name: getattr(args, name).resolve() for name in ['local_base', 'preturn', 'candidate', 'ghostty', 'libvte']}
    payload = (args.corpus / 'git-output.bin').read_bytes()
    capture = json.loads((args.corpus / 'capture.json').read_text())
    if hashlib.sha256(payload).hexdigest() != capture['output_sha256']:
        raise ValueError('captured application bytes changed')
    repeats = math.ceil(args.mib * 1048576 / len(payload))
    settings = {
        'disabled': {name: 0 for name in binaries},
        'aligned360': {
            **dict.fromkeys(binaries, 360),
            'ghostty': args.ghostty_retained_request,
            'libvte': 400,
        },
    }
    report = {'schema': 'styled-retention-cpu-matrix/v1', 'status': 'failed',
              'scope': 'actual application byte replay, process CPU and wall time, independent raw and shared retained projections',
              'cpu': args.cpu, 'repeats': repeats, 'payload_bytes': len(payload),
              'payload_sha256': capture['output_sha256'], 'measured_bytes': len(payload)*repeats,
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries.items()},
              'regimes': {name: {'arguments': limits, 'samples': [], 'states': {}, 'projection': {}}
                          for name, limits in settings.items()}, 'before': observation(args.cpu)}
    with args.output.open('x') as output:
        try:
            with tempfile.TemporaryDirectory(prefix='styled-retention-cpu-') as directory:
                path = Path(directory) / 'git-output.bin'
                path.write_bytes(payload)
                names = list(binaries)
                regimes = list(settings)
                for trial in range(args.trials):
                    order = names[trial % len(names):] + names[:trial % len(names)]
                    for position, engine in enumerate(order):
                        sequence = regimes if (trial + position) % 2 == 0 else list(reversed(regimes))
                        for name in sequence:
                            row = report['regimes'][name]
                            command = [str(binaries[engine]), str(path), str(repeats), str(settings[name][engine])]
                            if engine == 'ghostty':
                                command.append('--grapheme-mode=on')
                            result = subprocess.run(command, capture_output=True, text=True, timeout=60)
                            if result.returncode:
                                raise RuntimeError(f'{name} {engine}: {result.stderr}')
                            meta, state, extra = PROJECTION['parse'](result.stdout)
                            if not meta['cpu_ns'] or meta['cpu_ns'] <= 0:
                                raise ValueError('process CPU clock unavailable')
                            if engine in row['states'] and (state != row['states'][engine] or extra != row['projection'][engine]):
                                raise ValueError(f'{name} {engine} state changed across identical replays')
                            row['states'][engine], row['projection'][engine] = state, extra
                            row['samples'].append({'trial': trial, 'engine': engine, **meta})
            for name, row in report['regimes'].items():
                selected = 0 if name == 'disabled' else 360
                row['comparison'] = SHARED['compare'](row['states'], row['projection'], selected)
                row['median_wall_mib_s'] = {}
                row['median_cpu_mib_s'] = {}
                row['median_wall_cpu_ratio'] = {}
                for engine in binaries:
                    samples = [sample for sample in row['samples'] if sample['engine'] == engine]
                    row['median_wall_mib_s'][engine] = report['measured_bytes'] / 1048576 * 1e9 / statistics.median(sample['elapsed_ns'] for sample in samples)
                    row['median_cpu_mib_s'][engine] = report['measured_bytes'] / 1048576 * 1e9 / statistics.median(sample['cpu_ns'] for sample in samples)
                    row['median_wall_cpu_ratio'][engine] = statistics.median(sample['elapsed_ns']/sample['cpu_ns'] for sample in samples)
            report['after'] = observation(args.cpu)
            report['status'] = ('projections_matched' if all(result['common_suffix'].get('styled_projection_equal', result['common_suffix']['fully_equal'])
                for row in report['regimes'].values() for result in row['comparison'].values()) else 'differences')
        except Exception as error:
            report['error'] = str(error)
            raise
        finally:
            json.dump(report, output, indent=2)
            output.write('\n')
    return int(report['status'] != 'projections_matched')


if __name__ == '__main__':
    raise SystemExit(main())
