#!/usr/bin/env python3
"""Measure matched-mean-depth cargo-tree playback on exact release adapters."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import runpy
import statistics
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('payload', type=Path)
    parser.add_argument('output', type=Path)
    for name in ('previous', 'jterm', 'ghostty', 'libvte'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--cpu', type=int, required=True)
    parser.add_argument('--trials', type=int, default=12)
    args = parser.parse_args()
    assert args.trials >= 4 and args.trials % 4 == 0
    os.sched_setaffinity(0, {args.cpu})
    tools = Path.cwd() / 'scripts' / 'terminal-performance'
    parse = runpy.run_path(str(tools / 'libvte-unicode-compare.py'))['parse']
    compare = runpy.run_path(str(tools / 'styled-app-compare.py'))['compare']
    binaries = {name: getattr(args, name).resolve() for name in ('previous', 'jterm', 'ghostty', 'libvte')}
    payload = args.payload.resolve()
    repeats = 869
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    report = {'cpu': args.cpu, 'trials': args.trials, 'repeats': repeats,
              'payload_sha256': hashlib.sha256(payload.read_bytes()).hexdigest(),
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest()
                                for name, path in binaries.items()}, 'regimes': {}}
    bytes_measured = payload.stat().st_size * repeats
    report['bytes_measured'] = bytes_measured
    with tempfile.TemporaryFile() as display_file:
        fd = display_file.fileno()
        server = subprocess.Popen(
            ['Xvfb', '-displayfd', str(fd), '-screen', '0', '1280x1024x24', '-nolisten', 'tcp'],
            pass_fds=(fd,), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in range(250):
                if os.fstat(fd).st_size:
                    break
                if server.poll() is not None:
                    raise RuntimeError('Xvfb exited before becoming ready')
                time.sleep(0.02)
            display_file.seek(0)
            display = display_file.read().decode().strip()
            if not display:
                raise RuntimeError('Xvfb did not return a display number')
            env = {**os.environ, 'DISPLAY': ':' + display, 'GDK_BACKEND': 'x11', 'NO_AT_BRIDGE': '1'}
            for trial in range(args.trials):
                regimes = (0, 360) if trial % 2 == 0 else (360, 0)
                for saved in regimes:
                    limits = {name: saved for name in binaries}
                    if saved:
                        limits.update(ghostty=550, libvte=400)
                    regime = report['regimes'].setdefault(str(saved), {
                        'limit_arguments': limits, 'cpu_ns': {name: [] for name in binaries}})
                    states, attributes = {}, {}
                    names = list(binaries)
                    if trial // len(names) % 2:
                        names.reverse()
                    offset = trial % len(names)
                    for name in names[offset:] + names[:offset]:
                        command = [str(binaries[name]), str(payload), str(repeats), str(limits[name])]
                        if name == 'ghostty':
                            command.append('--grapheme-mode=on')
                        raw = subprocess.check_output(command, env=env, timeout=30)
                        meta, states[name], attributes[name] = parse(raw.decode())
                        regime['cpu_ns'][name].append(meta['cpu_ns'])
                        if trial == 0:
                            (output / f'{saved}-{name}.txt.gz').write_bytes(gzip.compress(raw, mtime=0))
                    assert (states.pop('previous'), attributes.pop('previous')) == (states['jterm'], attributes['jterm'])
                    depths = {name: state['history_rows'] for name, state in states.items()}
                    assert depths == {'jterm': saved, 'libvte': saved, 'ghostty': 519 if saved else 0}, depths
                    projection = compare(states, attributes, verify_saved=saved)
                    assert all(result['common_suffix'].get('styled_projection_equal', result['common_suffix']['fully_equal'])
                               for result in projection.values()), projection
                    regime['comparison'] = projection
                    regime['observed_depths'] = depths
            for regime in report['regimes'].values():
                times = regime['cpu_ns']
                regime['mib_per_cpu_second'] = {name: bytes_measured / 2**20 * 1e9 / statistics.median(values)
                                               for name, values in times.items()}
                regime['jterm_paired_ratio'] = statistics.median(
                    before / after for before, after in zip(times['previous'], times['jterm']))
            (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
            print(json.dumps({limit: regime['mib_per_cpu_second'] for limit, regime in report['regimes'].items()}))
        finally:
            server.terminate()
            server.wait()


if __name__ == '__main__':
    main()
